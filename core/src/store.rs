//! Where everything is kept. All the SQL of the project is in this file: to support another
//! database (PostgreSQL...), implement `Store` for it.
use crate::{Agent, Entry, Failure, Heartbeat, Message, Result, Session, Tokens, Usage};
use rusqlite::{Connection, OpenFlags, limits::Limit, params, types::ValueRef};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub trait Store: Send + Sync {
    /// The database structure, shown to the agents so that they can write queries.
    fn schema(&self) -> &str;
    /// Run a read-only query written by an agent; the rows come back as text.
    fn query(&self, sql: &str) -> Result<String>;

    fn add_agent(&self, agent: &Agent) -> Result<()>;
    fn agents(&self) -> Result<Vec<Agent>>;

    /// Add a message to a channel, which is created if needed, with one pending delivery per recipient. It
    /// takes its sender, its text, its origin and its heartbeat from `m`, and gives its id.
    fn post(&self, channel: &str, m: &Message, recipients: &[String]) -> Result<i64>;
    /// The messages of a channel after the one with this id; the last ones, if there are more than `limit`.
    fn messages(&self, channel: &str, after: i64, limit: i64) -> Result<Vec<Message>>;
    /// Add a channel, if it does not exist.
    fn add_channel(&self, name: &str) -> Result<()>;
    /// Oldest first: 'general', then the others.
    fn channels(&self) -> Result<Vec<String>>;
    /// Add a heartbeat, and give its id: the one it has here does not count.
    fn add_heartbeat(&self, h: &Heartbeat) -> Result<i64>;
    /// False if there is none with this id.
    fn stop_heartbeat(&self, id: i64) -> Result<bool>;
    fn heartbeats(&self) -> Result<Vec<Heartbeat>>;
    /// Count the tokens of a turn. If `whole`, they are those of its session since it began, and only what is
    /// new is counted.
    fn add_usage(&self, s: &Session, id: &str, tokens: Tokens, whole: bool) -> Result<()>;
    fn usage(&self) -> Result<Vec<Usage>>;
    /// The local time of this minute, counted since 1970: minute, hour, day, month, day of the week.
    fn local_time(&self, minute: u64) -> Result<[u32; 5]>;

    /// Take every pending message of one session that is not already working.
    fn claim(&self) -> Result<Option<(Session, Vec<Message>)>>;
    /// Close the deliveries taken by `claim`: `done`, `failed` or `stopped`, and why.
    fn finish(&self, s: &Session, status: &str, why: &str) -> Result<()>;
    /// The deliveries of a channel that are `failed` or `stopped`.
    fn failures(&self, channel: &str) -> Result<Vec<Failure>>;
    /// Put back deliveries interrupted by a shutdown; returns how many are now pending.
    fn recover(&self) -> Result<i64>;
    /// The sessions at work: agent and channel.
    fn working(&self) -> Result<Vec<(String, String)>>;

    /// Keep the id the harness gave to a session, to resume it.
    /// It also says that the session has its profile.
    fn set_session(&self, s: &Session, id: &str) -> Result<()>;
    /// The session must get its profile again with its next message, and why.
    fn refresh(&self, s: &Session, why: &str) -> Result<()>;
    fn add_entry(&self, s: &Session, kind: &str, text: &str) -> Result<()>;
    fn entries(&self, agent: &str, channel: &str, after: i64, limit: i64) -> Result<Vec<Entry>>;
    /// The agents that have a session in a channel.
    fn present(&self, channel: &str) -> Result<Vec<String>>;
    /// Forget a session, unless it is working; says whether it was done.
    fn reset(&self, agent: &str, channel: &str) -> Result<bool>;
}

const SCHEMA: &str = "\
CREATE TABLE IF NOT EXISTS agents (
  slug TEXT PRIMARY KEY,
  harness TEXT NOT NULL,
  model TEXT NOT NULL,
  effort TEXT NOT NULL,
  prompt TEXT NOT NULL,
  compaction TEXT NOT NULL DEFAULT 'auto' -- after how many tokens its sessions are summarized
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
  created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
  heartbeat INTEGER NOT NULL DEFAULT 0 -- the heartbeat that posted it, or 0
);
CREATE TABLE IF NOT EXISTS heartbeats ( -- messages posted again and again
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  channel TEXT NOT NULL,
  sender TEXT NOT NULL,         -- who set it
  cron TEXT NOT NULL,           -- when, in local time
  text TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS deliveries ( -- one row per agent tagged in a message
  message_id INTEGER NOT NULL REFERENCES messages(id),
  agent TEXT NOT NULL REFERENCES agents(slug),
  status TEXT NOT NULL DEFAULT 'pending', -- pending, running, done, failed, stopped (by the user)
  why TEXT NOT NULL DEFAULT '', -- if it failed
  PRIMARY KEY (message_id, agent)
);
CREATE TABLE IF NOT EXISTS sessions ( -- each agent has one session per channel
  agent TEXT NOT NULL REFERENCES agents(slug),
  channel TEXT NOT NULL,
  session_id TEXT NOT NULL,
  refresh TEXT NOT NULL DEFAULT '', -- why it must get its profile again: 'compacted', or nothing
  PRIMARY KEY (agent, channel)
);
CREATE TABLE IF NOT EXISTS usage ( -- the tokens of each turn
  id INTEGER PRIMARY KEY,
  agent TEXT NOT NULL REFERENCES agents(slug),
  channel TEXT NOT NULL,
  session_id TEXT NOT NULL,
  read INTEGER NOT NULL,        -- for the first time
  cached INTEGER NOT NULL,      -- read again, from the cache
  written INTEGER NOT NULL,
  created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE TABLE IF NOT EXISTS session_events ( -- what happens inside each session
  id INTEGER PRIMARY KEY,
  agent TEXT NOT NULL REFERENCES agents(slug),
  channel TEXT NOT NULL,
  kind TEXT NOT NULL,           -- input, text, tool_call, tool_result, refused, compacted, error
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
INSERT INTO sessions (agent, channel, session_id) SELECT slug, 'general', session_id FROM agents WHERE session_id IS NOT NULL;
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
        if db.prepare("SELECT refresh FROM sessions").is_err() {
            db.execute_batch("ALTER TABLE sessions ADD COLUMN refresh TEXT NOT NULL DEFAULT ''")?;
        }
        if db.prepare("SELECT heartbeat FROM messages").is_err() {
            db.execute_batch("ALTER TABLE messages ADD COLUMN heartbeat INTEGER NOT NULL DEFAULT 0")?;
        }
        if db.prepare("SELECT compaction FROM agents").is_err() {
            db.execute_batch("ALTER TABLE agents ADD COLUMN compaction TEXT NOT NULL DEFAULT 'auto'")?;
        }
        if db.prepare("SELECT why FROM deliveries").is_err() {
            db.execute_batch("ALTER TABLE deliveries ADD COLUMN why TEXT NOT NULL DEFAULT ''")?;
        }
        db.execute_batch(
            "CREATE INDEX IF NOT EXISTS messages_by_channel ON messages (channel, id);
             CREATE INDEX IF NOT EXISTS events_by_session ON session_events (agent, channel, id);",
        )?;
        Ok(Self { path: path.into(), db: Mutex::new(db) })
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap()
    }
}

fn agent(r: &rusqlite::Row) -> rusqlite::Result<Agent> {
    Ok(Agent {
        slug: r.get(0)?,
        harness: r.get(1)?,
        model: r.get(2)?,
        effort: r.get(3)?,
        compaction: r.get(4)?,
        prompt: r.get(5)?,
    })
}

/// Three sums, from this column. SQLite gives them as decimal numbers.
fn tokens_at(r: &rusqlite::Row, first: usize) -> rusqlite::Result<Tokens> {
    let n = |i: usize| r.get::<_, f64>(first + i).map(|n| n as i64);
    Ok(Tokens { read: n(0)?, cached: n(1)?, written: n(2)? })
}

fn message(r: &rusqlite::Row) -> rusqlite::Result<Message> {
    Ok(Message {
        id: r.get(0)?,
        sender: r.get(1)?,
        text: r.get(2)?,
        created_at: r.get(3)?,
        origin: r.get(4)?,
        heartbeat: r.get(5)?,
    })
}

impl Store for Sqlite {
    fn schema(&self) -> &str {
        SCHEMA
    }

    fn query(&self, sql: &str) -> Result<String> {
        // A connection of its own, opened read-only: a long query blocks nobody.
        let db = Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?; // no other file than this one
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
            "INSERT INTO agents (slug, harness, model, effort, compaction, prompt) VALUES (?, ?, ?, ?, ?, ?)",
            params![a.slug, a.harness, a.model, a.effort, a.compaction, a.prompt],
        )?;
        Ok(())
    }

    fn agents(&self) -> Result<Vec<Agent>> {
        let db = self.db();
        let mut stmt =
            db.prepare("SELECT slug, harness, model, effort, compaction, prompt FROM agents ORDER BY rowid")?;
        Ok(stmt.query_map([], |r| agent(r))?.collect::<rusqlite::Result<_>>()?)
    }

    fn post(&self, channel: &str, m: &Message, recipients: &[String]) -> Result<i64> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute("INSERT OR IGNORE INTO channels (name) VALUES (?)", [channel])?;
        tx.execute(
            "INSERT INTO messages (channel, origin, sender, text, heartbeat) VALUES (?, ?, ?, ?, ?)",
            params![channel, m.origin, m.sender, m.text, m.heartbeat],
        )?;
        let id = tx.last_insert_rowid();
        for slug in recipients {
            tx.execute("INSERT INTO deliveries (message_id, agent) VALUES (?, ?)", params![id, slug])?;
        }
        tx.commit()?;
        Ok(id)
    }

    fn messages(&self, channel: &str, after: i64, limit: i64) -> Result<Vec<Message>> {
        let db = self.db();
        let mut stmt = db.prepare(
            "SELECT * FROM (SELECT id, sender, text, datetime(created_at, 'localtime'), origin, heartbeat FROM messages
             WHERE channel = ? AND id > ? ORDER BY id DESC LIMIT ?) ORDER BY id",
        )?;
        Ok(stmt.query_map(params![channel, after, limit], message)?.collect::<rusqlite::Result<_>>()?)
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

    fn add_heartbeat(&self, h: &Heartbeat) -> Result<i64> {
        let db = self.db();
        db.execute(
            "INSERT INTO heartbeats (channel, sender, cron, text) VALUES (?, ?, ?, ?)",
            [&h.channel, &h.sender, &h.cron, &h.text],
        )?;
        Ok(db.last_insert_rowid())
    }

    fn stop_heartbeat(&self, id: i64) -> Result<bool> {
        Ok(self.db().execute("DELETE FROM heartbeats WHERE id = ?", [id])? > 0)
    }

    fn heartbeats(&self) -> Result<Vec<Heartbeat>> {
        let db = self.db();
        let mut stmt = db.prepare("SELECT id, channel, sender, cron, text FROM heartbeats ORDER BY id")?;
        let heartbeat = |r: &rusqlite::Row| {
            Ok(Heartbeat { id: r.get(0)?, channel: r.get(1)?, sender: r.get(2)?, cron: r.get(3)?, text: r.get(4)? })
        };
        Ok(stmt.query_map([], heartbeat)?.collect::<rusqlite::Result<_>>()?)
    }

    fn add_usage(&self, s: &Session, id: &str, tokens: Tokens, whole: bool) -> Result<()> {
        let mut new = tokens;
        let db = self.db();
        if whole {
            let had = db.query_row(
                "SELECT total(read), total(cached), total(written) FROM usage WHERE agent = ? AND session_id = ?",
                [&s.agent.slug, id],
                |r| tokens_at(r, 0),
            )?;
            // Smaller than before: its program began to count again.
            if tokens.read >= had.read && tokens.cached >= had.cached && tokens.written >= had.written {
                new.read -= had.read;
                new.cached -= had.cached;
                new.written -= had.written;
            }
        }
        db.execute(
            "INSERT INTO usage (agent, channel, session_id, read, cached, written) VALUES (?, ?, ?, ?, ?, ?)",
            params![s.agent.slug, s.channel, id, new.read, new.cached, new.written],
        )?;
        Ok(())
    }

    fn usage(&self) -> Result<Vec<Usage>> {
        let since = |days: &str| {
            let day = format!("date(created_at, 'localtime') >= date('now', 'localtime', '{days}')");
            ["read", "cached", "written"].map(|c| format!("total({c}) FILTER (WHERE {day})")).join(", ")
        };
        let db = self.db();
        let mut stmt = db.prepare(&format!(
            "SELECT agent, {}, {}, total(read), total(cached), total(written) FROM usage GROUP BY agent",
            since("0 days"),
            since("-6 days")
        ))?;
        let usage = |r: &rusqlite::Row| {
            Ok(Usage { agent: r.get(0)?, today: tokens_at(r, 1)?, week: tokens_at(r, 4)?, total: tokens_at(r, 7)? })
        };
        Ok(stmt.query_map([], usage)?.collect::<rusqlite::Result<_>>()?)
    }

    fn local_time(&self, minute: u64) -> Result<[u32; 5]> {
        let sql = "SELECT strftime('%M %H %d %m %w', ?, 'unixepoch', 'localtime')";
        let text: String = self.db().query_row(sql, [minute as i64 * 60], |r| r.get(0))?;
        let mut parts = text.split(' ').map(|n| n.parse().unwrap_or_default());
        Ok(std::array::from_fn(|_| parts.next().unwrap_or_default()))
    }

    fn claim(&self) -> Result<Option<(Session, Vec<Message>)>> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let found = tx
            .prepare(&format!(
                "SELECT slug, harness, model, effort, compaction, prompt, d.channel, session_id, coalesce(refresh, '') FROM {ALL} d
             JOIN agents ON slug = d.agent
             LEFT JOIN sessions s ON s.agent = d.agent AND s.channel = d.channel
             WHERE d.status = 'pending'
             AND NOT EXISTS (SELECT 1 FROM {ALL} WHERE agent = d.agent AND channel = d.channel AND status = 'running')
             ORDER BY d.id LIMIT 1"
            ))?
            .query_map([], |r| {
                Ok(Session {
                    agent: agent(r)?,
                    channel: r.get(6)?,
                    id: r.get(7)?,
                    refresh: r.get(8)?,
                })
            })?
            .next()
            .transpose()?;
        let Some(session) = found else { return Ok(None) };
        let key = [&session.agent.slug, &session.channel];
        let messages = tx
            .prepare(&format!(
                "SELECT id, sender, text, created_at, origin, heartbeat FROM {ALL}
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

    fn failures(&self, channel: &str) -> Result<Vec<Failure>> {
        let db = self.db();
        let mut stmt = db.prepare(&format!(
            "SELECT message_id, agent, status = 'stopped', why FROM {ALL}
             WHERE channel = ? AND status IN ('failed', 'stopped') ORDER BY message_id"
        ))?;
        let failure = |r: &rusqlite::Row| {
            Ok(Failure { message: r.get(0)?, agent: r.get(1)?, stopped: r.get(2)?, why: r.get(3)? })
        };
        Ok(stmt.query_map([channel], failure)?.collect::<rusqlite::Result<_>>()?)
    }

    fn finish(&self, s: &Session, status: &str, why: &str) -> Result<()> {
        self.db().execute(
            "UPDATE deliveries SET status = ?, why = ? WHERE agent = ? AND status = 'running'
                           AND message_id IN (SELECT id FROM messages WHERE channel = ?)",
            [status, why, &s.agent.slug, &s.channel],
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

    fn set_session(&self, s: &Session, id: &str) -> Result<()> {
        self.db().execute(
            "INSERT OR REPLACE INTO sessions (agent, channel, session_id) VALUES (?, ?, ?)",
            [&s.agent.slug, &s.channel, id],
        )?;
        Ok(())
    }

    fn refresh(&self, s: &Session, why: &str) -> Result<()> {
        let key = [why, &s.agent.slug, &s.channel];
        self.db().execute("UPDATE sessions SET refresh = ? WHERE agent = ? AND channel = ?", key)?;
        Ok(())
    }

    fn add_entry(&self, s: &Session, kind: &str, text: &str) -> Result<()> {
        self.db().execute(
            "INSERT INTO session_events (agent, channel, kind, text) VALUES (?, ?, ?, ?)",
            [&s.agent.slug, &s.channel, kind, text],
        )?;
        Ok(())
    }

    fn present(&self, channel: &str) -> Result<Vec<String>> {
        let db = self.db();
        let mut stmt = db.prepare(
            "SELECT slug FROM agents
             WHERE EXISTS (SELECT 1 FROM session_events WHERE agent = slug AND channel = ?) ORDER BY agents.rowid",
        )?;
        Ok(stmt.query_map([channel], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    fn entries(&self, agent: &str, channel: &str, after: i64, limit: i64) -> Result<Vec<Entry>> {
        let db = self.db();
        let mut stmt = db.prepare(
            "SELECT * FROM (SELECT id, kind, text FROM session_events
             WHERE agent = ? AND channel = ? AND id > ? ORDER BY id DESC LIMIT ?) ORDER BY id",
        )?;
        Ok(stmt
            .query_map(params![agent, channel, after, limit], |r| {
                Ok(Entry { id: r.get(0)?, kind: r.get(1)?, text: r.get(2)? })
            })?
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
