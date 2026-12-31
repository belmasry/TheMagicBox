use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

/// Lifecycle state of a course session in the student's local library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionStatus {
    Unlocked,
    Completed,
    Locked,
}

impl SessionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Unlocked => "Unlocked",
            Self::Completed => "Completed",
            Self::Locked => "Locked",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "Completed" => Self::Completed,
            "Locked" => Self::Locked,
            _ => Self::Unlocked,
        }
    }
}

/// Sensitive payload encrypted inside an opaque `FL1:...` Session Code.
/// The raw `url` is never displayed in the UI, logged, or stored in plaintext in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPayload {
    pub title: String,
    pub url: String,
    pub deadline_utc: Option<DateTime<Utc>>,
}

/// Stored session record (contains only the encrypted Session Code, never the raw URL).
#[derive(Debug, Clone)]
pub struct Session {
    pub id: i64,
    pub title: String,
    pub encrypted_payload: String,
    pub status: SessionStatus,
    pub deadline_utc: Option<DateTime<Utc>>,
    pub duration_secs: f64,
    pub last_position_secs: f64,
    pub watch_percent: f64,
    pub total_watched_secs: f64,
    pub streak_days: i64,
    pub last_watched_date: Option<NaiveDate>,
    #[allow(dead_code)]
    pub created_at: DateTime<Utc>,
    #[allow(dead_code)]
    pub updated_at: DateTime<Utc>,
    pub locked_at: Option<DateTime<Utc>>,
}

/// Timestamped study note schema record (UI removed in minimal mode; kept for DB test coverage).
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone)]
pub struct Note {
    pub id: i64,
    #[allow(dead_code)]
    pub session_id: i64,
    #[allow(dead_code)]
    pub timestamp_secs: f64,
    pub content: String,
    #[allow(dead_code)]
    pub created_at: DateTime<Utc>,
}

/// Aggregated metrics stored in SQLite (retained for backend/test coverage).
#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub struct AnalyticsSummary {
    pub total_sessions: usize,
    pub unlocked_sessions: usize,
    pub completed_sessions: usize,
    pub locked_sessions: usize,
    pub total_watched_secs: f64,
    pub current_streak_days: i64,
    pub best_streak_days: i64,
    pub total_notes: usize,
    /// `(YYYY-MM-DD, seconds_watched)` sorted ascending for the last 7 active days.
    pub recent_daily_seconds: Vec<(String, f64)>,
}

/// Top-level navigation tabs in the FocusLock UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppTab {
    Library,
    Admin,
}

/// Formats seconds as `HH:MM:SS` or `MM:SS`.
pub fn format_timestamp(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}
