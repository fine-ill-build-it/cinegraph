//! SQLite WAL + FTS5 persistence layer, connection pooling, and generational read caches.

pub mod cache;
pub mod collections_sync;
pub mod credits;
pub mod critics;
pub mod library;
pub mod movies;
pub mod transfers;

use std::fs;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use jiff::Timestamp;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::db::cache::DbCache;

const MIGRATIONS: &[(i64, &str)] = &[(1, include_str!("../../migrations/001_init.sql"))];

const MAX_POOL_CONNS: usize = 16;

/// Thread-safe pooled SQLite WAL + FTS5 database handle with an embedded generational read cache.
#[derive(Clone)]
pub struct Database {
    inner: Arc<DbInner>,
}

struct DbInner {
    kind: DbKind,
    state: Mutex<PoolState>,
    available: Condvar,
    cache: DbCache,
}

struct PoolState {
    idle: Vec<Connection>,
    active: usize,
    max_conns: usize,
}

enum DbKind {
    File(PathBuf),
    #[cfg(test)]
    Memory,
}

pub struct PooledConnection {
    conn: Option<Connection>,
    inner: Arc<DbInner>,
}

impl Deref for PooledConnection {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        self.conn.as_ref().expect("connection already returned")
    }
}

impl DerefMut for PooledConnection {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.conn.as_mut().expect("connection already returned")
    }
}

impl Drop for PooledConnection {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            let mut st = self
                .inner
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.active = st.active.saturating_sub(1);
            if st.idle.len() < st.max_conns {
                st.idle.push(conn);
            }
            self.inner.available.notify_one();
        }
    }
}

impl Database {
    /// Opens or creates a file-backed SQLite database in WAL mode and runs the unified schema migration.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).with_context(|| {
                format!("failed to create database directory {}", parent.display())
            })?;
        }

        // Enable WAL mode once at startup so subsequent reader connections never acquire a WAL write lock
        let bootstrap = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("failed to open sqlite db at {}", path.display()))?;
        configure_connection(&bootstrap, true)?;
        bootstrap
            .pragma_update(None, "journal_mode", "WAL")
            .context("failed to enable WAL mode")?;

        let db = Self {
            inner: Arc::new(DbInner {
                kind: DbKind::File(path.to_path_buf()),
                state: Mutex::new(PoolState {
                    idle: vec![bootstrap],
                    active: 0,
                    max_conns: MAX_POOL_CONNS,
                }),
                available: Condvar::new(),
                cache: DbCache::new(),
            }),
        };

        db.migrate()?;
        Ok(db)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().context("failed to open in-memory sqlite")?;
        configure_connection(&conn, false)?;
        let db = Self {
            inner: Arc::new(DbInner {
                kind: DbKind::Memory,
                state: Mutex::new(PoolState {
                    idle: vec![conn],
                    active: 0,
                    max_conns: 1,
                }),
                available: Condvar::new(),
                cache: DbCache::new(),
            }),
        };
        db.migrate()?;
        Ok(db)
    }

    pub fn cache(&self) -> &DbCache {
        &self.inner.cache
    }

    pub fn bump_catalog(&self) {
        self.inner.cache.bump_catalog();
    }

    pub fn bump_library(&self) {
        self.inner.cache.bump_library();
    }

    pub fn bump_critics(&self) {
        self.inner.cache.bump_critics();
    }

    pub fn bump_genome(&self) {
        self.inner.cache.bump_genome();
    }

    /// Runs `PRAGMA optimize` after large bulk writes to keep SQLite query-planner statistics fresh.
    pub fn optimize(&self) {
        if let Ok(conn) = self.conn() {
            let _ = conn.execute_batch("PRAGMA optimize;");
        }
    }

    pub fn get_meta(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT value FROM app_meta WHERE key = ?1",
            params![key],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .context("failed to query app_meta")
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO app_meta (key, value, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![key, value, Timestamp::now().to_string()],
        )
        .context("failed to upsert app_meta")?;
        Ok(())
    }

    pub fn conn(&self) -> Result<PooledConnection> {
        let mut st = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let deadline = Instant::now() + Duration::from_secs(5);
        let conn_opt = loop {
            if let Some(c) = st.idle.pop() {
                st.active += 1;
                break Some(c);
            }
            if st.active < st.max_conns {
                st.active += 1;
                break None;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                bail!("timed out waiting for a SQLite connection from pool");
            };
            let (guard, timeout) = self
                .inner
                .available
                .wait_timeout(st, remaining)
                .unwrap_or_else(|e| e.into_inner());
            st = guard;
            if timeout.timed_out() && st.idle.is_empty() && st.active >= st.max_conns {
                bail!("timed out waiting for a SQLite connection from pool");
            }
        };
        drop(st);

        let conn = match conn_opt {
            Some(c) => c,
            None => match &self.inner.kind {
                DbKind::File(path) => {
                    match Connection::open_with_flags(
                        path,
                        OpenFlags::SQLITE_OPEN_READ_WRITE
                            | OpenFlags::SQLITE_OPEN_CREATE
                            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                    )
                    .with_context(|| format!("failed to open sqlite db at {}", path.display()))
                    .and_then(|c| {
                        configure_connection(&c, true)?;
                        Ok(c)
                    }) {
                        Ok(c) => c,
                        Err(err) => {
                            let mut st = self
                                .inner
                                .state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            st.active = st.active.saturating_sub(1);
                            self.inner.available.notify_one();
                            return Err(err);
                        }
                    }
                }
                #[cfg(test)]
                DbKind::Memory => {
                    let mut st = self
                        .inner
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    st.active = st.active.saturating_sub(1);
                    self.inner.available.notify_one();
                    bail!("in-memory database supports only one active connection at a time")
                }
            },
        };

        Ok(PooledConnection {
            conn: Some(conn),
            inner: Arc::clone(&self.inner),
        })
    }

    fn migrate(&self) -> Result<()> {
        let mut conn = self.conn()?;

        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );",
        )
        .context("failed to ensure schema_migrations table")?;

        for &(version, sql) in MIGRATIONS {
            let applied: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = ?1)",
                    [version],
                    |row| row.get(0),
                )
                .with_context(|| format!("failed to check migration {version}"))?;

            if !applied {
                let tx = conn
                    .transaction()
                    .with_context(|| format!("failed to begin migration {version} tx"))?;
                tx.execute_batch(sql)
                    .with_context(|| format!("failed to execute migration {version}"))?;
                tx.execute(
                    "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
                    params![version, Timestamp::now().to_string()],
                )
                .with_context(|| format!("failed to record migration {version}"))?;
                tx.commit()
                    .with_context(|| format!("failed to commit migration {version}"))?;
            }
        }

        // Ensure additive tables & columns exist seamlessly on existing pre-release volumes
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS movie_tmdb_links (
                imdb_id TEXT NOT NULL,
                target_tmdb_id INTEGER NOT NULL,
                rank INTEGER NOT NULL,
                PRIMARY KEY (imdb_id, target_tmdb_id),
                FOREIGN KEY (imdb_id) REFERENCES movies(imdb_id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_movie_tmdb_links_target ON movie_tmdb_links(target_tmdb_id);",
        )
        .context("failed to ensure movie_tmdb_links table")?;

        let existing_cols: std::collections::HashSet<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(movies)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            let mut set = std::collections::HashSet::new();
            for col in rows {
                set.insert(col?);
            }
            set
        };
        for (col, sql_ty) in [
            ("tagline", "TEXT"),
            ("certification", "TEXT"),
            ("awards", "TEXT"),
            ("box_office", "TEXT"),
            ("tmdb_collection_id", "INTEGER"),
            ("tmdb_collection_name", "TEXT"),
            ("tmdb_collection_poster", "TEXT"),
        ] {
            if !existing_cols.contains(col) {
                conn.execute(&format!("ALTER TABLE movies ADD COLUMN {col} {sql_ty}"), [])
                    .with_context(|| format!("failed to add movies.{col} column"))?;
            }
        }
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_movies_tmdb_collection_id
             ON movies(tmdb_collection_id) WHERE tmdb_collection_id IS NOT NULL;",
        )
        .context("failed to ensure tmdb_collection_id index")?;

        let lib_cols: std::collections::HashSet<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(library_state)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            let mut set = std::collections::HashSet::new();
            for col in rows {
                set.insert(col?);
            }
            set
        };
        for (col, sql_ty) in [
            ("media_source", "TEXT"),
            ("media_url", "TEXT"),
            ("quality_profile_id", "TEXT"),
            ("quality_profile_name", "TEXT"),
            ("file_edition", "TEXT"),
            ("file_runtime_min", "INTEGER"),
            ("relative_path", "TEXT"),
            ("size_on_disk_bytes", "INTEGER"),
            ("quality_name", "TEXT"),
            ("quality_rank", "INTEGER NOT NULL DEFAULT 0"),
            ("hdr_format", "TEXT"),
            ("audio_format", "TEXT"),
            ("audio_languages_json", "TEXT NOT NULL DEFAULT '[]'"),
            ("subtitle_languages_json", "TEXT NOT NULL DEFAULT '[]'"),
            ("date_added", "TEXT"),
            ("is_available", "INTEGER NOT NULL DEFAULT 1"),
            ("release_status", "TEXT"),
            ("home_release_date", "TEXT"),
        ] {
            if !lib_cols.contains(col) {
                conn.execute(
                    &format!("ALTER TABLE library_state ADD COLUMN {col} {sql_ty}"),
                    [],
                )
                .with_context(|| format!("failed to add library_state.{col} column"))?;
            }
        }
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_movies_composite_votes
             ON movies(composite_score DESC, imdb_votes DESC, imdb_id ASC);
             CREATE INDEX IF NOT EXISTS idx_movie_credits_role_imdb
             ON movie_credits(role, imdb_id, billing_order);
             CREATE INDEX IF NOT EXISTS idx_library_state_sync_drift
             ON library_state(in_arr, has_file, jellyfin_id);
             CREATE INDEX IF NOT EXISTS idx_library_state_foreign_audio
             ON library_state(has_file, imdb_id) WHERE has_file = 1 AND audio_languages_json != '[]';
             CREATE INDEX IF NOT EXISTS idx_library_state_quality_rank
             ON library_state(quality_rank DESC, size_on_disk_bytes DESC);
             CREATE INDEX IF NOT EXISTS idx_library_state_size
             ON library_state(size_on_disk_bytes DESC);
             CREATE TABLE IF NOT EXISTS library_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                imdb_id TEXT NOT NULL,
                event_type TEXT NOT NULL,
                old_value TEXT,
                new_value TEXT,
                detected_at TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_library_events_detected_at
                ON library_events(detected_at DESC, id DESC);",
        )
        .context("failed to ensure library_state indexes and library_events table")?;

        // If an older pre-release volume created `transfer_guides` without the Fake-4K Shield
        // / Space-Saver CHECK tiers, recreate it cleanly (it is always re-seeded right below).
        let tg_sql: Option<String> = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'transfer_guides'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(sql) = tg_sql
            && !sql.contains("no_official_4k_stay_1080p")
        {
            conn.execute_batch("DROP TABLE transfer_guides;")
                .context("failed to upgrade transfer_guides schema")?;
        }

        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS transfer_guides (
                imdb_id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                year INTEGER,
                video_tier TEXT NOT NULL CHECK (video_tier IN (
                    '4k_reference', '4k_worth_it', 'upscale_2k_di_great_hdr',
                    '4k_botched_stay_1080p', 'no_official_4k_stay_1080p',
                    '1080p_space_saver', '1080p_best_available'
                )),
                hdr_verdict TEXT NOT NULL DEFAULT 'none' CHECK (hdr_verdict IN (
                    'dv_reference', 'hdr10_reference', 'dim_or_fake_hdr',
                    'sdr_preferred', 'color_revision_warning', 'none'
                )),
                audio_verdict TEXT NOT NULL DEFAULT 'none' CHECK (audio_verdict IN (
                    'atmos_reference', 'dtsx_reference', 'lossless_51_reference',
                    'original_mix_preferred', 'filtered_bass_warning', 'none'
                )),
                recommended_edition TEXT,
                avoid_editions_json TEXT NOT NULL DEFAULT '[]',
                edition_note TEXT,
                aspect_ratio_verdict TEXT NOT NULL DEFAULT 'standard' CHECK (aspect_ratio_verdict IN (
                    'imax_switching', 'open_matte_available', 'standard'
                )),
                aspect_note TEXT,
                three_d_verdict TEXT NOT NULL DEFAULT 'none' CHECK (three_d_verdict IN (
                    'native_3d_reference', 'good_conversion', 'fake_3d_skip', 'none'
                )),
                transfer_note TEXT NOT NULL,
                sources_json TEXT NOT NULL DEFAULT '[]',
                source_origin TEXT NOT NULL DEFAULT 'bundled',
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_transfer_guides_video_tier ON transfer_guides(video_tier);
            CREATE INDEX IF NOT EXISTS idx_transfer_guides_hdr ON transfer_guides(hdr_verdict);
            CREATE INDEX IF NOT EXISTS idx_transfer_guides_audio ON transfer_guides(audio_verdict);
            CREATE INDEX IF NOT EXISTS idx_transfer_guides_3d ON transfer_guides(three_d_verdict);
            CREATE TABLE IF NOT EXISTS jellyfin_collection_syncs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                source_kind TEXT NOT NULL CHECK (source_kind IN ('saved_view', 'canon', 'following', 'jellyfin_native')),
                source_key TEXT NOT NULL,
                collection_name TEXT NOT NULL,
                jellyfin_collection_id TEXT,
                sync_mode TEXT NOT NULL DEFAULT 'two_way' CHECK (sync_mode IN ('two_way', 'push_mirror', 'pull_only')),
                enabled INTEGER NOT NULL DEFAULT 1,
                auto_sync INTEGER NOT NULL DEFAULT 1,
                last_synced_at TEXT,
                last_item_count INTEGER NOT NULL DEFAULT 0,
                last_error TEXT,
                last_synced_ids_json TEXT NOT NULL DEFAULT '[]',
                pinned_jellyfin_ids_json TEXT NOT NULL DEFAULT '[]',
                excluded_jellyfin_ids_json TEXT NOT NULL DEFAULT '[]',
                UNIQUE(source_kind, source_key)
            );",
        )
        .context("failed to ensure transfer_guides table")?;

        // Seamlessly upgrade existing pre-release jellyfin_collection_syncs tables to two-way schema
        let jf_table_sql: Option<String> = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'jellyfin_collection_syncs'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(sql_def) = jf_table_sql
            && (!sql_def.contains("jellyfin_native") || !sql_def.contains("sync_mode"))
        {
            let tx = conn.transaction()?;
            tx.execute_batch(
                "CREATE TABLE jellyfin_collection_syncs_new (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    source_kind TEXT NOT NULL CHECK (source_kind IN ('saved_view', 'canon', 'following', 'jellyfin_native')),
                    source_key TEXT NOT NULL,
                    collection_name TEXT NOT NULL,
                    jellyfin_collection_id TEXT,
                    sync_mode TEXT NOT NULL DEFAULT 'two_way' CHECK (sync_mode IN ('two_way', 'push_mirror', 'pull_only')),
                    enabled INTEGER NOT NULL DEFAULT 1,
                    auto_sync INTEGER NOT NULL DEFAULT 1,
                    last_synced_at TEXT,
                    last_item_count INTEGER NOT NULL DEFAULT 0,
                    last_error TEXT,
                    last_synced_ids_json TEXT NOT NULL DEFAULT '[]',
                    pinned_jellyfin_ids_json TEXT NOT NULL DEFAULT '[]',
                    excluded_jellyfin_ids_json TEXT NOT NULL DEFAULT '[]',
                    UNIQUE(source_kind, source_key)
                );
                INSERT INTO jellyfin_collection_syncs_new (
                    id, source_kind, source_key, collection_name, jellyfin_collection_id,
                    enabled, auto_sync, last_synced_at, last_item_count, last_error
                )
                SELECT id, source_kind, source_key, collection_name, jellyfin_collection_id,
                       enabled, auto_sync, last_synced_at, last_item_count, last_error
                FROM jellyfin_collection_syncs;
                DROP TABLE jellyfin_collection_syncs;
                ALTER TABLE jellyfin_collection_syncs_new RENAME TO jellyfin_collection_syncs;",
            )?;
            tx.commit()?;
        }

        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_library_state_disk_hogs
                ON library_state(size_on_disk_bytes DESC, imdb_id ASC)
                WHERE has_file = 1 AND size_on_disk_bytes > 0;
             CREATE INDEX IF NOT EXISTS idx_library_state_missing_monitored
                ON library_state(is_available, imdb_id)
                WHERE in_arr = 1 AND monitored = 1 AND has_file = 0 AND is_downloading = 0;
             CREATE INDEX IF NOT EXISTS idx_library_state_arr_source
                ON library_state(arr_source)
                WHERE arr_source IS NOT NULL;",
        )
        .context("failed to ensure additive library_state performance indexes")?;

        drop(conn);
        // Seed bundled community transfer guide idempotently on startup
        self.sync_bundled_transfers(None)?;

        Ok(())
    }
}

fn configure_connection(conn: &Connection, enable_mmap: bool) -> Result<()> {
    conn.busy_timeout(Duration::from_millis(5000))
        .context("failed to set sqlite busy_timeout")?;
    conn.pragma_update(None, "synchronous", "NORMAL")
        .context("failed to set synchronous=NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .context("failed to enable foreign_keys")?;
    conn.pragma_update(None, "temp_store", "MEMORY")
        .context("failed to set temp_store=MEMORY")?;
    conn.pragma_update(None, "cache_size", -16000)
        .context("failed to set cache_size")?;
    if enable_mmap {
        // 256 MiB memory-mapped I/O for low-latency catalog scans
        let _ = conn.pragma_update(None, "mmap_size", 268_435_456i64);
    }
    conn.set_prepared_statement_cache_capacity(64);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::NamedTempFile;

    #[test]
    fn reader_connection_opens_during_active_write_transaction_without_wal_busy() {
        let tmp = NamedTempFile::new().unwrap();
        let db = Database::open(tmp.path()).unwrap();

        let mut writer = db.conn().unwrap();
        let tx = writer.transaction().unwrap();
        tx.execute(
            "INSERT INTO movies (imdb_id, title) VALUES ('tt0133093', 'The Matrix')",
            [],
        )
        .unwrap();

        // Opening a second connection while a write tx is held must succeed immediately
        let reader = db.conn().unwrap();
        let count: i64 = reader
            .query_row("SELECT COUNT(*) FROM movies", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);

        tx.commit().unwrap();
        let count_after: i64 = reader
            .query_row("SELECT COUNT(*) FROM movies", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count_after, 1);
    }
}
