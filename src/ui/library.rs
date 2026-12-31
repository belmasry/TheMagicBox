use egui::{Color32, CornerRadius, Margin, RichText, Stroke, Ui};

use crate::app::FocusLockApp;
use crate::models::SessionStatus;
use crate::player::{WINGET_INSTALL_MPV, WINGET_INSTALL_YTDLP};
use crate::ui::{card_frame, status_badge, ACCENT_OK, ACCENT_WARN, TEXT_MUTED};

pub fn show(app: &mut FocusLockApp, ui: &mut Ui) {
    // Dependency health banner (non-blocking).
    if !app.tools.is_complete() {
        egui::Frame::new()
            .fill(Color32::from_rgba_unmultiplied(245, 158, 11, 24))
            .stroke(Stroke::new(1.0, ACCENT_WARN))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("Demo Mode Available — Missing external tool(s):")
                            .strong()
                            .color(ACCENT_WARN),
                    );
                    if app.tools.mpv_path.is_none() {
                        ui.label(RichText::new("mpv.exe").monospace().color(Color32::WHITE));
                    }
                    if app.tools.ytdlp_path.is_none() {
                        ui.label(RichText::new("yt-dlp.exe").monospace().color(Color32::WHITE));
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "Place binaries in ./bin/ next to the-magic-box.exe, or install via winget:",
                    )
                    .size(12.0)
                    .color(TEXT_MUTED),
                );
                ui.horizontal(|ui| {
                    ui.code(WINGET_INSTALL_YTDLP);
                    if ui.small_button("Copy").clicked() {
                        ui.ctx().copy_text(WINGET_INSTALL_YTDLP.to_string());
                    }
                    ui.add_space(12.0);
                    ui.code(WINGET_INSTALL_MPV);
                    if ui.small_button("Copy").clicked() {
                        ui.ctx().copy_text(WINGET_INSTALL_MPV.to_string());
                    }
                });
            });
        ui.add_space(12.0);
    }

    // Import Session Code card.
    card_frame().show(ui, |ui| {
        ui.label(RichText::new("Import Encrypted Session Code").strong().size(15.0));
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.import_code_input)
                    .hint_text("FL1:...")
                    .desired_width(370.0),
            );
            if ui.button("Paste").clicked() {
                match crate::ui::read_clipboard_text() {
                    Ok(text) => {
                        app.import_code_input = text.trim().to_string();
                        app.import_needs_passphrase =
                            crate::crypto::requires_passphrase(&app.import_code_input)
                                .unwrap_or(false);
                        app.import_feedback = "Pasted Session Code from clipboard.".to_string();
                        app.import_is_error = false;
                    }
                    Err(e) => {
                        app.import_feedback = e;
                        app.import_is_error = true;
                    }
                }
            }
            if app.import_needs_passphrase {
                ui.add(
                    egui::TextEdit::singleline(&mut app.import_passphrase_input)
                        .password(true)
                        .hint_text("Cohort passphrase")
                        .desired_width(160.0),
                );
            }
            if ui
                .button(RichText::new("Import Session").strong())
                .clicked()
            {
                app.handle_import_session_code();
            }
        });

        if !app.import_feedback.is_empty() {
            ui.add_space(4.0);
            let color = if app.import_is_error {
                Color32::from_rgb(248, 113, 113)
            } else {
                ACCENT_OK
            };
            ui.label(RichText::new(&app.import_feedback).size(12.0).color(color));
        }
    });

    // Compact active-playback strip (native mpv window status — no separate Player tab).
    if app.player.snapshot.is_active {
        if let Some(active_id) = app.active_session_id {
            if let Some(active_sess) = app.sessions.iter().find(|s| s.id == active_id).cloned() {
                let status_str = if app.player.snapshot.paused {
                    "Paused"
                } else {
                    "Playing"
                };
                let mode_str = if app.player.snapshot.is_demo {
                    "Demo Mode".to_string()
                } else {
                    app.player.snapshot.capture_shield_note.clone()
                };
                ui.add_space(10.0);
                card_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("Active: {} ({})", active_sess.title, status_str))
                                .strong()
                                .color(ACCENT_OK),
                        );
                        ui.label(RichText::new(mode_str).size(12.0).color(TEXT_MUTED));
                    });
                });
            }
        }
    }

    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.heading("Your Course Library");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(format!("{} session(s)", app.sessions.len()))
                    .size(12.0)
                    .color(TEXT_MUTED),
            );
        });
    });
    ui.add_space(6.0);

    if app.sessions.is_empty() {
        card_frame().show(ui, |ui| {
            ui.label(
                RichText::new("No sessions yet. Paste and import a Session Code above to get started.")
                    .color(TEXT_MUTED),
            );
        });
        return;
    }

    let sessions = app.sessions.clone();
    let active_id = app.active_session_id;
    let player_active = app.player.snapshot.is_active;
    let checking_ids = app.checking_session_ids.clone();

    let mut play_req: Option<i64> = None;
    let mut reload_req: Option<i64> = None;
    let mut copy_code_req: Option<String> = None;
    let mut delete_req: Option<i64> = None;

    egui::ScrollArea::vertical().show(ui, |ui| {
        for session in sessions {
            let is_this_active = player_active && active_id == Some(session.id);
            let is_checking = checking_ids.contains(&session.id);

            card_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&session.title).strong().size(15.0));
                    status_badge(ui, session.status);

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Delete").clicked() {
                            delete_req = Some(session.id);
                        }
                        if ui.button("Copy Code").clicked() {
                            copy_code_req = Some(session.encrypted_payload.clone());
                        }

                        match session.status {
                            SessionStatus::Locked => {
                                let label = if is_checking { "Checking..." } else { "Reload" };
                                if ui
                                    .add_enabled(!is_checking, egui::Button::new(label))
                                    .clicked()
                                {
                                    reload_req = Some(session.id);
                                }
                            }
                            SessionStatus::Unlocked | SessionStatus::Completed => {
                                let label = if is_this_active { "Playing" } else { "Play" };
                                if ui
                                    .button(
                                        RichText::new(label)
                                            .strong()
                                            .color(if is_this_active {
                                                ACCENT_OK
                                            } else {
                                                Color32::WHITE
                                            }),
                                    )
                                    .clicked()
                                {
                                    play_req = Some(session.id);
                                }
                            }
                        }
                    });
                });
            });
            ui.add_space(6.0);
        }
    });

    if let Some(code) = copy_code_req {
        ui.ctx().copy_text(code);
        app.import_feedback = "Copied encrypted FL1: Session Code to clipboard.".to_string();
        app.import_is_error = false;
    }
    if let Some(id) = play_req {
        app.open_session(id, !app.tools.has_playback_tools());
    }
    if let Some(id) = reload_req {
        app.reload_session_availability(id, true);
    }
    if let Some(id) = delete_req {
        app.delete_session(id);
    }
}
