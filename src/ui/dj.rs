//! DJ mixing in the app: whether songs mix into each other (the player bar's switch
//! for the session, a playlist's own switch), each song's analysis, the transition
//! handed to the engine for the playing song into the next, and the Edit transition
//! panel, which shows in Up next's place.

use std::collections::HashMap;
use std::sync::Arc;

use egui::{Align2, Color32, Pos2, Rect, Sense, Stroke, Ui, UiBuilder, pos2, vec2};

use super::widgets::{self, icon_at, icon_button, named, text_at_elided};
use super::{Action, App, Repeat};
use crate::audio::{AudioCmd, DjMode};
use crate::audio::dj::{BAR_CHOICES, DeckParams, ENV_HZ, EqLane, FilterLane, FxLane, Plan, Preset, TrackAnalysis, TransitionSpec, VolumeLane, auto_plan, mix_points, plan_at, deck_params, kicks_may_drift, plan, plan_now};
use crate::backend::Req;
use crate::model::{Target, Track};
use crate::theme::{self, icon};

/// The waveform's band colours: bass, mids and highs.
const BASS: Color32 = Color32::from_rgb(52, 84, 226);
const MIDS: Color32 = Color32::from_rgb(232, 146, 58);
const HIGHS: Color32 = Color32::from_rgb(244, 240, 248);
/// The automation lanes' colours, on the waveform and beside each lane's name.
const VOLUME: Color32 = Color32::from_rgb(98, 178, 245);
const EQ: Color32 = Color32::from_rgb(242, 201, 76);
const FILTER: Color32 = Color32::from_rgb(226, 140, 240);
const FX: Color32 = Color32::from_rgb(120, 220, 170);

/// Bars heard either side of a transition in its preview.
const PREVIEW_BARS: f64 = 2.0;
/// Mix now looks for its point from this far ahead (ms): the next song is asked for
/// `LEAD` before the transition, and has to be open and waiting by then.
const MIX_NOW_AHEAD_MS: f64 = 3_800.0;

enum Analysis {
    Pending,
    Ready(Arc<TrackAnalysis>),
    Failed,
}

#[derive(Default)]
pub(super) struct Dj {
    /// The player bar's switch: `None` follows the playlist playing; `Some` overrides
    /// it until the app quits.
    session: Option<bool>,
    /// Playlists' own switches, as kept in the library.
    playlists: HashMap<String, bool>,
    /// Songs' analyses by listed video ID.
    analyses: HashMap<String, Analysis>,
    /// Transitions saved for pairs of songs (outgoing, incoming); `None`: none saved.
    saved: HashMap<(String, String), Option<TransitionSpec>>,
    /// What the engine has armed: the playing generation, the next song and the plan.
    armed: Option<(u64, String, Plan)>,
    /// When the user scrubs past the natural mix_out_ms, holds (out_gen, from_ms) so Auto DJ
    /// re-arms a smooth transition cleanly without frame-by-frame jitter.
    scrub_rearm: Option<(u64, f64)>,
    /// The transition moved from where it would have been (Mix now, or its mark on the
    /// progress line dragged), and not yet begun.
    mix_at: Option<MixAt>,
    /// Where the transition armed would begin left to itself, for a mark dragged back there.
    natural_out_ms: Option<f64>,
    /// The Edit transition panel, while it's open.
    pub(super) panel: Option<Panel>,
    preview: Option<Preview>,
    asks: u64,
}

/// A transition moved by the listener: armed in place of the outro's while the song
/// it was moved on (playback `generation`) plays into `next`.
struct MixAt {
    generation: u64,
    next: String,
    plan: Plan,
    /// Asked for with Mix now, rather than put somewhere.
    now: bool,
}

pub(super) struct Panel {
    /// The two songs; `None` for the playing song into the next, whichever they are.
    pair: Option<(Track, Track)>,
    /// As changed here, until it's saved: for the two songs (outgoing, incoming video
    /// IDs) it was changed for, and no others.
    draft: Option<((String, String), TransitionSpec)>,
    /// Up next was open before this took its place.
    queue_was_open: bool,
}

struct Preview {
    ask: u64,
    pair: (String, String),
    /// Where on the outgoing song it starts (ms).
    from_ms: f64,
    playing: Option<(rodio::MixerDeviceSink, rodio::Player)>,
    /// What was playing was paused for it, and goes on after.
    resume: bool,
}

impl Panel {
    /// The transition as changed here for `out_id` into `in_id`, if it was.
    fn draft_for(&self, out_id: &str, in_id: &str) -> Option<TransitionSpec> {
        self.draft.as_ref().filter(|((a, b), _)| a == out_id && b == in_id).map(|(_, s)| *s)
    }

    /// The panel shows `pair` (video IDs) now: a change made for another pair is
    /// dropped, unsaved, and never mixes.
    fn follow(&mut self, pair: Option<(&str, &str)>) {
        if self.draft.as_ref().is_some_and(|((a, b), _)| pair != Some((a.as_str(), b.as_str()))) {
            self.draft = None;
        }
    }
}

impl Dj {
    /// Songs mix into each other: the session's switch says so, or (when it doesn't say)
    /// the playlist playing has its own on.
    fn on(&self, playlist_on: bool) -> bool {
        self.session.unwrap_or(playlist_on)
    }

    /// A playlist's switch turned. The session's switch, when it says, still outranks it.
    fn set_playlist(&mut self, id: &str, on: bool) {
        self.playlists.insert(id.to_owned(), on);
    }
}

impl App {
    /// Songs mix into each other now: the session's switch says so, or the playlist
    /// playing has its own on and the session's doesn't say otherwise.
    pub(super) fn dj_on(&self) -> bool {
        !self.jam.guest() && self.dj.on(self.dj_playlist_playing())
    }

    pub(super) fn dj_mode(&self) -> DjMode {
        if !self.dj_on() {
            DjMode::Off
        } else if self.queue.repeat == Repeat::One {
            DjMode::RepeatOne
        } else {
            DjMode::Mix
        }
    }

    /// The playlist playing has its DJ switch on.
    fn dj_playlist_playing(&self) -> bool {
        match self.queue_source.as_ref().filter(|_| !self.queue.plays_elsewhere()) {
            Some(Target::Playlist(id)) => self.dj.playlists.get(id).copied().unwrap_or(false),
            _ => false,
        }
    }

    /// A playlist's DJ switch.
    pub(super) fn dj_playlist(&mut self, id: &str) -> bool {
        if let Some(&on) = self.dj.playlists.get(id) {
            return on;
        }
        let on = self.library_db.playlist_dj(id);
        self.dj.playlists.insert(id.to_owned(), on);
        on
    }

    pub(super) fn dj_sync_playlist(&mut self, id: &str, on: bool) {
        self.dj.set_playlist(id, on);
    }

    pub(super) fn dj_set_playlist(&mut self, id: &str, on: bool) {
        if let Err(e) = self.library_db.set_playlist_dj(id, on) {
            log::warn!("dj: couldn't keep playlist {id}'s switch: {e:#}");
        }
        self.dj.set_playlist(id, on);
        if on {
            if !self.library_layout.dj_playlists.iter().any(|p| p == id) {
                self.library_layout.dj_playlists.push(id.to_owned());
            }
        } else {
            self.library_layout.dj_playlists.retain(|p| p != id);
        }
        let _ = self.library_db.save_library_layout(&mut self.library_layout);
        super::handoff::push_library_delta(self);
        if !on {
            self.dj_close_panel();
        }
    }

    /// The player bar's DJ button: cleanly toggles Auto DJ mixing on/off without forcing open
    /// the manual Edit transition editor (right-click or More -> Edit transition opens the editor).
    pub(super) fn dj_click(&mut self) {
        let next = !self.dj_on();
        self.dj.session = Some(next);
        if !next {
            self.dj_close_panel();
        }
    }

    /// Mix now: the song playing mixes into the next from the first point that suits
    /// them both (a phrase turn in the next few bars, the incoming song's best way in),
    /// rather than waiting for its outro. A second click before it's begun calls it off.
    pub(super) fn mix_now(&mut self) {
        if self.mixing_in.is_some() || !self.dj_on() {
            return;
        }
        if self.dj.mix_at.as_ref().is_some_and(|m| m.now) {
            self.dj.mix_at = None;
            return;
        }
        let Some(cur) = self.current().cloned() else { return };
        let Some(next) = self.queue.upcoming().cloned().filter(|n| n.id != cur.id) else { return };
        let (Some(a), Some(b)) = (self.dj_analysis(&cur, false), self.dj_analysis(&next, true)) else {
            self.toast(crate::tr!("dj-mix-now-analyzing"));
            return;
        };
        // Far enough ahead for the next song to be asked for and waiting (see `LEAD`).
        let from_ms = self.audio.status.position_smooth().as_secs_f64() * 1000.0 + MIX_NOW_AHEAD_MS;
        let spec = self.dj_spec(&cur.id, &next.id);
        let plan = plan_now(&a, &b, spec, from_ms);
        self.dj.mix_at = Some(MixAt { generation: self.generation, next: next.id.clone(), plan, now: true });
        self.recoveries = 0;
    }

    /// Where the song playing starts mixing into the next, and for how long (ms): what's
    /// armed, until it's begun.
    fn dj_mix_span(&self) -> Option<(f64, f64)> {
        let (_, _, plan) = self.dj.armed.as_ref().filter(|a| a.0 == self.generation && self.mixing_in.is_none() && self.dj_on())?;
        Some((plan.mix_out_ms, plan.len_ms))
    }

    /// Where that can be moved to: the playing song's phrase turns still far enough
    /// ahead, and where it would be left to itself.
    fn dj_mix_points(&self) -> Vec<f64> {
        let Some(Analysis::Ready(a)) = self.current().and_then(|t| self.dj_state(&t.id)) else { return Vec::new() };
        let from_ms = self.audio.status.position_smooth().as_secs_f64() * 1000.0 + MIX_NOW_AHEAD_MS;
        let mut points = mix_points(a, from_ms);
        if let Some(n) = self.dj.natural_out_ms.filter(|&n| n >= from_ms && !points.iter().any(|p| (p - n).abs() < a.bar_ms())) {
            points.push(n);
        }
        points
    }

    /// The transition into the next song moved to begin at `at_ms` (one of
    /// `dj_mix_points`), or put back where it would be left to itself.
    fn dj_move_mix(&mut self, at_ms: Option<f64>) {
        self.dj.mix_at = None;
        let Some(at_ms) = at_ms else { return };
        let Some(cur) = self.current().cloned() else { return };
        let Some(next) = self.queue.upcoming().cloned().filter(|n| n.id != cur.id) else { return };
        let (Some(a), Some(b)) = (self.dj_analysis(&cur, false), self.dj_analysis(&next, true)) else { return };
        if self.dj.natural_out_ms.is_some_and(|n| (n - at_ms).abs() < a.bar_ms()) {
            return;
        }
        let spec = self.dj_spec(&cur.id, &next.id);
        let plan = plan_at(&a, &b, spec, at_ms);
        self.dj.mix_at = Some(MixAt { generation: self.generation, next: next.id.clone(), plan, now: false });
        self.dj.scrub_rearm = None;
        self.recoveries = 0;
    }

    /// Mix now is asked for and waiting for its point: how long until it begins.
    pub(super) fn mix_now_in(&self) -> Option<std::time::Duration> {
        let m = self.dj.mix_at.as_ref().filter(|m| m.now && m.generation == self.generation && self.mixing_in.is_none())?;
        let pos_ms = self.audio.status.position_smooth().as_secs_f64() * 1000.0;
        Some(std::time::Duration::from_secs_f64((m.plan.mix_out_ms - pos_ms).max(0.0) / 1000.0))
    }

    /// Called after a user scrub: if they scrubbed past the natural mix-out point with room left,
    /// remember the new start position so Auto DJ re-arms a smooth mix instead of a hard cut.
    pub(super) fn dj_note_scrub(&mut self, at: std::time::Duration) {
        // Mix now was for where the song was; a transition put somewhere stays there
        // unless that's now behind.
        let at_ms = at.as_secs_f64() * 1000.0;
        if self.dj.mix_at.as_ref().is_some_and(|m| m.now || m.plan.mix_out_ms < at_ms + MIX_NOW_AHEAD_MS) {
            self.dj.mix_at = None;
        }
        if !self.dj_on() {
            self.dj.scrub_rearm = None;
            return;
        }
        let at_ms = at.as_secs_f64() * 1000.0;
        self.dj.scrub_rearm = Some((self.generation, at_ms + 1_800.0));
    }

    /// What a click on the player bar's DJ button does, and why mixing is as it is.
    pub(super) fn dj_tip(&self) -> &'static str {
        let playlist = self.dj_playlist_playing();
        match (self.dj_on(), self.dj.session) {
            (true, Some(true)) => crate::tr!("dj-tip-off"),
            (true, _) => crate::tr!("dj-tip-off-playlist"),
            (false, Some(false)) if playlist => crate::tr!("dj-tip-on-playlist"),
            (false, _) => crate::tr!("dj-tip-on"),
        }
    }

    /// Opens Edit transition in Up next's place: for `pair`, or the playing song into the next.
    pub(super) fn dj_open_panel(&mut self, pair: Option<(Track, Track)>) {
        let queue_was_open = self.dj.panel.as_ref().map_or(self.queue_open, |p| p.queue_was_open);
        self.dj_stop_preview();
        self.dj.panel = Some(Panel { pair, draft: None, queue_was_open });
        self.queue_open = true;
        if self.np_open {
            self.actions.push(Action::OpenNowPlaying(false));
        }
    }

    /// Closes Edit transition: Up next is back if it was open.
    pub(super) fn dj_close_panel(&mut self) {
        self.dj_stop_preview();
        if let Some(p) = self.dj.panel.take() {
            self.queue_open = p.queue_was_open;
        }
    }

    /// The player bar's Edit transition button.
    pub(super) fn dj_toggle_panel(&mut self) {
        if self.dj_panel_shown() && self.dj.panel.as_ref().is_some_and(|p| p.pair.is_none()) {
            self.dj_close_panel();
        } else {
            self.dj_open_panel(None);
        }
    }

    /// Edit transition is what's in the side panel.
    pub(super) fn dj_panel_shown(&self) -> bool {
        self.dj.panel.is_some() && self.queue_open && !self.np_open
    }

    /// A song's analysis came back (None: it couldn't be had).
    pub(super) fn dj_analyzed(&mut self, video_id: String, analysis: Option<Box<TrackAnalysis>>) {
        let entry = match analysis {
            Some(a) => {
                if let Err(e) = self.library_db.save_track_analysis(&video_id, &a) {
                    log::warn!("dj: couldn't keep {video_id}'s analysis: {e:#}");
                }
                self.smart_ui.mark_dirty();
                Analysis::Ready(Arc::from(a))
            }
            None => Analysis::Failed,
        };
        self.dj.analyses.insert(video_id, entry);
    }

    /// A song's analysis, asked for if it isn't kept: `next`, the song after the one playing.
    fn dj_analysis(&mut self, t: &Track, next: bool) -> Option<Arc<TrackAnalysis>> {
        if !self.dj.analyses.contains_key(&t.id) {
            let kept = self.library_db.track_analysis(&t.id).ok().flatten();
            let entry = match kept {
                Some(a) => Analysis::Ready(Arc::new(a)),
                None => {
                    let song_of = self.song_of(t);
                    // The next song's is fetched as it's prefetched, once.
                    self.backend.request(if next {
                        Req::Prefetch { video_id: t.id.clone(), song_of, analyze: true }
                    } else {
                        Req::DjAnalyze { video_id: t.id.clone(), song_of }
                    });
                    Analysis::Pending
                }
            };
            self.dj.analyses.insert(t.id.clone(), entry);
        }
        match self.dj.analyses.get(&t.id) {
            Some(Analysis::Ready(a)) => Some(a.clone()),
            _ => None,
        }
    }

    /// The analysis of a song not playing next, without asking for it.
    fn dj_state(&self, id: &str) -> Option<&Analysis> {
        self.dj.analyses.get(id)
    }

    /// The transition saved for this pair, if one is.
    fn dj_saved(&mut self, out_id: &str, in_id: &str) -> Option<TransitionSpec> {
        let key = (out_id.to_owned(), in_id.to_owned());
        if let Some(s) = self.dj.saved.get(&key) {
            return *s;
        }
        let s = self.library_db.dj_transition(out_id, in_id);
        self.dj.saved.insert(key, s);
        s
    }

    /// How this pair mixes: as it's being edited, as saved, or Auto.
    fn dj_spec(&mut self, out_id: &str, in_id: &str) -> TransitionSpec {
        let editing = self.dj.panel.as_ref().and_then(|p| p.draft_for(out_id, in_id));
        editing.or_else(|| self.dj_saved(out_id, in_id)).unwrap_or_default()
    }

    /// The pair Edit transition shows.
    fn dj_panel_pair(&self) -> Option<(Track, Track)> {
        match &self.dj.panel.as_ref()?.pair {
            Some(p) => Some(p.clone()),
            None => Some((self.current()?.clone(), self.queue.upcoming()?.clone())),
        }
    }

    /// Use the matching armed plan if there is one; otherwise preroll a cut.
    pub(super) fn start_dj_handoff(&mut self, next: &Track, generation: u64) {
        self.audio.start_dj_handoff(self.generation, &next.id, generation, self.handoff);
        self.dj.armed = None;
    }

    /// The next song's asked for as playback `generation` after `out_gen`: the engine
    /// takes the armed transition into it if the song playing hands off to it.
    pub(super) fn dj_incoming(&mut self, out_gen: u64, next: &Track, generation: u64, handoff: bool) {
        self.audio.dj_incoming(out_gen, &next.id, generation, handoff && self.dj_mode() == DjMode::Mix);
        self.dj.armed = None;
    }

    fn dj_stop_preview(&mut self) {
        if let Some(p) = self.dj.preview.take()
            && p.resume
        {
            self.audio.send(AudioCmd::Resume);
        }
    }

    /// A transition's preview is rendered: played, if it's still wanted.
    pub(super) fn dj_previewed(&mut self, ask: u64, mix: Option<(Vec<f32>, u16, u32)>) {
        let Some(p) = self.dj.preview.as_mut().filter(|p| p.ask == ask) else { return };
        let Some((samples, ch, rate)) = mix else {
            self.dj.preview = None;
            self.toast(crate::tr!("dj-preview-failed"));
            return;
        };
        let sink = match rodio::DeviceSinkBuilder::open_default_sink() {
            Ok(mut s) => {
                s.log_on_drop(false);
                s
            }
            Err(e) => {
                log::warn!("dj: no sound card for the preview: {e}");
                self.dj.preview = None;
                return;
            }
        };
        let player = rodio::Player::connect_new(sink.mixer());
        player.set_volume(self.audio.volume());
        let (Some(ch), Some(rate)) = (std::num::NonZero::new(ch), std::num::NonZero::new(rate)) else { return };
        player.append(rodio::buffer::SamplesBuffer::new(ch, rate, samples));
        // Heard alone: what's playing waits for it.
        p.resume = self.audio.status.playing.load(std::sync::atomic::Ordering::Relaxed);
        if p.resume {
            self.audio.send(AudioCmd::Pause);
        }
        p.playing = Some((sink, player));
    }
}

/// Sync the switch before a load response can be treated as a genuine failure.
pub(super) fn sync_mode(app: &mut App) -> bool {
    if let Some(Target::Playlist(id)) = app.queue_source.clone() {
        app.dj_playlist(&id);
    }
    let mode = app.dj_mode();
    if app.audio.status.dj_mode() != mode {
        if mode != DjMode::Mix && let Some(mix) = &mut app.mixing_in {
            mix.mark_cancel_requested();
        }
        app.audio.set_dj_mode(mode);
        app.dj.armed = None;
    }
    mode == DjMode::Mix
}

/// Each frame: the songs mixing needs analyzed and the transition into the next armed.
pub(super) fn tick(app: &mut App, ctx: &egui::Context) {
    let on = sync_mode(app);
    // A preview that's played out ends.
    if let Some(p) = &app.dj.preview
        && let Some((_, player)) = &p.playing
    {
        if player.empty() {
            app.dj_stop_preview();
        } else {
            ctx.request_repaint();
        }
    }
    // The panel's songs are analysed to be shown, whether or not they mix. Moved on to
    // other songs (Next, the queue changed), it lets go of what was changed for the last.
    let pair = app.dj_panel_pair();
    if let Some(p) = &mut app.dj.panel {
        p.follow(pair.as_ref().map(|(a, b)| (a.id.as_str(), b.id.as_str())));
    }
    if let Some((a, b)) = pair {
        app.dj_analysis(&a, false);
        let next = app.queue.upcoming().is_some_and(|n| n.id == b.id);
        app.dj_analysis(&b, next);
    }
    // The next song's already asked for, to be mixed into: nothing's armed until it's heard.
    if !on || app.mixing_in.is_some() {
        return;
    }
    let (Some(cur), next) = (app.current().cloned(), app.queue.upcoming().cloned()) else { return };
    let out = app.dj_analysis(&cur, false);
    let Some(next) = next.filter(|n| n.id != cur.id) else {
        if app.dj.armed.take().is_some() {
            app.audio.set_dj_armed(None);
        }
        return;
    };
    let inn = app.dj_analysis(&next, true);
    let planned = match (out, inn) {
        (Some(a), Some(b)) => {
            let spec = app.dj_spec(&cur.id, &next.id);
            let (natural, auto_diag) = if spec.preset == Preset::Auto {
                let (p, why, sc) = auto_plan(&a, &b);
                (p, Some((why, sc)))
            } else {
                (plan(&a, &b, spec), None)
            };
            let end_ms = a.music_end_ms as f64;
            // Mix now's plan stands while it's for these two songs and still ahead.
            let pos_ms = app.audio.status.position_smooth().as_secs_f64() * 1000.0;
            if app.dj.mix_at.as_ref().is_some_and(|m| m.generation != app.generation || m.next != next.id || m.plan.mix_out_ms + m.plan.len_ms < pos_ms) {
                app.dj.mix_at = None;
            }
            app.dj.natural_out_ms = Some(natural.mix_out_ms);
            let chosen = match (&app.dj.mix_at, app.dj.scrub_rearm) {
                (Some(m), _) => m.plan,
                (None, Some((g, from_ms))) if g == app.generation && from_ms > natural.mix_out_ms && from_ms + 3_500.0 < end_ms => plan_now(&a, &b, spec, from_ms),
                _ => {
                    if app.dj.scrub_rearm.is_some_and(|(g, _)| g != app.generation) {
                        app.dj.scrub_rearm = None;
                    }
                    natural
                }
            };
            let auto_diag = auto_diag.filter(|_| chosen == natural);
            Some((chosen, end_ms, auto_diag))
        }
        _ => None,
    };
    let key = planned.map(|(p, _, _)| (app.generation, next.id.clone(), p));
    if key != app.dj.armed {
        let auto_diag = planned.and_then(|(_, _, d)| d);
        let armed = planned.map(|(plan, out_end_ms, _)| crate::audio::dj::Armed { out_gen: app.generation, in_id: next.id.clone(), in_gen: 0, plan, out_end_ms });
        if let Some(a) = &armed {
            if let Some((why, sc)) = auto_diag {
                log::info!(
                    "dj: armed {} -> {}: {:?} {:?}/{:?}/{:?}/{:?} {}b out={:.0}ms in={:.0}ms len={:.0}ms x{:.4}{}{} (cost={:.2}: bass={:.2} voc={:.2} harm={:.2} energy={:.2} stretch={:.2} pos={:.2} phrase={:.2})",
                    cur.id, next.id, why, a.plan.spec.volume, a.plan.spec.eq, a.plan.spec.filter, a.plan.spec.fx,
                    a.plan.spec.bars, a.plan.mix_out_ms, a.plan.mix_in_ms, a.plan.len_ms, a.plan.ratio,
                    if a.plan.tempo_ramp { " RAMP" } else { "" },
                    if a.plan.varispeed { " VARI" } else { "" },
                    sc.total, sc.bass_clash, sc.vocal_clash, sc.harmonic_clash, sc.energy_dip, sc.stretch_cost, sc.position_cost, sc.phrase_bonus
                );
            } else {
                log::info!("dj: armed {} into {}: {:?} from {:.0} ms over {:.0} ms, ×{:.3}", cur.id, next.id, a.plan.spec, a.plan.mix_out_ms, a.plan.len_ms, a.plan.ratio);
            }
        }
        app.audio.set_dj_armed(armed);
        app.dj.armed = key;
    }
}

// ------------------------------------------------------------------ The player bar

/// The player bar's Next while songs mix: Mix now. Waiting for its point it counts down
/// (a click calls it off); Shift-click skips straight to the next song, as Next does.
pub(super) fn mix_button(app: &mut App, ui: &mut Ui, at: egui::Pos2, size: f32, now: f64) {
    let rect = Rect::from_center_size(at, egui::Vec2::splat(size + 16.0));
    let (mixing, waiting) = (app.mixing_in.is_some(), app.mix_now_in());
    let tip = if mixing {
        crate::tr!("dj-mix-now-mixing-tip")
    } else if waiting.is_some() {
        crate::tr!("dj-mix-now-cancel-tip")
    } else {
        crate::tr!("dj-mix-now-tip")
    };
    let resp = named(ui.interact(rect, ui.scope_id().with("dj-mix-now"), Sense::click()), crate::tr!("dj-mix-now")).on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let accent = app.accent_color();
    let busy = mixing || waiting.is_some();
    let press = if resp.is_pointer_button_down_on() { 0.92 } else { 1.0 };
    if busy {
        let pulse = 0.5 + 0.3 * ((now * 4.0).sin() as f32 * 0.5 + 0.5);
        ui.painter().circle_filled(at, (size / 2.0 + 6.0) * press, theme::with_alpha(accent, pulse));
        ui.ctx().request_repaint();
    } else if h > 0.0 {
        ui.painter().circle_filled(at, size / 2.0 + 8.0, theme::glass(0.10 * h));
    }
    widgets::focus_ring(ui, &resp, rect, size / 2.0 + 8.0);
    match waiting.filter(|_| !mixing) {
        // How long until it begins.
        Some(d) => {
            let g = ui.painter().layout_no_wrap(d.as_secs().max(1).to_string(), theme::semibold(size * 0.55), Color32::WHITE);
            ui.painter().galley(at - g.size() / 2.0, g, Color32::WHITE);
        }
        // Two songs, one over the other.
        None => {
            let color = if busy { Color32::WHITE } else { theme::lerp_color(accent, theme::text(), h * 0.35) };
            let (r, apart) = (size * 0.27 * press, size * 0.17 * press);
            for dx in [-apart, apart] {
                ui.painter().circle_stroke(at + vec2(dx, 0.0), r, Stroke::new(1.8, color));
            }
        }
    }
    if resp.clicked() {
        if ui.input(|i| i.modifiers.shift) {
            app.next();
        } else if !mixing {
            app.mix_now();
        }
    }
}

/// Where the song playing starts mixing into the next, on the player bar's progress
/// `line`: the stretch it mixes over, and a mark where that begins which can be dragged
/// to another of the song's phrase turns (they show while it's held), or double-clicked
/// back to where it would be left to itself.
pub(super) fn mix_marker(app: &mut App, ui: &mut Ui, line: Rect, total: f32) {
    let Some((out_ms, len_ms)) = app.dj_mix_span().filter(|_| total > 0.0) else { return };
    let x = |ms: f64| line.left() + line.width() * (ms as f32 / 1000.0 / total).clamp(0.0, 1.0);
    let drag_id = ui.scope_id().with("dj-mix-mark-at");
    let dragged: Option<f64> = ui.ctx().data(|d| d.get_temp(drag_id));
    let at_ms = dragged.unwrap_or(out_ms);
    let hit = Rect::from_center_size(pos2(x(at_ms), line.center().y - 3.0), vec2(16.0, 24.0));
    // Not where the narrow window's queue floats over the line.
    if app.queue_float.is_some_and(|q| q.intersects(hit)) {
        return;
    }
    // Its own target over the line's, which would seek.
    let area = egui::Area::new(ui.scope_id().with("dj-mix-mark-hit")).order(egui::Order::Middle).constrain(false).fixed_pos(hit.min).show(ui.ctx(), |ui| ui.allocate_rect(hit, Sense::click_and_drag()));
    ui.ctx().move_to_top(area.response.layer_id);
    let resp = named(area.inner, crate::tr!("dj-mix-mark")).on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    let held = resp.dragged_by(egui::PointerButton::Primary);
    let accent = app.accent_color();
    let h = theme::anim_bool(ui.ctx(), drag_id.with("h"), resp.hovered() || held, 0.15);
    // The stretch it mixes over, on the line; the mark stands over it, clear of the bar's clip.
    let band = Rect::from_min_max(pos2(x(at_ms), line.top()), pos2(x(at_ms + len_ms).max(x(at_ms) + 2.0), line.bottom()));
    ui.painter().rect_filled(band, 0.0, theme::with_alpha(accent, 0.45 + 0.2 * h));
    let over = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Middle, ui.scope_id().with("dj-mix-mark")));
    if held {
        for p in app.dj_mix_points() {
            over.rect_filled(Rect::from_center_size(pos2(x(p), line.center().y), vec2(1.5, line.height() + 5.0)), 0.5, theme::with_alpha(theme::text(), 0.5));
        }
    }
    let top = line.top() - 7.0 - 2.0 * h;
    over.rect_filled(Rect::from_min_max(pos2(x(at_ms) - 1.0, top), pos2(x(at_ms) + 1.0, line.bottom())), 1.0, accent);
    over.circle_filled(pos2(x(at_ms), top), 3.0 + 1.5 * h, accent);
    over.circle_stroke(pos2(x(at_ms), top), 3.0 + 1.5 * h, Stroke::new(1.0, theme::shade(0.35)));
    if h > 0.0 {
        // When, over everything, as the line's own time is.
        let tips = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, ui.scope_id().with("dj-mix-mark-tip")));
        // And, until it's held, what can be done with it.
        let time = super::fmt_time((at_ms / 1000.0) as u32);
        let label = if held {
            crate::tr!("dj-mix-mark-at", time = time)
        } else if app.dj.mix_at.is_some() {
            crate::tr!("dj-mix-mark-moved", time = time)
        } else {
            crate::tr!("dj-mix-mark-hint", time = time)
        };
        let g = tips.layout_no_wrap(label, theme::semibold(12.0), Color32::WHITE);
        let bg = Rect::from_center_size(pos2(x(at_ms).clamp(line.left() + g.size().x / 2.0, line.right() - g.size().x / 2.0), top - 18.0), g.size() + vec2(12.0, 6.0));
        tips.rect_filled(bg, 6.0, theme::with_alpha(theme::shade(0.75), h));
        tips.galley(bg.min + vec2(6.0, 3.0), g, Color32::WHITE);
    }
    if held && let Some(p) = resp.interact_pointer_pos() {
        // It locks on to the nearest place it can go.
        let ms = ((p.x - line.left()) / line.width()).clamp(0.0, 1.0) as f64 * total as f64 * 1000.0;
        let nearest = app.dj_mix_points().into_iter().min_by(|a, b| (a - ms).abs().total_cmp(&(b - ms).abs()));
        if let Some(n) = nearest {
            ui.ctx().data_mut(|d| d.insert_temp(drag_id, n));
        }
        ui.ctx().request_repaint();
    } else if let Some(to) = dragged {
        ui.ctx().data_mut(|d| d.remove::<f64>(drag_id));
        app.dj_move_mix(Some(to));
    }
    if resp.double_clicked() {
        app.dj_move_mix(None);
    }
}

// ------------------------------------------------------------------ Up next

/// Between two songs in Up next, while mixing: a small button where the pointer is
/// near the line between them, for Edit transition. True when it's clicked.
pub(super) fn queue_gap(ui: &mut Ui, row: Rect, i: usize) -> bool {
    let y = row.bottom();
    let near = ui.input(|inp| inp.pointer.hover_pos()).is_some_and(|p| row.x_range().contains(p.x) && (p.y - y).abs() <= 9.0);
    let r = Rect::from_center_size(pos2(row.center().x, y), vec2(30.0, 18.0));
    let id = ui.scope_id().with(("dj-gap", i));
    let shown = theme::anim_bool(ui.ctx(), id, near, 0.12);
    if shown <= 0.0 {
        return false;
    }
    let resp = named(ui.interact(r, id.with("b"), Sense::click()), crate::tr!("dj-edit-transition")).on_hover_text(crate::tr!("dj-edit-transition")).on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = theme::lerp_color(theme::menu_fill_solid(), theme::text(), if resp.hovered() { 0.12 } else { 0.0 });
    let p = ui.painter().clone().with_layer_id(egui::LayerId::new(egui::Order::Foreground, ui.scope_id().with("dj-gap-layer")));
    let p = p.with_clip_rect(ui.clip_rect().expand(10.0));
    p.rect_filled(r, 9.0, theme::with_alpha(fill, shown));
    p.rect_stroke(r, 9.0, Stroke::new(1.0, theme::glass(0.25 * shown)), egui::StrokeKind::Inside);
    for (k, hgt) in [5.0, 9.0, 12.0, 7.0, 4.0].iter().enumerate() {
        let x = r.center().x + (k as f32 - 2.0) * 3.5;
        p.line_segment([pos2(x, r.center().y - hgt / 2.0), pos2(x, r.center().y + hgt / 2.0)], Stroke::new(1.6, theme::with_alpha(theme::text(), shown)));
    }
    resp.clicked()
}

// ------------------------------------------------------------------ the panel

/// Edit transition, in Up next's place.
pub(super) fn panel(app: &mut App, ui: &mut Ui) {
    let pair = app.dj_panel_pair();
    let (saved, spec, plan_now) = match &pair {
        Some((a, b)) => {
            let saved = app.dj_saved(&a.id, &b.id);
            let spec = app.dj_spec(&a.id, &b.id);
            let ready = (ready(app, &a.id), ready(app, &b.id));
            let p = match &ready {
                (Some(x), Some(y)) => Some((plan(x, y, spec), x.clone(), y.clone())),
                _ => None,
            };
            (saved, spec, p)
        }
        None => (None, TransitionSpec::default(), None),
    };
    let editing = app.dj.panel.as_ref().zip(pair.as_ref()).and_then(|(p, (a, b))| p.draft_for(&a.id, &b.id));
    let dirty = editing.is_some_and(|s| s != saved.unwrap_or_default() || saved.is_none() && s != TransitionSpec::default());

    // Heading: Edit transition, Save, Close.
    let mut save = false;
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(super::titlebar::right_gap(ui.ctx(), ui.max_rect(), 0.0));
            if icon_button(ui, icon::X, 16.0, crate::tr!("dj-close-transition"), false).clicked() {
                app.dj_close_panel();
            }
            ui.add_space(4.0);
            ui.add_enabled_ui(dirty && pair.is_some(), |ui| {
                save = widgets::pill(ui, crate::tr!("dj-save"), None, dirty).clicked();
            });
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let label = crate::tr!("dj-edit-transition");
                let font = theme::bold(20.0);
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ui.fonts_mut(|f| f.row_height(&font))), Sense::hover());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
                widgets::text_at(ui, r.min, label, font, theme::text(), r.width());
            });
        });
    });
    if save
        && let (Some((a, b)), Some(s)) = (&pair, editing)
    {
        if let Err(e) = app.library_db.save_dj_transition(&a.id, &b.id, &s) {
            log::warn!("dj: couldn't save the transition: {e:#}");
        }
        app.dj.saved.insert((a.id.clone(), b.id.clone()), Some(s));
        if let Some(p) = &mut app.dj.panel {
            p.draft = None;
        }
        app.toast(crate::tr!("dj-saved"));
    }
    ui.add_space(10.0);
    let Some((out, inn)) = pair else {
        ui.label(egui::RichText::new(crate::tr!("dj-nothing-next")).font(theme::regular(14.0)).color(theme::text_dim()));
        return;
    };

    egui::ScrollArea::vertical().id_salt("dj-panel").auto_shrink(false).show(ui, |ui| {
        let w = ui.available_width();
        song_row(ui, &out, plan_now.as_ref().map(|(_, a, _)| &**a));
        ui.add_space(8.0);
        let mut new_spec = None;
        match &plan_now {
            Some((p, a, b)) => {
                if let Some(s) = mixer(app, ui, w, (&out.id, &inn.id), p, a, b, spec) {
                    new_spec = Some(s);
                }
            }
            None => waiting(ui, w, [app.dj_state(&out.id), app.dj_state(&inn.id)]),
        }
        ui.add_space(8.0);
        song_row(ui, &inn, plan_now.as_ref().map(|(_, _, b)| &**b));
        // Beats laid over each other (picked by hand) on a grid that isn't trusted.
        if let Some((p, a, b)) = &plan_now
            && kicks_may_drift(p, a, b)
        {
            ui.add_space(6.0);
            ui.label(egui::RichText::new(crate::tr!("dj-grid-uncertain")).font(theme::regular(13.0)).color(theme::text_dim()));
        }
        ui.add_space(16.0);
        if let Some((p, ..)) = &plan_now
            && let Some(s) = controls(ui, w, p, spec)
        {
            new_spec = Some(s);
        }
        if let Some(s) = new_spec {
            app.dj_stop_preview();
            if let Some(panel) = &mut app.dj.panel {
                panel.draft = Some(((out.id.clone(), inn.id.clone()), s));
            }
        }
        // Reordering what's to come, for the playing song's transitions.
        if app.dj.panel.as_ref().is_some_and(|p| p.pair.is_none())
            && app.queue.index.is_some_and(|i| i + 2 < app.queue.entries.len())
        {
            ui.add_space(14.0);
            if widgets::pill(ui, crate::tr!("dj-order-queue"), Some(icon::SHUFFLE), false).on_hover_text(crate::tr!("dj-order-queue-tip")).clicked() {
                app.dj_reorder_queue();
            }
        }
        ui.add_space(12.0);
    });
}

fn ready(app: &App, id: &str) -> Option<Arc<TrackAnalysis>> {
    match app.dj.analyses.get(id) {
        Some(Analysis::Ready(a)) => Some(a.clone()),
        _ => None,
    }
}

/// A song in the panel: its art, title and artist, tempo and key.
fn song_row(ui: &mut Ui, t: &Track, a: Option<&TrackAnalysis>) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
    let art = Rect::from_min_size(pos2(r.left(), r.center().y - 15.0), vec2(30.0, 30.0));
    widgets::paint_cover(ui, art, &t.thumbs, 4.0, 1.0);
    let mut right = r.right();
    if let Some(a) = a {
        // The key's badge, coloured by its place on the Camelot wheel.
        let key = a.key.as_str();
        let g = ui.painter().layout_no_wrap(key.to_owned(), theme::bold(12.5), Color32::PLACEHOLDER);
        let badge = Rect::from_min_size(pos2(right - g.size().x - 10.0, r.center().y - 10.0), vec2(g.size().x + 10.0, 20.0));
        let fill = camelot_color(key);
        ui.painter().rect_filled(badge, 4.0, fill);
        ui.painter().galley(badge.center() - g.size() / 2.0, g, widgets::contrast(fill));
        right = badge.left() - 8.0;
        let bpm = crate::tr!("dj-bpm", bpm = format!("{:.0}", a.bpm));
        let g = ui.painter().layout_no_wrap(bpm, theme::regular(14.0), theme::text_dim());
        right -= g.size().x;
        ui.painter().galley(pos2(right, r.center().y - g.size().y / 2.0), g, theme::text_dim());
        right -= 12.0;
    }
    let x = art.right() + 12.0;
    let font = theme::semibold(14.5);
    let y = r.center().y - ui.fonts_mut(|f| f.row_height(&font)) / 2.0;
    let (tr, _) = text_at_elided(ui, pos2(x, y), &t.title, font.clone(), theme::text(), (right - x).max(0.0));
    let rest = right - tr.right() - 4.0;
    if rest > 40.0 {
        text_at_elided(ui, pos2(tr.right() + 4.0, y), &format!("• {}", t.artist_line()), theme::regular(14.5), theme::text_dim(), rest);
    }
}

/// The Camelot wheel's colour for a key such as "8A": round the wheel, the B (major)
/// ring a little lighter.
fn camelot_color(key: &str) -> Color32 {
    let n: f32 = key.trim_end_matches(['A', 'B']).parse().unwrap_or(1.0);
    let hue = ((180.0 + (12.0 - n) * 30.0) % 360.0) / 360.0;
    let light = if key.ends_with('B') { 0.72 } else { 0.62 };
    egui::ecolor::Hsva::new(hue, 0.55, light + 0.2, 1.0).into()
}

/// While a song's analysis is on its way, or if it couldn't be had.
fn waiting(ui: &mut Ui, w: f32, states: [Option<&Analysis>; 2]) {
    let (r, _) = ui.allocate_exact_size(vec2(w, 200.0), Sense::hover());
    ui.painter().rect_filled(r, 12.0, theme::glass(0.05));
    let failed = states.iter().any(|s| matches!(s, Some(Analysis::Failed)));
    let text = if failed { crate::tr!("dj-analysis-failed") } else { crate::tr!("dj-analyzing") };
    if !failed {
        egui::Spinner::new().size(22.0).paint_at(ui, Rect::from_center_size(r.center() - vec2(0.0, 16.0), vec2(22.0, 22.0)));
    }
    ui.painter().text(r.center() + vec2(0.0, if failed { 0.0 } else { 14.0 }), Align2::CENTER_CENTER, text, theme::regular(13.5), theme::text_dim());
}

/// The two waveforms on one bar grid, the transition over them, its automation, the
/// playhead, and the preview and length buttons. A new spec when the length changes.
#[allow(clippy::too_many_arguments)]
fn mixer(app: &mut App, ui: &mut Ui, w: f32, ids: (&str, &str), p: &Plan, a: &TrackAnalysis, b: &TrackAnalysis, spec: TransitionSpec) -> Option<TransitionSpec> {
    const LANE: f32 = 108.0;
    const MID: f32 = 44.0;
    let (rect, _) = ui.allocate_exact_size(vec2(w, LANE * 2.0 + MID + 16.0), Sense::hover());
    let top = Rect::from_min_size(rect.min, vec2(w, LANE));
    let bottom = Rect::from_min_size(pos2(rect.left(), top.bottom() + MID), vec2(w, LANE));
    // On the outgoing song's clock: the transition and a little either side.
    let bar = p.out_beat_ms * 4.0;
    let pad = (p.len_ms * 0.3).max(bar * 2.0);
    let (v0, v1) = (p.mix_out_ms - pad, p.mix_out_ms + p.len_ms + pad);
    let x_of = |ms: f64| rect.left() + ((ms - v0) / (v1 - v0)) as f32 * w;
    let ms_of = |x: f32| v0 + (x - rect.left()) as f64 / w as f64 * (v1 - v0);
    // The incoming song's clock against it: from its mix-in point, at the matched tempo.
    let in_ms = |out_ms: f64| p.mix_in_ms + (out_ms - p.mix_out_ms) * p.ratio;
    let painter = ui.painter_at(rect.expand2(vec2(0.0, 2.0)));
    let (x0, x1) = (x_of(p.mix_out_ms), x_of(p.mix_out_ms + p.len_ms));

    // The overlap: a lighter stretch behind both songs.
    painter.rect_filled(Rect::from_x_y_ranges(x0..=x1, top.top()..=bottom.bottom()), 10.0, theme::glass(0.06));
    // The bar grid: beats faint, bars stronger, every fourth bar stronger still.
    let beat = p.out_beat_ms;
    let first = p.out_anchor_ms + ((v0 - p.out_anchor_ms) / beat).ceil() * beat;
    let mut k = ((first - p.out_anchor_ms) / beat).round() as i64;
    let mut ms = first;
    while ms <= v1 {
        let x = x_of(ms);
        let a_ = if k.rem_euclid(16) == 0 { 0.22 } else if k.rem_euclid(4) == 0 { 0.13 } else { 0.05 };
        painter.line_segment([pos2(x, top.top()), pos2(x, bottom.bottom())], Stroke::new(1.0, theme::glass(a_)));
        ms += beat;
        k += 1;
    }
    waveform(&painter, top, a, ms_of);
    waveform(&painter, bottom, b, |x| in_ms(ms_of(x)));
    // Each song's part outlined, and its automation over it.
    for (lane, incoming) in [(top, false), (bottom, true)] {
        let r = Rect::from_x_y_ranges(x0..=x1, lane.top()..=lane.bottom());
        painter.rect_stroke(r, 8.0, Stroke::new(1.5, theme::glass(0.35)), egui::StrokeKind::Inside);
        automation(&painter, lane, (x0, x1), &p.spec, incoming);
    }
    // Playhead: the preview's, or the song's own while it's this pair playing.
    let previewing = app.dj.preview.as_ref().filter(|pv| pv.pair == (ids.0.to_owned(), ids.1.to_owned()));
    let head = match previewing.and_then(|pv| pv.playing.as_ref().map(|(_, pl)| pv.from_ms + pl.get_pos().as_secs_f64() * 1000.0)) {
        Some(ms) => Some(ms),
        None if app.current().is_some_and(|t| t.id == ids.0) && app.queue.upcoming().is_some_and(|t| t.id == ids.1) => Some(app.audio.status.position().as_secs_f64() * 1000.0),
        None => None,
    };
    if let Some(ms) = head.filter(|ms| (v0..=v1).contains(ms)) {
        let x = x_of(ms);
        let accent = app.accent_color();
        painter.line_segment([pos2(x, top.top()), pos2(x, bottom.bottom())], Stroke::new(2.0, accent));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    }

    // Preview, between the songs.
    let mid = (x0 + x1) / 2.0;
    let br = Rect::from_center_size(pos2(mid, top.bottom() + MID / 2.0), vec2(40.0, 34.0));
    let state = previewing.map(|pv| pv.playing.is_some());
    let name = if state.is_some() { crate::tr!("dj-preview-stop") } else { crate::tr!("dj-preview") };
    let resp = named(ui.interact(br, ui.scope_id().with("dj-preview"), Sense::click()), name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    ui.painter().rect_filled(br, 12.0, theme::lerp_color(theme::menu_fill_solid(), theme::text(), 0.08 + 0.08 * h));
    widgets::focus_ring(ui, &resp, br, 12.0);
    match state {
        Some(true) => {
            ui.painter().rect_filled(Rect::from_center_size(br.center(), vec2(12.0, 12.0)), 2.0, theme::text());
        }
        Some(false) => egui::Spinner::new().size(16.0).color(theme::text()).paint_at(ui, Rect::from_center_size(br.center(), vec2(16.0, 16.0))),
        None => icon_at(ui, br.center(), icon::PLAY, 16.0, theme::text()),
    }
    if resp.clicked() {
        if previewing.is_some() {
            app.dj_stop_preview();
        } else {
            app.dj_stop_preview();
            let (out, inn) = app.dj_panel_pair().unzip();
            if let (Some(out), Some(inn)) = (out, inn) {
                app.dj.asks += 1;
                let ask = app.dj.asks;
                let from_ms = (p.mix_out_ms - PREVIEW_BARS * bar).max(0.0);
                app.dj.preview = Some(Preview { ask, pair: (out.id.clone(), inn.id.clone()), from_ms, playing: None, resume: false });
                let (so, si) = (app.song_of(&out), app.song_of(&inn));
                app.backend.request(Req::DjPreview { ask, out: (out.id, so.map(Box::new)), inn: (inn.id, si.map(Box::new)), plan: Box::new(*p), from_ms, after_ms: PREVIEW_BARS * bar });
            }
        }
    }

    // The length, under the songs: a menu of lengths.
    let label = crate::tr!("dj-bars", bars = p.spec.bars.to_string());
    let g = ui.painter().layout_no_wrap(label.clone(), theme::semibold(14.0), theme::text());
    let lr = Rect::from_center_size(pos2(mid, bottom.bottom()), vec2(g.size().x + 26.0, 30.0));
    let resp = named(ui.interact(lr, ui.scope_id().with("dj-bars"), Sense::click()), crate::tr!("dj-length")).on_hover_text(crate::tr!("dj-length")).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    ui.painter().rect_filled(lr, 15.0, theme::lerp_color(theme::menu_fill_solid(), theme::text(), 0.08 + 0.08 * h));
    widgets::focus_ring(ui, &resp, lr, 15.0);
    ui.painter().galley(lr.center() - g.size() / 2.0, g, theme::text());
    let mut picked = None;
    widgets::menu_popup(&resp).show(|ui| {
        widgets::menu_body(ui, 140.0);
        for bars in BAR_CHOICES {
            if widgets::menu_choice(ui, &crate::tr!("dj-bars", bars = bars.to_string()), p.spec.bars == bars) {
                picked = Some(bars);
            }
        }
    });
    picked.filter(|&bars| bars != p.spec.bars).map(|bars| TransitionSpec { preset: Preset::Custom, bars, beatmatch: spec.beatmatch, ..p.spec })
}

/// A song's waveform, coloured by band: bass, then mids and highs over it. `ms_of`
/// gives the song's time at each x.
fn waveform(painter: &egui::Painter, lane: Rect, a: &TrackAnalysis, ms_of: impl Fn(f32) -> f64) {
    let cy = lane.center().y;
    let half = lane.height() / 2.0 - 4.0;
    let hz = ENV_HZ as f64 / 1000.0;
    let step = 2.0;
    let mut x = lane.left();
    while x < lane.right() {
        let (m0, m1) = (ms_of(x), ms_of(x + step));
        if m1 >= 0.0 && m0 <= a.duration_ms as f64 {
            let (i0, i1) = ((m0.min(m1) * hz).floor().max(0.0) as usize, (m0.max(m1) * hz).ceil().max(0.0) as usize);
            let peak = |env: &[u8]| env.get(i0..=i1.min(env.len().saturating_sub(1))).and_then(|s| s.iter().max().copied()).unwrap_or(0) as f32 / 255.0;
            for (env, scale, color) in [(&a.bass, 1.0, BASS), (&a.mid, 0.78, MIDS), (&a.high, 0.5, HIGHS)] {
                let hgt = peak(env) * half * scale;
                if hgt > 0.5 {
                    painter.rect_filled(Rect::from_x_y_ranges(x..=x + step - 0.5, cy - hgt..=cy + hgt), 0.0, color);
                }
            }
        }
        x += step;
    }
}

/// How open a deck's filters leave it, 0 (closed as far as they go) to 1 (open).
fn openness(d: &DeckParams) -> f32 {
    use crate::audio::dj::transition::{OPEN_HP, OPEN_LP};
    let lp = ((d.lp_hz / 250.0).ln() / (OPEN_LP / 250.0).ln()).clamp(0.0, 1.0);
    let hp = 1.0 - ((d.hp_hz / OPEN_HP).ln() / (1_200.0 / OPEN_HP).ln()).clamp(0.0, 1.0);
    lp.min(hp)
}

/// One song's automation (volume, bass and filter) over its lane, flat either side of
/// the transition where the song plays.
fn automation(painter: &egui::Painter, lane: Rect, (x0, x1): (f32, f32), spec: &TransitionSpec, incoming: bool) {
    const N: usize = 96;
    let inset = 8.0;
    let y_of = |v: f32, k: f32| lane.bottom() - inset - v * (lane.height() - 2.0 * inset) + k * 2.5;
    type Value = fn(&DeckParams) -> f32;
    let lanes: [(Color32, Value); 3] = [(VOLUME, |d| d.gain.min(1.0)), (EQ, |d| d.bass), (FILTER, openness)];
    for (k, (color, value)) in lanes.into_iter().enumerate() {
        let mut pts: Vec<Pos2> = Vec::with_capacity(N + 3);
        let start = value(&deck_params(spec, 0.0, incoming));
        let end = value(&deck_params(spec, 1.0, incoming));
        if !incoming {
            pts.push(pos2(lane.left(), y_of(start, k as f32)));
        }
        for i in 0..=N {
            let t = i as f32 / N as f32;
            let v = value(&deck_params(spec, t, incoming));
            pts.push(pos2(x0 + (x1 - x0) * t, y_of(v, k as f32)));
        }
        if incoming {
            pts.push(pos2(lane.right(), y_of(end, k as f32)));
        }
        painter.add(egui::Shape::line(pts, Stroke::new(2.0, color)));
    }
}

/// Presets, each lane's setting and beatmatching. A new spec when one changes.
fn controls(ui: &mut Ui, w: f32, p: &Plan, spec: TransitionSpec) -> Option<TransitionSpec> {
    let mut out = None;
    divider_label(ui, w, crate::tr!("dj-presets"));
    ui.add_space(10.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        for preset in Preset::SHOWN {
            if widgets::chip(ui, preset_name(preset), spec.preset == preset).clicked() && spec.preset != preset {
                out = Some(if preset == Preset::Auto { TransitionSpec { beatmatch: spec.beatmatch, ..TransitionSpec::default() } } else { TransitionSpec::preset(preset, spec.beatmatch) });
            }
        }
    });
    ui.add_space(12.0);
    let custom = |f: &dyn Fn(&mut TransitionSpec)| {
        let mut s = TransitionSpec { preset: Preset::Custom, beatmatch: spec.beatmatch, ..p.spec };
        f(&mut s);
        s
    };
    if let Some(v) = lane_row(ui, w, VOLUME, crate::tr!("dj-volume"), p.spec.volume, &VolumeLane::ALL, volume_name) {
        out = Some(custom(&|s| s.volume = v));
    }
    if let Some(v) = lane_row(ui, w, EQ, crate::tr!("dj-eq"), p.spec.eq, &EqLane::ALL, eq_name) {
        out = Some(custom(&|s| s.eq = v));
    }
    if let Some(v) = lane_row(ui, w, FILTER, crate::tr!("dj-filter"), p.spec.filter, &FilterLane::ALL, filter_name) {
        out = Some(custom(&|s| s.filter = v));
    }
    if let Some(v) = lane_row(ui, w, FX, crate::tr!("dj-fx"), p.spec.fx, &FxLane::ALL, fx_name) {
        out = Some(custom(&|s| s.fx = v));
    }
    // Beatmatching: on unless it's switched off; the tempos may be too far apart for it.
    let (r, _) = ui.allocate_exact_size(vec2(w, 48.0), Sense::hover());
    ui.painter().rect_filled(r, 10.0, theme::glass(0.06));
    let label = crate::tr!("dj-beatmatch");
    let far = spec.beatmatch && p.tempos_too_far();
    let ly = if far { r.center().y - 8.0 } else { r.center().y };
    ui.painter().text(pos2(r.left() + 16.0, ly), Align2::LEFT_CENTER, label, theme::regular(14.5), theme::text());
    if far {
        ui.painter().text(pos2(r.left() + 16.0, ly + 17.0), Align2::LEFT_CENTER, crate::tr!("dj-beatmatch-far"), theme::regular(12.0), theme::text_dim());
    }
    let mut on = spec.beatmatch;
    let sw = Rect::from_center_size(pos2(r.right() - 16.0 - 22.0, r.center().y), vec2(44.0, 26.0));
    let mut child = ui.new_child(UiBuilder::new().max_rect(sw));
    if super::pages::toggle(&mut child, &mut on, label).changed() {
        out = Some(TransitionSpec { beatmatch: on, ..spec });
    }
    out
}

fn divider_label(ui: &mut Ui, w: f32, text: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(w, 18.0), Sense::hover());
    let g = ui.painter().layout_no_wrap(text.to_owned(), theme::regular(13.0), theme::text_dim());
    let gw = g.size().x + 24.0;
    let line = Stroke::new(1.0, theme::glass(0.14));
    ui.painter().hline(r.left()..=r.center().x - gw / 2.0, r.center().y, line);
    ui.painter().hline(r.center().x + gw / 2.0..=r.right(), r.center().y, line);
    ui.painter().galley(r.center() - g.size() / 2.0, g, theme::text_dim());
}

/// One lane's row: its colour, name and setting, which opens a menu of the others.
fn lane_row<T: Copy + PartialEq>(ui: &mut Ui, w: f32, mark: Color32, label: &str, value: T, all: &[T], name: fn(T) -> &'static str) -> Option<T> {
    let (r, resp) = ui.allocate_exact_size(vec2(w, 48.0), Sense::click());
    let resp = named(resp, label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || open, 0.15);
    ui.painter().rect_filled(r, 10.0, theme::glass(0.06 + 0.04 * h));
    widgets::focus_ring(ui, &resp, r, 10.0);
    ui.painter().rect_filled(Rect::from_center_size(pos2(r.left() + 17.0, r.center().y), vec2(3.0, 16.0)), 1.5, mark);
    ui.painter().text(pos2(r.left() + 27.0, r.center().y), Align2::LEFT_CENTER, label, theme::regular(14.5), theme::text());
    icon_at(ui, pos2(r.right() - 22.0, r.center().y), icon::CHEVRON_DOWN, 16.0, theme::text_dim());
    let label_w = ui.painter().layout_no_wrap(label.to_owned(), theme::regular(14.5), theme::text()).size().x;
    let room = r.right() - 40.0 - (r.left() + 27.0 + label_w + 16.0);
    let g = widgets::galley(ui, name(value), theme::regular(14.0), theme::text_dim(), room.max(0.0));
    ui.painter().galley(pos2(r.right() - 40.0 - g.size().x, r.center().y - g.size().y / 2.0), g, theme::text_dim());
    ui.add_space(8.0);
    let mut picked = None;
    widgets::menu_popup(&resp).align(egui::RectAlign::BOTTOM_END).show(|ui| {
        widgets::menu_body(ui, 220.0);
        for &v in all {
            if widgets::menu_choice(ui, name(v), v == value) {
                picked = Some(v);
            }
        }
    });
    picked.filter(|v| *v != value)
}

fn preset_name(p: Preset) -> &'static str {
    match p {
        Preset::Auto => crate::tr!("dj-preset-auto"),
        Preset::Fade => crate::tr!("dj-preset-fade"),
        Preset::Rise => crate::tr!("dj-preset-rise"),
        Preset::Blend => crate::tr!("dj-preset-blend"),
        Preset::Wave => crate::tr!("dj-preset-wave"),
        Preset::Cut => crate::tr!("dj-preset-cut"),
        Preset::Custom => crate::tr!("dj-preset-custom"),
        Preset::Layer => crate::tr!("dj-preset-layer"),
        Preset::Echo => crate::tr!("dj-preset-echo"),
        Preset::Roll => crate::tr!("dj-preset-roll"),
    }
}

fn volume_name(v: VolumeLane) -> &'static str {
    match v {
        VolumeLane::Overlap => crate::tr!("dj-volume-overlap"),
        VolumeLane::FadeOutIn => crate::tr!("dj-volume-fade"),
        VolumeLane::Cut => crate::tr!("dj-volume-cut"),
        VolumeLane::EchoOut => crate::tr!("dj-volume-echo"),
    }
}

fn eq_name(v: EqLane) -> &'static str {
    match v {
        EqLane::None => crate::tr!("dj-none"),
        EqLane::BassSwap => crate::tr!("dj-eq-bass-swap"),
        EqLane::CenterBassSwap => crate::tr!("dj-eq-center-bass-swap"),
        EqLane::Layered => crate::tr!("dj-eq-layered"),
        EqLane::BassDrop => crate::tr!("dj-eq-bass-drop"),
    }
}

fn fx_name(v: FxLane) -> &'static str {
    match v {
        FxLane::None => crate::tr!("dj-none"),
        FxLane::EchoThrow => crate::tr!("dj-fx-echo-throw"),
        FxLane::Roll => crate::tr!("dj-fx-roll"),
    }
}

fn filter_name(v: FilterLane) -> &'static str {
    match v {
        FilterLane::None => crate::tr!("dj-none"),
        FilterLane::LowPassOut => crate::tr!("dj-filter-low-pass-out"),
        FilterLane::HighPassIn => crate::tr!("dj-filter-high-pass-in"),
        FilterLane::Both => crate::tr!("dj-filter-both"),
        FilterLane::HighPassOut => crate::tr!("dj-filter-high-pass-out"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panel() -> Panel {
        Panel { pair: None, draft: None, queue_was_open: false }
    }

    /// How the engine's asked to mix a pair: as `dj_spec` has it.
    fn mixes(p: &Panel, saved: Option<TransitionSpec>, out_id: &str, in_id: &str) -> TransitionSpec {
        p.draft_for(out_id, in_id).or(saved).unwrap_or_default()
    }

    #[test]
    fn a_change_left_unsaved_is_dropped_on_moving_to_the_next_pair() {
        let mut p = panel();
        let blend = TransitionSpec::preset(Preset::Blend, true);
        // Blend picked for A into B, not saved.
        p.follow(Some(("a", "b")));
        p.draft = Some((("a".into(), "b".into()), blend));
        p.follow(Some(("a", "b")));
        assert_eq!(mixes(&p, None, "a", "b"), blend);
        // Not for any other pair, even while the panel's still on A into B.
        assert_eq!(mixes(&p, None, "b", "a"), TransitionSpec::default());
        // Next: B into A. It mixes as Auto, and A into B's change is gone.
        p.follow(Some(("b", "a")));
        assert_eq!(mixes(&p, None, "b", "a").preset, Preset::Auto);
        assert!(p.draft.is_none());
        assert_eq!(mixes(&p, None, "a", "b"), TransitionSpec::default());
        // Nothing next: gone too.
        p.draft = Some((("b".into(), "a".into()), blend));
        p.follow(None);
        assert!(p.draft.is_none());
    }

    #[test]
    fn turning_the_playing_playlists_switch_on_leaves_the_sessions_off() {
        let mut dj = Dj::default();
        dj.set_playlist("pl", false);
        // The player bar's button turned mixing off for the session.
        dj.session = Some(false);
        dj.set_playlist("pl", true);
        assert_eq!(dj.session, Some(false));
        assert!(!dj.on(dj.playlists["pl"]));
        // With the session not saying, the playlist's switch has it.
        dj.session = None;
        assert!(dj.on(dj.playlists["pl"]));
    }

    #[test]
    fn camelot_neighbours_get_different_colours_and_rings_differ_in_lightness() {
        assert_ne!(camelot_color("8A"), camelot_color("9A"));
        assert_ne!(camelot_color("8A"), camelot_color("8B"));
        // Unparseable keys still get a colour.
        let _ = camelot_color("");
    }
}
