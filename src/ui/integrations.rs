//! Discord, Last.fm, ListenBrainz, remote control, the system media controls, the app icon, updates and the tray.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::backend;

use super::{App, dev_var, notes, updatable};

impl App {
    pub(super) fn set_discord_enabled(&mut self, enabled: bool) {
        self.discord_enabled = enabled;
        if enabled {
            if self.discord.is_none() {
                self.discord = crate::discord::Discord::spawn();
            }
        } else {
            if let Some(discord) = self.discord.take() {
                discord.set(None);
            }
            self.discord_sent = None;
        }
    }

    /// What's playing, as Discord would get it, paused or not.
    pub(super) fn discord_presence(&self) -> Option<crate::discord::Presence> {
        let t = self.playing_track()?;
        let now = crate::unix_ms() as i64;
        // In real time: a song at 2x is over in half its length.
        let speed = self.audio.status.speed() as f64;
        let start_ms = now - (self.audio.status.position().as_millis() as f64 / speed) as i64;
        let dur = (self.audio.status.duration_ms.load(Ordering::Relaxed) as f64 / speed) as i64;
        Some(crate::discord::Presence {
            video_id: t.id.clone(),
            title: t.title.clone(),
            artist: t.artist_line(),
            // Not an uploaded song's artist or album: only its uploader can open those.
            artist_id: t.first_artist_id().filter(|id| !crate::ytm::uploaded(id)).map(str::to_owned),
            album: t.album.as_ref().map(|a| a.name.clone()),
            album_id: t.album.as_ref().and_then(|a| a.id.clone()).filter(|id| !crate::ytm::uploaded(id)),
            art: backend::art_url(t),
            artist_pic: t.first_artist_id().and_then(|id| self.artist_pics.get(id).cloned().flatten()),
            app_icon: self.app_icon,
            start_ms,
            end_ms: (dur > 0).then_some(start_ms + dur),
            paused: !self.playing() || self.buffering,
            jam: self.jam.code().map(crate::jam::share_link),
        })
    }

    /// Mirror playback into Discord. Cheap enough to run every frame: it only sends when
    /// the card would look different, as on a new song, play/pause, a seek or new settings.
    pub(super) fn sync_discord(&mut self, ctx: &egui::Context) {
        if self.discord.is_none() {
            return;
        }
        self.want_artist_pic();
        let Some(d) = &self.discord else { return };
        // A name is sent once it's typed, not a letter at a time: Discord limits how often
        // the card may change.
        let typing = ctx.memory(|m| m.has_focus(super::presence::name_id()));
        let prefs = &self.discord_prefs;
        let typed;
        let prefs = if typing {
            let name = self.discord_sent.as_ref().and_then(|c| c.name.clone()).unwrap_or_default();
            typed = crate::discord::Prefs { app_name: name, ..prefs.clone() };
            &typed
        } else {
            prefs
        };
        let want = self.discord_presence().filter(|p| !p.paused || prefs.when_paused).map(|p| crate::discord::Card::new(&p, prefs));
        let same = match (&want, &self.discord_sent) {
            (Some(a), Some(b)) => a.same(b),
            (a, b) => a.is_none() && b.is_none(),
        };
        if !same {
            d.set(want.clone());
            self.discord_sent = want;
        }
    }

    /// Look up the playing artist's picture once, when the card's badge shows it.
    fn want_artist_pic(&mut self) {
        let p = &self.discord_prefs;
        if p.badge != crate::discord::BadgeShows::Artist || !p.art || p.hide_details {
            return;
        }
        let Some(a) = self.playing_track().and_then(|t| t.artists.iter().find(|a| a.id.is_some())) else { return };
        let id = a.id.clone().unwrap_or_default();
        if !self.artist_pics.contains_key(&id) {
            let name = a.name.clone();
            self.artist_pics.insert(id.clone(), None);
            self.backend.request(backend::Req::ArtistPicture { id, name });
        }
    }

    /// The window's title, which the taskbar and Alt+Tab show: the current song, or the
    /// app's name with none. Named like a browser's picture in picture while the mini
    /// player is the video: Wayland lets no app put itself above others, but a KDE window
    /// rule for that title (and the app, ytm-rs) can.
    pub(super) fn sync_title(&mut self, ctx: &egui::Context) {
        let want = if self.mini.active() && super::mini::video_active() {
            crate::tr!("player-pip").to_owned()
        } else {
            window_title(self.current().map(|t| (t.title.as_str(), t.artist_line())))
        };
        if want != self.window_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(want.clone()));
            self.window_title = want;
        }
    }

    /// A notification when a new song starts while the window is hidden, minimized or
    /// behind other windows (the mini player on show counts as seen). Not for the song
    /// picked in the app, nor the same song again (Repeat one).
    pub(super) fn sync_song_notification(&mut self, ctx: &egui::Context) {
        if !self.song_notifications || !self.playing() || self.buffering || !crate::notify::available() {
            return;
        }
        if self.notified.as_ref().is_some_and(|(g, _)| *g == self.generation) {
            return;
        }
        let Some(t) = self.current().cloned() else { return };
        let again = self.notified.as_ref().is_some_and(|(_, id)| *id == t.id);
        self.notified = Some((self.generation, t.id.clone()));
        let focused = ctx.input(|i| i.viewport().focused) != Some(false);
        let seen = !self.window_hidden && (focused || self.mini.showing());
        if again || seen {
            return;
        }
        if self.notifier.is_none() {
            self.notifier = crate::notify::Notifier::spawn();
        }
        let Some(n) = self.notifier.clone() else { return };
        let song = crate::notify::Song {
            title: t.title.clone(),
            artist: t.artist_line(),
            cover: None,
        };
        let (art, id, generation) = (backend::art_url(&t), t.id, self.generation);
        n.expect(generation);
        let dir = self.backend.data_dir().join("notification-cover");
        let http = self.backend.http();
        self.backend.spawn(async move {
            let cover = match art {
                Some(url) => async {
                    let bytes = http.get(&url).timeout(Duration::from_secs(5)).send().await?.error_for_status()?.bytes().await?;
                    // A new name per song: Windows keeps showing an older picture by its path.
                    let _ = std::fs::remove_dir_all(&dir);
                    std::fs::create_dir_all(&dir)?;
                    let path = dir.join(format!("{}.jpg", file_safe(&id)));
                    std::fs::write(&path, &bytes)?;
                    anyhow::Ok(path)
                }
                .await
                .inspect_err(|e| log::debug!("notification cover: {e:#}"))
                .ok(),
                None => None,
            };
            n.show(generation, crate::notify::Song { cover, ..song });
        });
    }

    /// Mirror playback to a Stream Deck plugin, and keep the socket open only while the
    /// setting is on. Cheap every frame: clients are told only when the snapshot changes.
    pub(super) fn sync_remote(&mut self, ctx: &egui::Context) {
        if !self.remote_enabled {
            if self.remote.is_running() {
                self.remote.stop();
            }
            return;
        }
        if !self.remote.is_running() {
            let (wake, audio) = (ctx.clone(), self.audio.clone());
            self.remote.start(crate::remote::Hooks {
                wake: Arc::new(move || wake.request_repaint()),
                claim: Arc::new(move || {
                    audio.claim_playback();
                }),
            });
        }
        let track = self.playing_track();
        self.remote.publish(crate::remote::Snapshot {
            title: track.map(|t| t.title.clone()).unwrap_or_default(),
            artist: track.map(|t| t.artist_line()).unwrap_or_default(),
            album: track.and_then(|t| t.album.as_ref().map(|a| a.name.clone())),
            cover_url: track.and_then(backend::art_url),
            playing: self.playing(),
            liked: self.heard_liked(),
            repeat: match self.queue.repeat {
                super::Repeat::Off => crate::remote::RepeatMode::Off,
                super::Repeat::All => crate::remote::RepeatMode::All,
                super::Repeat::One => crate::remote::RepeatMode::One,
            },
            shuffle: self.queue.shuffled(),
            volume: (self.audio.volume() * 100.0).round() / 100.0,
            position: self.audio.status.position().as_secs(),
            duration: self.audio.status.duration().map(|d| d.as_secs()).unwrap_or(0),
        });
        // The window may be hidden, and nothing else would move the position along.
        if self.playing() {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }

    /// Tell Last.fm and ListenBrainz what's playing, and scrobble it once it has played
    /// half its length or 4 minutes (songs under 30 s don't count). Runs every frame, like
    /// Discord's.
    pub(super) fn sync_scrobbles(&mut self) {
        let result = self.lastfm_result.lock().unwrap().take();
        if let Some(r) = result {
            match r {
                Ok(name) => {
                    self.toast(crate::tr!("settings-lastfm-connected", name = name.as_str()));
                    // Only when nothing was listening already, so this play isn't sent twice.
                    if self.listenbrainz_user.is_none() {
                        self.scrobble = None;
                    }
                    self.lastfm_user = Some(name);
                }
                Err(e) => self.toast(crate::tr!("backend-error", operation = "Last.fm", error = e.to_string())),
            }
        }
        // Wait until the window shows, so the notice isn't spent in the tray.
        if !self.window_hidden && crate::lastfm::take_revoked() && self.lastfm_user.take().is_some() {
            self.toast(crate::tr!("settings-lastfm-signed-out"));
        }
        let result = self.listenbrainz_result.lock().unwrap().take();
        if let Some(r) = result {
            match r {
                Ok(name) => {
                    self.toast(crate::tr!("settings-listenbrainz-connected", name = name.as_str()));
                    if self.lastfm_user.is_none() {
                        self.scrobble = None;
                    }
                    self.listenbrainz_user = Some(name);
                    self.listenbrainz_token.clear();
                }
                Err(e) => self.toast(crate::tr!("backend-error", operation = "ListenBrainz", error = e.to_string())),
            }
        }
        let (lastfm, listenbrainz) = (self.lastfm_user.is_some(), self.listenbrainz_user.is_some());
        if !lastfm && !listenbrainz {
            return;
        }
        // A song's music video picked on its switch is still that song.
        let Some(t) = self.heard_song().filter(|_| self.playing() && !self.buffering) else { return };
        let pos = self.audio.status.position();
        let dur = Duration::from_millis(self.audio.status.duration_ms.load(Ordering::Relaxed));
        let now = crate::unix_secs() as i64;
        let play = crate::lastfm::Scrobble {
            artist: t.artists.first().map(|a| a.name.clone()).unwrap_or_default(),
            track: t.title.clone(),
            album: t.album.as_ref().map(|a| a.name.clone()),
            duration: (!dur.is_zero()).then_some(dur.as_secs() as u32),
            // When it started, in real time.
            timestamp: now - (pos.as_secs_f64() / self.audio.status.speed() as f64) as i64,
        };
        if play.artist.is_empty() {
            return;
        }
        let listen = crate::listenbrainz::Listen {
            artist: t.artist_line(),
            track: play.track.clone(),
            album: play.album.clone(),
            duration: play.duration,
            timestamp: play.timestamp,
            video_id: t.id.clone(),
        };
        let http = self.backend.http();
        if self.scrobble.is_none_or(|(g, _)| g != self.generation) {
            self.scrobble = Some((self.generation, false));
            if lastfm {
                self.backend.spawn(crate::lastfm::now_playing(&http, &play));
            }
            if listenbrainz {
                self.backend.spawn(crate::listenbrainz::now_playing(&http, &listen));
            }
            return;
        }
        if dur >= Duration::from_secs(30) && pos >= (dur / 2).min(Duration::from_secs(240)) && self.scrobble.is_some_and(|(_, done)| !done) {
            self.scrobble = Some((self.generation, true));
            if lastfm {
                self.backend.spawn(crate::lastfm::scrobble(&http, play));
            }
            if listenbrainz {
                self.backend.spawn(crate::listenbrainz::listen(&http, listen));
            }
        }
    }

    pub(super) fn lastfm_sign_in(&mut self) {
        if self.lastfm_busy.swap(true, Ordering::Relaxed) {
            return;
        }
        let (busy, result, http, backend) = (self.lastfm_busy.clone(), self.lastfm_result.clone(), self.backend.http(), self.backend.clone());
        self.backend.spawn(async move {
            let r = crate::lastfm::sign_in(&http).await.map_err(|e| format!("{e:#}"));
            *result.lock().unwrap() = Some(r);
            busy.store(false, Ordering::Relaxed);
            backend.wake();
        });
    }

    pub(super) fn lastfm_sign_out(&mut self) {
        crate::lastfm::sign_out();
        self.lastfm_user = None;
        if self.listenbrainz_user.is_none() {
            self.scrobble = None;
        }
    }

    /// Check the pasted token with ListenBrainz, then keep it.
    pub(super) fn listenbrainz_connect(&mut self) {
        if self.listenbrainz_busy.swap(true, Ordering::Relaxed) {
            return;
        }
        let token = self.listenbrainz_token.trim().to_owned();
        let (busy, result, http, backend) = (self.listenbrainz_busy.clone(), self.listenbrainz_result.clone(), self.backend.http(), self.backend.clone());
        self.backend.spawn(async move {
            let r = crate::listenbrainz::connect(&http, &token).await.map_err(|e| format!("{e:#}"));
            *result.lock().unwrap() = Some(r);
            busy.store(false, Ordering::Relaxed);
            backend.wake();
        });
    }

    pub(super) fn listenbrainz_sign_out(&mut self) {
        crate::listenbrainz::sign_out();
        self.listenbrainz_user = None;
        if self.lastfm_user.is_none() {
            self.scrobble = None;
        }
    }

    /// Switch the window, tray and shortcuts to another icon.
    pub(crate) fn set_app_icon(&mut self, ctx: &egui::Context, id: &'static str) {
        if id == self.app_icon {
            return;
        }
        self.app_icon = id;
        let v = crate::appicon::get(id);
        crate::appicon::save(self.backend.data_dir(), id);
        show_window_icon(ctx, v);
        // `sync_window_icon` puts its art for while music plays back if it has any.
        self.icon_playing = false;
        crate::appicon::sync_shortcuts(id, self.backend.data_dir());
        // `tray_window` makes it again with the new icon.
        self.tray = None;
        log::info!("app icon: {id}");
    }

    /// An icon with art for while music plays (sound bars) shows it on the window and taskbar,
    /// or the Dock, then: a song or a station. "Playing" while a song is starting too, so it
    /// holds between songs.
    pub(super) fn sync_window_icon(&mut self, ctx: &egui::Context) {
        let v = crate::appicon::get(self.app_icon);
        let playing = v.has_playing_art() && (self.playing() || self.buffering || super::radio::heard(self));
        if playing != self.icon_playing {
            self.icon_playing = playing;
            show_window_icon(ctx, &v.shown(playing));
        }
    }

    /// Automatic update checks: shortly after launch, then every six hours.
    pub(super) fn tick_updates(&mut self, ctx: &egui::Context, now: f64) {
        use crate::update::{State, Updater};
        if self.updater.is_none() {
            let c = ctx.clone();
            self.updater = Some(Updater::new(self.backend.data_dir(), self.update_nightly, move || c.request_repaint()));
        }
        let Some(u) = self.updater.clone() else { return };
        // After a check GitHub turned down for its rate limit (a manual one too), again when the limit ends.
        let next = match u.state() {
            State::RateLimited { until } => now + until.saturating_duration_since(std::time::Instant::now()).as_secs_f64(),
            _ => self.update_checked.map_or(8.0, |t| t + 6.0 * 3600.0),
        };
        let due = now >= next && !matches!(u.state(), State::Ready { .. });
        // Peach Music is a custom local build — never auto-download upstream grapedjuice/ytm-rs releases.
        let enabled = false && self.auto_update && updatable() && dev_var("YTM_BACKGROUND").is_none_or(|_| dev_var("YTM_UPDATE_FORCE").is_some() || dev_var("YTM_UPDATE_FEED").is_some());
        if enabled && due {
            self.update_checked = Some(now);
            u.check();
        } else if enabled && !matches!(u.state(), State::Ready { .. }) {
            // An idle app doesn't repaint on its own: wake up when the next check is due.
            ctx.request_repaint_after(Duration::from_secs_f64((next - now).max(0.5) + 0.1));
        }
        match u.state() {
            State::Ready { version, .. } if !self.update_announced => {
                self.update_announced = true;
                self.notes_dialog = Some(notes::NotesDialog { version, ready: true });
            }
            // A packaged copy (.deb, .rpm, Arch, Flatpak): once per version, not every launch (the sidebar keeps saying so).
            State::Available { version, .. } if !self.update_announced && self.update_seen.as_ref() != Some(&version) => {
                self.update_announced = true;
                self.update_seen = Some(version.clone());
                self.notes_dialog = Some(notes::NotesDialog { version, ready: true });
            }
            _ => {}
        }
    }

    /// Switch between the stable and nightly update channels, and look for an update
    /// on the new one if updates are automatic.
    pub(super) fn set_update_nightly(&mut self, nightly: bool) {
        if nightly == self.update_nightly {
            return;
        }
        self.update_nightly = nightly;
        log::info!("update channel: {}", if nightly { "nightly" } else { "stable" });
        if let Some(u) = &self.updater {
            u.set_nightly(nightly);
            if self.auto_update && updatable() {
                u.check();
            }
        }
    }

    /// Close the app so the downloaded update installs, then relaunch it.
    pub(super) fn restart_to_update(&mut self, ctx: &egui::Context) {
        self.restart_for_update = true;
        self.quit(ctx);
    }

    /// Close and start again, e.g. so a new proxy setting takes effect.
    pub(super) fn restart(&mut self, ctx: &egui::Context) {
        self.restart_app = true;
        self.quit(ctx);
    }

    /// Settings › General › Open when you sign in. The system's entry is written again
    /// for every choice but Off, so it starts this copy; how it opens is read at launch.
    pub(super) fn set_autostart(&mut self, start: crate::autostart::Start) {
        use crate::autostart::Start;
        match crate::autostart::set(start != Start::Off) {
            Ok(()) => {
                self.autostart = start;
                self.autostart_error = None;
                // The tray is where it opens: × should keep it there too.
                if start == Start::Tray {
                    self.close_to_tray = true;
                }
            }
            Err(e) => {
                log::warn!("open when signing in: {e:#}");
                self.autostart_error = Some(crate::tr!("settings-autostart-failed", error = format!("{e:#}")));
            }
        }
    }

    /// Close the app for real, even with "Close to tray" on.
    pub(super) fn quit(&mut self, ctx: &egui::Context) {
        self.exiting = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// "Close to tray": while it's on there's a tray icon, and × hides the window
    /// behind it. The icon brings the window back or quits. eframe keeps running
    /// `logic` while the window is hidden.
    ///
    /// On Wayland a window can't hide itself, so × minimizes it instead. It can't
    /// bring itself back either: the compositor is only asked for attention, and the
    /// window counts as hidden until it has focus again.
    pub(super) fn tray_window(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        // Turning the setting off and on again tries again after a failure.
        let tray_requested = self.close_to_tray || self.menu_bar_icon;
        self.tray_failed &= tray_requested;
        let want = tray_requested && !self.exiting && !self.tray_failed;
        // On macOS, standard menu bar items open their menu on left-click unless click-to-play is on.
        let want_menu_on_left = cfg!(target_os = "macos") && !self.tray_click_plays;
        if self.tray.as_ref().is_some_and(|t| t.menu_on_left_click() != want_menu_on_left) {
            self.tray = None;
        }
        if want && self.tray.is_none() {
            let (c, audio) = (ctx.clone(), self.audio.clone());
            self.tray_error = None;
            match crate::tray::Tray::new(crate::appicon::get(self.app_icon), want_menu_on_left, move || c.request_repaint(), move || {
                audio.claim_playback();
            }) {
                Ok(t) => self.tray = Some(t),
                // Without an icon there'd be no way back: × just closes.
                Err(e) => {
                    log::warn!("tray icon unavailable: {e:#}");
                    if let Some(u) = e.downcast_ref::<crate::tray::Unsupported>() {
                        // It can't work here: off, with the reason under the setting.
                        self.close_to_tray = false;
                        self.menu_bar_icon = false;
                        self.tray_error = Some(u.0.clone());
                    } else {
                        self.tray_failed = true;
                    }
                }
            }
        } else if !want && self.tray.is_some() {
            self.tray = None;
            if self.in_tray && !self.exiting {
                self.show_window(ctx);
            }
        }
        // A launch at sign-in: into the tray once it's there, else minimized.
        if let Some(start) = self.start_hidden.take() {
            if start == crate::autostart::Start::Tray && self.tray.is_some() {
                ctx.send_viewport_cmd(hide_command(is_wayland(frame)));
                self.in_tray = true;
                self.tray_left_focus = false;
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            }
        }
        if self.tray.is_none() {
            return;
        }
        let wayland = is_wayland(frame);
        if wayland && self.in_tray && back_from_tray(ctx.input(|i| i.viewport().focused) != Some(false), &mut self.tray_left_focus) {
            self.in_tray = false;
        }
        let hide = |app: &mut Self| {
            ctx.send_viewport_cmd(hide_command(wayland));
            app.in_tray = true;
            app.tray_left_focus = false;
        };
        let show = |app: &mut Self| app.bring_back(ctx, wayland);
        if self.close_to_tray && ctx.input(|i| i.viewport().close_requested()) && !self.exiting {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            hide(self);
        }
        // Minimized counts as hidden: "Show" is what brings it back.
        let shown = |app: &Self| !app.in_tray && ctx.input(|i| i.viewport().minimized) != Some(true);
        for cmd in crate::tray::take() {
            match cmd {
                crate::tray::Cmd::Click if !self.tray_click_plays => show(self),
                // Playing or pausing waits to see it isn't a double-click, which shows the window.
                crate::tray::Cmd::Click if self.tray_click.take().is_some() => show(self),
                crate::tray::Cmd::Click => {
                    self.tray_click = Some(std::time::Instant::now());
                    ctx.request_repaint_after(crate::tray::double_click_time());
                }
                crate::tray::Cmd::Toggle if shown(self) => hide(self),
                crate::tray::Cmd::Toggle => show(self),
                // As the media keys do.
                crate::tray::Cmd::PlayPause => super::radio::front(self, super::radio::Transport::Toggle),
                crate::tray::Cmd::Next => super::radio::front(self, super::radio::Transport::Next),
                crate::tray::Cmd::Prev => super::radio::front(self, super::radio::Transport::Prev),
                crate::tray::Cmd::Recognize => super::recognize::toggle(self),
                crate::tray::Cmd::GrabPage => super::uploader_ui::grab_page(self),
                crate::tray::Cmd::CancelGrab => super::uploader_ui::cancel_grab(self),
                crate::tray::Cmd::RevealLastGrab => super::uploader_ui::reveal_last_grab(self),
                crate::tray::Cmd::ShowGrabError => {
                    show(self);
                    self.go(super::Page::Uploader);
                }
                crate::tray::Cmd::OpenGrabFolder => super::uploader_ui::open_grab_folder(self),
                crate::tray::Cmd::Quit => self.quit(ctx),
            }
        }
        if self.tray_click.is_some_and(|at| at.elapsed() >= crate::tray::double_click_time()) {
            self.tray_click = None;
            if self.queue.index.is_some() {
                self.toggle();
            } else {
                show(self);
            }
        }
        let shown = shown(self);
        // "Pause" while a song is starting too, as the media controls have it.
        let playing = self.playing() || self.buffering;
        let song = self.current().map(|t| (t.title.clone(), t.artist_line()));
        let grab_menu = super::uploader_ui::grab_menu_state(&self.uploader_ui);
        if let Some(t) = &mut self.tray {
            t.set_shown(shown);
            t.set_now(song.as_ref().map(|(title, artist)| (title.as_str(), artist.as_str())), playing);
            t.set_grab(grab_menu);
        }
    }

    /// The window back for the tray's Show or a later launch. Wayland ignores Visible,
    /// un-minimizing and Focus, so there it can only ask for attention (see `tray_window`).
    pub(super) fn bring_back(&mut self, ctx: &egui::Context, wayland: bool) {
        if wayland {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        } else {
            self.show_window(ctx);
        }
    }

    /// Bring the window back (from the tray, or minimized) and to the front.
    pub(super) fn show_window(&mut self, ctx: &egui::Context) {
        self.in_tray = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    /// Download the media controls' cover through our own client, into a file named for
    /// `video_id` (a song's ID, or the radio's short key for a picture: see
    /// `radio::media_cover`). Said in `media_cover` once there, or, with no file, once it
    /// has failed, unless a newer cover was asked for meanwhile.
    pub(super) fn fetch_media_cover(&self, video_id: String, url: String) {
        let (slot, b) = (self.media_cover.clone(), self.backend.clone());
        let dir = self.backend.data_dir().join("media-cover");
        let asked = MEDIA_COVERS.ask();
        self.backend.spawn(async move {
            let res = async {
                // Overtaken by a newer cover while downloading: dropped, and the folder is
                // the newer one's.
                let overtaken = || MEDIA_COVERS.latest.load(Ordering::SeqCst) != asked;
                let Some(bytes) = download_cover(&b.http(), &url, COVER_DEADLINE, overtaken).await? else { return Ok(false) };
                MEDIA_COVERS.store(asked, &dir, &video_id, &bytes, |path| *slot.lock().unwrap() = Some((video_id.clone(), Some(format!("file://{}", path.display())))))
            }
            .await;
            match res {
                Ok(true) => b.wake(),
                Ok(false) => {}
                Err(e) => {
                    log::debug!("media cover: {e:#}");
                    if MEDIA_COVERS.latest.load(Ordering::SeqCst) == asked {
                        *slot.lock().unwrap() = Some((video_id, None));
                        b.wake();
                    }
                }
            }
        });
    }
}

/// How long a cover's download may take, all told: as long as a station logo's.
const COVER_DEADLINE: Duration = Duration::from_secs(ytm_core::radio::logo::DEADLINE_SECS);
/// Bigger than this, it's no cover.
const COVER_MAX_BYTES: usize = 10 << 20;

/// A cover's picture, downloaded within `deadline` all told (a server that trickles it is
/// given up on), or None once `overtaken` says a newer cover was asked for: its download is
/// dropped then, not left running. Its errors never carry the address, which can be signed.
async fn download_cover(http: &reqwest::Client, url: &str, deadline: Duration, overtaken: impl Fn() -> bool) -> anyhow::Result<Option<Vec<u8>>> {
    let get = async {
        let mut res = http.get(url).send().await.and_then(reqwest::Response::error_for_status).map_err(reqwest::Error::without_url)?;
        let mut body = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(reqwest::Error::without_url)? {
            anyhow::ensure!(body.len() + chunk.len() <= COVER_MAX_BYTES, "more than {COVER_MAX_BYTES} bytes");
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    };
    let watch = async {
        while !overtaken() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    tokio::select! {
        got = tokio::time::timeout(deadline, get) => match got {
            Ok(body) => body.map(Some),
            Err(_) => anyhow::bail!("not downloaded within {} s", deadline.as_secs_f32()),
        },
        () = watch => Ok(None),
    }
}

/// The covers downloaded for the OS's media controls, one at a time in their folder: a
/// download finishing after a newer one was asked for is dropped before it touches the
/// folder, so it can't delete the newer cover.
struct MediaCovers {
    latest: std::sync::atomic::AtomicU64,
    files: std::sync::Mutex<()>,
}

static MEDIA_COVERS: MediaCovers = MediaCovers::new();

impl MediaCovers {
    const fn new() -> Self {
        Self { latest: std::sync::atomic::AtomicU64::new(0), files: std::sync::Mutex::new(()) }
    }

    /// A new cover is asked for: what its download is known by.
    fn ask(&self) -> u64 {
        self.latest.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// The cover `asked` for, downloaded, into the folder in place of the last, and handed
    /// to `done`: unless a newer one has been asked for since (false).
    fn store(&self, asked: u64, dir: &std::path::Path, id: &str, bytes: &[u8], done: impl FnOnce(&std::path::Path)) -> anyhow::Result<bool> {
        let _files = self.files.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.latest.load(Ordering::SeqCst) != asked {
            return Ok(false);
        }
        // A new name per song, so Windows doesn't show a cached older cover.
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("{}.jpg", file_safe(id)));
        std::fs::write(&path, bytes)?;
        done(&path);
        Ok(true)
    }
}

/// "Title – Artist" for a song, the app's name without one.
fn window_title(song: Option<(&str, String)>) -> String {
    match song {
        Some((title, artist)) if !artist.is_empty() => format!("{title} – {artist}"),
        Some((title, _)) if !title.is_empty() => title.to_owned(),
        _ => crate::APP_NAME.to_owned(),
    }
}

pub(super) fn is_wayland(frame: &eframe::Frame) -> bool {
    use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    frame.display_handle().is_ok_and(|h| matches!(h.as_raw(), RawDisplayHandle::Wayland(_)))
}

/// `Visible(false)` does nothing on Wayland; minimizing is what's left.
fn hide_command(wayland: bool) -> egui::ViewportCommand {
    if wayland { egui::ViewportCommand::Minimized(true) } else { egui::ViewportCommand::Visible(false) }
}

/// Wayland doesn't say when a minimized window comes back (from the taskbar, say),
/// but it gets focus again. `left_focus` needs the focus lost first, since the window
/// still has it for a moment after being minimized.
fn back_from_tray(focused: bool, left_focus: &mut bool) -> bool {
    if !focused {
        *left_focus = true;
        return false;
    }
    std::mem::take(left_focus)
}

/// A song's ID as a file name: only letters, digits, `-` and `_`, so one that isn't a
/// YouTube ID can't point outside the folder.
fn file_safe(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect()
}

/// `v` on the window and taskbar, or a Mac's Dock.
fn show_window_icon(ctx: &egui::Context, v: &crate::appicon::Variant) {
    if cfg!(any(windows, target_os = "macos")) {
        crate::appicon::set_window_icon(v);
    } else if let Some(icon) = v.icon_data() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Icon(Some(Arc::new(icon))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_title_is_the_song() {
        assert_eq!(window_title(Some(("Get Lucky", "Daft Punk".to_owned()))), "Get Lucky – Daft Punk");
        assert_eq!(window_title(Some(("Get Lucky", String::new()))), "Get Lucky");
        assert_eq!(window_title(Some(("", String::new()))), "Peach Music");
        assert_eq!(window_title(None), "Peach Music");
    }

    /// A server that answers every request with a picture's headers, then trickles its
    /// body a byte at a time, never finishing within a test: its address.
    async fn trickling() -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0; 4096];
                    let _ = socket.read(&mut buf).await;
                    let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: 100000\r\n\r\n").await;
                    while socket.write_all(b"x").await.is_ok() {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                });
            }
        });
        at
    }

    #[tokio::test]
    async fn a_cover_trickled_in_is_given_up_on_at_its_deadline() {
        let web = trickling().await;
        let signed = format!("{web}/cover.jpg?X-Amz-Signature=SECRETSIGNATURE&token=hunter2");
        let began = std::time::Instant::now();
        let got = download_cover(&reqwest::Client::new(), &signed, Duration::from_millis(600), || false).await;
        let e = got.expect_err("never whole");
        assert!(began.elapsed() < Duration::from_secs(3), "given up at its deadline, not left running: {:?}", began.elapsed());
        let said = format!("{e:#}");
        assert!(!said.contains("SECRET") && !said.contains("hunter2") && !said.contains("127.0.0.1"), "{said}");
    }

    #[tokio::test]
    async fn a_cover_overtaken_by_a_newer_one_is_dropped() {
        let web = trickling().await;
        let began = std::time::Instant::now();
        let got = download_cover(&reqwest::Client::new(), &format!("{web}/cover.jpg"), Duration::from_secs(30), || began.elapsed() > Duration::from_millis(300)).await;
        assert!(matches!(got, Ok(None)), "dropped, nothing kept");
        assert!(began.elapsed() < Duration::from_secs(3), "dropped at once, not at its deadline");
    }

    #[tokio::test]
    async fn a_failed_cover_says_why_without_its_address() {
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        let signed = format!("http://user:pass@{closed}/cover.jpg?X-Amz-Signature=SECRETSIGNATURE");
        let e = download_cover(&reqwest::Client::new(), &signed, COVER_DEADLINE, || false).await.expect_err("nothing there");
        let said = format!("{e:#}");
        assert!(!said.contains("SECRET") && !said.contains("pass@") && !said.contains("cover.jpg"), "{said}");
    }

    #[test]
    fn a_late_cover_leaves_the_newer_one_alone() {
        let dir = std::env::temp_dir().join(format!("ytm-media-cover-test-{}", std::process::id()));
        let covers = MediaCovers::new();
        let (show, song) = (covers.ask(), covers.ask());
        let mut handed = Vec::new();
        assert!(covers.store(song, &dir, "song", b"new", |p| handed.push(p.to_owned())).unwrap());
        // The show's picture, asked for first, arrives last: dropped, the song's kept.
        assert!(!covers.store(show, &dir, "show", b"old", |p| handed.push(p.to_owned())).unwrap());
        assert_eq!(handed, [dir.join("song.jpg")]);
        assert_eq!(std::fs::read(dir.join("song.jpg")).unwrap(), b"new");
        assert!(!dir.join("show.jpg").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wayland_minimizes_because_it_cannot_hide() {
        assert_eq!(hide_command(true), egui::ViewportCommand::Minimized(true));
        assert_eq!(hide_command(false), egui::ViewportCommand::Visible(false));
    }

    #[test]
    fn stays_in_tray_until_focus_is_lost_and_regained() {
        let mut left = false;
        // Still focused just after minimizing: not back yet.
        assert!(!back_from_tray(true, &mut left));
        assert!(!back_from_tray(false, &mut left));
        assert!(!back_from_tray(false, &mut left));
        assert!(back_from_tray(true, &mut left));
        // Once only.
        assert!(!back_from_tray(true, &mut left));
    }
}
