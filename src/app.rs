use std::collections::HashSet;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDateTime, Utc};
use egui::{Color32, RichText};

use crate::crypto::{self, CryptoError};
use crate::db::{Database, SETTING_LAST_SPEED, SETTING_LAST_VOLUME};
use crate::models::{AppTab, Session, SessionPayload, SessionStatus};
use crate::monitor::{spawn_one_shot_check, LinkMonitor, MonitorEvent};
use crate::player::{
    apply_capture_affinity_hwnd, PlayerCommand, PlayerController, ToolAvailability,
};
use crate::ui;

pub struct FocusLockApp {
    pub db: Database,
    pub tools: ToolAvailability,
    pub player: PlayerController,
    pub monitor: LinkMonitor,

    pub active_tab: AppTab,
    pub sessions: Vec<Session>,

    pub active_session_id: Option<i64>,
    pub network_warning: Option<String>,
    pub main_hwnd: Option<isize>,
    pub main_shield_status: String,
    pub temp_share_enabled: bool,

    // Import UI state
    pub import_code_input: String,
    pub import_passphrase_input: String,
    pub import_needs_passphrase: bool,
    pub import_feedback: String,
    pub import_is_error: bool,

    // Playback passphrase prompt (for cohort-locked sessions)
    pub pending_decrypt_passphrase: bool,
    pub play_passphrase_input: String,

    // Admin UI state
    pub admin_unlocked: bool,
    pub admin_pin_input: String,
    pub admin_pin_error: String,
    pub admin_title: String,
    pub admin_url: String,
    pub admin_deadline: String,
    pub admin_passphrase: String,
    pub generated_session_code: String,
    pub admin_status: String,
    pub admin_status_is_error: bool,
    pub admin_new_pin: String,
    pub admin_pin_change_msg: String,

    // Progress flush throttling
    last_db_flush: Instant,
    pending_watched_secs: f64,
    toast_message: Option<(String, Instant)>,

    // One-shot startup sweep & Locked-card Reload checks
    sweep_tx: Sender<MonitorEvent>,
    sweep_rx: Receiver<MonitorEvent>,
    pub checking_session_ids: HashSet<i64>,
}

impl FocusLockApp {
    pub fn new(db: Database, main_hwnd: Option<isize>, main_shield_status: String) -> Self {
        let tools = ToolAvailability::detect();
        let saved_vol = db
            .get_setting(SETTING_LAST_VOLUME)
            .ok()
            .flatten()
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(85.0);
        let saved_speed = db
            .get_setting(SETTING_LAST_SPEED)
            .ok()
            .flatten()
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(1.0);

        let mut player = PlayerController::new();
        player.snapshot.volume = saved_vol.clamp(0.0, 100.0);
        player.snapshot.speed = saved_speed.clamp(0.25, 4.0);

        let (sweep_tx, sweep_rx) = mpsc::channel::<MonitorEvent>();

        let mut app = Self {
            db,
            tools,
            player,
            monitor: LinkMonitor::new(),
            active_tab: AppTab::Library,
            sessions: Vec::new(),
            active_session_id: None,
            network_warning: None,
            main_hwnd,
            main_shield_status,
            temp_share_enabled: false,
            import_code_input: String::new(),
            import_passphrase_input: String::new(),
            import_needs_passphrase: false,
            import_feedback: String::new(),
            import_is_error: false,
            pending_decrypt_passphrase: false,
            play_passphrase_input: String::new(),
            admin_unlocked: false,
            admin_pin_input: String::new(),
            admin_pin_error: String::new(),
            admin_title: String::new(),
            admin_url: String::new(),
            admin_deadline: String::new(),
            admin_passphrase: String::new(),
            generated_session_code: String::new(),
            admin_status: String::new(),
            admin_status_is_error: false,
            admin_new_pin: String::new(),
            admin_pin_change_msg: String::new(),
            last_db_flush: Instant::now(),
            pending_watched_secs: 0.0,
            toast_message: None,
            sweep_tx,
            sweep_rx,
            checking_session_ids: HashSet::new(),
        };
        app.refresh_from_db();
        app.trigger_startup_sweep();
        app
    }

    /// Triggers a non-destructive availability sweep for every session in the Library on startup.
    pub fn trigger_startup_sweep(&mut self) {
        let ids: Vec<i64> = self.sessions.iter().map(|s| s.id).collect();
        for id in ids {
            self.reload_session_availability(id, false);
        }
    }

    /// Runs an on-demand `yt-dlp` availability check for a single session (e.g. `Reload` button).
    pub fn reload_session_availability(&mut self, session_id: i64, notify: bool) {
        if self.checking_session_ids.contains(&session_id) {
            return;
        }
        let Some(session) = self.sessions.iter().find(|s| s.id == session_id).cloned() else {
            return;
        };
        // Skip passphrase-protected sessions during background sweeps (never prompt on startup).
        if let Ok(payload) = crypto::decrypt_session_code(&session.encrypted_payload, None) {
            self.checking_session_ids.insert(session_id);
            spawn_one_shot_check(
                session_id,
                payload.url,
                payload.deadline_utc,
                self.sweep_tx.clone(),
            );
            if notify {
                self.show_toast(format!("Checking availability for \"{}\"...", session.title));
            }
        } else if notify {
            self.show_toast("Passphrase-protected session — cannot auto-check without passphrase.");
        }
    }

    pub fn refresh_from_db(&mut self) {
        if let Ok(list) = self.db.list_sessions() {
            self.sessions = list;
        }
    }

    pub fn toggle_temp_share(&mut self) {
        self.temp_share_enabled = !self.temp_share_enabled;
        let exclude = !self.temp_share_enabled;
        if let Some(hwnd) = self.main_hwnd {
            match apply_capture_affinity_hwnd(hwnd, exclude) {
                Ok(()) => {
                    self.main_shield_status = if exclude {
                        "Shield: ON (WDA_EXCLUDEFROMCAPTURE)".to_string()
                    } else {
                        "Shield: Temp Share ON (WDA_NONE)".to_string()
                    };
                }
                Err(e) => {
                    self.main_shield_status = format!("Shield: Fallback ({e})");
                }
            }
        }
        self.player.send(PlayerCommand::SetCaptureExcluded(exclude));
        self.show_toast(if self.temp_share_enabled {
            "Temp Share ON — screen-capture shield paused temporarily."
        } else {
            "Temp Share OFF — screen-capture shield restored."
        });
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.toast_message = Some((msg.into(), Instant::now()));
    }

    // -------------------------------------------------------------------------
    // Library / Import Actions
    // -------------------------------------------------------------------------

    pub fn handle_import_session_code(&mut self) {
        let code = self.import_code_input.trim().to_string();
        if code.is_empty() {
            self.import_feedback = "Please paste a Session Code starting with FL1:.".to_string();
            self.import_is_error = true;
            return;
        }

        match crypto::requires_passphrase(&code) {
            Ok(needs_pass) => {
                self.import_needs_passphrase = needs_pass;
                let pass = if needs_pass {
                    Some(self.import_passphrase_input.as_str())
                } else {
                    None
                };
                match crypto::decrypt_session_code(&code, pass) {
                    Ok(payload) => {
                        if self.db.session_title_exists(&payload.title).unwrap_or(false) {
                            self.import_feedback =
                                format!("\"{}\" is already imported.", payload.title);
                            self.import_is_error = true;
                            return;
                        }
                        match self
                            .db
                            .add_session(&payload.title, &code, payload.deadline_utc)
                        {
                            Ok(s) => {
                                self.import_feedback =
                                    format!("Imported \"{}\" into your library.", s.title);
                                self.import_is_error = false;
                                self.import_code_input.clear();
                                self.import_passphrase_input.clear();
                                self.import_needs_passphrase = false;
                                self.refresh_from_db();
                            }
                            Err(e) => {
                                self.import_feedback = format!("Database error: {e}");
                                self.import_is_error = true;
                            }
                        }
                    }
                    Err(CryptoError::PassphraseRequired) => {
                        self.import_needs_passphrase = true;
                        self.import_feedback =
                            "Enter the instructor passphrase to import this cohort session."
                                .to_string();
                        self.import_is_error = true;
                    }
                    Err(e) => {
                        self.import_feedback = e.to_string();
                        self.import_is_error = true;
                    }
                }
            }
            Err(e) => {
                self.import_feedback = e.to_string();
                self.import_is_error = true;
            }
        }
    }

    pub fn open_session(&mut self, session_id: i64, force_demo: bool) {
        self.open_session_with_mode(session_id, force_demo, false);
    }

    #[allow(dead_code)]
    pub fn retry_session(&mut self, session_id: i64, force_demo: bool) {
        self.open_session_with_mode(session_id, force_demo, true);
    }

    fn open_session_with_mode(&mut self, session_id: i64, force_demo: bool, force_restart: bool) {
        // Single-session guard: never spawn a duplicate mpv child for the active session.
        if crate::player::should_skip_relaunch(
            self.active_session_id,
            self.player.snapshot.is_active,
            session_id,
            force_restart,
        ) {
            self.show_toast("Session is already active.");
            return;
        }

        // Stop any previous mpv child cleanly before switching/relaunching.
        if self.player.snapshot.is_active {
            self.stop_playback();
        } else {
            self.flush_progress();
        }

        self.network_warning = None;
        self.pending_decrypt_passphrase = false;

        let Some(session) = self.sessions.iter().find(|s| s.id == session_id).cloned() else {
            return;
        };

        self.active_session_id = Some(session_id);

        if session.status == SessionStatus::Locked {
            self.player.stop();
            return;
        }

        // Check local deadline immediately.
        if let Some(dl) = session.deadline_utc {
            if Utc::now() > dl {
                let _ = self.db.lock_session(session_id);
                self.stop_playback();
                self.refresh_from_db();
                return;
            }
        }

        let speed = self.player.snapshot.speed;
        let volume = self.player.snapshot.volume;

        if force_demo || !self.tools.has_playback_tools() {
            self.player
                .start_demo(session.last_position_secs, speed, volume);
            self.monitor.stop();
            return;
        }

        let pass = if self.play_passphrase_input.trim().is_empty() {
            None
        } else {
            Some(self.play_passphrase_input.as_str())
        };

        let payload = match crypto::decrypt_session_code(&session.encrypted_payload, pass) {
            Ok(p) => p,
            Err(CryptoError::PassphraseRequired) => {
                self.pending_decrypt_passphrase = true;
                self.show_toast("Instructor passphrase required to unlock playback.");
                return;
            }
            Err(e) => {
                self.show_toast(format!("Decrypt error: {e}"));
                return;
            }
        };

        // Start 60s background Auto-Lock monitor (also runs immediate pre-flight check).
        self.monitor
            .start(session.id, payload.url.clone(), payload.deadline_utc);

        if let Some(mpv_path) = &self.tools.mpv_path {
            if let Err(err) = self.player.start_mpv(
                mpv_path,
                payload.url,
                session.last_position_secs,
                speed,
                volume,
                !self.temp_share_enabled,
            ) {
                self.show_toast(err);
            }
        }
        self.play_passphrase_input.clear();
    }

    pub fn stop_playback(&mut self) {
        self.flush_progress();
        self.player.stop();
        self.monitor.stop();
    }

    #[allow(dead_code)]
    pub fn trigger_manual_link_check(&mut self) {
        if self.player.snapshot.is_demo {
            return;
        }
        self.monitor.check_now();
    }

    #[allow(dead_code)]
    pub fn set_playback_speed(&mut self, speed: f64) {
        self.player.snapshot.speed = speed;
        self.player.send(PlayerCommand::SetSpeed(speed));
        let _ = self.db.set_setting(SETTING_LAST_SPEED, &format!("{speed}"));
    }

    pub fn set_playback_volume(&mut self, vol: f64) {
        let v = vol.clamp(0.0, 100.0);
        self.player.snapshot.volume = v;
        self.player.send(PlayerCommand::SetVolume(v));
        let _ = self.db.set_setting(SETTING_LAST_VOLUME, &format!("{v:.0}"));
    }

    #[allow(dead_code)]
    pub fn mark_session_completed(&mut self, id: i64) {
        let _ = self.db.mark_completed(id);
        self.refresh_from_db();
        self.show_toast("Session marked as Completed!");
    }

    pub fn delete_session(&mut self, id: i64) {
        if self.active_session_id == Some(id) {
            self.stop_playback();
            self.active_session_id = None;
        }
        let _ = self.db.delete_session(id);
        self.refresh_from_db();
    }

    // -------------------------------------------------------------------------
    // Admin Mode Actions
    // -------------------------------------------------------------------------

    pub fn try_unlock_admin(&mut self) {
        match self.db.verify_admin_pin(&self.admin_pin_input) {
            Ok(true) => {
                self.admin_unlocked = true;
                self.admin_pin_error.clear();
                self.admin_pin_input.clear();
            }
            Ok(false) => {
                self.admin_pin_error = "Incorrect Admin PIN.".to_string();
            }
            Err(e) => {
                self.admin_pin_error = format!("DB error: {e}");
            }
        }
    }

    pub fn handle_generate_session_code(&mut self, also_add_to_library: bool) {
        let title = self.admin_title.trim().to_string();
        let url = self.admin_url.trim().to_string();
        if title.is_empty() || url.is_empty() {
            self.admin_status = "Both title and video URL are required.".to_string();
            self.admin_status_is_error = true;
            return;
        }

        let deadline_utc = if self.admin_deadline.trim().is_empty() {
            None
        } else {
            match NaiveDateTime::parse_from_str(self.admin_deadline.trim(), "%Y-%m-%d %H:%M") {
                Ok(naive) => Some(DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc)),
                Err(_) => {
                    self.admin_status =
                        "Invalid deadline format. Use YYYY-MM-DD HH:MM (UTC).".to_string();
                    self.admin_status_is_error = true;
                    return;
                }
            }
        };

        let payload = SessionPayload {
            title: title.clone(),
            url,
            deadline_utc,
        };
        let passphrase = if self.admin_passphrase.trim().is_empty() {
            None
        } else {
            Some(self.admin_passphrase.trim())
        };

        match crypto::encrypt_session_code(&payload, passphrase) {
            Ok(code) => {
                self.generated_session_code = code.clone();
                self.admin_url.clear(); // clear raw URL from UI input immediately
                if also_add_to_library {
                    if let Err(e) = self.db.add_session(&title, &code, deadline_utc) {
                        self.admin_status = format!("Code generated, but DB save failed: {e}");
                        self.admin_status_is_error = true;
                        return;
                    }
                    self.refresh_from_db();
                    self.admin_status = "Encrypted Session Code generated and added to Library."
                        .to_string();
                } else {
                    self.admin_status =
                        "Encrypted Session Code generated! Raw URL cleared from input."
                            .to_string();
                }
                self.admin_status_is_error = false;
            }
            Err(e) => {
                self.admin_status = format!("Encryption failed: {e}");
                self.admin_status_is_error = true;
            }
        }
    }

    pub fn handle_change_admin_pin(&mut self) {
        let pin = self.admin_new_pin.trim().to_string();
        if pin.len() < 4 {
            self.admin_pin_change_msg = "PIN must be at least 4 characters.".to_string();
            return;
        }
        match self.db.set_admin_pin(&pin) {
            Ok(()) => {
                self.admin_new_pin.clear();
                self.admin_pin_change_msg = "Admin PIN updated (stored as salted SHA-256).".to_string();
            }
            Err(e) => {
                self.admin_pin_change_msg = format!("Failed to update PIN: {e}");
            }
        }
    }

    pub fn handle_export_catalog_json(&mut self) {
        #[derive(serde::Serialize)]
        struct CatalogEntry {
            title: String,
            session_code: String,
            deadline_utc: Option<DateTime<Utc>>,
        }
        let entries: Vec<CatalogEntry> = self
            .sessions
            .iter()
            .map(|s| CatalogEntry {
                title: s.title.clone(),
                session_code: s.encrypted_payload.clone(),
                deadline_utc: s.deadline_utc,
            })
            .collect();
        let dir = std::path::PathBuf::from("exports");
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.admin_status = format!("Failed to create exports folder: {e}");
            self.admin_status_is_error = true;
            return;
        }
        let path = dir.join("the-magic-box-catalog.json");
        match serde_json::to_string_pretty(&entries)
            .map_err(|e| e.to_string())
            .and_then(|json| std::fs::write(&path, json).map_err(|e| e.to_string()))
        {
            Ok(()) => {
                self.admin_status = format!("Exported {} session(s) to {}", entries.len(), path.display());
                self.admin_status_is_error = false;
            }
            Err(e) => {
                self.admin_status = format!("Catalog export failed: {e}");
                self.admin_status_is_error = true;
            }
        }
    }

    pub fn handle_import_catalog_json(&mut self) {
        #[derive(serde::Deserialize)]
        struct CatalogEntry {
            title: String,
            session_code: String,
            deadline_utc: Option<DateTime<Utc>>,
        }
        let path = std::path::PathBuf::from("exports").join("the-magic-box-catalog.json");
        let raw = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                self.admin_status = format!("Could not read {}: {e}", path.display());
                self.admin_status_is_error = true;
                return;
            }
        };
        let entries: Vec<CatalogEntry> = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => {
                self.admin_status = format!("Invalid catalog JSON: {e}");
                self.admin_status_is_error = true;
                return;
            }
        };
        let mut added = 0usize;
        let mut skipped = 0usize;
        for entry in entries {
            if self.db.session_title_exists(&entry.title).unwrap_or(false) {
                skipped += 1;
                continue;
            }
            if self
                .db
                .add_session(&entry.title, &entry.session_code, entry.deadline_utc)
                .is_ok()
            {
                added += 1;
            }
        }
        self.refresh_from_db();
        self.admin_status = format!("Catalog import: {added} added, {skipped} already imported.");
        self.admin_status_is_error = false;
    }

    // -------------------------------------------------------------------------
    // Background Polling & Progress Persistence
    // -------------------------------------------------------------------------

    fn flush_progress(&mut self) {
        let Some(session_id) = self.active_session_id else {
            self.pending_watched_secs = 0.0;
            return;
        };
        if !self.player.snapshot.is_active && self.pending_watched_secs <= 0.0 {
            return;
        }
        let today = Utc::now().date_naive();
        let _ = self.db.update_progress(
            session_id,
            self.player.snapshot.position_secs,
            self.player.snapshot.duration_secs,
            self.pending_watched_secs,
            today,
        );
        self.pending_watched_secs = 0.0;
        self.last_db_flush = Instant::now();
        self.refresh_from_db();
    }

    fn poll_background(&mut self) {
        let delta = self.player.poll();
        if delta > 0.0 {
            self.pending_watched_secs += delta;
        }

        if self.last_db_flush.elapsed() >= Duration::from_secs(5)
            && self.pending_watched_secs > 0.5
        {
            self.flush_progress();
        }

        let mut sweep_events = Vec::new();
        while let Ok(ev) = self.sweep_rx.try_recv() {
            sweep_events.push(ev);
        }
        for ev in sweep_events {
            self.handle_monitor_event(ev, true);
        }

        for ev in self.monitor.poll() {
            self.handle_monitor_event(ev, false);
        }
    }

    fn handle_monitor_event(&mut self, ev: MonitorEvent, from_sweep: bool) {
        match ev {
            MonitorEvent::Available { session_id } => {
                self.checking_session_ids.remove(&session_id);
                if let Ok(true) = self.db.unlock_session(session_id) {
                    self.show_toast("Session unlocked — video is accessible again.");
                    self.refresh_from_db();
                }
                if self.active_session_id == Some(session_id) {
                    self.network_warning = None;
                }
            }
            MonitorEvent::NetworkWarning { session_id, reason } => {
                self.checking_session_ids.remove(&session_id);
                if !from_sweep && self.active_session_id == Some(session_id) {
                    self.network_warning = Some(reason);
                    self.player.send(PlayerCommand::SetPaused(true));
                }
            }
            MonitorEvent::LinkUnavailable { session_id, reason } => {
                self.checking_session_ids.remove(&session_id);
                let _ = self.db.lock_session(session_id);
                if self.active_session_id == Some(session_id) && self.player.snapshot.is_active {
                    // Stop mpv but keep the monitor alive so it auto-unlocks if the video returns.
                    self.flush_progress();
                    self.player.stop();
                    self.show_toast(format!("Session Locked: {reason}"));
                }
                self.refresh_from_db();
            }
        }
    }
}

impl eframe::App for FocusLockApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_background();

        // Request steady repainting when playback is active so timer/seek stay fluid.
        if self.player.snapshot.is_active && !self.player.snapshot.paused {
            ui.ctx().request_repaint_after(Duration::from_millis(120));
        }

        egui::Panel::top("magicbox_topbar").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let brand_text = RichText::new("The Magic Box")
                    .strong()
                    .size(19.0)
                    .color(Color32::WHITE);
                let brand_resp = ui
                    .add(egui::Button::new(brand_text).frame(false))
                    .on_hover_text(if self.active_tab == AppTab::Admin {
                        "Back to Library"
                    } else {
                        "Open Admin"
                    });
                if brand_resp.clicked() {
                    self.active_tab = match self.active_tab {
                        AppTab::Library => AppTab::Admin,
                        AppTab::Admin => AppTab::Library,
                    };
                }
            });
            ui.add_space(6.0);
        });

        if let Some((msg, when)) = &self.toast_message {
            if when.elapsed() < Duration::from_secs(6) {
                egui::Panel::bottom("magicbox_toast").show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(msg).size(12.0).color(ui::ACCENT_OK));
                    });
                });
            } else {
                self.toast_message = None;
            }
        }

        egui::CentralPanel::default().show(ui, |ui| match self.active_tab {
            AppTab::Library => ui::library::show(self, ui),
            AppTab::Admin => ui::admin::show(self, ui),
        });
    }
}
