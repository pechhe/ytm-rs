//! OS media integration (Windows SMTC / MPRIS / macOS Now Playing) via souvlaki,
//! plus the previous / play-pause / next buttons on the Windows taskbar thumbnail.

#[cfg(windows)]
mod thumbbar;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use souvlaki::{LoopStatus, MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig, SeekDirection};

use crate::ui::Repeat;

/// How far a seek from the OS without an amount of its own goes (fast forward and rewind).
const SEEK_STEP: Duration = Duration::from_secs(10);

/// How far the position may wander while playing from where the OS has it before it's
/// sent again.
const DRIFT: Duration = Duration::from_secs(1);

/// The same where the OS keeps it still: there it falls behind as the song goes, and
/// each resend tells every media widget about it.
const STILL_DRIFT: Duration = Duration::from_secs(5);

/// How long the volume has to stay put before it's reported, so a slider drag, here or
/// in the OS's own, sends only where it ends: otherwise the OS's slider would jump back
/// to a value from mid-drag.
const VOLUME_SETTLE: Duration = Duration::from_millis(500);

/// Linux and the BSDs, where souvlaki goes through MPRIS.
const MPRIS: bool = cfg!(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))));

/// Whether the OS moves the position on by itself while playing. souvlaki's MPRIS answers
/// a query with the position last sent, so there it's sent again as the song goes.
const MOVES_ON: bool = !MPRIS;

/// Play and pause from the OS's media controls go straight to the player, the way psst,
/// spotify-player and festival handle souvlaki's events, rather than waiting for a frame
/// of the window: one that's covered or in the tray can be held back for up to a second
/// (Xwayland under GNOME, #144). Only while the plain player is what they'd reach anyway.
#[derive(Clone)]
pub struct Direct {
    audio: crate::audio::AudioHandle,
    open: Arc<AtomicBool>,
}

impl Direct {
    pub fn new(audio: crate::audio::AudioHandle) -> Self {
        Self { audio, open: Arc::new(AtomicBool::new(false)) }
    }

    /// Whether play and pause are only the player's now: something is queued and loaded,
    /// and this isn't a guest's end of a jam (whose host plays). Kept up by the UI.
    pub fn set_open(&self, open: bool) {
        self.open.store(open, Ordering::Relaxed);
    }

    /// Handles `ev` if it's play or pause and those are the player's: whether it did.
    /// Either way, one that moves playback claims it as it comes in, on the OS's thread
    /// (`AudioHandle::claim_playback`), before the window's next frame applies it: a
    /// capture resume the window would otherwise retry first loses to it.
    pub(crate) fn handle(&self, ev: &MediaControlEvent) -> bool {
        use crate::audio::AudioCmd;
        if moves_playback(ev) {
            self.audio.claim_playback();
        }
        if !self.open.load(Ordering::Relaxed) {
            return false;
        }
        let cmd = match ev {
            MediaControlEvent::Pause | MediaControlEvent::Stop => AudioCmd::Pause,
            MediaControlEvent::Play => AudioCmd::Resume,
            MediaControlEvent::Toggle if self.audio.status.playing.load(Ordering::Relaxed) => AudioCmd::Pause,
            MediaControlEvent::Toggle => AudioCmd::Resume,
            _ => return false,
        };
        log::debug!("media controls: {ev:?} straight to the player");
        self.audio.send(cmd);
        true
    }
}

fn moves_playback(ev: &MediaControlEvent) -> bool {
    use MediaControlEvent::*;
    matches!(ev, Play | Pause | Toggle | Next | Previous | Stop | Seek(_) | SeekBy(..) | SetPosition(_))
}

pub struct Media {
    controls: MediaControls,
    direct: Direct,
    /// What was last sent, so the per-frame sync only reports changes.
    sent: Option<Sent>,
    /// New metadata went out, which the position has to follow.
    resend: bool,
    /// The play state last shown on the taskbar buttons.
    playing: Option<bool>,
    /// The app's volume, and since when (only MPRIS shows it).
    volume: Option<(f32, Instant)>,
    /// The volume last reported.
    reported: Option<f32>,
    /// What has the player bar, and what the OS was last told about it.
    publisher: Publisher,
    /// Shuffle and repeat as the OS was last told them (only MPRIS shows them).
    shuffle: Option<bool>,
    repeat: Option<LoopStatus>,
    #[cfg(windows)]
    thumbbar: Option<Box<std::cell::RefCell<Option<thumbbar::ThumbBar>>>>,
}

impl Media {
    pub fn new(
        hwnd: Option<*mut std::ffi::c_void>,
        tx: Sender<MediaControlEvent>,
        direct: Direct,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Option<Self> {
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let config = PlatformConfig { display_name: crate::APP_NAME, dbus_name: "ytm_rs", desktop_entry: Some("ytm-rs"), hwnd };
        let mut controls = MediaControls::new(config)
            .map_err(|e| log::warn!("media controls unavailable: {e:?}"))
            .ok()?;
        let (smtc_tx, smtc_wake, smtc_direct) = (tx.clone(), wake.clone(), direct.clone());
        controls
            .attach(move |ev| {
                // Either way the window catches up, to show the new state.
                if !smtc_direct.handle(&ev) {
                    let _ = smtc_tx.send(ev);
                }
                smtc_wake();
            })
            .map_err(|e| log::warn!("media controls attach failed: {e:?}"))
            .ok()?;
        #[cfg(windows)]
        let thumbbar = hwnd.and_then(|h| thumbbar::ThumbBar::install(h, tx, wake));
        #[cfg(not(windows))]
        let _ = (tx, wake);
        Some(Self {
            controls,
            direct,
            sent: None,
            resend: false,
            playing: None,
            volume: None,
            reported: None,
            publisher: Publisher::default(),
            shuffle: None,
            repeat: None,
            #[cfg(windows)]
            thumbbar,
        })
    }

    /// See `Direct::set_open`.
    pub fn set_direct(&self, open: bool) {
        self.direct.set_open(open);
    }

    /// What has the player bar now, which the OS shows. A new owner's metadata goes out
    /// even if it's what an earlier one showed; with nothing on the bar, the OS forgets the
    /// app's. Whether it changed.
    pub fn set_owner(&mut self, owner: Owner) -> bool {
        let Some(change) = self.publisher.own(owner) else { return false };
        if change == Change::Clear {
            let _ = self.controls.set_metadata(MediaMetadata::default());
            let _ = self.controls.set_playback(MediaPlayback::Stopped);
            self.sent = None;
            self.resend = false;
        }
        true
    }

    /// The song's metadata: shown only while a song has the bar.
    pub fn set_track(&mut self, title: &str, artist: &str, album: Option<&str>, cover: Option<&str>, secs: Option<u32>) {
        let track = Track {
            title: title.into(),
            artist: artist.into(),
            album: album.map(Into::into),
            cover: cover.map(Into::into),
            listed: secs.is_some(),
            len: secs.map(|s| Duration::from_secs(s as u64)),
        };
        if self.publisher.publish(Owner::Song, track) {
            self.show();
        }
    }

    /// The station's name, the line under it and the picture of the show on: shown only
    /// while the station has the bar.
    pub fn set_station(&mut self, name: &str, line: &str, cover: Option<&str>) {
        let track = Track { title: name.into(), artist: line.into(), album: None, cover: cover.map(Into::into), listed: false, len: None };
        if self.publisher.publish(Owner::Station, track) {
            self.show();
        }
    }

    /// The song's cover as a local file, once downloaded (where the OS can't fetch it).
    pub fn set_cover(&mut self, file: &str) {
        if let Some(t) = self.publisher.song() {
            t.cover = Some(file.into());
            self.show();
        }
    }

    /// The stream's length for the song, for one listed without a length. A length the
    /// player only falls back to (a music video's, standing in) isn't the song's.
    pub fn sync_length(&mut self, len: Option<Duration>) {
        if let Some(t) = self.publisher.song()
            && takes_length(t.listed, t.len, len)
        {
            t.len = len;
            self.show();
        }
    }

    fn show(&mut self) {
        if let Some(t) = &self.publisher.shown {
            let cover_url = t.cover.as_deref();
            // Another download can remove the cached file before we resend metadata.
            #[cfg(target_os = "macos")]
            let cover_url = cover_url.filter(|url| {
                url.strip_prefix("file://").is_none_or(|path| std::path::Path::new(path).is_file())
            });
            log::debug!("media controls: {:?} by {:?}, art {:?}", t.title, t.artist, cover_url);
            let _ = self.controls.set_metadata(MediaMetadata {
                title: Some(&t.title),
                artist: Some(&t.artist),
                album: t.album.as_deref(),
                cover_url,
                duration: t.len,
            });
        }
        // Windows puts back the position it had before and macOS drops it: send it again.
        self.resend = true;
    }

    /// A song starts playing at `at`: told the OS once the song has the bar.
    pub fn start(&mut self, at: Duration) {
        if self.publisher.owner != Owner::Song {
            return;
        }
        self.send(true, at, Instant::now());
    }

    /// Called every frame with the player's state, so pausing or seeking from anywhere (a
    /// headset, the Windows media flyout, a song ending, a SponsorBlock skip) reaches the
    /// OS and the taskbar. The OS moves the position on by itself while playing, so it's
    /// only sent again when that goes wrong. `loading`: a song is starting, and the
    /// player's position is still the last one's.
    pub fn sync(&mut self, playing: bool, loading: bool, pos: Duration) {
        let now = Instant::now();
        // MPRIS widgets count on from the last position by themselves, so a jump goes out
        // at once, with `Seeked`: one shorter than STILL_DRIFT wouldn't otherwise count.
        let jumped = MPRIS && jumped(self.sent.as_ref(), loading, pos, now);
        if let Some(pos) = due(self.sent.as_ref(), self.resend, playing, loading, pos, now, MOVES_ON).or(jumped.then_some(pos)) {
            self.send(playing, pos, now);
            #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
            if jumped {
                let _ = self.controls.seeked(pos);
            }
        }
    }

    fn send(&mut self, playing: bool, pos: Duration, now: Instant) {
        self.resend = false;
        self.sent = Some(Sent { playing, pos, at: now });
        let progress = Some(MediaPosition(pos));
        let _ = self.controls.set_playback(if playing { MediaPlayback::Playing { progress } } else { MediaPlayback::Paused { progress } });
        if self.playing == Some(playing) {
            return;
        }
        self.playing = Some(playing);
        #[cfg(windows)]
        if let Some(bar) = self.thumbbar.as_ref().and_then(|c| c.try_borrow_mut().ok()).as_mut().and_then(|b| b.as_mut()) {
            bar.set_playing(playing);
        }
    }

    /// The app's volume (the slider's 0–1), where the OS shows it: only MPRIS does. Gives
    /// how soon to call again while a change settles.
    pub fn sync_volume(&mut self, volume: f32) -> Option<Duration> {
        if !MPRIS {
            return None;
        }
        let now = Instant::now();
        let since = match self.volume {
            Some((v, at)) if v == volume => at,
            _ => self.volume.insert((volume, now)).1,
        };
        let wait = volume_wait(self.reported, volume, since, now)?;
        if !wait.is_zero() {
            return Some(wait);
        }
        self.reported = Some(volume);
        #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
        let _ = self.controls.set_volume(volume as f64);
        None
    }

    /// The app's shuffle and repeat, where the OS shows them: only MPRIS does. Each goes
    /// out when it changes.
    pub fn sync_modes(&mut self, shuffle: bool, repeat: Repeat) {
        if !MPRIS {
            return;
        }
        let repeat = loop_status(repeat);
        if self.shuffle.replace(shuffle) != Some(shuffle) {
            #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
            let _ = self.controls.set_shuffle(shuffle);
        }
        if self.repeat.replace(repeat) != Some(repeat) {
            #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
            let _ = self.controls.set_loop_status(repeat);
        }
    }

    /// The OS asked for shuffle: it goes out again on the next sync, changed or not, so a
    /// widget that showed it before the app said no (a jam guest) goes back to what the
    /// app has.
    pub fn resend_shuffle(&mut self) {
        self.shuffle = None;
    }

    /// As `resend_shuffle`, for repeat.
    pub fn resend_repeat(&mut self) {
        self.repeat = None;
    }
}

/// The app's repeat as MPRIS has it: Repeat all repeats the queue, MPRIS's "playlist".
pub fn loop_status(repeat: Repeat) -> LoopStatus {
    match repeat {
        Repeat::Off => LoopStatus::None,
        Repeat::One => LoopStatus::Track,
        Repeat::All => LoopStatus::Playlist,
    }
}

/// The app's repeat for one the OS asked for.
pub fn repeat_from_os(status: LoopStatus) -> Repeat {
    match status {
        LoopStatus::None => Repeat::Off,
        LoopStatus::Track => Repeat::One,
        LoopStatus::Playlist => Repeat::All,
    }
}

/// What has the player bar, and so the OS's media controls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Owner {
    /// Nothing: no song in the queue, and no station on.
    #[default]
    Nobody,
    Song,
    Station,
}

/// The one way metadata reaches the OS: it goes out for whatever has the player bar and
/// for nothing else, so a song picked up from another device can't show over the station
/// on it. A change of owner forgets what the OS was told, so the new owner's always goes
/// out.
#[derive(Default)]
struct Publisher {
    owner: Owner,
    /// What the OS shows, for `owner`.
    shown: Option<Track>,
}

/// What a change of owner asks of the OS.
#[derive(Debug, PartialEq)]
enum Change {
    /// The new owner's metadata is due.
    Show,
    /// Nothing has the bar: the OS is to forget the app's.
    Clear,
}

impl Publisher {
    fn own(&mut self, owner: Owner) -> Option<Change> {
        if self.owner == owner {
            return None;
        }
        self.owner = owner;
        self.shown = None;
        Some(if owner == Owner::Nobody { Change::Clear } else { Change::Show })
    }

    /// `from`'s metadata: whether it's to go out (it's the owner's, and new).
    fn publish(&mut self, from: Owner, track: Track) -> bool {
        if from != self.owner || from == Owner::Nobody || self.shown.as_ref() == Some(&track) {
            return false;
        }
        self.shown = Some(track);
        true
    }

    /// The song shown, while a song has the bar.
    fn song(&mut self) -> Option<&mut Track> {
        if self.owner == Owner::Song { self.shown.as_mut() } else { None }
    }
}

/// The song or station as the OS was told it.
#[derive(Clone, Debug, PartialEq)]
struct Track {
    title: String,
    artist: String,
    album: Option<String>,
    cover: Option<String>,
    /// The song came with a length, which the OS keeps: the player's can still be the
    /// last song's or a music video's when its stream doesn't say.
    listed: bool,
    len: Option<Duration>,
}

/// Whether the OS is to take the stream's `len` for a song: only one not `listed` with a
/// length, and when it differs (to the second) from what the OS has.
fn takes_length(listed: bool, shown: Option<Duration>, len: Option<Duration>) -> bool {
    !listed && len.is_some_and(|l| shown.is_none_or(|s| s.as_secs() != l.as_secs()))
}

/// What the OS was told: playing or paused, at `pos`, at `at`.
struct Sent {
    playing: bool,
    pos: Duration,
    at: Instant,
}

impl Sent {
    /// Where the OS has the position by `now`. `moves_on`: it counts on while playing.
    fn shown(&self, now: Instant, moves_on: bool) -> Duration {
        if self.playing && moves_on { self.pos + now.saturating_duration_since(self.at) } else { self.pos }
    }
}

/// The position to send, if the OS needs telling. `resend`: new metadata went out.
fn due(sent: Option<&Sent>, resend: bool, playing: bool, loading: bool, pos: Duration, now: Instant, moves_on: bool) -> Option<Duration> {
    // Until the song plays, the OS keeps the position `start` gave it.
    let pos = match sent {
        Some(s) if loading => s.shown(now, moves_on),
        _ => pos,
    };
    (resend || stale(sent, playing, pos, now, moves_on)).then_some(pos)
}

/// Whether the OS needs telling: nothing sent yet, play or pause, or a position away
/// from where the OS has it by now (a seek, a stall). Paused, any move is a seek.
fn stale(sent: Option<&Sent>, playing: bool, pos: Duration, now: Instant, moves_on: bool) -> bool {
    sent.is_none_or(|s| {
        let slack = match (s.playing, moves_on) {
            (false, _) => Duration::ZERO,
            (true, true) => DRIFT,
            (true, false) => STILL_DRIFT,
        };
        s.playing != playing || pos.abs_diff(s.shown(now, moves_on)) > slack
    })
}

/// Whether `pos` is away from where the song would be by now (a seek, a skip, a stall, a
/// song slow to start), not the song going on: what MPRIS's `Seeked` is for. Not while
/// a song is loading, when the player's position is still the last one's.
fn jumped(sent: Option<&Sent>, loading: bool, pos: Duration, now: Instant) -> bool {
    !loading && sent.is_some_and(|s| pos.abs_diff(s.shown(now, true)) > DRIFT)
}

/// How long until `volume`, unchanged `since`, is to be reported (zero: now). `None` if
/// the OS has it already.
fn volume_wait(reported: Option<f32>, volume: f32, since: Instant, now: Instant) -> Option<Duration> {
    (reported != Some(volume)).then(|| VOLUME_SETTLE.saturating_sub(now.saturating_duration_since(since)))
}

/// Where a seek from the OS lands: at a position, or by an amount from `pos`, kept
/// within the song's `len`. `None` for other events.
pub fn seek_target(ev: &MediaControlEvent, pos: Duration, len: Duration) -> Option<Duration> {
    let by = |dir, step| match dir {
        SeekDirection::Forward => pos.saturating_add(step),
        SeekDirection::Backward => pos.saturating_sub(step),
    };
    let to = match *ev {
        MediaControlEvent::SetPosition(MediaPosition(at)) => at,
        MediaControlEvent::Seek(dir) => by(dir, SEEK_STEP),
        MediaControlEvent::SeekBy(dir, step) => by(dir, step),
        _ => return None,
    };
    Some(to.min(len))
}

/// The slider's volume for one the OS asked for, which can be anything.
pub fn volume_from_os(v: f64) -> Option<f32> {
    v.is_finite().then(|| v.clamp(0.0, 1.0) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    fn meta(title: &str, line: &str) -> Track {
        Track { title: title.into(), artist: line.into(), album: None, cover: None, listed: false, len: None }
    }

    #[test]
    fn a_station_stopped_with_no_song_clears_now_playing() {
        let mut p = Publisher::default();
        assert_eq!(p.own(Owner::Station), Some(Change::Show));
        assert!(p.publish(Owner::Station, meta("NTS 1", "Live")));
        assert!(!p.publish(Owner::Station, meta("NTS 1", "Live")), "unchanged, it isn't sent again");
        // Stop, in a session with no song: nothing has the bar.
        assert_eq!(p.own(Owner::Nobody), Some(Change::Clear));
        assert!(p.shown.is_none());
        assert!(!p.publish(Owner::Station, meta("NTS 1", "Live")));
        assert_eq!(p.own(Owner::Nobody), None);
    }

    #[test]
    fn a_song_picked_up_under_the_station_waits_for_the_bar() {
        let mut p = Publisher::default();
        p.own(Owner::Station);
        assert!(p.publish(Owner::Station, meta("Rinse FM", "Live")));
        // Another device's queue is picked up while the station has the bar.
        assert!(!p.publish(Owner::Song, meta("Glue", "Bicep")));
        assert!(p.song().is_none(), "its cover can't land on the station");
        assert_eq!(p.shown, Some(meta("Rinse FM", "Live")));
        // The station goes on showing.
        assert!(!p.publish(Owner::Station, meta("Rinse FM", "Live")));
        // Stopped: the song has the bar and goes out.
        assert_eq!(p.own(Owner::Song), Some(Change::Show));
        assert!(p.publish(Owner::Song, meta("Glue", "Bicep")));
        assert!(!p.publish(Owner::Station, meta("Rinse FM", "Live")));
        // Tuned in again: the station's goes out again, the same as before.
        p.own(Owner::Station);
        assert!(p.publish(Owner::Station, meta("Rinse FM", "Live")));
    }

    #[test]
    fn seeks_land_within_the_song() {
        let to = |ev, pos| seek_target(&ev, s(pos), s(200));
        assert_eq!(to(MediaControlEvent::SetPosition(MediaPosition(s(42))), 100), Some(s(42)));
        assert_eq!(to(MediaControlEvent::SetPosition(MediaPosition(s(500))), 100), Some(s(200)));
        assert_eq!(to(MediaControlEvent::Seek(SeekDirection::Forward), 100), Some(s(110)));
        assert_eq!(to(MediaControlEvent::Seek(SeekDirection::Backward), 5), Some(s(0)));
        assert_eq!(to(MediaControlEvent::SeekBy(SeekDirection::Forward, s(30)), 195), Some(s(200)));
        assert_eq!(to(MediaControlEvent::SeekBy(SeekDirection::Backward, s(30)), 100), Some(s(70)));
        assert_eq!(to(MediaControlEvent::Next, 100), None);
    }

    #[test]
    fn repeat_maps_both_ways_onto_mpris_loop_status() {
        for (repeat, status) in [(Repeat::Off, LoopStatus::None), (Repeat::One, LoopStatus::Track), (Repeat::All, LoopStatus::Playlist)] {
            assert!(loop_status(repeat) == status);
            assert!(repeat_from_os(status) == repeat);
        }
        // The names on the bus, and nothing else.
        for status in [LoopStatus::None, LoopStatus::Track, LoopStatus::Playlist] {
            assert_eq!(LoopStatus::from_name(status.as_str()), Some(status));
        }
        assert_eq!(LoopStatus::from_name("track"), None);
        assert_eq!(LoopStatus::from_name(""), None);
    }

    #[test]
    fn volume_is_reported_once_it_settles() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(volume_wait(None, 0.5, t, t), Some(ms(500)));
        assert_eq!(volume_wait(Some(0.4), 0.5, t, t + ms(200)), Some(ms(300)));
        assert_eq!(volume_wait(Some(0.4), 0.5, t, t + s(1)), Some(Duration::ZERO));
        assert_eq!(volume_wait(Some(0.5), 0.5, t, t), None);
    }

    #[test]
    fn the_streams_length_fills_in_for_a_song_listed_without_one() {
        let ms = Duration::from_millis;
        assert!(takes_length(false, None, Some(ms(160_400))));
        assert!(takes_length(false, Some(s(158)), Some(ms(160_400))));
        assert!(!takes_length(false, Some(s(160)), Some(ms(160_400))));
        assert!(!takes_length(false, None, None));
        // A listed length stays, whatever the stream says.
        assert!(!takes_length(true, Some(s(181)), Some(s(300))));
    }

    #[test]
    fn a_loading_song_keeps_its_start_and_new_metadata_resends() {
        let t = Instant::now();
        let started = Sent { playing: true, pos: s(0), at: t };
        // Loading, the player still has the last song's 3:00: the OS keeps the start.
        assert_eq!(due(Some(&started), false, true, true, s(180), t + s(2), true), None);
        assert_eq!(due(Some(&started), false, true, true, s(180), t + s(2), false), None);
        // New metadata mid-load: the start point again, not the last song's position.
        assert_eq!(due(Some(&started), true, true, true, s(180), t + s(2), true), Some(s(2)));
        assert_eq!(due(Some(&started), true, true, true, s(180), t + s(2), false), Some(s(0)));
        // Playing, it goes by the player.
        assert_eq!(due(Some(&started), true, true, false, s(1), t + s(2), true), Some(s(1)));
        assert_eq!(due(None, false, false, false, s(30), t, true), Some(s(30)));
    }

    #[test]
    fn os_volume_is_kept_to_the_slider() {
        assert_eq!(volume_from_os(0.5), Some(0.5));
        assert_eq!(volume_from_os(1.7), Some(1.0));
        assert_eq!(volume_from_os(-0.2), Some(0.0));
        assert_eq!(volume_from_os(f64::NAN), None);
    }

    #[test]
    fn position_is_sent_only_when_the_os_has_it_wrong() {
        let t = Instant::now();
        let playing = Sent { playing: true, pos: s(10), at: t };
        let paused = Sent { playing: false, pos: s(10), at: t };
        assert!(stale(None, true, s(0), t, true));
        // Playing on as the OS expects, or near enough.
        assert!(!stale(Some(&playing), true, s(15), t + s(5), true));
        assert!(!stale(Some(&playing), true, Duration::from_millis(14_500), t + s(5), true));
        // A seek, or a stall the OS kept counting through.
        assert!(stale(Some(&playing), true, s(60), t + s(5), true));
        assert!(stale(Some(&playing), true, s(10), t + s(5), true));
        // Paused stays put until it's moved, however little.
        assert!(!stale(Some(&paused), false, s(10), t + s(60), true));
        assert!(stale(Some(&paused), false, s(30), t + s(60), true));
        assert!(stale(Some(&paused), false, s(11), t, true));
        assert!(stale(Some(&paused), false, Duration::from_millis(9_500), t, true));
        assert!(stale(Some(&paused), false, s(11), t, false));
        // Play and pause always go.
        assert!(stale(Some(&paused), true, s(10), t, true));
        assert!(stale(Some(&playing), false, s(10), t, true));
    }

    #[test]
    fn only_a_jump_in_the_position_is_seeked() {
        let t = Instant::now();
        let playing = Sent { playing: true, pos: s(10), at: t };
        let paused = Sent { playing: false, pos: s(10), at: t };
        // The song going on, or near enough, and play or pause where it was.
        assert!(!jumped(Some(&playing), false, s(15), t + s(5)));
        assert!(!jumped(Some(&playing), false, Duration::from_millis(15_500), t + s(5)));
        assert!(!jumped(Some(&paused), false, s(10), t + s(60)));
        assert!(!jumped(Some(&playing), false, s(12), t + s(2)));
        // A seek either way, short ones too, a stall, a seek while paused.
        assert!(jumped(Some(&playing), false, s(13), t + s(1)));
        assert!(jumped(Some(&playing), false, s(5), t + s(1)));
        assert!(jumped(Some(&playing), false, s(10), t + s(5)));
        assert!(jumped(Some(&paused), false, s(30), t + s(60)));
        // Not while a song loads, nor before anything was sent.
        assert!(!jumped(Some(&playing), true, s(0), t + s(1)));
        assert!(!jumped(None, false, s(30), t));
    }

    #[test]
    fn position_is_sent_as_it_goes_where_the_os_keeps_it_still() {
        let t = Instant::now();
        let playing = Sent { playing: true, pos: s(10), at: t };
        assert!(!stale(Some(&playing), true, s(15), t + s(5), false));
        assert!(stale(Some(&playing), true, Duration::from_millis(15_100), t + s(5), false));
        // A seek further than that still goes.
        assert!(stale(Some(&playing), true, s(60), t + s(1), false));
        assert_eq!(playing.shown(t + s(5), false), s(10));
        assert_eq!(playing.shown(t + s(5), true), s(15));
    }
}
