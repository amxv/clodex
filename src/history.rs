//! Durable activity history in SQLite. Survives restarts; the CLI reads it
//! whether or not clodex is running.

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::events::{Invocation, OutputChunk, Status};

/// Most output stored per invocation; later chunks are dropped and the
/// capture is marked incomplete.
pub const MAX_STORED_OUTPUT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct RuntimeRecord {
    pub id: String,
    pub started_at: i64,
    pub expires_at: Option<i64>,
    pub stopped_at: Option<i64>,
    pub stop_reason: Option<String>,
    pub start_dir: String,
}

#[derive(Debug, Default, Clone)]
pub struct Query {
    pub before: Option<i64>,
    pub limit: usize,
    pub conversation: Option<String>,
    pub runtime_id: Option<String>,
}

/// Position in a timeline page: (started_at, seq).
pub type Cursor = (i64, i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputStats {
    pub chunk_count: u64,
    pub size_bytes: u64,
    pub first: Option<u64>,
    pub last: Option<u64>,
}

#[derive(Clone)]
pub struct History {
    conn: Arc<Mutex<Connection>>,
}

const COLUMNS: &str = "id, seq, runtime_id, conversation, tool, summary, description, input, status,
    started_at, finished_at, exit_code, task_id, cwd, result, diff, output_chars, output_incomplete, extra, app";

impl History {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        Self::init(conn)
    }

    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS runtimes (
                id TEXT PRIMARY KEY,
                started_at INTEGER NOT NULL,
                expires_at INTEGER,
                stopped_at INTEGER,
                stop_reason TEXT,
                start_dir TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS invocations (
                id TEXT PRIMARY KEY,
                seq INTEGER NOT NULL UNIQUE,
                runtime_id TEXT NOT NULL,
                conversation TEXT NOT NULL,
                tool TEXT NOT NULL,
                summary TEXT NOT NULL,
                description TEXT,
                input TEXT NOT NULL,
                status TEXT NOT NULL,
                started_at INTEGER NOT NULL,
                finished_at INTEGER,
                exit_code INTEGER,
                task_id TEXT,
                cwd TEXT,
                result TEXT,
                diff TEXT,
                output_chars INTEGER NOT NULL DEFAULT 0,
                output_incomplete INTEGER NOT NULL DEFAULT 0,
                extra TEXT,
                app TEXT NOT NULL DEFAULT 'claude'
            );
            CREATE INDEX IF NOT EXISTS invocations_started ON invocations(started_at, seq);
            CREATE INDEX IF NOT EXISTS invocations_conversation ON invocations(conversation, started_at, seq);
            CREATE TABLE IF NOT EXISTS output_chunks (
                seq INTEGER NOT NULL,
                chunk INTEGER NOT NULL,
                at INTEGER NOT NULL,
                text TEXT NOT NULL,
                PRIMARY KEY (seq, chunk)
            ) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS context_claims (
                conversation TEXT NOT NULL,
                scope TEXT NOT NULL,
                at INTEGER NOT NULL,
                PRIMARY KEY (conversation, scope)
            ) WITHOUT ROWID;",
        )?;
        // History from before Gemini support has no `app` column; all of it is claude.ai's.
        let has_app: bool = conn.query_row(
            "SELECT COUNT(*) > 0 FROM pragma_table_info('invocations') WHERE name = 'app'",
            [],
            |r| r.get(0),
        )?;
        if !has_app {
            conn.execute_batch(
                "ALTER TABLE invocations ADD COLUMN app TEXT NOT NULL DEFAULT 'claude'",
            )?;
        }
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn max_seq(&self) -> Result<i64> {
        Ok(self
            .lock()
            .query_row("SELECT COALESCE(MAX(seq), 0) FROM invocations", [], |r| {
                r.get(0)
            })?)
    }

    pub fn start_runtime(&self, record: &RuntimeRecord) -> Result<()> {
        self.lock().execute(
            "INSERT OR REPLACE INTO runtimes (id, started_at, expires_at, stopped_at, stop_reason, start_dir)
             VALUES (?1, ?2, ?3, NULL, NULL, ?4)",
            params![record.id, record.started_at, record.expires_at, record.start_dir],
        )?;
        Ok(())
    }

    pub fn stop_runtime(&self, id: &str, stopped_at: i64, reason: &str) -> Result<()> {
        self.lock().execute(
            "UPDATE runtimes SET stopped_at = ?2, stop_reason = ?3 WHERE id = ?1",
            params![id, stopped_at, reason],
        )?;
        Ok(())
    }

    pub fn runtimes(&self, limit: usize) -> Result<Vec<RuntimeRecord>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, started_at, expires_at, stopped_at, stop_reason, start_dir
             FROM runtimes ORDER BY started_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |r| {
            Ok(RuntimeRecord {
                id: r.get(0)?,
                started_at: r.get(1)?,
                expires_at: r.get(2)?,
                stopped_at: r.get(3)?,
                stop_reason: r.get(4)?,
                start_dir: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Insert or update one invocation.
    pub fn save(&self, inv: &Invocation) -> Result<()> {
        let input = serde_json::to_string(&inv.input)?;
        let extra = (!inv.extra.is_null())
            .then(|| serde_json::to_string(&inv.extra))
            .transpose()?;
        self.lock().execute(
            "INSERT INTO invocations (id, seq, runtime_id, conversation, tool, summary, description, input,
                status, started_at, finished_at, exit_code, task_id, cwd, result, diff, output_chars,
                output_incomplete, extra, app)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)
             ON CONFLICT(id) DO UPDATE SET
                status = excluded.status, finished_at = excluded.finished_at,
                exit_code = excluded.exit_code, task_id = excluded.task_id, cwd = excluded.cwd,
                result = excluded.result, diff = excluded.diff, output_chars = excluded.output_chars,
                output_incomplete = excluded.output_incomplete, extra = excluded.extra",
            params![
                inv.id,
                inv.seq,
                inv.runtime_id,
                inv.conversation,
                inv.tool,
                inv.summary,
                inv.description,
                input,
                inv.status.as_str(),
                inv.started_at,
                inv.finished_at,
                inv.exit_code,
                inv.task_id,
                inv.cwd,
                inv.result,
                inv.diff,
                inv.output_chars as i64,
                inv.output_incomplete,
                extra,
                inv.app.as_str(),
            ],
        )?;
        Ok(())
    }

    pub fn save_chunks(&self, seq: i64, chunks: &[OutputChunk]) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO output_chunks (seq, chunk, at, text) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for chunk in chunks {
                stmt.execute(params![
                    seq,
                    chunk.sequence as i64,
                    chunk.observed_at_ms,
                    chunk.text
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn output_stats(&self, seq: i64) -> Result<OutputStats> {
        let (count, size, first, last): (i64, i64, Option<i64>, Option<i64>) = self
            .lock()
            .query_row(
            "SELECT COUNT(*), COALESCE(SUM(LENGTH(CAST(text AS BLOB))), 0), MIN(chunk), MAX(chunk)
             FROM output_chunks WHERE seq = ?1",
            params![seq],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        Ok(OutputStats {
            chunk_count: count.max(0) as u64,
            size_bytes: size.max(0) as u64,
            first: first.map(|v| v as u64),
            last: last.map(|v| v as u64),
        })
    }

    pub fn output_page(&self, seq: i64, cursor: u64, limit: usize) -> Result<Vec<OutputChunk>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT chunk, at, text FROM output_chunks WHERE seq = ?1 AND chunk >= ?2 ORDER BY chunk LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![seq, cursor as i64, limit as i64], |r| {
            Ok(OutputChunk {
                sequence: r.get::<_, i64>(0)? as u64,
                observed_at_ms: r.get(1)?,
                text: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// All stored output of an invocation as one string (for the CLI).
    pub fn output_text(&self, seq: i64) -> Result<String> {
        let conn = self.lock();
        let mut stmt =
            conn.prepare("SELECT text FROM output_chunks WHERE seq = ?1 ORDER BY chunk")?;
        let rows = stmt.query_map(params![seq], |r| r.get::<_, String>(0))?;
        let mut out = String::new();
        for row in rows {
            out.push_str(&row?);
        }
        Ok(out)
    }

    pub fn list(&self, query: &Query) -> Result<Vec<Invocation>> {
        let conn = self.lock();
        let sql = format!(
            "SELECT {COLUMNS} FROM invocations
             WHERE (?1 IS NULL OR started_at < ?1)
               AND (?2 IS NULL OR conversation = ?2)
               AND (?3 IS NULL OR runtime_id = ?3)
             ORDER BY started_at DESC, seq DESC LIMIT ?4"
        );
        let mut stmt = conn.prepare(&sql)?;
        let limit = if query.limit == 0 { 100 } else { query.limit };
        let rows = stmt.query_map(
            params![
                query.before,
                query.conversation,
                query.runtime_id,
                limit as i64
            ],
            row_to_invocation,
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Older entries for one agent, newest first, strictly before `before_ms`
    /// and after `cursor` in that order.
    pub fn agent_history(
        &self,
        agent: Option<&str>,
        before_ms: i64,
        cursor: Option<Cursor>,
        limit: usize,
    ) -> Result<Vec<Invocation>> {
        let (c_at, c_seq) = cursor.unwrap_or((i64::MAX, i64::MAX));
        let conn = self.lock();
        let sql = format!(
            "SELECT {COLUMNS} FROM invocations
             WHERE (?1 IS NULL OR conversation = ?1) AND started_at < ?2
               AND (started_at < ?3 OR (started_at = ?3 AND seq < ?4))
             ORDER BY started_at DESC, seq DESC LIMIT ?5"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            params![agent, before_ms, c_at, c_seq, limit as i64],
            row_to_invocation,
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Entries for one agent that started or changed at or after `since_ms`,
    /// or are still running; oldest first, after `cursor`.
    pub fn agent_recovery(
        &self,
        agent: Option<&str>,
        since_ms: i64,
        cursor: Option<Cursor>,
        limit: usize,
    ) -> Result<Vec<Invocation>> {
        let (c_at, c_seq) = cursor.unwrap_or((i64::MIN, i64::MIN));
        let conn = self.lock();
        let sql = format!(
            "SELECT {COLUMNS} FROM invocations
             WHERE (?1 IS NULL OR conversation = ?1)
               AND (started_at >= ?2 OR finished_at >= ?2 OR status IN ('running', 'background'))
               AND (started_at > ?3 OR (started_at = ?3 AND seq > ?4))
             ORDER BY started_at ASC, seq ASC LIMIT ?5"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            params![agent, since_ms, c_at, c_seq, limit as i64],
            row_to_invocation,
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn get(&self, id: &str) -> Result<Option<Invocation>> {
        let conn = self.lock();
        let sql = format!("SELECT {COLUMNS} FROM invocations WHERE id = ?1");
        Ok(conn
            .prepare(&sql)?
            .query_row(params![id], row_to_invocation)
            .optional()?)
    }

    pub fn get_by_seq(&self, seq: i64) -> Result<Option<Invocation>> {
        let conn = self.lock();
        let sql = format!("SELECT {COLUMNS} FROM invocations WHERE seq = ?1");
        Ok(conn
            .prepare(&sql)?
            .query_row(params![seq], row_to_invocation)
            .optional()?)
    }

    /// Invocations a previous runtime left running can no longer finish.
    pub fn interrupt_stale(&self, current_runtime: &str, at: i64) -> Result<usize> {
        let n = self.lock().execute(
            "UPDATE invocations SET status = 'interrupted', finished_at = COALESCE(finished_at, ?2),
                output_incomplete = 1
             WHERE runtime_id != ?1 AND status IN ('running', 'background')",
            params![current_runtime, at],
        )?;
        Ok(n)
    }

    /// Delete activity older than the cutoff. Returns invocations removed.
    /// Record that `conversation` was given the context `scope` (CLAUDE.md,
    /// skills, ...). True only the first time, across restarts.
    pub fn claim_context(&self, conversation: &str, scope: &str, at: i64) -> Result<bool> {
        let n = self.lock().execute(
            "INSERT OR IGNORE INTO context_claims (conversation, scope, at) VALUES (?1, ?2, ?3)",
            params![conversation, scope, at],
        )?;
        Ok(n == 1)
    }

    pub fn prune(&self, older_than: i64) -> Result<usize> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM context_claims WHERE at < ?1",
            params![older_than],
        )?;
        conn.execute(
            "DELETE FROM output_chunks WHERE seq IN (SELECT seq FROM invocations WHERE started_at < ?1)",
            params![older_than],
        )?;
        let n = conn.execute(
            "DELETE FROM invocations WHERE started_at < ?1",
            params![older_than],
        )?;
        conn.execute(
            "DELETE FROM runtimes WHERE started_at < ?1 AND id NOT IN (SELECT DISTINCT runtime_id FROM invocations)",
            params![older_than],
        )?;
        Ok(n)
    }
}

fn row_to_invocation(r: &rusqlite::Row<'_>) -> rusqlite::Result<Invocation> {
    let input: String = r.get(7)?;
    let status: String = r.get(8)?;
    let output_chars: i64 = r.get(16)?;
    let extra: Option<String> = r.get(18)?;
    let app: String = r.get(19)?;
    Ok(Invocation {
        id: r.get(0)?,
        seq: r.get(1)?,
        runtime_id: r.get(2)?,
        conversation: r.get(3)?,
        app: crate::client::ChatApp::parse(&app),
        tool: r.get(4)?,
        summary: r.get(5)?,
        description: r.get(6)?,
        input: serde_json::from_str(&input).unwrap_or(serde_json::Value::Null),
        status: Status::parse(&status),
        started_at: r.get(9)?,
        finished_at: r.get(10)?,
        exit_code: r.get(11)?,
        task_id: r.get(12)?,
        cwd: r.get(13)?,
        result: r.get(14)?,
        diff: r.get(15)?,
        output_chars: output_chars.max(0) as u64,
        output_incomplete: r.get(17)?,
        extra: extra
            .and_then(|e| serde_json::from_str(&e).ok())
            .unwrap_or(serde_json::Value::Null),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ChatApp;

    #[test]
    fn history_from_before_gemini_support_reads_as_claude_and_gains_the_app_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite");
        {
            // The 0.3 schema: no `app` column.
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE invocations (
                    id TEXT PRIMARY KEY, seq INTEGER NOT NULL UNIQUE, runtime_id TEXT NOT NULL,
                    conversation TEXT NOT NULL, tool TEXT NOT NULL, summary TEXT NOT NULL,
                    description TEXT, input TEXT NOT NULL, status TEXT NOT NULL,
                    started_at INTEGER NOT NULL, finished_at INTEGER, exit_code INTEGER,
                    task_id TEXT, cwd TEXT, result TEXT, diff TEXT,
                    output_chars INTEGER NOT NULL DEFAULT 0,
                    output_incomplete INTEGER NOT NULL DEFAULT 0, extra TEXT);
                 INSERT INTO invocations (id, seq, runtime_id, conversation, tool, summary, input, status, started_at)
                 VALUES ('inv-old', 1, 'rt', 'k3fz', 'Bash', 'ls', '{}', 'ok', 1000);",
            )
            .unwrap();
        }
        let history = History::open(&path).unwrap();
        let old = history.get("inv-old").unwrap().unwrap();
        assert_eq!(old.app, ChatApp::Claude);

        let mut new = old.clone();
        new.id = "inv-new".into();
        new.seq = 2;
        new.conversation = "gemo".into();
        new.app = ChatApp::Gemini;
        history.save(&new).unwrap();
        drop(history);
        // Opening again finds the column already there.
        let history = History::open(&path).unwrap();
        assert_eq!(
            history.get("inv-new").unwrap().unwrap().app,
            ChatApp::Gemini
        );
    }
}
