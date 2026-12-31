use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use chrono::{DateTime, Utc};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
use crate::player::CREATE_NO_WINDOW;
use crate::player::resolve_binary;

/// Interval between automatic background availability checks while playing.
pub const MONITOR_INTERVAL_SECS: u64 = 60;

/// Events emitted by the Live Private-Link Auto-Lock Monitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MonitorEvent {
    Available {
        session_id: i64,
    },
    /// Temporary network/offline problem: warn & pause, do NOT permanently lock.
    NetworkWarning {
        session_id: i64,
        reason: String,
    },
    /// Video became Private, deleted, unavailable, or passed deadline: STOP & LOCK.
    LinkUnavailable {
        session_id: i64,
        reason: String,
    },
}

/// Classification result for a single link probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeResult {
    Available,
    NetworkError(String),
    Unavailable(String),
}

struct MonitorControl {
    stop: bool,
    check_now: bool,
}

/// Background monitor that checks link availability before play, every 60s, and on manual `Check Now`.
pub struct LinkMonitor {
    control: Option<Arc<(Mutex<MonitorControl>, Condvar)>>,
    event_rx: Option<Receiver<MonitorEvent>>,
}

impl Default for LinkMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl LinkMonitor {
    pub fn new() -> Self {
        Self {
            control: None,
            event_rx: None,
        }
    }

    /// Starts monitoring a session URL on a background thread (checks immediately, then every 60s).
    pub fn start(
        &mut self,
        session_id: i64,
        decrypted_url: String,
        deadline_utc: Option<DateTime<Utc>>,
    ) {
        self.stop();

        let ctrl = Arc::new((
            Mutex::new(MonitorControl {
                stop: false,
                check_now: false,
            }),
            Condvar::new(),
        ));
        let (tx, rx) = mpsc::channel::<MonitorEvent>();

        self.control = Some(Arc::clone(&ctrl));
        self.event_rx = Some(rx);

        thread::spawn(move || {
            run_monitor_loop(session_id, decrypted_url, deadline_utc, ctrl, tx);
        });
    }

    /// Triggers an immediate link check without waiting for the 60-second timer.
    pub fn check_now(&self) {
        if let Some(ctrl) = &self.control {
            let (lock, cvar) = &**ctrl;
            if let Ok(mut guard) = lock.lock() {
                guard.check_now = true;
                cvar.notify_all();
            }
        }
    }

    /// Drains any pending monitor events without blocking the UI thread.
    pub fn poll(&self) -> Vec<MonitorEvent> {
        let mut events = Vec::new();
        if let Some(rx) = &self.event_rx {
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
        }
        events
    }

    pub fn stop(&mut self) {
        if let Some(ctrl) = self.control.take() {
            let (lock, cvar) = &*ctrl;
            if let Ok(mut guard) = lock.lock() {
                guard.stop = true;
                cvar.notify_all();
            }
        }
        self.event_rx = None;
    }
}

impl Drop for LinkMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Spawns a non-destructive one-shot availability check on a background thread.
/// Used for the startup Library sweep and the `Reload` button on `Locked` cards.
pub fn spawn_one_shot_check(
    session_id: i64,
    decrypted_url: String,
    deadline_utc: Option<DateTime<Utc>>,
    tx: Sender<MonitorEvent>,
) {
    thread::spawn(move || {
        let ytdlp_path = resolve_binary("yt-dlp");
        let result = probe_link(&decrypted_url, deadline_utc, ytdlp_path.as_ref());
        let event = match result {
            ProbeResult::Available => MonitorEvent::Available { session_id },
            ProbeResult::NetworkError(reason) => MonitorEvent::NetworkWarning { session_id, reason },
            ProbeResult::Unavailable(reason) => MonitorEvent::LinkUnavailable { session_id, reason },
        };
        let _ = tx.send(event);
    });
}

fn run_monitor_loop(
    session_id: i64,
    decrypted_url: String,
    deadline_utc: Option<DateTime<Utc>>,
    ctrl: Arc<(Mutex<MonitorControl>, Condvar)>,
    tx: Sender<MonitorEvent>,
) {
    let ytdlp_path = resolve_binary("yt-dlp");

    loop {
        let result = probe_link(&decrypted_url, deadline_utc, ytdlp_path.as_ref());
        let event = match result {
            ProbeResult::Available => MonitorEvent::Available { session_id },
            ProbeResult::NetworkError(reason) => MonitorEvent::NetworkWarning { session_id, reason },
            ProbeResult::Unavailable(reason) => MonitorEvent::LinkUnavailable { session_id, reason },
        };

        // Keep monitoring even after locking so if the video returns, the session auto-unlocks.
        if tx.send(event).is_err() {
            break;
        }

        // Sleep up to 60 seconds, waking early on `Stop` or manual `Check Now`.
        let (lock, cvar) = &*ctrl;
        let Ok(mut guard) = lock.lock() else {
            break;
        };
        if guard.stop {
            break;
        }
        if guard.check_now {
            guard.check_now = false;
            continue;
        }
        let (mut next, _) = cvar
            .wait_timeout(guard, Duration::from_secs(MONITOR_INTERVAL_SECS))
            .unwrap_or_else(|e| e.into_inner());
        if next.stop {
            break;
        }
        next.check_now = false;
    }
}

/// Performs a single pre-flight or periodic link check.
pub fn probe_link(
    url: &str,
    deadline_utc: Option<DateTime<Utc>>,
    ytdlp_path: Option<&PathBuf>,
) -> ProbeResult {
    if is_deadline_passed(deadline_utc, Utc::now()) {
        return ProbeResult::Unavailable("Session deadline has passed".to_string());
    }

    let Some(ytdlp) = ytdlp_path else {
        // Without yt-dlp we cannot probe live links; do not falsely lock the student out.
        return ProbeResult::NetworkError(
            "yt-dlp not found — install it to enable live private-link monitoring".to_string(),
        );
    };

    let mut cmd = Command::new(ytdlp);
    cmd.args([
        "--simulate",
        "--no-warnings",
        "--no-playlist",
        "--socket-timeout",
        "10",
        "--",
        url,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());

    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    match cmd.output() {
        Ok(out) if out.status.success() => ProbeResult::Available,
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            classify_ytdlp_stderr(&stderr)
        }
        Err(e) => ProbeResult::NetworkError(format!("Could not run yt-dlp: {e}")),
    }
}

/// Checks whether an optional UTC deadline has elapsed.
pub fn is_deadline_passed(deadline_utc: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    match deadline_utc {
        Some(dl) => now > dl,
        None => false,
    }
}

/// Distinguishes temporary offline/network errors from permanent Private/Deleted video states.
/// Never echoes back raw URLs in the returned reason string.
pub fn classify_ytdlp_stderr(stderr: &str) -> ProbeResult {
    let lower = stderr.to_lowercase();

    // Check permanent unavailability first.
    let unavailable_markers = [
        "private video",
        "video unavailable",
        "this video is unavailable",
        "this video has been removed",
        "account associated with this video has been terminated",
        "has been deleted",
        "does not exist",
        "http error 404",
        "http error 410",
        "http error 403",
        "sign in if you've been granted access",
        "join this channel",
        "members-only",
    ];
    for marker in unavailable_markers {
        if lower.contains(marker) {
            return ProbeResult::Unavailable(
                "Video is Private, removed, or no longer accessible.".to_string(),
            );
        }
    }

    // Check temporary offline / DNS / timeout markers.
    let network_markers = [
        "timed out",
        "timeout",
        "name or service not known",
        "temporary failure in name resolution",
        "getaddrinfo",
        "network is unreachable",
        "connection reset",
        "connection refused",
        "unable to download webpage",
        "no route to host",
        "failed to resolve",
        "winerror 10054",
        "winerror 10060",
        "winerror 11001",
    ];
    for marker in network_markers {
        if lower.contains(marker) {
            return ProbeResult::NetworkError(
                "Network/offline issue detected — session NOT locked.".to_string(),
            );
        }
    }

    // Conservative default: if error is unknown, warn rather than falsely locking a student out.
    ProbeResult::NetworkError("Temporary link check error — session NOT locked.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;

    #[test]
    fn classifies_private_and_deleted_as_unavailable() {
        let r1 = classify_ytdlp_stderr("ERROR: [youtube] abc: Private video. Sign in if you've been granted access");
        assert!(matches!(r1, ProbeResult::Unavailable(_)));

        let r2 = classify_ytdlp_stderr("ERROR: Video unavailable. This video has been removed by the uploader");
        assert!(matches!(r2, ProbeResult::Unavailable(_)));

        let r3 = classify_ytdlp_stderr("ERROR: HTTP Error 404: Not Found");
        assert!(matches!(r3, ProbeResult::Unavailable(_)));
    }

    #[test]
    fn classifies_offline_and_timeouts_as_network_warning() {
        let r1 = classify_ytdlp_stderr("ERROR: Unable to download webpage: <urlopen error [Errno 11001] getaddrinfo failed>");
        assert!(matches!(r1, ProbeResult::NetworkError(_)));

        let r2 = classify_ytdlp_stderr("ERROR: Read timed out while connecting");
        assert!(matches!(r2, ProbeResult::NetworkError(_)));

        let r3 = classify_ytdlp_stderr("ERROR: Connection reset by peer");
        assert!(matches!(r3, ProbeResult::NetworkError(_)));
    }

    #[test]
    fn deadline_check_locks_only_after_expiry() {
        let now = Utc::now();
        assert!(!is_deadline_passed(None, now));
        assert!(!is_deadline_passed(Some(now + ChronoDuration::minutes(5)), now));
        assert!(is_deadline_passed(Some(now - ChronoDuration::seconds(1)), now));
    }
}
