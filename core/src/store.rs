//! Where everything is kept. All the SQL of the project is in this file: to support another
//! database (PostgreSQL...), implement `Store` for it.
use crate::{Agent, Entry, Message, Result, Session};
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

    /// Add a message to a channel, which is created if needed, written from `origin`, with one pending delivery per recipient.
    fn post(&self, channel: &str, origin: &str, sender: &str, text: &str, recipients: &[String]) -> Result<i64>;
    fn messages(&self, channel: &str) -> Result<Vec<Message>>;
    /// Add a channel, if it does not exist.
    fn add_channel(&self, name: &str) -> Result<()>;
    /// Oldest first: 'general', then the others.
    fn channels(&self) -> Result<Vec<String>>;

    /// Take every pending message of one session that is not already working, in a channel
    /// where fewer than `max` deliveries were handled since the user's last message there, and
    /// fewer than `total` in the project since the user's last message anywhere.
    fn claim(&self, max: i64, total: i64) -> Result<Option<(Session, Vec<Message>)>>;
    /// Close the deliveries taken by `claim`.
    fn finish(&self, s: &Session, ok: bool) -> Result<()>;
    /// Put back deliveries interrupted by a shutdown; returns how many are now pending.
    fn recover(&self) -> Result<i64>;
    /// The sessions at work: agent and channel.
    fn working(&self) -> Result<Vec<(String, String)>>;
    /// Deliveries already handled since the user's last message, in a channel or in all of them.
    fn wakeups_since_user(&self, channel: Option<&str>) -> Result<i64>;

    /// Keep the id the harness gave to a session, to resume it.
    fn set_session(&self, s: &Session, id: &str) -> Result<()>;
    fn add_entry(&self, s: &Session, kind: &str, text: &str) -> Result<()>;
    fn entries(&self, agent: &str, channel: &str) -> Result<Vec<Entry>>;
    /// Forget a session, unless it is working; says whether it was done.
    fn reset(&self, agent: &str, channel: &str) -> Result<bool>;
}

const SCHEMA: &str = "\
CREATE TABLE IF NOT EXISTS agents (
  slug TEXT PRIMARY KEY,
  harness TEXT NOT NULL,
  model TEXT NOT NULL,
  effort TEXT NOT NULL,
  prompt TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS channels (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE
);
INSERT OR IGNORE INTO channels (name) VALUES ('general');
CREATE TABLE IF NOT EXISTS messages (
  id INTEGER PRIMARY KEY,
  channel TEXT NOT NULL,        -- 'general', or any other name
  origin TEXT NOT NULL DEFAULT '', -- the channel its sender was working in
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
CREATE TABLE IF NOT EXISTS sessions ( -- each agent has one session per channel
  agent TEXT NOT NULL REFERENCES agents(slug),
  channel TEXT NOT NULL,
  session_id TEXT NOT NULL,
  PRIMARY KEY (agent, channel)
);
CREATE TABLE IF NOT EXISTS session_events ( -- what happens inside each session
  id INTEGER PRIMARY KEY,
  agent TEXT NOT NULL REFERENCES agents(slug),
  channel TEXT NOT NULL,
  kind TEXT NOT NULL,           -- input, text, tool_call, tool_result, refused, error
  text TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
";

/// Projects made by Athen 0.1.0 had no channels: everything goes to 'general'.
const FROM_0_1_0: &str = "
BEGIN;
ALTER TABLE messages ADD COLUMN channel TEXT NOT NULL DEFAULT 'general';
ALTER TABLE messages DROP COLUMN bus_id;
ALTER TABLE session_events ADD COLUMN channel TEXT NOT NULL DEFAULT 'general';
INSERT INTO sessions SELECT slug, 'general', session_id FROM agents WHERE session_id IS NOT NULL;
ALTER TABLE agents DROP COLUMN session_id;
COMMIT;
";

/// Until Athen 0.2.0, channels were only names on messages, always written from their own channel.
const FROM_0_2_0: &str = "
BEGIN;
ALTER TABLE messages ADD COLUMN origin TEXT NOT NULL DEFAULT '';
UPDATE messages SET origin = channel;
INSERT OR IGNORE INTO channels (name) SELECT channel FROM messages GROUP BY channel ORDER BY min(id);
COMMIT;
";

/// Each delivery with the channel of its message.
const ALL: &str = "(SELECT * FROM deliveries JOIN messages ON id = message_id)";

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
        if db.prepare("SELECT bus_id FROM messages").is_ok() {
            db.execute_batch(FROM_0_1_0)?;
        }
        if db.prepare("SELECT origin FROM messages").is_err() {
            db.execute_batch(FROM_0_2_0)?;
        }
        Ok(Self { path: path.into(), db: Mutex::new(db) })
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap()
    }
}

fn message(r: &rusqlite::Row) -> rusqlite::Result<Message> {
    Ok(Message { id: r.get(0)?, sender: r.get(1)?, text: r.get(2)?, created_at: r.get(3)?, origin: r.get(4)? })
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
        let mut stmt = db.prepare("SELECT slug, harness, model, effort, prompt FROM agents ORDER BY rowid")?;
        Ok(stmt
            .query_map([], |r| {
                Ok(Agent {
                    slug: r.get(0)?,
                    harness: r.get(1)?,
                    model: r.get(2)?,
                    effort: r.get(3)?,
                    prompt: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn post(&self, channel: &str, origin: &str, sender: &str, text: &str, recipients: &[String]) -> Result<i64> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute("INSERT OR IGNORE INTO channels (name) VALUES (?)", [channel])?;
        tx.execute(
            "INSERT INTO messages (channel, origin, sender, text) VALUES (?, ?, ?, ?)",
            [channel, origin, sender, text],
        )?;
        let id = tx.last_insert_rowid();
        for slug in recipients {
            tx.execute("INSERT INTO deliveries (message_id, agent) VALUES (?, ?)", params![id, slug])?;
        }
        tx.commit()?;
        Ok(id)
    }

    fn messages(&self, channel: &str) -> Result<Vec<Message>> {
        let db = self.db();
        let mut stmt =
            db.prepare("SELECT id, sender, text, created_at, origin FROM messages WHERE channel = ? ORDER BY id")?;
        Ok(stmt.query_map([channel], message)?.collect::<rusqlite::Result<_>>()?)
    }

    fn add_channel(&self, name: &str) -> Result<()> {
        self.db().execute("INSERT OR IGNORE INTO channels (name) VALUES (?)", [name])?;
        Ok(())
    }

    fn channels(&self) -> Result<Vec<String>> {
        let db = self.db();
        let mut stmt = db.prepare("SELECT name FROM channels ORDER BY id")?;
        Ok(stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    fn claim(&self, max: i64, total: i64) -> Result<Option<(Session, Vec<Message>)>> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let found = tx
            .prepare(&format!(
                "SELECT slug, harness, model, effort, prompt, d.channel, session_id FROM {ALL} d
             JOIN agents ON slug = d.agent
             LEFT JOIN sessions s ON s.agent = d.agent AND s.channel = d.channel
             WHERE d.status = 'pending'
             AND NOT EXISTS (SELECT 1 FROM {ALL} WHERE agent = d.agent AND channel = d.channel AND status = 'running')
             AND (SELECT count(*) FROM {ALL} WHERE channel = d.channel AND status <> 'pending' AND id >
                  (SELECT coalesce(max(id), 0) FROM messages WHERE channel = d.channel AND sender = 'user')) < ?1
             AND (SELECT count(*) FROM {ALL} WHERE status <> 'pending' AND id >
                  (SELECT coalesce(max(id), 0) FROM messages WHERE sender = 'user')) < ?2
             ORDER BY d.id LIMIT 1"
            ))?
            .query_map([max, total], |r| {
                Ok(Session {
                    agent: Agent {
                        slug: r.get(0)?,
                        harness: r.get(1)?,
                        model: r.get(2)?,
                        effort: r.get(3)?,
                        prompt: r.get(4)?,
                    },
                    channel: r.get(5)?,
                    id: r.get(6)?,
                })
            })?
            .next()
            .transpose()?;
        let Some(session) = found else { return Ok(None) };
        let key = [&session.agent.slug, &session.channel];
        let messages = tx
            .prepare(&format!(
                "SELECT id, sender, text, created_at, origin FROM {ALL}
             WHERE agent = ? AND channel = ? AND status = 'pending' ORDER BY id"
            ))?
            .query_map(key, message)?
            .collect::<rusqlite::Result<_>>()?;
        tx.execute(
            "UPDATE deliveries SET status = 'running' WHERE agent = ? AND status = 'pending'
                    AND message_id IN (SELECT id FROM messages WHERE channel = ?)",
            key,
        )?;
        tx.commit()?;
        Ok(Some((session, messages)))
    }

    fn finish(&self, s: &Session, ok: bool) -> Result<()> {
        self.db().execute(
            "UPDATE deliveries SET status = ? WHERE agent = ? AND status = 'running'
                           AND message_id IN (SELECT id FROM messages WHERE channel = ?)",
            [if ok { "done" } else { "failed" }, &s.agent.slug, &s.channel],
        )?;
        Ok(())
    }

    fn recover(&self) -> Result<i64> {
        let db = self.db();
        db.execute("UPDATE deliveries SET status = 'pending' WHERE status = 'running'", [])?;
        Ok(db.query_row("SELECT count(*) FROM deliveries WHERE status = 'pending'", [], |r| r.get(0))?)
    }

    fn working(&self) -> Result<Vec<(String, String)>> {
        let db = self.db();
        let mut stmt = db.prepare(&format!("SELECT DISTINCT agent, channel FROM {ALL} WHERE status = 'running'"))?;
        Ok(stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    fn wakeups_since_user(&self, channel: Option<&str>) -> Result<i64> {
        Ok(self.db().query_row(
            &format!(
                "SELECT count(*) FROM {ALL} WHERE (?1 IS NULL OR channel = ?1) AND status <> 'pending' AND id >
             (SELECT coalesce(max(id), 0) FROM messages WHERE (?1 IS NULL OR channel = ?1) AND sender = 'user')"
            ),
            [channel],
            |r| r.get(0),
        )?)
    }

    fn set_session(&self, s: &Session, id: &str) -> Result<()> {
        self.db().execute(
            "INSERT OR REPLACE INTO sessions (agent, channel, session_id) VALUES (?, ?, ?)",
            [&s.agent.slug, &s.channel, id],
        )?;
        Ok(())
    }

    fn add_entry(&self, s: &Session, kind: &str, text: &str) -> Result<()> {
        self.db().execute(
            "INSERT INTO session_events (agent, channel, kind, text) VALUES (?, ?, ?, ?)",
            [&s.agent.slug, &s.channel, kind, text],
        )?;
        Ok(())
    }

    fn entries(&self, agent: &str, channel: &str) -> Result<Vec<Entry>> {
        let db = self.db();
        let mut stmt =
            db.prepare("SELECT id, kind, text FROM session_events WHERE agent = ? AND channel = ? ORDER BY id")?;
        Ok(stmt
            .query_map([agent, channel], |r| Ok(Entry { id: r.get(0)?, kind: r.get(1)?, text: r.get(2)? }))?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn reset(&self, agent: &str, channel: &str) -> Result<bool> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let key = [agent, channel];
        let working: bool = tx.query_row(
            &format!("SELECT EXISTS (SELECT 1 FROM {ALL} WHERE agent = ? AND channel = ? AND status = 'running')"),
            key,
            |r| r.get(0),
        )?;
        if !working {
            tx.execute("DELETE FROM sessions WHERE agent = ? AND channel = ?", key)?;
            tx.execute("DELETE FROM session_events WHERE agent = ? AND channel = ?", key)?;
        }
        tx.commit()?;
        Ok(!working)
    }
}
