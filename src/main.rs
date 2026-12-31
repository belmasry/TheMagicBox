#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod crypto;
mod db;
mod models;
mod monitor;
mod player;
mod ui;

use std::path::PathBuf;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::app::FocusLockApp;
use crate::db::Database;

fn parse_profile_name() -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    for i in 1..args.len() {
        if args[i] == "--profile" {
            if let Some(val) = args.get(i + 1) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return Some(sanitize_profile(trimmed));
                }
            }
        } else if let Some(val) = args[i].strip_prefix("--profile=") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(sanitize_profile(trimmed));
            }
        }
    }
    std::env::var("MAGICBOX_PROFILE")
        .or_else(|_| std::env::var("LIFETV_PROFILE"))
        .or_else(|_| std::env::var("FOCUSLOCK_PROFILE"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| sanitize_profile(&s))
}

fn sanitize_profile(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
}

fn default_db_path() -> PathBuf {
    let db_filename = match parse_profile_name() {
        Some(profile) if !profile.is_empty() => format!("the-magic-box-{profile}.db"),
        _ => "focuslock.db".to_string(),
    };
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(local_app_data);
        let legacy_focus = base.join("FocusLock").join("focuslock.db");
        let legacy_lifetv = base.join("LifeTV").join("focuslock.db");
        if db_filename == "focuslock.db" {
            if legacy_lifetv.exists() {
                return legacy_lifetv;
            }
            if legacy_focus.exists() {
                return legacy_focus;
            }
        }
        base.join("TheMagicBox").join(db_filename)
    } else {
        PathBuf::from(db_filename)
    }
}

fn apply_main_window_shield(cc: &eframe::CreationContext<'_>) -> (Option<isize>, String) {
    match cc.window_handle() {
        Ok(handle) => match handle.as_raw() {
            RawWindowHandle::Win32(win32) => {
                let hwnd = win32.hwnd.get() as isize;
                match player::apply_capture_shield_hwnd(hwnd) {
                    Ok(()) => (Some(hwnd), "Shield: ON (WDA_EXCLUDEFROMCAPTURE)".to_string()),
                    Err(e) => (Some(hwnd), format!("Shield: Fallback ({e})")),
                }
            }
            _ => (None, "Shield: Unavailable (non-Win32 handle)".to_string()),
        },
        Err(_) => (None, "Shield: Unavailable".to_string()),
    }
}

fn main() -> eframe::Result {
    let db_path = default_db_path();
    let db = Database::open(&db_path).expect("Failed to open The Magic Box SQLite database");

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("The Magic Box")
            .with_inner_size([1080.0, 720.0])
            .with_min_inner_size([840.0, 560.0]),
        ..Default::default()
    };

    eframe::run_native(
        "The Magic Box",
        native_options,
        Box::new(move |cc| {
            ui::apply_theme(&cc.egui_ctx);
            let (main_hwnd, shield_status) = apply_main_window_shield(cc);
            Ok(Box::new(FocusLockApp::new(db, main_hwnd, shield_status)))
        }),
    )
}
