use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

/// Windows creation flag that suppresses spawning a black console window.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Verified Windows install commands shown in the startup dependency banner.
pub const WINGET_INSTALL_YTDLP: &str = "winget install -e --id yt-dlp.yt-dlp";
pub const WINGET_INSTALL_MPV: &str = "winget install -e --id mpv-player.mpv";

/// Results of probing for external `mpv` and `yt-dlp` binaries.
#[derive(Debug, Clone)]
pub struct ToolAvailability {
    pub mpv_path: Option<PathBuf>,
    pub ytdlp_path: Option<PathBuf>,
}

impl ToolAvailability {
    pub fn detect() -> Self {
        Self {
            mpv_path: resolve_binary("mpv"),
            ytdlp_path: resolve_binary("yt-dlp"),
        }
    }

    pub fn has_playback_tools(&self) -> bool {
        self.mpv_path.is_some()
    }

    pub fn is_complete(&self) -> bool {
        self.mpv_path.is_some() && self.ytdlp_path.is_some()
    }
}

/// Resolves a binary by checking `<exe_dir>/bin/<name>.exe` first, then falling back to `PATH`.
pub fn resolve_binary(base_name: &str) -> Option<PathBuf> {
    let exe_name = if cfg!(windows) {
        format!("{base_name}.exe")
    } else {
        base_name.to_string()
    };

    // 1. Portable `bin/` folder next to `focuslock.exe`
    if let Ok(current_exe) = std::env::current_exe() {
        if let Some(exe_dir) = current_exe.parent() {
            let candidate = exe_dir.join("bin").join(&exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    // 2. Fallback: `./bin/<name>.exe` relative to working directory (convenient during `cargo run`)
    let cwd_candidate = PathBuf::from("bin").join(&exe_name);
    if cwd_candidate.is_file() {
        return Some(cwd_candidate);
    }

    // 3. Fallback: search system PATH
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(&exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    None
}

/// Snapshot of playback state sent from the player/demo loop to the `egui` UI thread.
#[derive(Debug, Clone)]
pub struct PlayerSnapshot {
    pub is_active: bool,
    pub is_demo: bool,
    pub paused: bool,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub speed: f64,
    pub volume: f64,
    pub eof_reached: bool,
    pub capture_shield_note: String,
    pub status_message: String,
}

impl Default for PlayerSnapshot {
    fn default() -> Self {
        Self {
            is_active: false,
            is_demo: false,
            paused: true,
            position_secs: 0.0,
            duration_secs: 0.0,
            speed: 1.0,
            volume: 85.0,
            eof_reached: false,
            capture_shield_note: String::new(),
            status_message: "Idle".to_string(),
        }
    }
}

/// Control commands issued from the `egui` UI to the active player session.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum PlayerCommand {
    TogglePause,
    SetPaused(bool),
    Seek(f64),
    SeekRelative(f64),
    SetSpeed(f64),
    SetVolume(f64),
    SetCaptureExcluded(bool),
    Stop,
}

/// Duration to ignore incoming `pause` snapshots after an explicit user toggle.
pub const PAUSE_DEBOUNCE: Duration = Duration::from_millis(300);

/// Returns `true` if an incoming `pause` IPC event should be ignored to avoid UI snap-back.
pub fn should_ignore_stale_pause(last_user_toggle: Option<Instant>, now: Instant) -> bool {
    match last_user_toggle {
        Some(t) => now.duration_since(t) < PAUSE_DEBOUNCE,
        None => false,
    }
}

/// Returns `true` if launching `target_session_id` would duplicate the already-active playback.
pub fn should_skip_relaunch(
    active_session_id: Option<i64>,
    is_active: bool,
    target_session_id: i64,
    force_restart: bool,
) -> bool {
    !force_restart && is_active && active_session_id == Some(target_session_id)
}

/// Serializes a `PlayerCommand` into newline-terminated `mpv` JSON IPC syntax.
pub fn format_ipc_command(cmd: &PlayerCommand, current_paused: bool) -> String {
    let payload = match cmd {
        PlayerCommand::TogglePause => json!({"command": ["set_property", "pause", !current_paused]}),
        PlayerCommand::SetPaused(p) => json!({"command": ["set_property", "pause", p]}),
        PlayerCommand::Seek(secs) => json!({"command": ["set_property", "time-pos", secs.max(0.0)]}),
        PlayerCommand::SeekRelative(delta) => json!({"command": ["seek", delta, "relative"]}),
        PlayerCommand::SetSpeed(spd) => json!({"command": ["set_property", "speed", spd.clamp(0.25, 4.0)]}),
        PlayerCommand::SetVolume(vol) => json!({"command": ["set_property", "volume", vol.clamp(0.0, 100.0)]}),
        PlayerCommand::SetCaptureExcluded(_) => {
            return String::new();
        }
        PlayerCommand::Stop => json!({"command": ["quit"]}),
    };
    format!("{payload}\n")
}

/// Builds the private `loadfile` IPC JSON command so the URL never appears on the CLI.
pub fn format_loadfile_command(url: &str) -> String {
    let payload = json!({"command": ["loadfile", url, "replace"]});
    format!("{payload}\n")
}

/// Strips/redacts raw URLs (`http://`, `https://`, `youtube.com/...`) from any title, chapter,
/// or metadata string displayed in `mpv` or status messages.
pub fn sanitize_metadata(input: &str) -> String {
    let mut out_words = Vec::new();
    for word in input.split_whitespace() {
        let lower = word.to_lowercase();
        if lower.contains("http://")
            || lower.contains("https://")
            || lower.contains("youtube.com/")
            || lower.contains("youtu.be/")
        {
            out_words.push("[redacted]");
        } else {
            out_words.push(word);
        }
    }
    let cleaned = out_words.join(" ");
    if cleaned.trim().is_empty() {
        "The Magic Box".to_string()
    } else {
        cleaned
    }
}

/// Writes a minimal `input.conf` override file that disables `stats`/`file-info` keys
/// while preserving default `mpv` OSC and `Space`/`Left`/`Right` shortcuts.
fn write_restricted_input_conf() -> Option<PathBuf> {
    let path = std::env::temp_dir().join("magicbox-mpv-input.conf");
    let contents = "\
i ignore
I ignore
Shift+i ignore
TAB ignore
Ctrl+v ignore
";
    std::fs::write(&path, contents).ok()?;
    Some(path)
}

/// Builds the safe `mpv` command line args (`--idle=yes`, native OSC & keyboard controls,
/// stats/file-info neutralized, no URL, no terminal, safe `--vo` fallback).
pub fn build_mpv_args(pipe_name: &str) -> Vec<String> {
    let safe_title = sanitize_metadata("The Magic Box Player");
    let mut args = vec![
        "--idle=yes".to_string(),
        format!("--input-ipc-server={pipe_name}"),
        "--no-terminal".to_string(),
        "--osc=yes".to_string(),
        "--osd-level=1".to_string(),
        "--load-stats-overlay=no".to_string(),
        "--script-opts=osc-title=The Magic Box".to_string(),
        format!("--force-media-title={safe_title}"),
        "--vo=gpu,direct3d,win32,null".to_string(),
        "--cache=yes".to_string(),
        "--demuxer-max-bytes=64MiB".to_string(),
        "--keep-open=yes".to_string(),
        format!("--title={safe_title}"),
    ];
    if let Some(conf_path) = write_restricted_input_conf() {
        args.push(format!("--input-conf={}", conf_path.display()));
    }
    args
}

/// Manages either a native `mpv` IPC session or a simulated Demo Mode timeline.
pub struct PlayerController {
    cmd_tx: Option<Sender<PlayerCommand>>,
    snap_rx: Option<Receiver<PlayerSnapshot>>,
    pub snapshot: PlayerSnapshot,
    demo_last_tick: Instant,
    demo_duration_secs: f64,
    last_pause_toggle: Option<Instant>,
}

impl Default for PlayerController {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayerController {
    pub fn new() -> Self {
        Self {
            cmd_tx: None,
            snap_rx: None,
            snapshot: PlayerSnapshot::default(),
            demo_last_tick: Instant::now(),
            demo_duration_secs: 600.0, // 10-minute simulated lecture
            last_pause_toggle: None,
        }
    }

    /// Starts native `mpv` in `--idle` mode and sends `url` privately over a Windows named pipe.
    /// The URL is never passed as a command-line argument or logged.
    pub fn start_mpv(
        &mut self,
        mpv_path: &Path,
        decrypted_url: String,
        start_pos_secs: f64,
        speed: f64,
        volume: f64,
        exclude_from_capture: bool,
    ) -> Result<(), String> {
        self.stop();

        let pipe_name = format!(
            r"\\.\pipe\focuslock-{}-{}",
            std::process::id(),
            rand::random::<u32>()
        );
        let args = build_mpv_args(&pipe_name);

        let mut command = Command::new(mpv_path);
        command
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        #[cfg(windows)]
        command.creation_flags(CREATE_NO_WINDOW);

        let mut child = command
            .spawn()
            .map_err(|e| format!("Failed to launch mpv: {e}"))?;
        let child_pid = child.id();

        let (cmd_tx, cmd_rx) = mpsc::channel::<PlayerCommand>();
        let (snap_tx, snap_rx) = mpsc::channel::<PlayerSnapshot>();

        self.cmd_tx = Some(cmd_tx);
        self.snap_rx = Some(snap_rx);
        self.last_pause_toggle = None;
        self.snapshot = PlayerSnapshot {
            is_active: true,
            is_demo: false,
            paused: false,
            position_secs: start_pos_secs.max(0.0),
            duration_secs: 0.0,
            speed,
            volume,
            eof_reached: false,
            capture_shield_note: "Applying shield...".to_string(),
            status_message: "Connecting IPC...".to_string(),
        };

        thread::spawn(move || {
            run_mpv_ipc_loop(
                &mut child,
                child_pid,
                &pipe_name,
                decrypted_url,
                start_pos_secs,
                speed,
                volume,
                exclude_from_capture,
                cmd_rx,
                snap_tx,
            );
        });

        Ok(())
    }

    /// Starts simulated Demo Mode playback (used when `mpv` is not installed or for quick demos).
    pub fn start_demo(&mut self, start_pos_secs: f64, speed: f64, volume: f64) {
        self.stop();
        self.demo_last_tick = Instant::now();
        self.snapshot = PlayerSnapshot {
            is_active: true,
            is_demo: true,
            paused: false,
            position_secs: start_pos_secs.clamp(0.0, self.demo_duration_secs),
            duration_secs: self.demo_duration_secs,
            speed,
            volume,
            eof_reached: false,
            capture_shield_note: "Simulated viewport (main window protected)".to_string(),
            status_message: "Demo Mode active (simulated 10:00 lecture)".to_string(),
        };
    }

    /// Polls IPC updates or advances the Demo Mode timer. Returns elapsed watched seconds since last tick.
    pub fn poll(&mut self) -> f64 {
        let mut watched_delta = 0.0;

        if self.snapshot.is_active && self.snapshot.is_demo {
            let now = Instant::now();
            let dt = now.duration_since(self.demo_last_tick).as_secs_f64();
            self.demo_last_tick = now;

            if !self.snapshot.paused && dt > 0.0 && !self.snapshot.eof_reached {
                let advance = dt * self.snapshot.speed;
                self.snapshot.position_secs =
                    (self.snapshot.position_secs + advance).min(self.snapshot.duration_secs);
                watched_delta = dt;
                if self.snapshot.position_secs >= self.snapshot.duration_secs {
                    self.snapshot.eof_reached = true;
                    self.snapshot.paused = true;
                    self.snapshot.status_message = "Demo session finished".to_string();
                }
            }
            return watched_delta;
        }

        if let Some(rx) = &self.snap_rx {
            let prev_playing = self.snapshot.is_active && !self.snapshot.paused;
            let prev_pos = self.snapshot.position_secs;
            let ignore_pause = should_ignore_stale_pause(self.last_pause_toggle, Instant::now());
            let mut got_update = false;

            while let Ok(mut snap) = rx.try_recv() {
                if ignore_pause {
                    // Keep the optimistic user toggle state during the 300ms debounce window.
                    snap.paused = self.snapshot.paused;
                    if snap.status_message == "Playing" || snap.status_message == "Paused" {
                        snap.status_message = self.snapshot.status_message.clone();
                    }
                }
                self.snapshot = snap;
                got_update = true;
            }

            if got_update && prev_playing && self.snapshot.position_secs > prev_pos {
                let diff = self.snapshot.position_secs - prev_pos;
                if diff < 5.0 {
                    watched_delta = diff / self.snapshot.speed.max(0.25);
                }
            }
        }

        if !self.snapshot.is_active {
            self.cmd_tx = None;
            self.snap_rx = None;
        }

        watched_delta
    }

    pub fn send(&mut self, cmd: PlayerCommand) {
        // Resolve TogglePause into an explicit SetPaused(bool) so IPC is never ambiguous.
        let resolved = match cmd {
            PlayerCommand::TogglePause => PlayerCommand::SetPaused(!self.snapshot.paused),
            other => other,
        };

        if let PlayerCommand::SetPaused(paused) = resolved {
            self.snapshot.paused = paused;
            self.snapshot.status_message = if paused {
                "Paused".to_string()
            } else {
                "Playing".to_string()
            };
            self.last_pause_toggle = Some(Instant::now());
        } else if let PlayerCommand::Seek(secs) = resolved {
            let max = if self.snapshot.duration_secs > 0.0 {
                self.snapshot.duration_secs
            } else {
                secs.max(0.0)
            };
            self.snapshot.position_secs = secs.clamp(0.0, max);
            self.snapshot.eof_reached = false;
        } else if let PlayerCommand::SeekRelative(delta) = resolved {
            let max = if self.snapshot.duration_secs > 0.0 {
                self.snapshot.duration_secs
            } else {
                (self.snapshot.position_secs + delta).max(0.0)
            };
            self.snapshot.position_secs = (self.snapshot.position_secs + delta).clamp(0.0, max);
            self.snapshot.eof_reached = false;
        }

        if self.snapshot.is_active && self.snapshot.is_demo {
            match resolved {
                PlayerCommand::SetPaused(_) => {
                    self.demo_last_tick = Instant::now();
                }
                PlayerCommand::SetSpeed(spd) => {
                    self.snapshot.speed = spd.clamp(0.25, 4.0);
                }
                PlayerCommand::SetVolume(vol) => {
                    self.snapshot.volume = vol.clamp(0.0, 100.0);
                }
                PlayerCommand::Stop => {
                    self.snapshot.is_active = false;
                    self.snapshot.paused = true;
                    self.snapshot.status_message = "Stopped".to_string();
                }
                _ => {}
            }
            return;
        }

        if let Some(tx) = &self.cmd_tx {
            let _ = tx.send(resolved);
        }
    }

    pub fn stop(&mut self) {
        if let Some(tx) = self.cmd_tx.take() {
            let _ = tx.send(PlayerCommand::Stop);
        }
        self.snap_rx = None;
        self.snapshot.is_active = false;
        self.snapshot.paused = true;
        self.snapshot.status_message = "Stopped".to_string();
    }
}

impl Drop for PlayerController {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(clippy::too_many_arguments)]
fn run_mpv_ipc_loop(
    child: &mut Child,
    child_pid: u32,
    pipe_name: &str,
    decrypted_url: String,
    start_pos_secs: f64,
    speed: f64,
    volume: f64,
    mut exclude_from_capture: bool,
    cmd_rx: Receiver<PlayerCommand>,
    snap_tx: Sender<PlayerSnapshot>,
) {
    let mut snap = PlayerSnapshot {
        is_active: true,
        is_demo: false,
        paused: false,
        position_secs: start_pos_secs.max(0.0),
        duration_secs: 0.0,
        speed,
        volume,
        eof_reached: false,
        capture_shield_note: "Pending mpv window...".to_string(),
        status_message: "Waiting for mpv IPC pipe...".to_string(),
    };
    let _ = snap_tx.send(snap.clone());

    // Retry connecting to the Windows named pipe created by `mpv`.
    let mut pipe_file = None;
    for _ in 0..40 {
        if let Ok(Some(_)) = child.try_wait() {
            snap.is_active = false;
            snap.status_message = "mpv exited before IPC connected".to_string();
            let _ = snap_tx.send(snap);
            return;
        }
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(pipe_name)
        {
            Ok(f) => {
                pipe_file = Some(f);
                break;
            }
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }

    let Some(mut writer) = pipe_file else {
        let _ = child.kill();
        snap.is_active = false;
        snap.status_message = "Timed out connecting to mpv IPC pipe".to_string();
        let _ = snap_tx.send(snap);
        return;
    };

    let Ok(reader_file) = writer.try_clone() else {
        let _ = child.kill();
        snap.is_active = false;
        snap.status_message = "Failed to clone mpv IPC pipe handle".to_string();
        let _ = snap_tx.send(snap);
        return;
    };

    // Send initial property observers + private `loadfile` (URL never appeared on CLI).
    let init_cmds = [
        json!({"command": ["observe_property", 1, "time-pos"]}).to_string() + "\n",
        json!({"command": ["observe_property", 2, "duration"]}).to_string() + "\n",
        json!({"command": ["observe_property", 3, "pause"]}).to_string() + "\n",
        json!({"command": ["observe_property", 4, "eof-reached"]}).to_string() + "\n",
        format_ipc_command(&PlayerCommand::SetVolume(volume), false),
        format_ipc_command(&PlayerCommand::SetSpeed(speed), false),
        format_loadfile_command(&decrypted_url),
    ];
    for c in init_cmds {
        let _ = writer.write_all(c.as_bytes());
    }
    if start_pos_secs > 1.0 {
        let seek_cmd = format_ipc_command(&PlayerCommand::Seek(start_pos_secs), false);
        let _ = writer.write_all(seek_cmd.as_bytes());
    }
    let _ = writer.flush();

    // Explicitly drop the decrypted URL string from memory once sent over IPC.
    drop(decrypted_url);

    // Spawn a lightweight reader thread for mpv JSON events.
    let (evt_tx, evt_rx) = mpsc::channel::<Value>();
    thread::spawn(move || {
        let reader = BufReader::new(reader_file);
        for line in reader.lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                if evt_tx.send(v).is_err() {
                    break;
                }
            }
        }
    });

    snap.status_message = "Resolving stream...".to_string();
    let _ = snap_tx.send(snap.clone());

    let mut shield_applied = false;
    let mut shield_attempts = 0u32;
    let mut mpv_hwnd: Option<isize> = None;
    let mut last_user_pause_toggle: Option<Instant> = None;
    let mut user_paused = false;

    loop {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }

        // Best-effort: locate mpv's native window handle by PID and apply capture affinity.
        if !shield_applied && shield_attempts < 30 {
            shield_attempts += 1;
            if let Some(found) = find_first_visible_window(child_pid) {
                mpv_hwnd = Some(found);
                let shield_note = match apply_capture_affinity_hwnd(found, exclude_from_capture) {
                    Ok(()) => {
                        if exclude_from_capture {
                            "Native mpv • Shield ON".to_string()
                        } else {
                            "Native mpv • Temp Share ON".to_string()
                        }
                    }
                    Err(e) => format!("Native mpv • Shield fallback ({e})"),
                };
                snap.capture_shield_note = shield_note;
                shield_applied = true;
                let _ = snap_tx.send(snap.clone());
            }
        }

        // Forward UI commands over named pipe.
        let mut should_stop = false;
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                PlayerCommand::SetCaptureExcluded(exclude) => {
                    exclude_from_capture = exclude;
                    if let Some(hwnd) = mpv_hwnd {
                        let note = match apply_capture_affinity_hwnd(hwnd, exclude) {
                            Ok(()) => {
                                if exclude {
                                    "Native mpv • Shield ON".to_string()
                                } else {
                                    "Native mpv • Temp Share ON".to_string()
                                }
                            }
                            Err(e) => format!("Native mpv • Shield fallback ({e})"),
                        };
                        snap.capture_shield_note = note;
                        let _ = snap_tx.send(snap.clone());
                    }
                    continue;
                }
                PlayerCommand::Stop => {
                    let line = format_ipc_command(&PlayerCommand::Stop, snap.paused);
                    let _ = writer.write_all(line.as_bytes());
                    let _ = writer.flush();
                    should_stop = true;
                    break;
                }
                ref other => {
                    let line = format_ipc_command(other, snap.paused);
                    if let PlayerCommand::SetPaused(p) = other {
                        user_paused = *p;
                        snap.paused = *p;
                        snap.status_message = if *p { "Paused" } else { "Playing" }.to_string();
                        last_user_pause_toggle = Some(Instant::now());
                        // Re-assert pause command once to guard against stale IPC transitions.
                        if writer.write_all(line.as_bytes()).is_err() {
                            should_stop = true;
                            break;
                        }
                        let _ = writer.flush();
                        let _ = snap_tx.send(snap.clone());
                    }
                    if let PlayerCommand::SetSpeed(spd) = other {
                        snap.speed = *spd;
                    }
                    if let PlayerCommand::SetVolume(vol) = other {
                        snap.volume = *vol;
                    }
                    if !line.is_empty() {
                        if writer.write_all(line.as_bytes()).is_err() {
                            should_stop = true;
                            break;
                        }
                        let _ = writer.flush();
                    }
                }
            }
        }
        if should_stop {
            break;
        }

        // Drain mpv property change & lifecycle events.
        let mut dirty = false;
        let ignore_pause = should_ignore_stale_pause(last_user_pause_toggle, Instant::now());
        while let Ok(ev) = evt_rx.try_recv() {
            match ev.get("event").and_then(Value::as_str) {
                Some("property-change") => match ev.get("name").and_then(Value::as_str) {
                    Some("time-pos") => {
                        if let Some(v) = ev.get("data").and_then(Value::as_f64) {
                            snap.position_secs = v.max(0.0);
                            if !user_paused && !snap.paused && snap.status_message != "Playing" {
                                snap.status_message = "Playing".to_string();
                            }
                            dirty = true;
                        }
                    }
                    Some("duration") => {
                        if let Some(v) = ev.get("data").and_then(Value::as_f64) {
                            snap.duration_secs = v.max(0.0);
                            dirty = true;
                        }
                    }
                    Some("pause") => {
                        // Sticky pause: ignore stale pause=false/true while debouncing or contradicting user_paused.
                        if !ignore_pause {
                            if let Some(v) = ev.get("data").and_then(Value::as_bool) {
                                if v == user_paused {
                                    snap.paused = v;
                                    snap.status_message = if v {
                                        "Paused".to_string()
                                    } else {
                                        "Playing".to_string()
                                    };
                                    dirty = true;
                                }
                            }
                        }
                    }
                    Some("eof-reached") => {
                        if let Some(v) = ev.get("data").and_then(Value::as_bool) {
                            snap.eof_reached = v;
                            if v {
                                snap.status_message = "Playback finished".to_string();
                            }
                            dirty = true;
                        }
                    }
                    _ => {}
                },
                Some("file-loaded") => {
                    snap.status_message = "Playing".to_string();
                    snap.eof_reached = false;
                    dirty = true;
                }
                Some("end-file") => {
                    let reason = ev.get("reason").and_then(Value::as_str).unwrap_or("unknown");
                    if reason == "error" {
                        snap.status_message =
                            "Stream error (video unavailable, unsupported, or yt-dlp missing)."
                                .to_string();
                        snap.paused = true;
                        dirty = true;
                    } else if reason == "eof" {
                        snap.eof_reached = true;
                        snap.paused = true;
                        snap.status_message = "Playback finished".to_string();
                        dirty = true;
                    }
                }
                _ => {
                    // Redact any raw IPC error payload so URLs never leak.
                    if let Some(err) = ev.get("error").and_then(Value::as_str) {
                        if err != "success" && err != "property unavailable" {
                            snap.status_message = "Playback error (check yt-dlp/mpv or Retry).".to_string();
                            dirty = true;
                        }
                    }
                }
            }
        }
        if dirty {
            let _ = snap_tx.send(snap.clone());
        }

        thread::sleep(Duration::from_millis(80));
    }

    let _ = child.kill();
    snap.is_active = false;
    snap.paused = true;
    if snap.status_message == "Playing" || snap.status_message == "Resolving stream..." {
        snap.status_message = "Playback ended".to_string();
    }
    let _ = snap_tx.send(snap);
}

/// Applies `WDA_EXCLUDEFROMCAPTURE` (or `WDA_NONE` for Temp Share) to a window handle on Windows.
#[cfg(windows)]
pub fn apply_capture_affinity_hwnd(
    hwnd_raw: isize,
    exclude_from_capture: bool,
) -> Result<(), String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
    };

    if hwnd_raw == 0 {
        return Err("Invalid window handle".to_string());
    }
    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
    let affinity = if exclude_from_capture {
        WDA_EXCLUDEFROMCAPTURE
    } else {
        WDA_NONE
    };
    let ok = unsafe { SetWindowDisplayAffinity(hwnd, affinity) };
    ok.map_err(|e| format!("SetWindowDisplayAffinity denied: {e}"))
}

#[cfg(not(windows))]
pub fn apply_capture_affinity_hwnd(
    _hwnd_raw: isize,
    _exclude_from_capture: bool,
) -> Result<(), String> {
    Err("Screen-capture affinity is Windows-only".to_string())
}

/// Applies `WDA_EXCLUDEFROMCAPTURE` to a window handle (`isize` HWND) on Windows.
pub fn apply_capture_shield_hwnd(hwnd_raw: isize) -> Result<(), String> {
    apply_capture_affinity_hwnd(hwnd_raw, true)
}

#[cfg(windows)]
fn find_first_visible_window(target_pid: u32) -> Option<isize> {
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsWindowVisible,
    };

    struct SearchState {
        target_pid: u32,
        found: Option<isize>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let state = unsafe { &mut *(lparam.0 as *mut SearchState) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == state.target_pid && unsafe { IsWindowVisible(hwnd) }.as_bool() {
            state.found = Some(hwnd.0 as isize);
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut state = SearchState {
        target_pid,
        found: None,
    };
    let _ = unsafe { EnumWindows(Some(enum_proc), LPARAM((&mut state as *mut SearchState) as isize)) };
    state.found
}

#[cfg(not(windows))]
fn find_first_visible_window(_target_pid: u32) -> Option<isize> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_commands_serialize_valid_json() {
        let toggle = format_ipc_command(&PlayerCommand::TogglePause, false);
        let parsed: Value = serde_json::from_str(toggle.trim()).unwrap();
        assert_eq!(parsed["command"][0], "set_property");
        assert_eq!(parsed["command"][1], "pause");
        assert_eq!(parsed["command"][2], true);

        let set_pause = format_ipc_command(&PlayerCommand::SetPaused(false), true);
        let parsed: Value = serde_json::from_str(set_pause.trim()).unwrap();
        assert_eq!(parsed["command"][0], "set_property");
        assert_eq!(parsed["command"][1], "pause");
        assert_eq!(parsed["command"][2], false);

        let seek = format_ipc_command(&PlayerCommand::Seek(95.5), true);
        let parsed: Value = serde_json::from_str(seek.trim()).unwrap();
        assert_eq!(parsed["command"][1], "time-pos");
        assert_eq!(parsed["command"][2], 95.5);

        let seek_back = format_ipc_command(&PlayerCommand::SeekRelative(-10.0), false);
        let parsed: Value = serde_json::from_str(seek_back.trim()).unwrap();
        assert_eq!(parsed["command"][0], "seek");
        assert_eq!(parsed["command"][1], -10.0);
        assert_eq!(parsed["command"][2], "relative");

        let seek_fwd = format_ipc_command(&PlayerCommand::SeekRelative(10.0), false);
        let parsed: Value = serde_json::from_str(seek_fwd.trim()).unwrap();
        assert_eq!(parsed["command"][0], "seek");
        assert_eq!(parsed["command"][1], 10.0);
        assert_eq!(parsed["command"][2], "relative");

        let load = format_loadfile_command("https://example.com/private-video");
        let parsed: Value = serde_json::from_str(load.trim()).unwrap();
        assert_eq!(parsed["command"][0], "loadfile");
        assert_eq!(parsed["command"][2], "replace");
    }

    #[test]
    fn pause_debounce_and_single_session_guard_work() {
        let now = Instant::now();
        assert!(should_ignore_stale_pause(Some(now), now + Duration::from_millis(100)));
        assert!(!should_ignore_stale_pause(Some(now), now + Duration::from_millis(350)));
        assert!(!should_ignore_stale_pause(None, now));

        assert!(should_skip_relaunch(Some(7), true, 7, false));
        assert!(!should_skip_relaunch(Some(7), true, 7, true)); // Retry forces restart
        assert!(!should_skip_relaunch(Some(7), false, 7, false)); // Stopped -> allow launch
        assert!(!should_skip_relaunch(Some(7), true, 8, false)); // Different session -> switch
    }

    #[test]
    fn mpv_args_never_contain_url_and_use_idle_mode() {
        let args = build_mpv_args(r"\\.\pipe\focuslock-test");
        assert!(args.iter().any(|a| a == "--idle=yes"));
        assert!(args.iter().any(|a| a == "--no-terminal"));
        assert!(args.iter().any(|a| a == "--osc=yes"));
        assert!(args.iter().any(|a| a == "--load-stats-overlay=no"));
        assert!(args.iter().any(|a| a.starts_with("--force-media-title=")));
        assert!(args.iter().any(|a| a.starts_with("--script-opts=osc-title=")));
        assert!(!args.iter().any(|a| a == "--no-input-default-bindings"));
        assert!(args.iter().any(|a| a == "--cache=yes"));
        assert!(!args.iter().any(|a| a.contains("http")));
    }

    #[test]
    fn sanitize_metadata_redacts_raw_urls() {
        let cleaned = sanitize_metadata(
            "Lecture 1 https://youtube.com/watch?v=abc http://example.com/s youtube.com/c/foo",
        );
        assert!(!cleaned.contains("http://"));
        assert!(!cleaned.contains("https://"));
        assert!(!cleaned.contains("youtube.com/"));
        assert!(cleaned.contains("Lecture 1"));
        assert!(cleaned.contains("[redacted]"));
        assert_eq!(sanitize_metadata("https://youtube.com/watch?v=xyz"), "[redacted]");
    }

    #[test]
    fn demo_mode_supports_controls_and_progress() {
        let mut pc = PlayerController::new();
        pc.start_demo(10.0, 1.5, 70.0);
        assert!(pc.snapshot.is_active);
        assert!(pc.snapshot.is_demo);
        assert!(!pc.snapshot.paused);

        pc.send(PlayerCommand::Seek(120.0));
        assert!((pc.snapshot.position_secs - 120.0).abs() < 0.01);

        pc.send(PlayerCommand::SeekRelative(10.0));
        assert!((pc.snapshot.position_secs - 130.0).abs() < 0.01);

        pc.send(PlayerCommand::SeekRelative(-500.0));
        assert!((pc.snapshot.position_secs - 0.0).abs() < 0.01);

        pc.send(PlayerCommand::TogglePause);
        assert!(pc.snapshot.paused);

        pc.send(PlayerCommand::SetVolume(45.0));
        assert!((pc.snapshot.volume - 45.0).abs() < 0.01);

        pc.send(PlayerCommand::Stop);
        assert!(!pc.snapshot.is_active);
    }
}
