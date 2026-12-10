//! Local SQLite storage: translation cache, durable usage queue, event logs.

use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use chrono_tz::Tz;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;

pub const EVENT_LOG_RETENTION: i64 = 1000;
pub const SCHEMA_VERSION: i64 = 2;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS translation_cache (
    cache_key TEXT PRIMARY KEY,
    translated_text TEXT NOT NULL,
    char_count INTEGER NOT NULL,
    hit_count INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    last_hit_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_translation_cache_created_at
    ON translation_cache(created_at);

CREATE TABLE IF NOT EXISTS pending_usage (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    batch_id TEXT,
    provider_id TEXT NOT NULL,
    month_key TEXT NOT NULL,
    chars INTEGER NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_pending_usage_batch
    ON pending_usage(batch_id, id);
CREATE INDEX IF NOT EXISTS idx_pending_usage_provider_month
    ON pending_usage(provider_id, month_key);

CREATE TABLE IF NOT EXISTS event_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    level TEXT NOT NULL,
    provider_id TEXT,
    message TEXT NOT NULL,
    details_json TEXT,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_event_logs_created_at
    ON event_logs(created_at DESC);
CREATE INDEX IF NOT EXISTS idx_event_logs_level
    ON event_logs(level, created_at DESC);

CREATE TABLE IF NOT EXISTS deeplx_state (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    config_json TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 0
);
"#;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("database lock poisoned")]
    Poisoned,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Invalid(String),
}

#[derive(Debug, Clone, Serialize)]
pub struct EventLog {
    pub id: i64,
    pub level: String,
    pub provider_id: Option<String>,
    pub message: String,
    pub details_json: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CacheStats {
    pub entries: i64,
    pub total_hits: i64,
    pub saved_chars: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PendingUsageItem {
    pub id: i64,
    pub provider_id: String,
    pub month_key: String,
    pub chars: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PendingBatch {
    pub batch_id: String,
    pub items: Vec<PendingUsageItem>,
}

impl PendingBatch {
    pub fn total_chars(&self) -> i64 {
        self.items.iter().map(|item| item.chars).sum()
    }
}

#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
}

impl std::fmt::Debug for Db {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Db").finish_non_exhaustive()
    }
}

impl Db {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, DbError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            crate::config::create_private_dir(parent)?;
        }
        let conn = Connection::open(path)?;
        let db = Self::from_connection(conn)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(metadata) = std::fs::metadata(path) {
                let mut permissions = metadata.permissions();
                permissions.set_mode(0o600);
                let _ = std::fs::set_permissions(path, permissions);
            }
        }
        Ok(db)
    }

    pub fn open_in_memory() -> Result<Self, DbError> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(conn: Connection) -> Result<Self, DbError> {
        conn.busy_timeout(Duration::from_millis(5000))?;
        // `journal_mode` returns a row, so use query_row rather than
        // pragma_update. In-memory databases legitimately report "memory".
        let _mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(SCHEMA)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>, DbError> {
        self.conn.lock().map_err(|_| DbError::Poisoned)
    }

    /// Test/maintenance escape hatch. Callers must not interpolate user input.
    pub fn execute_batch(&self, sql: &str) -> Result<(), DbError> {
        self.lock()?.execute_batch(sql)?;
        Ok(())
    }


    /// Read the last cloud-synchronized DeepLX pool configuration.
    pub fn deeplx_state_get(&self) -> Result<Option<(String, i64)>, DbError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT config_json, revision FROM deeplx_state WHERE singleton = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(DbError::from)
    }

    /// Persist a validated DeepLX pool snapshot and its cloud revision.
    pub fn deeplx_state_set(&self, config_json: &str, revision: i64) -> Result<(), DbError> {
        if revision < 0 {
            return Err(DbError::Invalid("DeepLX revision must be non-negative".to_string()));
        }
        self.lock()?.execute(
            "INSERT INTO deeplx_state (singleton, config_json, revision) VALUES (1, ?1, ?2)
             ON CONFLICT(singleton) DO UPDATE SET
                 config_json = excluded.config_json,
                 revision = excluded.revision",
            params![config_json, revision],
        )?;
        Ok(())
    }

    // ---------------------------------------------------------------------
    // Cache
    // ---------------------------------------------------------------------

    pub fn cache_key(target_lang: &str, origin_text: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(target_lang.as_bytes());
        hasher.update(b":");
        hasher.update(origin_text.as_bytes());
        hex::encode(hasher.finalize())
    }

    pub fn cache_get(
        &self,
        target_lang: &str,
        origin_text: &str,
        ttl_days: u32,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, DbError> {
        if ttl_days == 0 {
            return Ok(None);
        }
        let key = Self::cache_key(target_lang, origin_text);
        let cutoff = iso(now - chrono::Duration::days(i64::from(ttl_days)));
        let conn = self.lock()?;
        let translated: Option<String> = conn
            .query_row(
                "SELECT translated_text FROM translation_cache \
                 WHERE cache_key = ?1 AND created_at >= ?2",
                params![key, cutoff],
                |row| row.get(0),
            )
            .optional()?;
        if translated.is_some() {
            conn.execute(
                "UPDATE translation_cache \
                 SET hit_count = hit_count + 1, last_hit_at = ?1 \
                 WHERE cache_key = ?2",
                params![iso(now), key],
            )?;
        }
        Ok(translated)
    }

    pub fn cache_put(
        &self,
        target_lang: &str,
        origin_text: &str,
        translated_text: &str,
        now: DateTime<Utc>,
    ) -> Result<String, DbError> {
        let key = Self::cache_key(target_lang, origin_text);
        let char_count = origin_text.chars().count() as i64;
        self.lock()?.execute(
            "INSERT INTO translation_cache \
                 (cache_key, translated_text, char_count, hit_count, created_at, last_hit_at) \
             VALUES (?1, ?2, ?3, 0, ?4, ?4) \
             ON CONFLICT(cache_key) DO UPDATE SET \
                 translated_text = excluded.translated_text, \
                 char_count = excluded.char_count, \
                 created_at = excluded.created_at",
            params![key, translated_text, char_count, iso(now)],
        )?;
        Ok(key)
    }

    pub fn cache_stats(&self) -> Result<CacheStats, DbError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(hit_count), 0), \
                    COALESCE(SUM(hit_count * char_count), 0) \
             FROM translation_cache",
            [],
            |row| {
                Ok(CacheStats {
                    entries: row.get(0)?,
                    total_hits: row.get(1)?,
                    saved_chars: row.get(2)?,
                })
            },
        )
        .map_err(DbError::from)
    }

    pub fn cache_clear(&self) -> Result<usize, DbError> {
        let changed = self.lock()?.execute("DELETE FROM translation_cache", [])?;
        Ok(changed)
    }

    pub fn cache_purge_expired(&self, ttl_days: u32, now: DateTime<Utc>) -> Result<usize, DbError> {
        if ttl_days == 0 {
            return self.cache_clear();
        }
        let cutoff = iso(now - chrono::Duration::days(i64::from(ttl_days)));
        let changed = self.lock()?.execute(
            "DELETE FROM translation_cache WHERE created_at < ?1",
            params![cutoff],
        )?;
        Ok(changed)
    }

    // ---------------------------------------------------------------------
    // Durable pending usage queue
    // ---------------------------------------------------------------------

    pub fn pending_usage_insert(
        &self,
        provider_id: &str,
        month_key: &str,
        chars: i64,
        now: DateTime<Utc>,
    ) -> Result<i64, DbError> {
        if chars < 0 {
            return Err(DbError::Invalid("chars must be non-negative".to_string()));
        }
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO pending_usage \
                 (batch_id, provider_id, month_key, chars, created_at) \
             VALUES (NULL, ?1, ?2, ?3, ?4)",
            params![provider_id, month_key, chars, iso(now)],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn pending_usage_unflushed_chars(
        &self,
        provider_id: &str,
        month_key: &str,
    ) -> Result<i64, DbError> {
        self.lock()?
            .query_row(
                "SELECT COALESCE(SUM(chars), 0) FROM pending_usage \
                 WHERE provider_id = ?1 AND month_key = ?2",
                params![provider_id, month_key],
                |row| row.get(0),
            )
            .map_err(DbError::from)
    }

    /// Select (or create) a stable batch of at most `limit` rows. A batch id is
    /// assigned before the network call so any retry is idempotent.
    pub fn pending_usage_take_batch(&self, limit: usize) -> Result<Option<PendingBatch>, DbError> {
        if limit == 0 {
            return Ok(None);
        }
        let conn = self.lock()?;
        let existing: Option<String> = conn
            .query_row(
                "SELECT batch_id FROM pending_usage \
                 WHERE batch_id IS NOT NULL ORDER BY id LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let batch_id = match existing {
            Some(batch_id) => batch_id,
            None => {
                let mut stmt = conn.prepare(
                    "SELECT id FROM pending_usage \
                     WHERE batch_id IS NULL ORDER BY id LIMIT ?1",
                )?;
                let ids = stmt
                    .query_map(params![limit as i64], |row| row.get::<_, i64>(0))?
                    .collect::<Result<Vec<_>, _>>()?;
                if ids.is_empty() {
                    return Ok(None);
                }
                let batch_id = Uuid::new_v4().to_string();
                for id in ids {
                    conn.execute(
                        "UPDATE pending_usage SET batch_id = ?1 WHERE id = ?2 AND batch_id IS NULL",
                        params![batch_id, id],
                    )?;
                }
                batch_id
            }
        };

        let mut stmt = conn.prepare(
            "SELECT id, provider_id, month_key, chars FROM pending_usage \
             WHERE batch_id = ?1 ORDER BY id LIMIT ?2",
        )?;
        let items = stmt
            .query_map(params![batch_id, limit as i64], |row| {
                Ok(PendingUsageItem {
                    id: row.get(0)?,
                    provider_id: row.get(1)?,
                    month_key: row.get(2)?,
                    chars: row.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        if items.is_empty() {
            return Ok(None);
        }
        Ok(Some(PendingBatch { batch_id, items }))
    }

    pub fn pending_usage_delete_batch(&self, batch_id: &str) -> Result<usize, DbError> {
        let changed = self.lock()?.execute(
            "DELETE FROM pending_usage WHERE batch_id = ?1",
            params![batch_id],
        )?;
        Ok(changed)
    }

    pub fn pending_usage_totals(&self) -> Result<(i64, i64), DbError> {
        self.lock()?
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(chars), 0) FROM pending_usage",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(DbError::from)
    }

    // ---------------------------------------------------------------------
    // Event logs (bounded)
    // ---------------------------------------------------------------------

    pub fn log_event(
        &self,
        level: &str,
        provider_id: Option<&str>,
        message: &str,
        details: Option<&serde_json::Value>,
        now: DateTime<Utc>,
    ) -> Result<(), DbError> {
        let level = level.trim().to_ascii_uppercase();
        let level = if level.is_empty() {
            "INFO".to_string()
        } else {
            level
        };
        let message = sanitize_log_text(message, 240);
        let details_json = details
            .map(|value| value.to_string())
            .map(|value| truncate_text(&value, 8192));
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO event_logs \
                 (level, provider_id, message, details_json, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![level, provider_id, message, details_json, iso(now)],
        )?;
        conn.execute(
            "DELETE FROM event_logs WHERE id NOT IN \
                 (SELECT id FROM event_logs ORDER BY id DESC LIMIT ?1)",
            params![EVENT_LOG_RETENTION],
        )?;
        Ok(())
    }

    /// Logging must never break a translation or sync path.
    pub fn log_event_safe(
        &self,
        level: &str,
        provider_id: Option<&str>,
        message: &str,
        details: Option<&serde_json::Value>,
        now: DateTime<Utc>,
    ) {
        if let Err(error) = self.log_event(level, provider_id, message, details, now) {
            tracing::warn!(error = %error, "failed to write local event log");
        }
    }

    pub fn recent_logs(&self, limit: usize) -> Result<Vec<EventLog>, DbError> {
        let limit = limit.clamp(1, EVENT_LOG_RETENTION as usize);
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, level, provider_id, message, details_json, created_at \
             FROM event_logs ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![limit as i64], |row| {
                Ok(EventLog {
                    id: row.get(0)?,
                    level: row.get(1)?,
                    provider_id: row.get(2)?,
                    message: row.get(3)?,
                    details_json: row.get(4)?,
                    created_at: row.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn event_log_count(&self) -> Result<i64, DbError> {
        self.lock()?
            .query_row("SELECT COUNT(*) FROM event_logs", [], |row| row.get(0))
            .map_err(DbError::from)
    }
}

pub fn iso(now: DateTime<Utc>) -> String {
    now.to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn sanitize_log_text(value: &str, max_length: usize) -> String {
    let mut text: String = value
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > max_length {
        let truncated: String = text.chars().take(max_length).collect();
        format!("{truncated}...")
    } else {
        text
    }
}

fn truncate_text(value: &str, max_length: usize) -> String {
    if value.chars().count() > max_length {
        let truncated: String = value.chars().take(max_length).collect();
        format!("{truncated}... [truncated]")
    } else {
        value.to_string()
    }
}

/// Month key in a provider's configured reset timezone. Invalid zones fall
/// back to UTC, matching the reference behavior.
pub fn month_key(timezone: &str, now: DateTime<Utc>) -> String {
    let zone = Tz::from_str(timezone).unwrap_or(chrono_tz::UTC);
    now.with_timezone(&zone).format("%Y-%m").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn fixed_now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 9, 12, 0, 0).unwrap()
    }

    #[test]
    fn cache_roundtrip_ttl_and_stats() {
        let db = Db::open_in_memory().unwrap();
        let now = fixed_now();
        db.cache_put("zh-Hans", "hello", "你好", now).unwrap();
        assert_eq!(
            db.cache_get("zh-Hans", "hello", 14, now)
                .unwrap()
                .as_deref(),
            Some("你好")
        );
        assert_eq!(
            db.cache_get("zh-Hans", "hello", 14, now)
                .unwrap()
                .as_deref(),
            Some("你好")
        );
        let stats = db.cache_stats().unwrap();
        assert_eq!(stats.entries, 1);
        assert_eq!(stats.total_hits, 2);
        assert_eq!(stats.saved_chars, 10);

        let old = now + chrono::Duration::days(15);
        assert_eq!(db.cache_get("zh-Hans", "hello", 14, old).unwrap(), None);
        assert_eq!(db.cache_purge_expired(14, old).unwrap(), 1);
        assert_eq!(db.cache_stats().unwrap().entries, 0);
    }

    #[test]
    fn pending_usage_batches_are_stable_and_idempotent() {
        let db = Db::open_in_memory().unwrap();
        let now = fixed_now();
        db.pending_usage_insert("azure", "2026-12", 10, now)
            .unwrap();
        db.pending_usage_insert("azure", "2026-12", 15, now)
            .unwrap();
        db.pending_usage_insert("volcengine", "2026-12", 5, now)
            .unwrap();
        assert_eq!(
            db.pending_usage_unflushed_chars("azure", "2026-12")
                .unwrap(),
            25
        );

        let batch = db.pending_usage_take_batch(2).unwrap().unwrap();
        assert_eq!(batch.items.len(), 2);
        assert_eq!(batch.total_chars(), 25);
        let retry = db.pending_usage_take_batch(2).unwrap().unwrap();
        assert_eq!(retry.batch_id, batch.batch_id);
        assert_eq!(retry.items, batch.items);

        assert_eq!(db.pending_usage_delete_batch(&batch.batch_id).unwrap(), 2);
        assert_eq!(db.pending_usage_totals().unwrap(), (1, 5));
        let next = db.pending_usage_take_batch(10).unwrap().unwrap();
        assert_ne!(next.batch_id, batch.batch_id);
        assert_eq!(next.total_chars(), 5);
    }

    #[test]
    fn event_logs_keep_only_latest_thousand() {
        let db = Db::open_in_memory().unwrap();
        let now = fixed_now();
        for index in 0..1005 {
            db.log_event("INFO", None, &format!("event-{index}"), None, now)
                .unwrap();
        }
        assert_eq!(db.event_log_count().unwrap(), 1000);
        let logs = db.recent_logs(1).unwrap();
        assert_eq!(logs[0].message, "event-1004");
        assert!(db.recent_logs(2000).unwrap().len() <= 1000);
    }

    #[test]
    fn event_log_details_are_truncated_and_logging_is_safe() {
        let db = Db::open_in_memory().unwrap();
        let now = fixed_now();
        let details = serde_json::json!({ "body": "x".repeat(20_000) });
        db.log_event("WARN", Some("azure"), "hello\nworld", Some(&details), now)
            .unwrap();
        let logs = db.recent_logs(1).unwrap();
        assert_eq!(logs[0].message, "hello world");
        assert!(logs[0].details_json.as_ref().unwrap().len() <= 8192 + 20);
        db.log_event_safe("ERROR", None, "best effort", None, now);
    }

    #[test]
    fn month_key_uses_timezone() {
        assert_eq!(month_key("UTC", fixed_now()), "2026-12");
        assert_eq!(month_key("Asia/Shanghai", fixed_now()), "2026-12");
        let late = Utc.with_ymd_and_hms(2026, 12, 31, 20, 0, 0).unwrap();
        assert_eq!(month_key("Asia/Shanghai", late), "2027-01");
        assert_eq!(month_key("Not/AZone", late), "2026-12");
    }
}
