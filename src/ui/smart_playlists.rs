//! Apple Music-style Smart Playlists page: rule builder, live matching track table,
//! DJ Mix harmonic ordering, YTM playlist mirror sync, and Google Takeout importer.

use egui::{RichText, Ui, vec2};

use super::pages::{setting_row, settings_card};
use super::widgets::{self, pill};
use super::App;
use crate::audio::dj::order_for_dj_mix;
use crate::backend::Req;
use crate::library_db::{TrackRecord, TrackRecordExt, now_unix};
use crate::smart_playlist::{Rule, RuleField, RuleOp, SmartPlaylist, SortBy, evaluate, format_date};
use crate::theme::{self, icon};

#[derive(Default)]
pub struct SmartPlaylistsState {
    pub playlists: Vec<SmartPlaylist>,
    pub selected_id: Option<String>,
    pub editing: Option<SmartPlaylist>,
    pub cached_tracks: Vec<TrackRecord>,
    pub last_refresh: f64,
    pub dirty: bool,
    pub dj_order_preview: bool,
}

impl SmartPlaylistsState {
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn ensure_loaded(&mut self, db: &crate::library_db::LibraryDb, now: f64) {
        if self.dirty || self.playlists.is_empty() || now - self.last_refresh > 5.0 {
            self.playlists = db.list_smart_playlists().unwrap_or_default();
            self.cached_tracks = db.all_tracks().unwrap_or_default();
            if self.selected_id.is_none() || !self.playlists.iter().any(|p| Some(&p.id) == self.selected_id.as_ref()) {
                self.selected_id = self.playlists.first().map(|p| p.id.clone());
            }
            self.last_refresh = now;
            self.dirty = false;
        }
    }
}

pub fn page(app: &mut App, ui: &mut Ui, now: f64) {
    app.smart_ui.ensure_loaded(&app.library_db, now);
    let accent = app.accent_color();
    let avail = ui.available_width();
    let w = avail.min(1120.0);

    ui.horizontal(|ui| {
        ui.add_space(((avail - w) / 2.0).max(0.0));
        ui.vertical(|ui| {
            ui.set_width(w);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(crate::tr!("smart-title")).font(theme::bold(30.0)).color(theme::text()));
                    ui.label(
                        RichText::new(crate::tr!("smart-subtitle", count = app.smart_ui.cached_tracks.len()))
                            .font(theme::regular(13.5))
                            .color(theme::text_dim()),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if pill(ui, crate::tr!("smart-new"), Some(icon::SPARKLES), true).clicked() {
                        let ts = now_unix();
                        let sp = SmartPlaylist {
                            id: format!("sp-{}", uuid::Uuid::new_v4()),
                            name: crate::tr!("smart-default-name").to_owned(),
                            match_all: true,
                            rules: vec![Rule {
                                field: RuleField::LikedDate,
                                op: RuleOp::Between,
                                value: "2025-01-01".to_owned(),
                                value2: format_date(ts),
                            }],
                            sort_by: SortBy::LikedDate,
                            sort_desc: true,
                            limit: None,
                            ytm_mirror_playlist_id: None,
                            created_at: ts,
                            updated_at: ts,
                        };
                        app.smart_ui.editing = Some(sp);
                    }
                });
            });
            ui.add_space(14.0);

            // ---- Smart Playlist selector chips
            let mut pick_id: Option<String> = None;
            ui.horizontal_wrapped(|ui| {
                for sp in &app.smart_ui.playlists {
                    let active = app.smart_ui.selected_id.as_deref() == Some(sp.id.as_str());
                    if widgets::chip(ui, &sp.name, active).clicked() {
                        pick_id = Some(sp.id.clone());
                    }
                }
            });
            if let Some(id) = pick_id {
                app.smart_ui.selected_id = Some(id);
                app.smart_ui.editing = None;
            }
            ui.add_space(14.0);

            // ---- Rule editor (when creating or editing)
            if app.smart_ui.editing.is_some() {
                render_editor(app, ui);
                ui.add_space(16.0);
            }

            // ---- Active Smart Playlist view
            let active_sp = app
                .smart_ui
                .editing
                .clone()
                .or_else(|| {
                    let sel = app.smart_ui.selected_id.as_deref()?;
                    app.smart_ui.playlists.iter().find(|p| p.id == sel).cloned()
                });

            if let Some(sp) = active_sp {
                let mut matched = evaluate(&sp, &app.smart_ui.cached_tracks, now_unix());
                if app.smart_ui.dj_order_preview {
                    matched = order_for_dj_mix(&matched);
                }
                let playable: Vec<crate::model::Track> = matched.iter().map(TrackRecord::to_track).collect();

                settings_card(ui, |ui| {
                    ui.add_space(10.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(&sp.name).font(theme::bold(20.0)).color(theme::text()));
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(crate::tr!("smart-matched-count", count = matched.len()))
                                .font(theme::regular(13.5))
                                .color(theme::text_dim()),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if app.smart_ui.editing.is_none() {
                                if pill(ui, crate::tr!("smart-delete"), None, false).clicked() {
                                    let _ = app.library_db.delete_smart_playlist(&sp.id);
                                    app.smart_ui.selected_id = None;
                                    app.smart_ui.mark_dirty();
                                }
                                ui.add_space(6.0);
                                if pill(ui, crate::tr!("smart-edit-rules"), None, false).clicked() {
                                    app.smart_ui.editing = Some(sp.clone());
                                }
                                ui.add_space(6.0);
                            }
                            if app.logged_in && !playable.is_empty() && pill(ui, crate::tr!("smart-sync-ytm"), Some(icon::UPLOAD), false).clicked() {
                                let ids: Vec<String> = playable.iter().map(|t| t.id.clone()).collect();
                                app.backend.request(Req::CreatePlaylist { title: sp.name.clone(), video_ids: ids });
                                app.toast(crate::tr!("smart-sync-started", name = sp.name.as_str()));
                            }
                            ui.add_space(6.0);
                            if widgets::chip(ui, crate::tr!("smart-dj-order"), app.smart_ui.dj_order_preview).clicked() {
                                app.smart_ui.dj_order_preview = !app.smart_ui.dj_order_preview;
                            }
                            ui.add_space(6.0);
                            if !playable.is_empty() && pill(ui, crate::tr!("ui-play"), Some(icon::PLAY), true).clicked() {
                                app.play_list(playable.clone(), 0);
                            }
                        });
                    });
                    ui.add_space(10.0);

                    if matched.is_empty() {
                        ui.label(RichText::new(crate::tr!("smart-no-matches")).font(theme::regular(13.5)).color(theme::text_dim()));
                    } else {
                        let mut play_idx: Option<usize> = None;
                        for (i, rec) in matched.iter().enumerate().take(200) {
                            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), egui::Sense::click());
                            let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
                            if h > 0.0 {
                                ui.painter().rect_filled(rect, 8.0, theme::glass(0.06 * h));
                            }
                            let mut meta_parts = vec![rec.artist.clone()];
                            if let Some(ts) = rec.liked_at {
                                meta_parts.push(crate::tr!("smart-liked-on", date = format_date(ts)));
                            }
                            if rec.play_count > 0 {
                                meta_parts.push(crate::tr!("smart-plays", count = rec.play_count));
                            }
                            if let Some(bpm) = rec.bpm {
                                let key = rec.musical_key.as_deref().unwrap_or("");
                                if !key.is_empty() {
                                    meta_parts.push(format!("{bpm:.0} BPM · {key}"));
                                } else {
                                    meta_parts.push(format!("{bpm:.0} BPM"));
                                }
                            }
                            if rec.is_upload {
                                meta_parts.push(crate::tr!("smart-upload-badge").to_owned());
                            }
                            let right_meta = meta_parts.join(" · ");
                            widgets::text_at(ui, egui::pos2(rect.left() + 10.0, rect.top() + 5.0), &rec.title, theme::semibold(14.0), theme::text(), rect.width() - 24.0);
                            widgets::text_at(ui, egui::pos2(rect.left() + 10.0, rect.top() + 24.0), &right_meta, theme::regular(12.0), theme::text_dim(), rect.width() - 24.0);
                            if resp.clicked() {
                                play_idx = Some(i);
                            }
                        }
                        if let Some(i) = play_idx {
                            app.play_list(playable, i);
                        }
                    }
                    ui.add_space(10.0);
                });
            }

            ui.add_space(18.0);
            // ---- Google Takeout & Historical Metadata Backfill card
            settings_card(ui, |ui| {
                ui.add_space(10.0);
                ui.label(RichText::new(crate::tr!("smart-takeout-title")).font(theme::bold(16.0)).color(accent));
                setting_row(ui, crate::tr!("smart-takeout-likes"), Some(crate::tr!("smart-takeout-likes-desc")), |ui| {
                    if pill(ui, crate::tr!("smart-import-csv"), Some(icon::FOLDER_OPEN), false).clicked()
                        && let Some(path) = rfd::FileDialog::new().add_filter("CSV", &["csv"]).pick_file()
                    {
                        match app.library_db.import_takeout_liked_csv(&path) {
                            Ok(stats) => {
                                app.smart_ui.mark_dirty();
                                app.toast(crate::tr!("smart-takeout-likes-done", count = stats.likes_imported));
                            }
                            Err(e) => app.toast(format!("{e:#}")),
                        }
                    }
                });
                setting_row(ui, crate::tr!("smart-takeout-history"), Some(crate::tr!("smart-takeout-history-desc")), |ui| {
                    if pill(ui, crate::tr!("smart-import-json"), Some(icon::FOLDER_OPEN), false).clicked()
                        && let Some(path) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file()
                    {
                        match app.library_db.import_takeout_watch_history_json(&path) {
                            Ok(stats) => {
                                app.smart_ui.mark_dirty();
                                app.toast(crate::tr!("smart-takeout-history-done", count = stats.plays_imported));
                            }
                            Err(e) => app.toast(format!("{e:#}")),
                        }
                    }
                });
                setting_row(ui, crate::tr!("smart-ios-sync"), Some(crate::tr!("smart-ios-sync-desc")), |ui| {
                    ui.horizontal(|ui| {
                        if pill(ui, crate::tr!("smart-sync-export"), Some(icon::UPLOAD), false).clicked()
                            && let Some(path) = rfd::FileDialog::new().set_file_name("ytm-rs-sync.json").add_filter("JSON", &["json"]).save_file()
                        {
                            match app.library_db.export_sync_snapshot().and_then(|s| Ok(serde_json::to_string_pretty(&s)?)) {
                                Ok(json) => match std::fs::write(&path, json) {
                                    Ok(()) => app.toast(crate::tr!("smart-sync-exported")),
                                    Err(e) => app.toast(format!("{e:#}")),
                                },
                                Err(e) => app.toast(format!("{e:#}")),
                            }
                        }
                        ui.add_space(6.0);
                        if pill(ui, crate::tr!("smart-sync-import"), Some(icon::FOLDER_OPEN), false).clicked()
                            && let Some(path) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file()
                        {
                            match std::fs::read_to_string(&path)
                                .map_err(anyhow::Error::from)
                                .and_then(|s| Ok(serde_json::from_str::<crate::library_db::SyncSnapshot>(&s)?))
                                .and_then(|snap| app.library_db.merge_sync_snapshot(&snap))
                            {
                                Ok(n) => {
                                    app.folders_cache = app.library_db.list_folders().unwrap_or_default();
                                    app.smart_ui.mark_dirty();
                                    app.toast(crate::tr!("smart-sync-imported", count = n));
                                }
                                Err(e) => app.toast(format!("{e:#}")),
                            }
                        }
                    });
                });
                ui.add_space(8.0);
            });
        });
    });
}

fn render_editor(app: &mut App, ui: &mut Ui) {
    let mut save = false;
    let mut cancel = false;
    if let Some(sp) = app.smart_ui.editing.as_mut() {
        settings_card(ui, |ui| {
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(crate::tr!("smart-name-label")).font(theme::semibold(13.5)).color(theme::text()));
                ui.add(egui::TextEdit::singleline(&mut sp.name).desired_width(240.0));
                ui.add_space(12.0);
                if widgets::chip(ui, crate::tr!("smart-match-all"), sp.match_all).clicked() {
                    sp.match_all = true;
                }
                if widgets::chip(ui, crate::tr!("smart-match-any"), !sp.match_all).clicked() {
                    sp.match_all = false;
                }
            });
            ui.add_space(10.0);
            let mut remove_idx: Option<usize> = None;
            let rule_count = sp.rules.len();
            for (i, rule) in sp.rules.iter_mut().enumerate() {
                ui.horizontal_wrapped(|ui| {
                    egui::ComboBox::from_id_salt(("sp-field", i))
                        .selected_text(rule.field.label())
                        .show_ui(ui, |ui| {
                            for &f in RuleField::ALL {
                                if ui.selectable_label(rule.field == f, f.label()).clicked() {
                                    rule.field = f;
                                    let ops = f.allowed_ops();
                                    if !ops.contains(&rule.op) {
                                        rule.op = ops[0];
                                    }
                                }
                            }
                        });
                    let ops = rule.field.allowed_ops();
                    egui::ComboBox::from_id_salt(("sp-op", i))
                        .selected_text(rule.op.label())
                        .show_ui(ui, |ui| {
                            for &op in ops {
                                ui.selectable_value(&mut rule.op, op, op.label());
                            }
                        });
                    if rule.op.needs_value() {
                        ui.add(egui::TextEdit::singleline(&mut rule.value).desired_width(130.0).hint_text(rule.field.default_rule().value));
                    }
                    if rule.op.needs_value2() {
                        ui.label(RichText::new("–").color(theme::text_dim()));
                        ui.add(egui::TextEdit::singleline(&mut rule.value2).desired_width(130.0).hint_text(rule.field.default_rule().value2));
                    }
                    if rule_count > 1 && pill(ui, "×", None, false).clicked() {
                        remove_idx = Some(i);
                    }
                });
                ui.add_space(4.0);
            }
            if let Some(i) = remove_idx {
                sp.rules.remove(i);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if pill(ui, crate::tr!("smart-add-rule"), None, false).clicked() {
                    sp.rules.push(Rule {
                        field: RuleField::LikedDate,
                        op: RuleOp::InLastDays,
                        value: "30".to_owned(),
                        value2: String::new(),
                    });
                }
                ui.add_space(12.0);
                ui.label(RichText::new(crate::tr!("smart-sort-by")).font(theme::regular(13.0)).color(theme::text_dim()));
                egui::ComboBox::from_id_salt("sp-sort")
                    .selected_text(sp.sort_by.label())
                    .show_ui(ui, |ui| {
                        for &s in SortBy::ALL {
                            ui.selectable_value(&mut sp.sort_by, s, s.label());
                        }
                    });
                if widgets::chip(ui, if sp.sort_desc { "↓" } else { "↑" }, true).clicked() {
                    sp.sort_desc = !sp.sort_desc;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if pill(ui, crate::tr!("smart-save"), None, true).clicked() {
                        save = true;
                    }
                    ui.add_space(6.0);
                    if pill(ui, crate::tr!("ui-cancel"), None, false).clicked() {
                        cancel = true;
                    }
                });
            });
            ui.add_space(10.0);
        });
    }
    if save {
        if let Some(mut sp) = app.smart_ui.editing.take() {
            sp.updated_at = now_unix();
            let id = sp.id.clone();
            let _ = app.library_db.upsert_smart_playlist(&sp);
            app.smart_ui.selected_id = Some(id);
            app.smart_ui.mark_dirty();
        }
    } else if cancel {
        app.smart_ui.editing = None;
    }
}
