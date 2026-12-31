use std::path::Path;

use chrono::{DateTime, Duration, NaiveDate, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::crypto::{generate_salt_hex, hash_pin, verify_pin, DEFAULT_ADMIN_PIN};
use crate::models::{AnalyticsSummary, Note, Session, SessionStatus};

pub const SETTING_ADMIN_PIN_SALT: &str = "admin_pin_salt";
pub const SETTING_ADMIN_PIN_HASH: &str = "admin_pin_hash";
pub const SETTING_LAST_VOLUME: &str = "last_volume";
pub const SETTING_LAST_SPEED: &str = "last_speed";

/// Minimum watch percentage required to auto-complete an `Unlocked` session.
pub const COMPLETION_THRESHOLD_PERCENT: f64 = 95.0;

#[derive(Debug)]
pub enum DbError {
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    NotFound(String),
}

impl std::fmt::Display for DbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sqlite(e) => write!(f, "Database error: {e}"),
            Self::Io(e) => write!(f, "Filesystem error: {e}"),
            Self::NotFound(msg) => write!(f, "Record not found: {msg}"),
        }
    }
}

impl std::error::Error for DbError {}

impl From<rusqlite::Error> for DbError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Sqlite(err)
    }
}

impl From<std::io::Error> for DbError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

pub struct Database {
    conn: Connection,
}

impl Database {
    /// Opens or creates the SQLite database file at `path` (creating parent directories).
    pub fn open(path: &Path) -> Result<Self, DbError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        let db = Self { conn };
        db.init(true)?;
        Ok(db)
    }

    /// Creates an isolated in-memory SQLite database (used by unit tests).
    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        let db = Self { conn };
        db.init(false)?;
        Ok(db)
    }

    fn init(&self, enable_wal: bool) -> Result<(), DbError> {
        self.conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        if enable_wal {
            let _ = self.conn.execute_batch("PRAGMA journal_mode = WAL;");
        }

        self.conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS sessions (
                id                  INTEGER PRIMARY KEY AUTOINCREMENT,
                title               TEXT    NOT NULL,
                encrypted_payload   TEXT    NOT NULL,
                status              TEXT    NOT NULL CHECK(status IN ('Unlocked', 'Completed', 'Locked')),
                deadline_utc        TEXT,
                duration_secs       REAL    NOT NULL DEFAULT 0.0,
                last_position_secs  REAL    NOT NULL DEFAULT 0.0,
                watch_percent       REAL    NOT NULL DEFAULT 0.0,
                total_watched_secs  REAL    NOT NULL DEFAULT 0.0,
                streak_days         INTEGER NOT NULL DEFAULT 0,
                last_watched_date   TEXT,
                created_at          TEXT    NOT NULL,
                updated_at          TEXT    NOT NULL,
                locked_at           TEXT
            );

            CREATE TABLE IF NOT EXISTS notes (
                id              INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id      INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                timestamp_secs  REAL    NOT NULL,
                content         TEXT    NOT NULL,
                created_at      TEXT    NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_notes_session_ts
                ON notes(session_id, timestamp_secs);

            CREATE TABLE IF NOT EXISTS watch_logs (
                id              INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id      INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                study_date      TEXT    NOT NULL,
                seconds_watched REAL    NOT NULL DEFAULT 0.0
            );

            CREATE INDEX IF NOT EXISTS idx_watch_logs_date
                ON watch_logs(study_date);

            CREATE TABLE IF NOT EXISTS app_settings (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            ",
        )?;

        // Seed default Admin PIN (0510) as salted SHA-256 hash on first launch.
        if self.get_setting(SETTING_ADMIN_PIN_HASH)?.is_none() {
            self.set_admin_pin(DEFAULT_ADMIN_PIN)?;
        }
        if self.get_setting(SETTING_LAST_VOLUME)?.is_none() {
            self.set_setting(SETTING_LAST_VOLUME, "85")?;
        }
        if self.get_setting(SETTING_LAST_SPEED)?.is_none() {
            self.set_setting(SETTING_LAST_SPEED, "1.0")?;
        }

        Ok(())
    }

    // -------------------------------------------------------------------------
    // Settings & Admin PIN
    // -------------------------------------------------------------------------

    pub fn get_setting(&self, key: &str) -> Result<Option<String>, DbError> {
        let val = self
            .conn
            .query_row(
                "SELECT value FROM app_settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(val)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO app_settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn set_admin_pin(&self, new_pin: &str) -> Result<(), DbError> {
        let salt = generate_salt_hex();
        let digest = hash_pin(new_pin, &salt);
        self.set_setting(SETTING_ADMIN_PIN_SALT, &salt)?;
        self.set_setting(SETTING_ADMIN_PIN_HASH, &digest)?;
        Ok(())
    }

    pub fn verify_admin_pin(&self, candidate_pin: &str) -> Result<bool, DbError> {
        let Some(salt) = self.get_setting(SETTING_ADMIN_PIN_SALT)? else {
            return Ok(false);
        };
        let Some(hash) = self.get_setting(SETTING_ADMIN_PIN_HASH)? else {
            return Ok(false);
        };
        Ok(verify_pin(candidate_pin, &salt, &hash))
    }

    // -------------------------------------------------------------------------
    // Sessions CRUD & Lock State Transitions
    // -------------------------------------------------------------------------

    pub fn add_session(
        &self,
        title: &str,
        encrypted_payload: &str,
        deadline_utc: Option<DateTime<Utc>>,
    ) -> Result<Session, DbError> {
        let now = Utc::now().to_rfc3339();
        let deadline_str = deadline_utc.map(|d| d.to_rfc3339());

        self.conn.execute(
            "INSERT INTO sessions (
                title, encrypted_payload, status, deadline_utc, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![
                title.trim(),
                encrypted_payload.trim(),
                SessionStatus::Unlocked.as_str(),
                deadline_str,
                now,
            ],
        )?;

        let id = self.conn.last_insert_rowid();
        self.get_session(id)?
            .ok_or_else(|| DbError::NotFound(format!("session {id}")))
    }

    pub fn list_sessions(&self) -> Result<Vec<Session>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, title, encrypted_payload, status, deadline_utc,
                    duration_secs, last_position_secs, watch_percent, total_watched_secs,
                    streak_days, last_watched_date, created_at, updated_at, locked_at
             FROM sessions
             ORDER BY created_at DESC, id DESC",
        )?;

        let rows = stmt.query_map([], map_session_row)?;
        let mut sessions = Vec::new();
        for row in rows {
            sessions.push(row?);
        }
        Ok(sessions)
    }

    pub fn get_session(&self, id: i64) -> Result<Option<Session>, DbError> {
        let session = self
            .conn
            .query_row(
                "SELECT id, title, encrypted_payload, status, deadline_utc,
                        duration_secs, last_position_secs, watch_percent, total_watched_secs,
                        streak_days, last_watched_date, created_at, updated_at, locked_at
                 FROM sessions
                 WHERE id = ?1",
                params![id],
                map_session_row,
            )
            .optional()?;
        Ok(session)
    }

    pub fn delete_session(&self, id: i64) -> Result<(), DbError> {
        self.conn
            .execute("DELETE FROM sessions WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Checks whether a session with the same title already exists (case-insensitive, trimmed).
    pub fn session_title_exists(&self, title: &str) -> Result<bool, DbError> {
        let normalized = title.trim().to_lowercase();
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM sessions WHERE LOWER(TRIM(title)) = ?1",
            params![normalized],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    /// Transitions a session to `Locked` (if not already locked).
    /// Returns `true` if the row transitioned to `Locked`, `false` if already locked or missing.
    pub fn lock_session(&self, id: i64) -> Result<bool, DbError> {
        let now = Utc::now().to_rfc3339();
        let changed = self.conn.execute(
            "UPDATE sessions
             SET status = 'Locked', locked_at = ?2, updated_at = ?2
             WHERE id = ?1 AND status != 'Locked'",
            params![id, now],
        )?;
        Ok(changed > 0)
    }

    /// Transitions a `Locked` session back to `Unlocked` when the video becomes accessible again.
    pub fn unlock_session(&self, id: i64) -> Result<bool, DbError> {
        let now = Utc::now().to_rfc3339();
        let changed = self.conn.execute(
            "UPDATE sessions
             SET status = 'Unlocked', locked_at = NULL, updated_at = ?2
             WHERE id = ?1 AND status = 'Locked'",
            params![id, now],
        )?;
        Ok(changed > 0)
    }

    /// Marks an `Unlocked` session as `Completed`. A `Locked` session cannot be un-locked here.
    pub fn mark_completed(&self, id: i64) -> Result<bool, DbError> {
        let now = Utc::now().to_rfc3339();
        let changed = self.conn.execute(
            "UPDATE sessions
             SET status = 'Completed',
                 watch_percent = MAX(watch_percent, 100.0),
                 updated_at = ?2
             WHERE id = ?1 AND status = 'Unlocked'",
            params![id, now],
        )?;
        Ok(changed > 0)
    }

    /// Updates playback progress, total watched time, study streak, and watch log.
    /// Automatically marks an `Unlocked` session as `Completed` once `watch_percent >= 95%`.
    pub fn update_progress(
        &self,
        id: i64,
        position_secs: f64,
        duration_secs: f64,
        delta_watched_secs: f64,
        today: NaiveDate,
    ) -> Result<Session, DbError> {
        let existing = self
            .get_session(id)?
            .ok_or_else(|| DbError::NotFound(format!("session {id}")))?;

        // Sanity check: do not mutate progress/completion on a Locked session.
        if existing.status == SessionStatus::Locked {
            return Ok(existing);
        }

        let effective_duration = if duration_secs > 0.0 {
            duration_secs
        } else {
            existing.duration_secs
        };
        let clamped_pos = position_secs.max(0.0);
        let pct = if effective_duration > 0.0 {
            ((clamped_pos / effective_duration) * 100.0).clamp(0.0, 99.9)
        } else {
            existing.watch_percent
        };
        let best_pct = if pct >= COMPLETION_THRESHOLD_PERCENT {
            100.0
        } else {
            existing.watch_percent.max(pct)
        };
        let delta = delta_watched_secs.max(0.0);
        let new_total_watched = existing.total_watched_secs + delta;

        let new_streak = compute_next_streak(existing.streak_days, existing.last_watched_date, today);
        let new_status = if existing.status == SessionStatus::Unlocked
            && best_pct >= COMPLETION_THRESHOLD_PERCENT
        {
            SessionStatus::Completed
        } else {
            existing.status
        };

        let now = Utc::now().to_rfc3339();
        let today_str = today.format("%Y-%m-%d").to_string();

        self.conn.execute(
            "UPDATE sessions
             SET duration_secs = ?2,
                 last_position_secs = ?3,
                 watch_percent = ?4,
                 total_watched_secs = ?5,
                 streak_days = ?6,
                 last_watched_date = ?7,
                 status = ?8,
                 updated_at = ?9
             WHERE id = ?1",
            params![
                id,
                effective_duration,
                clamped_pos,
                best_pct,
                new_total_watched,
                new_streak,
                today_str,
                new_status.as_str(),
                now,
            ],
        )?;

        if delta > 0.0 {
            self.conn.execute(
                "INSERT INTO watch_logs (session_id, study_date, seconds_watched)
                 VALUES (?1, ?2, ?3)",
                params![id, today_str, delta],
            )?;
        }

        self.get_session(id)?
            .ok_or_else(|| DbError::NotFound(format!("session {id}")))
    }

    // -------------------------------------------------------------------------
    // Timestamped Notes CRUD
    // -------------------------------------------------------------------------

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn add_note(
        &self,
        session_id: i64,
        timestamp_secs: f64,
        content: &str,
    ) -> Result<Note, DbError> {
        let now = Utc::now().to_rfc3339();
        let ts = timestamp_secs.max(0.0);
        self.conn.execute(
            "INSERT INTO notes (session_id, timestamp_secs, content, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![session_id, ts, content.trim(), now],
        )?;
        let id = self.conn.last_insert_rowid();
        let note = self.conn.query_row(
            "SELECT id, session_id, timestamp_secs, content, created_at
             FROM notes WHERE id = ?1",
            params![id],
            map_note_row,
        )?;
        Ok(note)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn list_notes(&self, session_id: i64) -> Result<Vec<Note>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, session_id, timestamp_secs, content, created_at
             FROM notes
             WHERE session_id = ?1
             ORDER BY timestamp_secs ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![session_id], map_note_row)?;
        let mut notes = Vec::new();
        for row in rows {
            notes.push(row?);
        }
        Ok(notes)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn delete_note(&self, note_id: i64) -> Result<(), DbError> {
        self.conn
            .execute("DELETE FROM notes WHERE id = ?1", params![note_id])?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Analytics Summary
    // -------------------------------------------------------------------------

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn analytics_summary(&self, today: NaiveDate) -> Result<AnalyticsSummary, DbError> {
        let sessions = self.list_sessions()?;
        let mut summary = AnalyticsSummary {
            total_sessions: sessions.len(),
            ..Default::default()
        };

        for s in &sessions {
            match s.status {
                SessionStatus::Unlocked => summary.unlocked_sessions += 1,
                SessionStatus::Completed => summary.completed_sessions += 1,
                SessionStatus::Locked => summary.locked_sessions += 1,
            }
            summary.total_watched_secs += s.total_watched_secs;
            if s.streak_days > summary.best_streak_days {
                summary.best_streak_days = s.streak_days;
            }
        }

        let total_notes: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM notes", [], |row| row.get(0))?;
        summary.total_notes = total_notes as usize;

        // Global daily watch totals for streak & bar chart.
        let mut stmt = self.conn.prepare(
            "SELECT study_date, SUM(seconds_watched)
             FROM watch_logs
             GROUP BY study_date
             ORDER BY study_date DESC
             LIMIT 30",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?))
        })?;
        let mut daily: Vec<(String, f64)> = Vec::new();
        for row in rows {
            daily.push(row?);
        }

        // Current consecutive study streak ending today or yesterday.
        let active_dates: Vec<NaiveDate> = daily
            .iter()
            .filter(|(_, secs)| *secs > 0.0)
            .filter_map(|(d, _)| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
            .collect();
        summary.current_streak_days = compute_global_streak(&active_dates, today);
        if summary.current_streak_days > summary.best_streak_days {
            summary.best_streak_days = summary.current_streak_days;
        }

        let mut recent: Vec<(String, f64)> = daily.into_iter().take(7).collect();
        recent.reverse();
        summary.recent_daily_seconds = recent;

        Ok(summary)
    }
}

fn map_session_row(row: &Row<'_>) -> rusqlite::Result<Session> {
    let status_str: String = row.get(3)?;
    let deadline_str: Option<String> = row.get(4)?;
    let last_watched_str: Option<String> = row.get(10)?;
    let created_str: String = row.get(11)?;
    let updated_str: String = row.get(12)?;
    let locked_str: Option<String> = row.get(13)?;

    Ok(Session {
        id: row.get(0)?,
        title: row.get(1)?,
        encrypted_payload: row.get(2)?,
        status: SessionStatus::parse(&status_str),
        deadline_utc: deadline_str.and_then(parse_rfc3339_utc),
        duration_secs: row.get(5)?,
        last_position_secs: row.get(6)?,
        watch_percent: row.get(7)?,
        total_watched_secs: row.get(8)?,
        streak_days: row.get(9)?,
        last_watched_date: last_watched_str
            .and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok()),
        created_at: parse_rfc3339_utc(created_str).unwrap_or_else(Utc::now),
        updated_at: parse_rfc3339_utc(updated_str).unwrap_or_else(Utc::now),
        locked_at: locked_str.and_then(parse_rfc3339_utc),
    })
}

#[cfg_attr(not(test), allow(dead_code))]
fn map_note_row(row: &Row<'_>) -> rusqlite::Result<Note> {
    let created_str: String = row.get(4)?;
    Ok(Note {
        id: row.get(0)?,
        session_id: row.get(1)?,
        timestamp_secs: row.get(2)?,
        content: row.get(3)?,
        created_at: parse_rfc3339_utc(created_str).unwrap_or_else(Utc::now),
    })
}

fn parse_rfc3339_utc(raw: String) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(&raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn compute_next_streak(current: i64, last_date: Option<NaiveDate>, today: NaiveDate) -> i64 {
    match last_date {
        Some(prev) if prev == today => current.max(1),
        Some(prev) if prev + Duration::days(1) == today => current.max(0) + 1,
        _ => 1,
    }
}

#[cfg_attr(not(test), allow(dead_code))]
fn compute_global_streak(active_dates_desc: &[NaiveDate], today: NaiveDate) -> i64 {
    let Some(&latest) = active_dates_desc.first() else {
        return 0;
    };
    if latest != today && latest + Duration::days(1) != today {
        return 0;
    }
    let mut streak = 1i64;
    let mut expected = latest - Duration::days(1);
    for &d in active_dates_desc.iter().skip(1) {
        if d == expected {
            streak += 1;
            expected -= Duration::days(1);
        } else if d < expected {
            break;
        }
    }
    streak
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_pin_is_hashed_and_changeable() {
        let db = Database::open_in_memory().unwrap();
        let stored_hash = db.get_setting(SETTING_ADMIN_PIN_HASH).unwrap().unwrap();
        assert_ne!(stored_hash, "0510");
        assert!(db.verify_admin_pin("0510").unwrap());
        assert!(!db.verify_admin_pin("1234").unwrap());

        db.set_admin_pin("9988").unwrap();
        assert!(!db.verify_admin_pin("0510").unwrap());
        assert!(db.verify_admin_pin("9988").unwrap());
    }

    #[test]
    fn session_crud_and_lock_state_transitions() {
        let db = Database::open_in_memory().unwrap();
        let s1 = db
            .add_session("Session 1", "FL1:opaque1", None)
            .expect("insert session 1");
        assert_eq!(s1.status, SessionStatus::Unlocked);
        assert!(s1.locked_at.is_none());

        // Locking transitions Unlocked -> Locked once.
        assert!(db.lock_session(s1.id).unwrap());
        assert!(!db.lock_session(s1.id).unwrap()); // idempotent

        let locked = db.get_session(s1.id).unwrap().unwrap();
        assert_eq!(locked.status, SessionStatus::Locked);
        assert!(locked.locked_at.is_some());

        // A Locked session must NOT become Completed.
        assert!(!db.mark_completed(s1.id).unwrap());
        assert_eq!(
            db.get_session(s1.id).unwrap().unwrap().status,
            SessionStatus::Locked
        );

        // Unlocked session can be marked Completed.
        let s2 = db.add_session("Session 2", "FL1:opaque2", None).unwrap();
        assert!(db.mark_completed(s2.id).unwrap());
        assert_eq!(
            db.get_session(s2.id).unwrap().unwrap().status,
            SessionStatus::Completed
        );

        db.delete_session(s1.id).unwrap();
        assert!(db.get_session(s1.id).unwrap().is_none());
        assert_eq!(db.list_sessions().unwrap().len(), 1);
    }

    #[test]
    fn duplicate_title_check_and_auto_unlock_work() {
        let db = Database::open_in_memory().unwrap();
        let s = db.add_session("Intro to Rust", "FL1:opaque", None).unwrap();

        assert!(db.session_title_exists("Intro to Rust").unwrap());
        assert!(db.session_title_exists("  intro to rust  ").unwrap());
        assert!(!db.session_title_exists("Advanced Rust").unwrap());

        // Progress stopped early should NOT falsely show 100%.
        let today = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        let partial = db.update_progress(s.id, 120.0, 600.0, 120.0, today).unwrap();
        assert!(partial.watch_percent < 100.0);
        assert!((partial.watch_percent - 20.0).abs() < 0.01);

        // Lock then auto-unlock when video becomes available again.
        assert!(db.lock_session(s.id).unwrap());
        assert_eq!(db.get_session(s.id).unwrap().unwrap().status, SessionStatus::Locked);

        // Updating progress while Locked must leave percentage unchanged (not 100%).
        let still_locked = db.update_progress(s.id, 600.0, 600.0, 480.0, today).unwrap();
        assert_eq!(still_locked.status, SessionStatus::Locked);
        assert!((still_locked.watch_percent - 20.0).abs() < 0.01);

        assert!(db.unlock_session(s.id).unwrap());
        let unlocked = db.get_session(s.id).unwrap().unwrap();
        assert_eq!(unlocked.status, SessionStatus::Unlocked);
        assert!(unlocked.locked_at.is_none());
    }

    #[test]
    fn notes_crud_ordered_and_cascade_deleted() {
        let db = Database::open_in_memory().unwrap();
        let s = db.add_session("Rust Async", "FL1:abc", None).unwrap();

        db.add_note(s.id, 120.0, "Futures are lazy").unwrap();
        let n_first = db.add_note(s.id, 15.0, "Intro overview").unwrap();

        let notes = db.list_notes(s.id).unwrap();
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].id, n_first.id);
        assert_eq!(notes[0].content, "Intro overview");

        db.delete_note(n_first.id).unwrap();
        assert_eq!(db.list_notes(s.id).unwrap().len(), 1);

        // Cascade delete when parent session is deleted.
        db.delete_session(s.id).unwrap();
        assert!(db.list_notes(s.id).unwrap().is_empty());
    }

    #[test]
    fn progress_streak_auto_complete_and_analytics() {
        let db = Database::open_in_memory().unwrap();
        let s = db.add_session("Concurrency", "FL1:xyz", None).unwrap();

        let d1 = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();
        let d3 = NaiveDate::from_ymd_opt(2026, 12, 30).unwrap();

        let after_d1 = db.update_progress(s.id, 300.0, 600.0, 300.0, d1).unwrap();
        assert_eq!(after_d1.streak_days, 1);
        assert_eq!(after_d1.status, SessionStatus::Unlocked);
        assert!((after_d1.watch_percent - 50.0).abs() < 0.01);

        // Same day keeps streak at 1.
        let after_d1_again = db.update_progress(s.id, 360.0, 600.0, 60.0, d1).unwrap();
        assert_eq!(after_d1_again.streak_days, 1);

        // Next day increments streak to 2.
        let after_d2 = db.update_progress(s.id, 500.0, 600.0, 140.0, d2).unwrap();
        assert_eq!(after_d2.streak_days, 2);

        // Reaching >= 95% auto-completes session and increments streak to 3.
        let after_d3 = db.update_progress(s.id, 580.0, 600.0, 80.0, d3).unwrap();
        assert_eq!(after_d3.streak_days, 3);
        assert_eq!(after_d3.status, SessionStatus::Completed);

        let s_locked = db.add_session("Missed", "FL1:lock", None).unwrap();
        db.lock_session(s_locked.id).unwrap();

        let summary = db.analytics_summary(d3).unwrap();
        assert_eq!(summary.total_sessions, 2);
        assert_eq!(summary.completed_sessions, 1);
        assert_eq!(summary.locked_sessions, 1);
        assert_eq!(summary.current_streak_days, 3);
        assert!((summary.total_watched_secs - 580.0).abs() < 0.01);
        assert_eq!(summary.recent_daily_seconds.len(), 3);
    }
}
