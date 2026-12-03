//! Standalone "Add to Library" uploader & watched inbox page:
//! stage local audio files, edit tags/artwork, convert unsupported formats,
//! deduplicate against YTM Uploads, and automatically like + place into playlists.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use egui::{RichText, Ui, vec2};

use super::pages::{setting_row, settings_card};
use super::widgets::pill;
use super::App;
use crate::model::Target;
use crate::theme::{self, icon};
use crate::uploader::{TagMetadata, UploadOutcome, UploadRequest, read_file_tags, scan_inbox_dir, spawn_pending_watcher, upload_with_post_actions};

#[derive(Clone)]
pub struct StagedUpload {
    pub path: PathBuf,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover_url: String,
}

pub struct UploaderState {
    pub staged: Vec<StagedUpload>,
    pub like_after: bool,
    pub dest_playlist_id: Option<String>,
    pub dest_playlist_name: String,
    pub inbox_dir: Option<PathBuf>,
    pub inbox_enabled: bool,
    pub inbox_seen: HashSet<PathBuf>,
    pub last_inbox_scan: f64,
    pub status_log: Arc<Mutex<Vec<String>>>,
    pub uploading: Arc<std::sync::atomic::AtomicBool>,
}

impl Default for UploaderState {
    fn default() -> Self {
        Self {
            staged: Vec::new(),
            like_after: true,
            dest_playlist_id: None,
            dest_playlist_name: String::new(),
            inbox_dir: None,
            inbox_enabled: false,
            inbox_seen: HashSet::new(),
            last_inbox_scan: 0.0,
            status_log: Arc::new(Mutex::new(Vec::new())),
            uploading: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }
}

impl UploaderState {
    pub fn add_paths(&mut self, paths: Vec<PathBuf>) {
        for path in paths {
            if !crate::uploader::is_supported_audio(&path) {
                continue;
            }
            if self.staged.iter().any(|s| s.path == path) {
                continue;
            }
            let meta = read_file_tags(&path);
            self.staged.push(StagedUpload {
                path,
                title: meta.title,
                artist: meta.artist,
                album: meta.album.unwrap_or_default(),
                cover_url: String::new(),
            });
        }
    }
}

/// Periodic background inbox scan called from App::update.
pub fn poll_inbox(app: &mut App, now: f64) {
    if !app.logged_in || !app.uploader_ui.inbox_enabled {
        return;
    }
    let Some(dir) = app.uploader_ui.inbox_dir.clone() else { return };
    if now - app.uploader_ui.last_inbox_scan < 15.0 {
        return;
    }
    app.uploader_ui.last_inbox_scan = now;
    let new_files = scan_inbox_dir(&dir, &mut app.uploader_ui.inbox_seen);
    if new_files.is_empty() {
        return;
    }
    app.uploader_ui.add_paths(new_files);
    start_staged_uploads(app);
}

fn start_staged_uploads(app: &mut App) {
    if app.uploader_ui.staged.is_empty() || app.uploader_ui.uploading.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let batch = std::mem::take(&mut app.uploader_ui.staged);
    let dest_playlist_id = app.uploader_ui.dest_playlist_id.clone();
    let like_after = app.uploader_ui.like_after;
    let api = app.backend.api();
    let epoch = app.account_epoch;
    let http = app.backend.http();
    let db = app.library_db.clone();
    let log_buf = app.uploader_ui.status_log.clone();
    let busy = app.uploader_ui.uploading.clone();
    let backend_wake = app.backend.clone();
    busy.store(true, std::sync::atomic::Ordering::Relaxed);

    app.backend.spawn(async move {
        let mut any_pending = false;
        for item in batch {
            let req = UploadRequest {
                epoch,
                path: item.path.clone(),
                meta: TagMetadata {
                    title: item.title.clone(),
                    artist: item.artist.clone(),
                    album: (!item.album.trim().is_empty()).then(|| item.album.clone()),
                    cover_url: (!item.cover_url.trim().is_empty()).then(|| item.cover_url.clone()),
                },
                dest_playlist_id: dest_playlist_id.clone(),
                like_after,
                liked_at: None,
            };
            let msg = match upload_with_post_actions(&api, &http, &db, req).await {
                Ok(UploadOutcome::LinkedExisting(t)) => format!("Linked existing upload: {}", t.title),
                Ok(UploadOutcome::QueuedPending(p)) => {
                    any_pending = true;
                    format!("Uploaded & waiting for YTM processing: {}", p.title)
                }
                Err(e) => format!("Failed ({}): {e:#}", item.title),
            };
            log_buf.lock().unwrap().push(msg);
            backend_wake.wake();
        }
        if any_pending {
            let w = backend_wake.clone();
            spawn_pending_watcher(api, db, move |_| w.wake());
        }
        busy.store(false, std::sync::atomic::Ordering::Relaxed);
        backend_wake.wake();
    });
}

pub fn page(app: &mut App, ui: &mut Ui) {
    let accent = app.accent_color();
    let avail = ui.available_width();
    let w = avail.min(1080.0);

    ui.horizontal(|ui| {
        ui.add_space(((avail - w) / 2.0).max(0.0));
        ui.vertical(|ui| {
            ui.set_width(w);
            ui.add_space(6.0);
            ui.label(RichText::new(crate::tr!("uploader-title")).font(theme::bold(30.0)).color(theme::text()));
            ui.label(RichText::new(crate::tr!("uploader-subtitle")).font(theme::regular(13.5)).color(theme::text_dim()));
            ui.add_space(16.0);

            // ---- Staging & Post-upload Actions Card
            settings_card(ui, |ui| {
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if pill(ui, crate::tr!("uploader-pick-files"), Some(icon::UPLOAD), true).clicked()
                        && let Some(files) = rfd::FileDialog::new()
                            .add_filter("Audio", &["mp3", "flac", "m4a", "ogg", "wma", "wav", "aif", "aiff", "opus"])
                            .pick_files()
                    {
                        app.uploader_ui.add_paths(files);
                    }
                    ui.add_space(8.0);
                    ui.checkbox(&mut app.uploader_ui.like_after, RichText::new(crate::tr!("uploader-like-after")).font(theme::regular(13.5)).color(theme::text()));
                    ui.add_space(8.0);
                    let current_pl = if app.uploader_ui.dest_playlist_id.is_none() {
                        crate::tr!("uploader-no-playlist").to_owned()
                    } else {
                        app.uploader_ui.dest_playlist_name.clone()
                    };
                    let user_playlists: Vec<(String, String)> = app
                        .library
                        .as_ref()
                        .map(|l| {
                            l.playlists
                                .iter()
                                .filter_map(|c| match &c.target {
                                    Target::Playlist(id) if id.starts_with("PL") && !app.smart_ui.is_mirror(&c.target) => Some((id.clone(), c.title.clone())),
                                    _ => None,
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    egui::ComboBox::from_id_salt("uploader-dest-pl")
                        .selected_text(current_pl)
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(app.uploader_ui.dest_playlist_id.is_none(), crate::tr!("uploader-no-playlist")).clicked() {
                                app.uploader_ui.dest_playlist_id = None;
                                app.uploader_ui.dest_playlist_name.clear();
                            }
                            for (id, name) in &user_playlists {
                                if ui.selectable_label(app.uploader_ui.dest_playlist_id.as_deref() == Some(id.as_str()), name).clicked() {
                                    app.uploader_ui.dest_playlist_id = Some(id.clone());
                                    app.uploader_ui.dest_playlist_name = name.clone();
                                }
                            }
                        });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let busy = app.uploader_ui.uploading.load(std::sync::atomic::Ordering::Relaxed);
                        if !app.uploader_ui.staged.is_empty() && !busy && app.logged_in {
                            let lbl = crate::tr!("uploader-start", count = app.uploader_ui.staged.len());
                            if pill(ui, &lbl, Some(icon::UPLOAD), true).clicked() {
                                start_staged_uploads(app);
                            }
                        }
                    });
                });
                ui.add_space(10.0);

                if app.uploader_ui.staged.is_empty() {
                    ui.label(RichText::new(crate::tr!("uploader-empty")).font(theme::regular(13.0)).color(theme::text_dim()));
                } else {
                    let mut remove_idx: Option<usize> = None;
                    for (i, item) in app.uploader_ui.staged.iter_mut().enumerate() {
                        ui.horizontal_wrapped(|ui| {
                            ui.add(egui::TextEdit::singleline(&mut item.title).desired_width(180.0).hint_text("Title"));
                            ui.add(egui::TextEdit::singleline(&mut item.artist).desired_width(160.0).hint_text("Artist"));
                            ui.add(egui::TextEdit::singleline(&mut item.album).desired_width(150.0).hint_text("Album"));
                            ui.add(egui::TextEdit::singleline(&mut item.cover_url).desired_width(180.0).hint_text("Cover image URL (optional)"));
                            if pill(ui, "×", None, false).clicked() {
                                remove_idx = Some(i);
                            }
                        });
                        ui.add_space(4.0);
                    }
                    if let Some(i) = remove_idx {
                        app.uploader_ui.staged.remove(i);
                    }
                }
                ui.add_space(10.0);
            });

            ui.add_space(16.0);
            // ---- Watched Inbox Folder Card
            settings_card(ui, |ui| {
                ui.add_space(10.0);
                let folder_desc = app
                    .uploader_ui
                    .inbox_dir
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| crate::tr!("uploader-inbox-none").to_owned());
                setting_row(ui, crate::tr!("uploader-inbox-title"), Some(&folder_desc), |ui| {
                    ui.checkbox(&mut app.uploader_ui.inbox_enabled, RichText::new(crate::tr!("uploader-inbox-watch")).color(theme::text()));
                    ui.add_space(8.0);
                    if pill(ui, crate::tr!("uploader-inbox-choose"), Some(icon::FOLDER_OPEN), false).clicked()
                        && let Some(dir) = rfd::FileDialog::new().pick_folder()
                    {
                        app.uploader_ui.inbox_dir = Some(dir);
                        app.uploader_ui.inbox_seen.clear();
                        app.uploader_ui.inbox_enabled = true;
                        app.uploader_ui.last_inbox_scan = 0.0;
                    }
                });
                ui.add_space(8.0);
            });

            ui.add_space(16.0);
            // ---- Background Processing Queue
            let pending = app.library_db.list_pending_uploads().unwrap_or_default();
            let logs: Vec<String> = app.uploader_ui.status_log.lock().unwrap().clone();
            if !pending.is_empty() || !logs.is_empty() {
                settings_card(ui, |ui| {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(crate::tr!("uploader-pending-title", count = pending.len())).font(theme::bold(15.0)).color(accent));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if !pending.is_empty() && pill(ui, crate::tr!("uploader-check-now"), None, false).clicked() {
                                let api = app.backend.api();
                                let db = app.library_db.clone();
                                let b = app.backend.clone();
                                app.backend.spawn(async move {
                                    let _ = crate::uploader::settle_pending_uploads(&api, &db).await;
                                    b.wake();
                                });
                            }
                        });
                    });
                    for job in &pending {
                        ui.label(RichText::new(format!("• {} — {} ({})", job.title, job.artist, job.status)).font(theme::regular(13.0)).color(theme::text_dim()));
                    }
                    for line in logs.iter().rev().take(12) {
                        ui.label(RichText::new(line).font(theme::regular(12.5)).color(theme::text_dim()));
                    }
                    ui.add_space(10.0);
                });
            }
            let _ = vec2(0.0, 0.0);
        });
    });
}
