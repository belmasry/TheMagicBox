use egui::{Color32, RichText, Ui};

use crate::app::FocusLockApp;
use crate::ui::{card_frame, ACCENT_LOCKED, ACCENT_OK, ACCENT_PRIMARY, TEXT_MUTED};

pub fn show(app: &mut FocusLockApp, ui: &mut Ui) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            show_inner(app, ui);
        });
}

fn show_inner(app: &mut FocusLockApp, ui: &mut Ui) {
    if !app.admin_unlocked {
        ui.add_space(24.0);
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Admin Mode (PIN Protected)");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Back to Library").clicked() {
                        app.active_tab = crate::models::AppTab::Library;
                    }
                });
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new("Enter the instructor PIN to access Admin Mode.")
                    .size(12.5)
                    .color(TEXT_MUTED),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut app.admin_pin_input)
                        .password(true)
                        .hint_text("PIN")
                        .desired_width(140.0),
                );
                let submit = ui.button(RichText::new("Unlock Admin").strong()).clicked()
                    || (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                if submit {
                    app.try_unlock_admin();
                }
            });
            if !app.admin_pin_error.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new(&app.admin_pin_error).size(12.0).color(ACCENT_LOCKED));
            }
        });
        return;
    }

    ui.horizontal(|ui| {
        ui.heading("Instructor Vault");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Back to Library").clicked() {
                app.active_tab = crate::models::AppTab::Library;
            }
            if ui.button("Lock Admin").clicked() {
                app.admin_unlocked = false;
                app.admin_pin_input.clear();
                app.generated_session_code.clear();
            }
        });
    });
    ui.add_space(10.0);

    // Step 1: Encrypt Link -> FL1: Session Code
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Step 1")
                    .strong()
                    .color(ACCENT_PRIMARY)
                    .size(13.0),
            );
            ui.label(RichText::new("Encrypt Video Link into FL1: Session Code").strong().size(15.0));
        });
        ui.label(
            RichText::new("Raw video URLs are encrypted with AES-256-GCM and cleared from the input immediately.")
                .size(12.0)
                .color(TEXT_MUTED),
        );
        ui.add_space(10.0);

        egui::Grid::new("admin_step1_grid")
            .num_columns(2)
            .spacing([12.0, 10.0])
            .show(ui, |ui| {
                ui.label("Session Title:");
                ui.add(
                    egui::TextEdit::singleline(&mut app.admin_title)
                        .hint_text("e.g., Week 3: Traits & Generics")
                        .desired_width(400.0),
                );
                ui.end_row();

                ui.label("Unlisted Video URL:");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut app.admin_url)
                            .password(true)
                            .hint_text("https://... (never stored in plaintext)")
                            .desired_width(325.0),
                    );
                    if ui.button("Paste").clicked() {
                        match crate::ui::read_clipboard_text() {
                            Ok(text) => {
                                app.admin_url = text.trim().to_string();
                                app.admin_status = "Pasted URL from clipboard.".to_string();
                                app.admin_status_is_error = false;
                            }
                            Err(e) => {
                                app.admin_status = e;
                                app.admin_status_is_error = true;
                            }
                        }
                    }
                });
                ui.end_row();

                ui.label("Deadline (Optional UTC):");
                ui.add(
                    egui::TextEdit::singleline(&mut app.admin_deadline)
                        .hint_text("YYYY-MM-DD HH:MM")
                        .desired_width(220.0),
                );
                ui.end_row();

                ui.label("Cohort Passphrase (Opt.):");
                ui.add(
                    egui::TextEdit::singleline(&mut app.admin_passphrase)
                        .password(true)
                        .hint_text("Leave blank for plug-and-play app key")
                        .desired_width(280.0),
                );
                ui.end_row();
            });

        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if ui
                .button(RichText::new("Encrypt & Generate Code").strong())
                .clicked()
            {
                app.handle_generate_session_code(false);
            }
            if ui
                .button(RichText::new("Generate + Add to Library").color(ACCENT_PRIMARY))
                .clicked()
            {
                app.handle_generate_session_code(true);
            }
        });

        if !app.admin_status.is_empty() {
            ui.add_space(6.0);
            let color = if app.admin_status_is_error {
                ACCENT_LOCKED
            } else {
                ACCENT_OK
            };
            ui.label(RichText::new(&app.admin_status).size(12.0).color(color));
        }
    });

    ui.add_space(12.0);

    // Step 2: Copy Code + Change Admin PIN
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Step 2")
                    .strong()
                    .color(ACCENT_PRIMARY)
                    .size(13.0),
            );
            ui.label(RichText::new("Share Session Code & Manage PIN").strong().size(15.0));
        });
        ui.add_space(8.0);

        if app.generated_session_code.is_empty() {
            ui.label(
                RichText::new("Generate a Session Code in Step 1 to copy and share it with students.")
                    .size(12.0)
                    .color(TEXT_MUTED),
            );
        } else {
            ui.add(
                egui::TextEdit::multiline(&mut app.generated_session_code.clone())
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .font(egui::TextStyle::Monospace),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(RichText::new("Copy Session Code").strong()).clicked() {
                    ui.ctx().copy_text(app.generated_session_code.clone());
                    app.admin_status = "Copied opaque Session Code to clipboard.".to_string();
                    app.admin_status_is_error = false;
                }
                ui.label(
                    RichText::new("AES-256-GCM + Base64 • Raw URL is NOT included")
                        .size(11.0)
                        .color(TEXT_MUTED),
                );
            });
        }

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);

        ui.horizontal(|ui| {
            ui.label(RichText::new("Temporary Screen-Share:").strong().size(13.5));
            let share_label = if app.temp_share_enabled {
                "Temp Share: ON (Shield OFF)"
            } else {
                "Temp Share: OFF (Shield ON)"
            };
            let share_color = if app.temp_share_enabled {
                crate::ui::ACCENT_WARN
            } else {
                ACCENT_OK
            };
            if ui
                .button(RichText::new(share_label).strong().color(share_color))
                .clicked()
            {
                app.toggle_temp_share();
            }
        });

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);

        ui.label(RichText::new("Change Admin PIN").strong().size(13.5));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.admin_new_pin)
                    .password(true)
                    .hint_text("New PIN (min 4 chars)")
                    .desired_width(180.0),
            );
            if ui.button("Update PIN").clicked() {
                app.handle_change_admin_pin();
            }
        });
        if !app.admin_pin_change_msg.is_empty() {
            ui.add_space(4.0);
            ui.label(
                RichText::new(&app.admin_pin_change_msg)
                    .size(12.0)
                    .color(Color32::from_rgb(125, 211, 252)),
            );
        }
    });

    ui.add_space(12.0);

    // Optional JSON catalog manifest export/import (no embedded list).
    card_frame().show(ui, |ui| {
        ui.label(RichText::new("Catalog Manifest (Optional JSON)").strong().size(14.0));
        ui.label(
            RichText::new(
                "Saves/loads exports/the-magic-box-catalog.json containing only opaque FL1: codes. Zero-key student distribution requires a server-side broker.",
            )
            .size(11.5)
            .color(TEXT_MUTED),
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Export Catalog JSON").clicked() {
                app.handle_export_catalog_json();
            }
            if ui.button("Import Catalog JSON").clicked() {
                app.handle_import_catalog_json();
            }
        });
    });
}
