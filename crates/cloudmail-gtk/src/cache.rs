//! Private local SQLite cache for the desktop app (`$XDG_CACHE_HOME/cloudmail/cache.db`, `0600`).
//!
//! Stores thread metadata across boxes plus a bounded LRU cache of recent full conversations
//! (200 threads / 50 MiB cap) so cold startup, box switches, and opening recent threads render
//! instantaneously at 0 ms while revalidating in the background, and local `~` Recall search covers
//! the full cached mailbox. Enabled by default; disabling in Settings or signing out deletes it.

use std::collections::HashSet;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use cloudmail_api::{Address, Counts, Label, PendingSender, ThreadDetail, ThreadSummary, config};
use rusqlite::{Connection, OptionalExtension, params};

const SCHEMA_VERSION: &str = "2";
const MAX_DETAIL_THREADS: usize = 200;
const MAX_DETAIL_BYTES: i64 = 50 * 1024 * 1024;
const MAX_SINGLE_DETAIL_BYTES: i64 = 12 * 1024 * 1024;

pub struct LocalCache {
    conn: Connection,
    dir: PathBuf,
    api_url: String,
    wiped: bool,
    last_touch_ms: i64,
}

impl LocalCache {
    /// Opens (creating if needed) the local cache in `$XDG_CACHE_HOME/cloudmail` scoped to `api_url`.
    pub fn open(api_url: &str) -> Result<Self, String> {
        Self::open_at(&config::cache_dir(), api_url)
    }

    /// Opens (creating if needed) the local cache inside `dir` scoped to `api_url`.
    pub fn open_at(dir: &Path, api_url: &str) -> Result<Self, String> {
        let normalized_url = api_url.trim_end_matches('/').to_string();
        ensure_private_dir(dir).map_err(|e| format!("cache directory: {e}"))?;
        let db_path = dir.join("cache.db");
        ensure_private_file(&db_path).map_err(|e| format!("cache file: {e}"))?;

        let conn = Connection::open(&db_path).map_err(|e| format!("open cache: {e}"))?;
        // Single-file journal mode keeps strict 0600 ownership on cache.db with no -wal/-shm sidecars,
        // and temp_store=MEMORY keeps transient sort tables off /tmp.
        conn.execute_batch(
            "PRAGMA journal_mode = DELETE;
             PRAGMA synchronous = NORMAL;
             PRAGMA temp_store = MEMORY;
             PRAGMA foreign_keys = ON;",
        )
        .map_err(|e| format!("configure cache: {e}"))?;
        let _ = fs::set_permissions(&db_path, fs::Permissions::from_mode(0o600));

        let mut cache = Self {
            conn,
            dir: dir.to_path_buf(),
            api_url: normalized_url,
            wiped: false,
            last_touch_ms: 0,
        };
        cache.init_schema().map_err(|e| format!("cache schema: {e}"))?;
        Ok(cache)
    }

    fn next_touch_ms(&mut self) -> i64 {
        self.last_touch_ms = now_ms().max(self.last_touch_ms + 1);
        self.last_touch_ms
    }

    pub fn is_wiped(&self) -> bool {
        self.wiped
    }

    fn init_schema(&mut self) -> rusqlite::Result<()> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );",
        )?;
        let stored_ver: Option<String> = self
            .conn
            .query_row("SELECT value FROM meta WHERE key = 'schema_version'", [], |r| r.get(0))
            .optional()?;
        let stored_url: Option<String> = self
            .conn
            .query_row("SELECT value FROM meta WHERE key = 'api_url'", [], |r| r.get(0))
            .optional()?;

        if stored_ver.as_deref() != Some(SCHEMA_VERSION) || stored_url.as_deref() != Some(self.api_url.as_str()) {
            self.conn.execute_batch(
                "DROP TABLE IF EXISTS thread_details;
                 DROP TABLE IF EXISTS view_threads;
                 DROP TABLE IF EXISTS view_synced;
                 DROP TABLE IF EXISTS threads;
                 DROP TABLE IF EXISTS labels;
                 DROP TABLE IF EXISTS senders;
                 DROP TABLE IF EXISTS counts;
                 DELETE FROM meta;",
            )?;
        }

        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS threads (
                id TEXT PRIMARY KEY,
                subject TEXT NOT NULL,
                folder TEXT NOT NULL,
                snippet TEXT NOT NULL,
                from_name TEXT,
                from_email TEXT,
                to_address TEXT,
                message_count INTEGER NOT NULL,
                unread INTEGER NOT NULL,
                has_attachments INTEGER NOT NULL,
                last_at INTEGER NOT NULL,
                starred INTEGER NOT NULL,
                has_draft INTEGER NOT NULL,
                labels_json TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS threads_last_at ON threads (last_at DESC);
            CREATE TABLE IF NOT EXISTS thread_details (
                thread_id TEXT PRIMARY KEY,
                last_at INTEGER NOT NULL,
                message_count INTEGER NOT NULL,
                detail_json TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                accessed_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS thread_details_lru ON thread_details (accessed_at ASC);
            CREATE TABLE IF NOT EXISTS view_threads (
                view TEXT NOT NULL,
                thread_id TEXT NOT NULL,
                pos INTEGER NOT NULL,
                last_at INTEGER NOT NULL,
                PRIMARY KEY (view, thread_id)
            );
            CREATE INDEX IF NOT EXISTS view_threads_order ON view_threads (view, pos);
            CREATE TABLE IF NOT EXISTS view_synced (
                view TEXT PRIMARY KEY,
                synced_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS labels (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                color TEXT NOT NULL,
                threads INTEGER,
                unread INTEGER,
                pos INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS senders (
                email TEXT PRIMARY KEY,
                name TEXT,
                thread_count INTEGER NOT NULL,
                last_at INTEGER NOT NULL,
                last_subject TEXT,
                last_thread_id TEXT,
                pos INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS counts (
                key TEXT PRIMARY KEY,
                value INTEGER NOT NULL
            );",
        )?;

        self.conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('schema_version', ?1)",
            params![SCHEMA_VERSION],
        )?;
        self.conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('api_url', ?1)",
            params![self.api_url],
        )?;
        Ok(())
    }

    pub fn has_view(&self, view: &str) -> bool {
        self.conn
            .query_row("SELECT 1 FROM view_synced WHERE view = ?1", params![view], |r| {
                r.get::<_, i64>(0)
            })
            .optional()
            .ok()
            .flatten()
            .is_some()
    }

    pub fn load_counts(&self) -> Option<Counts> {
        let mut stmt = self.conn.prepare("SELECT key, value FROM counts").ok()?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .ok()?;
        let mut counts = Counts::default();
        let mut found = false;
        for row in rows.flatten() {
            found = true;
            match row.0.as_str() {
                "screener" => counts.screener = row.1,
                "inbox" => counts.inbox = row.1,
                "inbox_unread" => counts.inbox_unread = row.1,
                _ => {}
            }
        }
        found.then_some(counts)
    }

    pub fn save_counts(&mut self, counts: &Counts) {
        if self.wiped {
            return;
        }
        let Ok(tx) = self.conn.transaction() else { return };
        for (k, v) in [
            ("screener", counts.screener),
            ("inbox", counts.inbox),
            ("inbox_unread", counts.inbox_unread),
        ] {
            let _ = tx.execute(
                "INSERT OR REPLACE INTO counts (key, value) VALUES (?1, ?2)",
                params![k, v],
            );
        }
        let _ = tx.commit();
    }

    pub fn load_labels(&self) -> Option<Vec<Label>> {
        if !self.has_view("labels") {
            return None;
        }
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, color, threads, unread FROM labels ORDER BY pos")
            .ok()?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Label {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    color: r.get(2)?,
                    threads: r.get(3)?,
                    unread: r.get(4)?,
                })
            })
            .ok()?;
        Some(rows.flatten().collect())
    }

    pub fn save_labels(&mut self, labels: &[Label]) {
        if self.wiped {
            return;
        }
        let Ok(tx) = self.conn.transaction() else { return };
        let _ = tx.execute("DELETE FROM labels", []);
        for (pos, l) in labels.iter().enumerate() {
            let _ = tx.execute(
                "INSERT INTO labels (id, name, color, threads, unread, pos) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![l.id, l.name, l.color, l.threads, l.unread, pos as i64],
            );
        }
        let _ = tx.execute(
            "INSERT OR REPLACE INTO view_synced (view, synced_at) VALUES ('labels', ?1)",
            params![now_ms()],
        );
        let _ = tx.commit();
    }

    pub fn load_screener(&self) -> Option<Vec<PendingSender>> {
        if !self.has_view("screener") {
            return None;
        }
        let mut stmt = self
            .conn
            .prepare(
                "SELECT email, name, thread_count, last_at, last_subject, last_thread_id FROM senders ORDER BY pos",
            )
            .ok()?;
        let rows = stmt
            .query_map([], |r| {
                Ok(PendingSender {
                    email: r.get(0)?,
                    name: r.get(1)?,
                    thread_count: r.get(2)?,
                    last_at: r.get(3)?,
                    last_subject: r.get(4)?,
                    last_thread_id: r.get(5)?,
                })
            })
            .ok()?;
        Some(rows.flatten().collect())
    }

    pub fn save_screener(&mut self, senders: &[PendingSender]) {
        if self.wiped {
            return;
        }
        let Ok(tx) = self.conn.transaction() else { return };
        let _ = tx.execute("DELETE FROM senders", []);
        for (pos, s) in senders.iter().enumerate() {
            let _ = tx.execute(
                "INSERT INTO senders (email, name, thread_count, last_at, last_subject, last_thread_id, pos)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    s.email,
                    s.name,
                    s.thread_count,
                    s.last_at,
                    s.last_subject,
                    s.last_thread_id,
                    pos as i64,
                ],
            );
        }
        let _ = tx.execute(
            "INSERT OR REPLACE INTO view_synced (view, synced_at) VALUES ('screener', ?1)",
            params![now_ms()],
        );
        let _ = tx.commit();
    }

    pub fn remove_sender(&mut self, email: &str) {
        if self.wiped {
            return;
        }
        let _ = self
            .conn
            .execute("DELETE FROM senders WHERE lower(email) = lower(?1)", params![email]);
    }

    /// Loads the cached thread summaries for `view` (`inbox`, `archive`, `sent`, `starred`, `label:<id>`),
    /// returning `None` if `view` has never been cached yet.
    pub fn load_view(&self, view: &str) -> Option<Vec<ThreadSummary>> {
        if !self.has_view(view) {
            return None;
        }
        let mut stmt = self
            .conn
            .prepare(
                "SELECT t.id, t.subject, t.folder, t.snippet, t.from_name, t.from_email, t.to_address,
                        t.message_count, t.unread, t.has_attachments, vt.last_at, t.starred, t.has_draft, t.labels_json
                 FROM view_threads vt
                 JOIN threads t ON t.id = vt.thread_id
                 WHERE vt.view = ?1
                 ORDER BY vt.pos",
            )
            .ok()?;
        let rows = stmt.query_map(params![view], row_to_thread).ok()?;
        Some(rows.flatten().collect())
    }

    /// Saves a view's threads. When `replace` is true (page 1 refresh), replaces the view's ordered list;
    /// when `replace` is false (`load_more` / pagination), appends new entries after the existing ones.
    pub fn save_view(&mut self, view: &str, threads: &[ThreadSummary], replace: bool) {
        if self.wiped {
            return;
        }
        let Ok(tx) = self.conn.transaction() else { return };
        let start_pos: i64 = if replace {
            let _ = tx.execute("DELETE FROM view_threads WHERE view = ?1", params![view]);
            0
        } else {
            tx.query_row(
                "SELECT COALESCE(MAX(pos) + 1, 0) FROM view_threads WHERE view = ?1",
                params![view],
                |r| r.get(0),
            )
            .unwrap_or(0)
        };

        for (i, t) in threads.iter().enumerate() {
            let _ = upsert_thread(&tx, t);
            let _ = tx.execute(
                "INSERT INTO view_threads (view, thread_id, pos, last_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(view, thread_id) DO UPDATE SET last_at = excluded.last_at",
                params![view, t.id, start_pos + i as i64, t.last_at],
            );
        }
        let _ = tx.execute(
            "INSERT OR REPLACE INTO view_synced (view, synced_at) VALUES (?1, ?2)",
            params![view, now_ms()],
        );
        let _ = tx.commit();
    }

    /// Loads a cached full conversation (`ThreadDetail`), bumping its LRU timestamp.
    /// Returns `(detail, fresh)` where `fresh` is true iff `expected` matches `(last_at, message_count)`.
    pub fn load_thread_detail(&mut self, id: &str, expected: Option<(i64, i64)>) -> Option<(ThreadDetail, bool)> {
        if self.wiped {
            return None;
        }
        let (last_at, message_count, json): (i64, i64, String) = self
            .conn
            .query_row(
                "SELECT last_at, message_count, detail_json FROM thread_details WHERE thread_id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .ok()??;
        let detail: ThreadDetail = serde_json::from_str(&json).ok()?;
        let touch = self.next_touch_ms();
        let _ = self.conn.execute(
            "UPDATE thread_details SET accessed_at = ?1 WHERE thread_id = ?2",
            params![touch, id],
        );
        let fresh = expected.is_some_and(|(exp_last, exp_count)| last_at == exp_last && message_count == exp_count);
        Some((detail, fresh))
    }

    /// Saves a full conversation (`ThreadDetail`) into the bounded LRU body cache (200 threads / 50 MiB).
    pub fn save_thread_detail(&mut self, detail: &ThreadDetail) {
        self.save_thread_detail_with_limits(detail, MAX_DETAIL_THREADS, MAX_DETAIL_BYTES);
    }

    fn save_thread_detail_with_limits(&mut self, detail: &ThreadDetail, max_threads: usize, max_bytes: i64) {
        if self.wiped {
            return;
        }
        let Ok(json) = serde_json::to_string(detail) else {
            return;
        };
        let size_bytes = json.len() as i64;
        if size_bytes > MAX_SINGLE_DETAIL_BYTES || size_bytes > max_bytes {
            return;
        }
        let touch = self.next_touch_ms();
        let Ok(tx) = self.conn.transaction() else { return };
        let _ = upsert_thread(&tx, &detail.thread);
        let _ = tx.execute(
            "INSERT INTO thread_details (thread_id, last_at, message_count, detail_json, size_bytes, accessed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(thread_id) DO UPDATE SET
                last_at = excluded.last_at,
                message_count = excluded.message_count,
                detail_json = excluded.detail_json,
                size_bytes = excluded.size_bytes,
                accessed_at = excluded.accessed_at",
            params![
                detail.thread.id,
                detail.thread.last_at,
                detail.thread.message_count,
                json,
                size_bytes,
                touch,
            ],
        );
        // Evict least-recently-accessed threads past either the count or byte cap.
        let mut rows: Vec<(String, i64)> = tx
            .prepare("SELECT thread_id, size_bytes FROM thread_details ORDER BY accessed_at ASC")
            .ok()
            .and_then(|mut s| {
                s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                    .ok()
                    .map(|iter| iter.flatten().collect())
            })
            .unwrap_or_default();
        let mut total_bytes: i64 = rows.iter().map(|(_, sz)| *sz).sum();
        let mut count = rows.len();
        for (old_id, sz) in rows.drain(..) {
            if count <= max_threads && total_bytes <= max_bytes {
                break;
            }
            if old_id == detail.thread.id {
                continue;
            }
            let _ = tx.execute("DELETE FROM thread_details WHERE thread_id = ?1", params![old_id]);
            count -= 1;
            total_bytes -= sz;
        }
        let _ = tx.commit();
    }

    pub fn delete_thread_detail(&mut self, thread_id: &str) {
        if self.wiped {
            return;
        }
        let _ = self
            .conn
            .execute("DELETE FROM thread_details WHERE thread_id = ?1", params![thread_id]);
    }

    /// Updates one thread's metadata in place across the cache (e.g. after marking read, starring, moving, or relabelling).
    pub fn update_thread(&mut self, thread: &ThreadSummary) {
        if self.wiped {
            return;
        }
        let Ok(tx) = self.conn.transaction() else { return };
        let _ = upsert_thread(&tx, thread);
        if thread.folder != "inbox" {
            let _ = tx.execute(
                "DELETE FROM view_threads WHERE view = 'inbox' AND thread_id = ?1",
                params![thread.id],
            );
        }
        if thread.folder != "archive" {
            let _ = tx.execute(
                "DELETE FROM view_threads WHERE view = 'archive' AND thread_id = ?1",
                params![thread.id],
            );
        }
        if !thread.starred {
            let _ = tx.execute(
                "DELETE FROM view_threads WHERE view = 'starred' AND thread_id = ?1",
                params![thread.id],
            );
        }
        let _ = tx.commit();
    }

    /// Deletes a thread completely from the cache (metadata + cached body).
    pub fn delete_thread(&mut self, thread_id: &str) {
        if self.wiped {
            return;
        }
        let Ok(tx) = self.conn.transaction() else { return };
        let _ = tx.execute("DELETE FROM thread_details WHERE thread_id = ?1", params![thread_id]);
        let _ = tx.execute("DELETE FROM view_threads WHERE thread_id = ?1", params![thread_id]);
        let _ = tx.execute("DELETE FROM threads WHERE id = ?1", params![thread_id]);
        let _ = tx.commit();
    }

    /// Returns up to `limit` distinct cached non-blocked threads across every cached box (newest first)
    /// for full-mailbox local Recall `~` semantic search.
    pub fn all_threads(&self, limit: usize) -> Vec<ThreadSummary> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT id, subject, folder, snippet, from_name, from_email, to_address,
                    message_count, unread, has_attachments, last_at, starred, has_draft, labels_json
             FROM threads
             WHERE folder != 'blocked'
             ORDER BY last_at DESC
             LIMIT ?1",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![limit as i64], row_to_thread) else {
            return Vec::new();
        };
        rows.flatten().collect()
    }

    /// Merges currently visible `loaded` threads over all cached threads (deduped by ID, loaded rows take precedence).
    pub fn recall_candidates(&self, loaded: &[ThreadSummary], limit: usize) -> Vec<ThreadSummary> {
        let mut seen = HashSet::with_capacity(loaded.len());
        let mut out = Vec::with_capacity(limit.min(loaded.len() + 64));
        for t in loaded {
            if seen.insert(t.id.clone()) {
                out.push(t.clone());
            }
        }
        for t in self.all_threads(limit) {
            if out.len() >= limit {
                break;
            }
            if seen.insert(t.id.clone()) {
                out.push(t);
            }
        }
        out
    }

    /// Marks the cache wiped so in-flight background writes become no-ops and deletes `cache.db` (+ sidecars).
    pub fn mark_wiped(&mut self) {
        self.wiped = true;
        let _ = config::wipe_local_cache_in(&self.dir);
    }

    /// Closes the SQLite connection and deletes `cache.db` (+ any sidecars) from disk.
    pub fn wipe(mut self) {
        self.wiped = true;
        let dir = self.dir;
        drop(self.conn);
        let _ = config::wipe_local_cache_in(&dir);
    }
}

fn upsert_thread(tx: &rusqlite::Transaction<'_>, t: &ThreadSummary) -> rusqlite::Result<()> {
    let labels_json = serde_json::to_string(&t.labels).unwrap_or_else(|_| "[]".into());
    let from_name = t.from.as_ref().and_then(|a| a.name.as_deref());
    let from_email = t.from.as_ref().map(|a| a.email.as_str());
    tx.execute(
        "INSERT INTO threads (
            id, subject, folder, snippet, from_name, from_email, to_address,
            message_count, unread, has_attachments, last_at, starred, has_draft, labels_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
         ON CONFLICT(id) DO UPDATE SET
            subject = excluded.subject,
            folder = excluded.folder,
            snippet = excluded.snippet,
            from_name = excluded.from_name,
            from_email = excluded.from_email,
            to_address = excluded.to_address,
            message_count = excluded.message_count,
            unread = excluded.unread,
            has_attachments = excluded.has_attachments,
            last_at = MAX(threads.last_at, excluded.last_at),
            starred = excluded.starred,
            has_draft = excluded.has_draft,
            labels_json = excluded.labels_json",
        params![
            t.id,
            t.subject,
            t.folder,
            t.snippet,
            from_name,
            from_email,
            t.to_address,
            t.message_count,
            i64::from(t.unread),
            i64::from(t.has_attachments),
            t.last_at,
            i64::from(t.starred),
            i64::from(t.has_draft),
            labels_json,
        ],
    )?;
    Ok(())
}

fn row_to_thread(r: &rusqlite::Row<'_>) -> rusqlite::Result<ThreadSummary> {
    let from_name: Option<String> = r.get(4)?;
    let from_email: Option<String> = r.get(5)?;
    let from = from_email.map(|email| Address { name: from_name, email });
    let labels_json: String = r.get(13)?;
    let labels: Vec<Label> = serde_json::from_str(&labels_json).unwrap_or_default();
    Ok(ThreadSummary {
        id: r.get(0)?,
        subject: r.get(1)?,
        folder: r.get(2)?,
        snippet: r.get(3)?,
        from,
        to_address: r.get(6)?,
        message_count: r.get(7)?,
        unread: r.get::<_, i64>(8)? != 0,
        has_attachments: r.get::<_, i64>(9)? != 0,
        last_at: r.get(10)?,
        starred: r.get::<_, i64>(11)? != 0,
        has_draft: r.get::<_, i64>(12)? != 0,
        labels,
    })
}

fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

fn ensure_private_file(path: &Path) -> io::Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            fs::remove_file(path)?;
        } else {
            return fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
    }
    let _ = OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::TestDir;
    use cloudmail_api::Message;

    fn thread(id: &str, folder: &str, subject: &str, last_at: i64, unread: bool) -> ThreadSummary {
        ThreadSummary {
            id: id.into(),
            subject: subject.into(),
            folder: folder.into(),
            snippet: format!("Snippet for {subject}"),
            from: Some(Address {
                name: Some("Ann".into()),
                email: "ann@example.com".into(),
            }),
            to_address: Some("me@example.org".into()),
            message_count: 1,
            unread,
            has_attachments: false,
            last_at,
            starred: false,
            has_draft: false,
            labels: vec![Label {
                id: "l1".into(),
                name: "Work".into(),
                color: "#1d76db".into(),
                threads: None,
                unread: None,
            }],
        }
    }

    fn detail(id: &str, body: &str, last_at: i64, message_count: i64) -> ThreadDetail {
        let mut t = thread(id, "inbox", &format!("Subj {id}"), last_at, false);
        t.message_count = message_count;
        ThreadDetail {
            thread: t,
            messages: vec![Message {
                id: format!("m_{id}"),
                thread_id: id.into(),
                subject: format!("Subj {id}"),
                text: Some(body.into()),
                html: Some(format!("<p>{body}</p>")),
                date: last_at,
                ..Default::default()
            }],
            reply_notes: String::new(),
        }
    }

    #[test]
    fn enforces_0700_dir_and_0600_db_and_wipes_cleanly() {
        let tmp = TestDir::new("local-cache-perms");
        let cache_dir = tmp.0.join("cloudmail");
        let mut cache = LocalCache::open_at(&cache_dir, "https://mail.example.workers.dev").unwrap();
        let t = thread("t1", "inbox", "Hello", 1000, true);
        cache.save_view("inbox", &[t], true);

        let db_path = cache_dir.join("cache.db");
        assert_eq!(fs::metadata(&cache_dir).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&db_path).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(!cache_dir.join("cache.db-wal").exists());
        assert!(!cache_dir.join("cache.db-shm").exists());

        cache.wipe();
        assert!(!db_path.exists());
    }

    #[test]
    fn persists_views_bodies_lru_eviction_recall_and_resets_on_worker_switch() {
        let tmp = TestDir::new("local-cache-data");
        let cache_dir = tmp.0.join("cloudmail");
        {
            let mut cache = LocalCache::open_at(&cache_dir, "https://one.workers.dev/").unwrap();
            assert!(cache.load_view("inbox").is_none());
            assert!(cache.load_counts().is_none());
            assert!(cache.load_labels().is_none());

            cache.save_counts(&Counts {
                screener: 2,
                inbox: 5,
                inbox_unread: 1,
            });
            cache.save_labels(&[Label {
                id: "l1".into(),
                name: "Work".into(),
                color: "#1d76db".into(),
                threads: Some(3),
                unread: Some(1),
            }]);
            cache.save_view("inbox", &[thread("t1", "inbox", "Inbox note", 3000, true)], true);
            cache.save_view(
                "archive",
                &[thread("t2", "archive", "Archived receipt", 2000, false)],
                true,
            );
            cache.save_view(
                "archive",
                &[thread("t3", "archive", "Older archive", 1000, false)],
                false,
            );
            cache.save_view("sent", &[thread("t4", "archive", "Sent update", 4000, false)], true);
            cache.save_screener(&[PendingSender {
                email: "new@example.com".into(),
                name: Some("New".into()),
                thread_count: 1,
                last_at: 5000,
                last_subject: Some("Hi".into()),
                last_thread_id: Some("t5".into()),
            }]);
            cache.save_thread_detail(&detail("t1", "Full body of t1", 3000, 1));
        }

        // Reopen on next app launch: instant metadata AND full thread bodies available without network.
        let mut reopened = LocalCache::open_at(&cache_dir, "https://one.workers.dev").unwrap();
        assert_eq!(reopened.load_counts().unwrap().inbox_unread, 1);
        assert_eq!(reopened.load_labels().unwrap()[0].name, "Work");
        assert_eq!(reopened.load_view("inbox").unwrap().len(), 1);
        assert_eq!(reopened.load_view("archive").unwrap().len(), 2);
        assert_eq!(reopened.load_screener().unwrap()[0].email, "new@example.com");

        let (hit, fresh) = reopened.load_thread_detail("t1", Some((3000, 1))).unwrap();
        assert!(fresh);
        assert_eq!(hit.messages[0].text.as_deref(), Some("Full body of t1"));
        // Stale when a newer message arrived (still returned for 0ms stale-while-revalidate).
        let (_, stale_fresh) = reopened.load_thread_detail("t1", Some((4000, 2))).unwrap();
        assert!(!stale_fresh);

        // LRU eviction enforces both thread-count cap and byte cap.
        reopened.save_thread_detail_with_limits(&detail("tA", "aaa", 100, 1), 2, 100_000);
        reopened.save_thread_detail_with_limits(&detail("tB", "bbb", 200, 1), 2, 100_000);
        reopened.save_thread_detail_with_limits(&detail("tC", "ccc", 300, 1), 2, 100_000);
        assert!(reopened.load_thread_detail("tA", None).is_none());
        assert!(reopened.load_thread_detail("tB", Some((200, 1))).is_some());
        assert!(reopened.load_thread_detail("tC", Some((300, 1))).is_some());
        let kept_count: i64 = reopened
            .conn
            .query_row("SELECT COUNT(*) FROM thread_details", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept_count, 2);
        let big = detail("tBig", &"x".repeat(2000), 400, 1);
        let big_bytes = serde_json::to_string(&big).unwrap().len() as i64;
        reopened.save_thread_detail_with_limits(&big, 10, big_bytes + 10);
        let kept_after_bytes: i64 = reopened
            .conn
            .query_row("SELECT COUNT(*) FROM thread_details", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept_after_bytes, 1);
        assert!(reopened.load_thread_detail("tBig", Some((400, 1))).is_some());

        // Recall candidates span every cached folder (Inbox + Archive + Sent), not just the 1 loaded row.
        let loaded = reopened.load_view("inbox").unwrap();
        let candidates = reopened.recall_candidates(&loaded, 100);
        let ids: Vec<&str> = candidates.iter().map(|t| t.id.as_str()).collect();
        assert!(ids.contains(&"t1") && ids.contains(&"t2") && ids.contains(&"t3") && ids.contains(&"t4"));

        // Mutations update and delete cleanly (including thread_details).
        let mut moved = loaded[0].clone();
        moved.folder = "archive".into();
        moved.unread = false;
        reopened.update_thread(&moved);
        assert!(reopened.load_view("inbox").unwrap().is_empty());
        reopened.delete_thread("tBig");
        assert!(reopened.load_thread_detail("tBig", None).is_none());
        drop(reopened);

        // Switching to a different Worker URL resets the cache so no cross-account data leaks.
        let mut switched = LocalCache::open_at(&cache_dir, "https://two.workers.dev").unwrap();
        assert!(switched.load_view("inbox").is_none());
        assert!(switched.load_thread_detail("t1", None).is_none());
        assert!(switched.all_threads(100).is_empty());
    }
}
