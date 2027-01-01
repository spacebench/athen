//! Where everything is kept. All the SQL of the project is in this file: to support another
//! database (PostgreSQL...), implement `Store` for it.
use crate::{Agent, Entry, Message, Result};
use rusqlite::{Connection, OpenFlags, params, types::ValueRef};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub trait Store: Send + Sync {
    /// The database structure, shown to the agents so that they can write queries.
    fn schema(&self) -> &str;
    /// Run a read-only query written by an agent; the rows come back as text.
    fn query(&self, sql: &str) -> Result<String>;

    fn add_agent(&self, agent: &Agent) -> Result<()>;
    fn agents(&self) -> Result<Vec<Agent>>;
    fn set_session(&self, slug: &str, session_id: &str) -> Result<()>;

    /// Forget an agent's session, unless it is working; says whether it was done.
    fn reset(&self, slug: &str) -> Result<bool>;

    /// Add a message to a bus, with one pending delivery per recipient.
    fn post(&self, bus: i64, sender: &str, text: &str, recipients: &[String]) -> Result<i64>;
    fn messages(&self, bus: i64) -> Result<Vec<Message>>;

    /// Take every pending message of one agent that is not already working.
    fn claim(&self) -> Result<Option<(Agent, Vec<Message>)>>;
    /// Close the deliveries taken by `claim`.
    fn finish(&self, slug: &str, ok: bool) -> Result<()>;
    /// Put back deliveries interrupted by a shutdown; returns how many are now pending.
    fn recover(&self) -> Result<i64>;
    /// Deliveries from agent to agent already handled since the user's last message.
    fn wakeups_since_user(&self) -> Result<i64>;

    fn add_entry(&self, slug: &str, kind: &str, text: &str) -> Result<()>;
    fn entries(&self, slug: &str) -> Result<Vec<Entry>>;
}

const SCHEMA: &str = "\
CREATE TABLE IF NOT EXISTS agents (
  slug TEXT PRIMARY KEY,
  harness TEXT NOT NULL,
  model TEXT NOT NULL,
  effort TEXT NOT NULL,
  prompt TEXT NOT NULL,
  session_id TEXT               -- NULL until the agent is tagged
);
CREATE TABLE IF NOT EXISTS messages (
  id INTEGER PRIMARY KEY,
  bus_id INTEGER NOT NULL,      -- always 1 for now
  sender TEXT NOT NULL,         -- an agent's slug, or 'user' for the human
  text TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE TABLE IF NOT EXISTS deliveries ( -- one row per agent tagged in a message
  message_id INTEGER NOT NULL REFERENCES messages(id),
  agent TEXT NOT NULL REFERENCES agents(slug),
  status TEXT NOT NULL DEFAULT 'pending', -- pending, running, done, failed
  PRIMARY KEY (message_id, agent)
);
CREATE TABLE IF NOT EXISTS session_events ( -- what happens inside each agent's session
  id INTEGER PRIMARY KEY,
  agent TEXT NOT NULL REFERENCES agents(slug),
  kind TEXT NOT NULL,           -- input, text, tool_call, tool_result, error
  text TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
";

/// An agent's query stops after this many characters, to spare its context.
const QUERY_LIMIT: usize = 50_000;

pub struct Sqlite {
    path: PathBuf,
    db: Mutex<Connection>,
}

impl Sqlite {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.execute_batch(SCHEMA)?;
        Ok(Self { path: path.into(), db: Mutex::new(db) })
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap()
    }
}

const AGENT: &str = "SELECT slug, harness, model, effort, prompt, session_id, EXISTS
    (SELECT 1 FROM deliveries WHERE agent = slug AND status = 'running') FROM agents";

fn agent(r: &rusqlite::Row) -> rusqlite::Result<Agent> {
    Ok(Agent {
        slug: r.get(0)?, harness: r.get(1)?, model: r.get(2)?, effort: r.get(3)?,
        prompt: r.get(4)?, session_id: r.get(5)?, working: r.get(6)?,
    })
}

fn message(r: &rusqlite::Row) -> rusqlite::Result<Message> {
    Ok(Message { id: r.get(0)?, sender: r.get(1)?, text: r.get(2)?, created_at: r.get(3)? })
}

impl Store for Sqlite {
    fn schema(&self) -> &str {
        SCHEMA
    }

    fn query(&self, sql: &str) -> Result<String> {
        // A connection of its own, opened read-only: a long query blocks nobody.
        let db = Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut stmt = db.prepare(sql)?;
        if !stmt.readonly() {
            return Err("only read queries are allowed".into());
        }
        let columns = stmt.column_count();
        let mut out = stmt.column_names().collect::<Vec<_>>().join(" | ");
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            out.push('\n');
            for i in 0..columns {
                if i > 0 {
                    out.push_str(" | ");
                }
                match row.get_ref(i)? {
                    ValueRef::Null => out.push_str("NULL"),
                    ValueRef::Integer(n) => out.push_str(&n.to_string()),
                    ValueRef::Real(n) => out.push_str(&n.to_string()),
                    ValueRef::Text(t) => out.push_str(&String::from_utf8_lossy(t)),
                    ValueRef::Blob(b) => out.push_str(&format!("<{} bytes>", b.len())),
                }
            }
            if out.len() > QUERY_LIMIT {
                out.truncate(out.floor_char_boundary(QUERY_LIMIT));
                out.push_str("\n[cut: too long, narrow the query]");
                break;
            }
        }
        Ok(out)
    }

    fn add_agent(&self, a: &Agent) -> Result<()> {
        self.db().execute(
            "INSERT INTO agents (slug, harness, model, effort, prompt) VALUES (?, ?, ?, ?, ?)",
            params![a.slug, a.harness, a.model, a.effort, a.prompt],
        )?;
        Ok(())
    }

    fn agents(&self) -> Result<Vec<Agent>> {
        let db = self.db();
        let mut stmt = db.prepare(&format!("{AGENT} ORDER BY rowid"))?;
        Ok(stmt.query_map([], agent)?.collect::<rusqlite::Result<_>>()?)
    }

    fn set_session(&self, slug: &str, session_id: &str) -> Result<()> {
        self.db().execute("UPDATE agents SET session_id = ? WHERE slug = ?", [session_id, slug])?;
        Ok(())
    }

    fn reset(&self, slug: &str) -> Result<bool> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let done = tx.execute("UPDATE agents SET session_id = NULL WHERE slug = ?1 AND NOT EXISTS
            (SELECT 1 FROM deliveries WHERE agent = ?1 AND status = 'running')", [slug])? > 0;
        if done {
            tx.execute("DELETE FROM session_events WHERE agent = ?", [slug])?;
        }
        tx.commit()?;
        Ok(done)
    }

    fn post(&self, bus: i64, sender: &str, text: &str, recipients: &[String]) -> Result<i64> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute("INSERT INTO messages (bus_id, sender, text) VALUES (?, ?, ?)",
                   params![bus, sender, text])?;
        let id = tx.last_insert_rowid();
        for slug in recipients {
            tx.execute("INSERT INTO deliveries (message_id, agent) VALUES (?, ?)", params![id, slug])?;
        }
        tx.commit()?;
        Ok(id)
    }

    fn messages(&self, bus: i64) -> Result<Vec<Message>> {
        let db = self.db();
        let mut stmt = db.prepare(
            "SELECT id, sender, text, created_at FROM messages WHERE bus_id = ? ORDER BY id")?;
        Ok(stmt.query_map([bus], message)?.collect::<rusqlite::Result<_>>()?)
    }

    fn claim(&self) -> Result<Option<(Agent, Vec<Message>)>> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let found = tx.prepare(&format!("{AGENT} WHERE
                EXISTS (SELECT 1 FROM deliveries WHERE agent = slug AND status = 'pending') AND NOT
                EXISTS (SELECT 1 FROM deliveries WHERE agent = slug AND status = 'running') LIMIT 1"))?
            .query_map([], agent)?.next().transpose()?;
        let Some(agent) = found else { return Ok(None) };
        let messages = tx.prepare(
            "SELECT id, sender, text, created_at FROM messages JOIN deliveries ON message_id = id
             WHERE agent = ? AND status = 'pending' ORDER BY id")?
            .query_map([&agent.slug], message)?.collect::<rusqlite::Result<_>>()?;
        tx.execute("UPDATE deliveries SET status = 'running' WHERE agent = ? AND status = 'pending'",
                   [&agent.slug])?;
        tx.commit()?;
        Ok(Some((agent, messages)))
    }

    fn finish(&self, slug: &str, ok: bool) -> Result<()> {
        self.db().execute("UPDATE deliveries SET status = ? WHERE agent = ? AND status = 'running'",
                          [if ok { "done" } else { "failed" }, slug])?;
        Ok(())
    }

    fn recover(&self) -> Result<i64> {
        let db = self.db();
        db.execute("UPDATE deliveries SET status = 'pending' WHERE status = 'running'", [])?;
        Ok(db.query_row("SELECT count(*) FROM deliveries WHERE status = 'pending'", [], |r| r.get(0))?)
    }

    fn wakeups_since_user(&self) -> Result<i64> {
        Ok(self.db().query_row(
            "SELECT count(*) FROM deliveries WHERE status <> 'pending' AND message_id >
             (SELECT coalesce(max(id), 0) FROM messages WHERE sender = 'user')", [], |r| r.get(0))?)
    }

    fn add_entry(&self, slug: &str, kind: &str, text: &str) -> Result<()> {
        self.db().execute("INSERT INTO session_events (agent, kind, text) VALUES (?, ?, ?)",
                          [slug, kind, text])?;
        Ok(())
    }

    fn entries(&self, slug: &str) -> Result<Vec<Entry>> {
        let db = self.db();
        let mut stmt = db.prepare("SELECT id, kind, text FROM session_events WHERE agent = ? ORDER BY id")?;
        Ok(stmt.query_map([slug], |r| Ok(Entry { id: r.get(0)?, kind: r.get(1)?, text: r.get(2)? }))?
            .collect::<rusqlite::Result<_>>()?)
    }
}
