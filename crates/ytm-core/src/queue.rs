//! Platform-independent playback queue model shared by desktop ytm-rs and iOS.
//!
//! Models a two-section upcoming queue after the current song:
//! - `manual`: tracks explicitly queued by the user ("Next in queue"), supporting
//!   `add_to_queue` (append to end) and `play_next` (stacking insert at a cursor
//!   that resets when the current song changes).
//! - `auto`: the remainder of the active playback context ("Next from: <name>"),
//!   supporting shuffle (auto only), repeat off/all/one, and restoring context
//!   order from the current song onwards when shuffle is turned off.

use serde::{Deserialize, Serialize};

pub use crate::library_db::TrackInput;

const MAX_HISTORY: usize = 500;
const SPLITMIX_GAMMA: u64 = 0x9e37_79b9_7f4a_7c15;

/// Origin kind of the active playback context.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextKind {
    Playlist,
    Album,
    SmartPlaylist,
    Radio,
    Liked,
    Search,
    #[serde(other)]
    Other,
}

/// Metadata describing the list a track was played from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayContext {
    pub id: String,
    pub name: String,
    pub kind: ContextKind,
}

impl PlayContext {
    pub fn new(id: impl Into<String>, name: impl Into<String>, kind: ContextKind) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            kind,
        }
    }
}

/// Repeat mode for queue progression.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

impl Repeat {
    /// Cycle through repeat modes: Off -> All -> One -> Off.
    pub fn cycle(self) -> Self {
        match self {
            Self::Off => Self::All,
            Self::All => Self::One,
            Self::One => Self::Off,
        }
    }

    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::All,
            2 => Self::One,
            _ => Self::Off,
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::All => 1,
            Self::One => 2,
        }
    }
}

/// Result of calling [`Queue::play_from_context`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayFromContextOutcome {
    /// `manual` was empty, so playback started immediately at `start_index`.
    Played,
    /// `manual` is non-empty; the model did not act and the UI should ask the user.
    NeedsChoice,
    /// The provided track list was empty; nothing changed.
    Empty,
}

/// User choice when playing from a context while `manual` is non-empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayChoice {
    AddToQueue,
    PlayNext,
    PlayNow,
}

/// Read-only snapshot of queue state for UI rendering and FFI.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct QueueSnapshot {
    pub current: Option<TrackInput>,
    pub manual: Vec<TrackInput>,
    pub auto: Vec<TrackInput>,
    pub context: Option<PlayContext>,
    pub context_name: Option<String>,
    pub shuffle: bool,
    pub repeat: Repeat,
    pub needs_choice: bool,
    pub can_go_previous: bool,
    pub play_next_cursor: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum TrackOrigin {
    Manual,
    #[default]
    Auto,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct HistoryMeta {
    origin: TrackOrigin,
    context_index: Option<usize>,
}

/// Pure, serializable playback queue model shared across platforms.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Queue {
    current: Option<TrackInput>,
    #[serde(default)]
    current_origin: TrackOrigin,
    #[serde(default)]
    current_context_index: Option<usize>,
    #[serde(default)]
    manual: Vec<TrackInput>,
    #[serde(default)]
    auto: Vec<TrackInput>,
    /// Tracks each `auto` element's original index in `context_tracks` so duplicate
    /// video IDs in a playlist still unshuffle and update context position accurately.
    #[serde(default)]
    auto_indices: Vec<Option<usize>>,
    #[serde(default)]
    history: Vec<TrackInput>,
    #[serde(default)]
    history_meta: Vec<HistoryMeta>,
    context: Option<PlayContext>,
    #[serde(default)]
    context_tracks: Vec<TrackInput>,
    last_context_index: Option<usize>,
    play_next_cursor: usize,
    shuffle: bool,
    repeat: Repeat,
    #[serde(default = "seed_rng")]
    rng_state: u64,
}

impl Default for Queue {
    fn default() -> Self {
        Self::new()
    }
}

impl Queue {
    /// Create a new empty queue with shuffle off and repeat off.
    pub fn new() -> Self {
        Self {
            current: None,
            current_origin: TrackOrigin::Auto,
            current_context_index: None,
            manual: Vec::new(),
            auto: Vec::new(),
            auto_indices: Vec::new(),
            history: Vec::new(),
            history_meta: Vec::new(),
            context: None,
            context_tracks: Vec::new(),
            last_context_index: None,
            play_next_cursor: 0,
            shuffle: false,
            repeat: Repeat::Off,
            rng_state: seed_rng(),
        }
    }

    /// Currently playing track, if any.
    pub fn current(&self) -> Option<&TrackInput> {
        self.current.as_ref()
    }

    /// Tracks explicitly queued by the user ("Next in queue").
    pub fn manual(&self) -> &[TrackInput] {
        &self.manual
    }

    /// Remaining tracks from the active playback context ("Next from: <context>").
    pub fn auto(&self) -> &[TrackInput] {
        &self.auto
    }

    /// Active playback context, if one has been started.
    pub fn context(&self) -> Option<&PlayContext> {
        self.context.as_ref()
    }

    /// Name of the active playback context, if any.
    pub fn context_name(&self) -> Option<&str> {
        self.context.as_ref().map(|c| c.name.as_str())
    }

    /// Full original track list of the active context.
    pub fn context_tracks(&self) -> &[TrackInput] {
        &self.context_tracks
    }

    /// Previously played tracks, oldest to newest (top of stack is last).
    pub fn history(&self) -> &[TrackInput] {
        &self.history
    }

    /// Whether shuffle is enabled (applies to `auto` only).
    pub fn shuffle(&self) -> bool {
        self.shuffle
    }

    /// Current repeat mode.
    pub fn repeat(&self) -> Repeat {
        self.repeat
    }

    /// True when `manual` is non-empty, meaning `play_from_context` requires a user choice.
    pub fn needs_choice(&self) -> bool {
        !self.manual.is_empty()
    }

    /// True when `previous()` has at least one track in the history stack.
    pub fn can_go_previous(&self) -> bool {
        !self.history.is_empty()
    }

    /// Current insertion index in `manual` for stacked `play_next` calls.
    pub fn play_next_cursor(&self) -> usize {
        self.play_next_cursor.min(self.manual.len())
    }

    /// Build a complete snapshot of the queue state.
    pub fn snapshot(&self) -> QueueSnapshot {
        QueueSnapshot {
            current: self.current.clone(),
            manual: self.manual.clone(),
            auto: self.auto.clone(),
            context: self.context.clone(),
            context_name: self.context.as_ref().map(|c| c.name.clone()),
            shuffle: self.shuffle,
            repeat: self.repeat,
            needs_choice: self.needs_choice(),
            can_go_previous: self.can_go_previous(),
            play_next_cursor: self.play_next_cursor(),
        }
    }

    /// Append tracks to the end of `manual`. This is the default queue action.
    pub fn add_to_queue(&mut self, tracks: Vec<TrackInput>) {
        self.manual.extend(tracks);
    }

    /// Insert tracks at the play-next cursor at the top of `manual`.
    ///
    /// Successive `play_next` calls advance the cursor so items play in the order
    /// chosen. The cursor resets to 0 whenever the current song changes.
    pub fn play_next(&mut self, tracks: Vec<TrackInput>) {
        if tracks.is_empty() {
            return;
        }
        let cursor = self.play_next_cursor.min(self.manual.len());
        let added = tracks.len();
        self.manual.splice(cursor..cursor, tracks);
        self.play_next_cursor = cursor + added;
    }

    /// Start playing `tracks[start_index]` from `context` if `manual` is empty.
    ///
    /// When `manual` is non-empty, does not modify state and returns
    /// [`PlayFromContextOutcome::NeedsChoice`].
    pub fn play_from_context(
        &mut self,
        context: PlayContext,
        tracks: Vec<TrackInput>,
        start_index: usize,
    ) -> PlayFromContextOutcome {
        if tracks.is_empty() {
            return PlayFromContextOutcome::Empty;
        }
        if self.needs_choice() {
            return PlayFromContextOutcome::NeedsChoice;
        }
        self.start_context_playback(context, tracks, start_index);
        PlayFromContextOutcome::Played
    }

    /// Play `tracks[start_index]` from `context` immediately, keeping `manual`
    /// intact and replacing `auto` with the rest of the new context.
    ///
    /// Returns `false` if `tracks` is empty (leaving state unchanged).
    pub fn play_now(
        &mut self,
        context: PlayContext,
        tracks: Vec<TrackInput>,
        start_index: usize,
    ) -> bool {
        if tracks.is_empty() {
            return false;
        }
        self.start_context_playback(context, tracks, start_index);
        true
    }

    fn start_context_playback(
        &mut self,
        context: PlayContext,
        tracks: Vec<TrackInput>,
        start_index: usize,
    ) {
        self.push_current_to_history();
        // Old history entries belonged to the previous context list, not this one.
        for meta in &mut self.history_meta {
            meta.context_index = None;
        }

        let start = start_index.min(tracks.len() - 1);
        let picked = tracks[start].clone();
        self.context = Some(context);
        self.context_tracks = tracks;
        self.current = Some(picked);
        self.current_origin = TrackOrigin::Auto;
        self.current_context_index = Some(start);
        self.last_context_index = Some(start);
        self.play_next_cursor = 0;
        self.populate_auto_from_context(start + 1);
    }

    /// Advance when the current song finishes playing.
    ///
    /// Under [`Repeat::One`] with an active current song, replays the current song
    /// without advancing `manual`/`auto` or resetting the play-next cursor.
    /// Otherwise behaves like [`Queue::next`].
    pub fn advance(&mut self) -> Option<&TrackInput> {
        if self.repeat == Repeat::One && self.current.is_some() {
            return self.current.as_ref();
        }
        self.next()
    }

    /// Explicitly skip to the next song (bypasses [`Repeat::One`]).
    ///
    /// Draws from the front of `manual` first, then `auto`, then (under
    /// [`Repeat::All`]) refills `auto` from the context's full track list.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<&TrackInput> {
        if !self.manual.is_empty() {
            self.push_current_to_history();
            let track = self.manual.remove(0);
            self.current = Some(track);
            self.current_origin = TrackOrigin::Manual;
            self.current_context_index = None;
            self.play_next_cursor = 0;
            return self.current.as_ref();
        }

        if !self.auto.is_empty() {
            self.push_current_to_history();
            let (track, ctx_idx) = self.pop_auto_front();
            self.current = Some(track);
            self.current_origin = TrackOrigin::Auto;
            self.current_context_index = ctx_idx;
            if ctx_idx.is_some() {
                self.last_context_index = ctx_idx;
            }
            self.play_next_cursor = 0;
            return self.current.as_ref();
        }

        if self.repeat == Repeat::All && !self.context_tracks.is_empty() {
            self.refill_auto_for_repeat_all();
            self.push_current_to_history();
            let (track, ctx_idx) = self.pop_auto_front();
            self.current = Some(track);
            self.current_origin = TrackOrigin::Auto;
            self.current_context_index = ctx_idx;
            self.last_context_index = ctx_idx;
            self.play_next_cursor = 0;
            return self.current.as_ref();
        }

        None
    }

    /// Return the track that [`Queue::advance`] would play next without mutating state.
    pub fn peek_next(&self) -> Option<&TrackInput> {
        if self.repeat == Repeat::One && self.current.is_some() {
            return self.current.as_ref();
        }
        if let Some(first) = self.manual.first() {
            return Some(first);
        }
        if let Some(first) = self.auto.first() {
            return Some(first);
        }
        if self.repeat == Repeat::All && !self.context_tracks.is_empty() {
            if self.shuffle {
                let (order, _) = shuffled_indices(self.context_tracks.len(), self.rng_state);
                return order.first().and_then(|&idx| self.context_tracks.get(idx));
            }
            return self.context_tracks.first();
        }
        None
    }

    /// Go back to the previous track from the history stack.
    ///
    /// Places the displaced current track back at the front of its source
    /// section (`manual` or `auto`) so subsequent playback resumes from it.
    pub fn previous(&mut self) -> Option<&TrackInput> {
        let prev = self.history.pop()?;
        let meta = self.history_meta.pop().unwrap_or_default();

        if let Some(cur) = self.current.take() {
            match self.current_origin {
                TrackOrigin::Manual => self.manual.insert(0, cur),
                TrackOrigin::Auto => self.push_auto_front(cur, self.current_context_index),
            }
        }

        self.current = Some(prev);
        self.current_origin = meta.origin;
        self.current_context_index = meta.context_index;
        self.last_context_index = meta.context_index.or_else(|| {
            self.history_meta
                .iter()
                .rev()
                .find_map(|m| m.context_index)
        });
        self.play_next_cursor = 0;
        self.current.as_ref()
    }

    /// Enable or disable shuffle.
    ///
    /// Shuffle applies only to `auto`; `manual` always preserves its order.
    /// Turning shuffle off restores context order from the current song onwards.
    pub fn set_shuffle(&mut self, enabled: bool) {
        if self.shuffle == enabled {
            return;
        }
        self.shuffle = enabled;
        if enabled {
            self.shuffle_auto();
        } else {
            self.restore_context_order_after_current();
        }
    }

    /// Toggle shuffle and return the new state.
    pub fn toggle_shuffle(&mut self) -> bool {
        let next = !self.shuffle;
        self.set_shuffle(next);
        next
    }

    /// Set the repeat mode.
    pub fn set_repeat(&mut self, repeat: Repeat) {
        self.repeat = repeat;
    }

    /// Cycle the repeat mode (Off -> All -> One -> Off) and return the new state.
    pub fn cycle_repeat(&mut self) -> Repeat {
        self.repeat = self.repeat.cycle();
        self.repeat
    }

    /// Remove the track at `index` from `manual`, returning it if in bounds.
    pub fn remove_manual(&mut self, index: usize) -> Option<TrackInput> {
        if index >= self.manual.len() {
            return None;
        }
        let removed = self.manual.remove(index);
        if index < self.play_next_cursor {
            self.play_next_cursor -= 1;
        }
        self.play_next_cursor = self.play_next_cursor.min(self.manual.len());
        Some(removed)
    }

    /// Remove the track at `index` from `auto`, returning it if in bounds.
    pub fn remove_auto(&mut self, index: usize) -> Option<TrackInput> {
        if index >= self.auto.len() {
            return None;
        }
        if index < self.auto_indices.len() {
            self.auto_indices.remove(index);
        }
        Some(self.auto.remove(index))
    }

    /// Move a track within `manual` from `from` to `to`. Returns `false` if out of bounds.
    pub fn move_manual(&mut self, from: usize, to: usize) -> bool {
        if from >= self.manual.len() || to >= self.manual.len() {
            return false;
        }
        if from == to {
            return true;
        }
        let track = self.manual.remove(from);
        self.manual.insert(to, track);

        let cursor = self.play_next_cursor;
        if from < cursor && to >= cursor {
            self.play_next_cursor -= 1;
        } else if from >= cursor && to < cursor {
            self.play_next_cursor += 1;
        }
        self.play_next_cursor = self.play_next_cursor.min(self.manual.len());
        true
    }

    /// Move a track at `auto_index` from `auto` into `manual` at `manual_index`.
    ///
    /// Allows `manual_index == manual.len()` to append to the end of `manual`.
    /// Returns `false` if either index is out of bounds.
    pub fn move_auto_to_manual(&mut self, auto_index: usize, manual_index: usize) -> bool {
        if auto_index >= self.auto.len() || manual_index > self.manual.len() {
            return false;
        }
        if auto_index < self.auto_indices.len() {
            self.auto_indices.remove(auto_index);
        }
        let track = self.auto.remove(auto_index);
        self.manual.insert(manual_index, track);
        if manual_index < self.play_next_cursor {
            self.play_next_cursor += 1;
        }
        true
    }

    /// Remove all tracks from `manual` and reset the play-next cursor.
    pub fn clear_manual(&mut self) {
        self.manual.clear();
        self.play_next_cursor = 0;
    }

    /// Jump directly to the track at `index` in `manual`, dropping earlier `manual` tracks.
    pub fn jump_to_manual(&mut self, index: usize) -> Option<&TrackInput> {
        if index >= self.manual.len() {
            return None;
        }
        self.push_current_to_history();
        self.manual.drain(..index);
        let track = self.manual.remove(0);
        self.current = Some(track);
        self.current_origin = TrackOrigin::Manual;
        self.current_context_index = None;
        self.play_next_cursor = 0;
        self.current.as_ref()
    }

    /// Jump directly to the track at `index` in `auto`, dropping earlier `auto` tracks
    /// while keeping `manual` intact.
    pub fn jump_to_auto(&mut self, index: usize) -> Option<&TrackInput> {
        if index >= self.auto.len() {
            return None;
        }
        self.push_current_to_history();
        self.auto.drain(..index);
        let drain_indices = index.min(self.auto_indices.len());
        self.auto_indices.drain(..drain_indices);

        let (track, ctx_idx) = self.pop_auto_front();
        self.current = Some(track);
        self.current_origin = TrackOrigin::Auto;
        self.current_context_index = ctx_idx;
        if ctx_idx.is_some() {
            self.last_context_index = ctx_idx;
        }
        self.play_next_cursor = 0;
        self.current.as_ref()
    }

    fn push_current_to_history(&mut self) {
        let Some(cur) = self.current.take() else {
            return;
        };
        if self.history.len() >= MAX_HISTORY {
            self.history.remove(0);
            if !self.history_meta.is_empty() {
                self.history_meta.remove(0);
            }
        }
        self.history.push(cur);
        self.history_meta.push(HistoryMeta {
            origin: self.current_origin,
            context_index: self.current_context_index,
        });
    }

    fn populate_auto_from_context(&mut self, from_index: usize) {
        self.auto.clear();
        self.auto_indices.clear();
        if from_index >= self.context_tracks.len() {
            return;
        }
        for (offset, track) in self.context_tracks[from_index..].iter().enumerate() {
            self.auto.push(track.clone());
            self.auto_indices.push(Some(from_index + offset));
        }
        if self.shuffle {
            self.shuffle_auto();
        }
    }

    fn refill_auto_for_repeat_all(&mut self) {
        self.auto.clear();
        self.auto_indices.clear();
        if self.context_tracks.is_empty() {
            return;
        }
        if self.shuffle {
            let (order, next_rng) = shuffled_indices(self.context_tracks.len(), self.rng_state);
            self.rng_state = next_rng;
            for idx in order {
                self.auto.push(self.context_tracks[idx].clone());
                self.auto_indices.push(Some(idx));
            }
        } else {
            for (idx, track) in self.context_tracks.iter().enumerate() {
                self.auto.push(track.clone());
                self.auto_indices.push(Some(idx));
            }
        }
    }

    fn restore_context_order_after_current(&mut self) {
        self.auto.clear();
        self.auto_indices.clear();
        let Some(anchor) = self.current_context_index.or(self.last_context_index) else {
            return;
        };
        let start = anchor.saturating_add(1);
        if start >= self.context_tracks.len() {
            return;
        }
        for (offset, track) in self.context_tracks[start..].iter().enumerate() {
            self.auto.push(track.clone());
            self.auto_indices.push(Some(start + offset));
        }
    }

    fn shuffle_auto(&mut self) {
        let len = self.auto.len();
        if len <= 1 {
            return;
        }
        let (order, next_rng) = shuffled_indices(len, self.rng_state);
        self.rng_state = next_rng;
        let old_tracks = std::mem::take(&mut self.auto);
        let old_indices = std::mem::take(&mut self.auto_indices);
        self.auto = order.iter().map(|&i| old_tracks[i].clone()).collect();
        self.auto_indices = order
            .iter()
            .map(|&i| old_indices.get(i).copied().flatten())
            .collect();
    }

    fn pop_auto_front(&mut self) -> (TrackInput, Option<usize>) {
        let track = self.auto.remove(0);
        let ctx_idx = if !self.auto_indices.is_empty() {
            self.auto_indices.remove(0)
        } else {
            self.context_tracks
                .iter()
                .position(|t| t.video_id == track.video_id)
        };
        (track, ctx_idx)
    }

    fn push_auto_front(&mut self, track: TrackInput, ctx_idx: Option<usize>) {
        self.auto.insert(0, track);
        if self.auto_indices.len() + 1 == self.auto.len() {
            self.auto_indices.insert(0, ctx_idx);
        } else {
            self.auto_indices.resize(self.auto.len(), None);
            self.auto_indices[0] = ctx_idx;
        }
    }
}

fn seed_rng() -> u64 {
    let raw = uuid::Uuid::new_v4().as_u128();
    let mixed = (raw as u64) ^ ((raw >> 64) as u64).rotate_left(17);
    if mixed == 0 {
        SPLITMIX_GAMMA
    } else {
        mixed
    }
}

fn next_u64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(SPLITMIX_GAMMA);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn shuffled_indices(len: usize, mut rng_state: u64) -> (Vec<usize>, u64) {
    let mut indices: Vec<usize> = (0..len).collect();
    for i in (1..len).rev() {
        let j = (next_u64(&mut rng_state) as usize) % (i + 1);
        indices.swap(i, j);
    }
    (indices, rng_state)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> TrackInput {
        TrackInput {
            video_id: id.to_owned(),
            title: format!("Title {id}"),
            artist: format!("Artist {id}"),
            album: Some("Album".to_owned()),
            duration_secs: Some(200),
            art_url: None,
            is_upload: false,
        }
    }

    fn tracks(ids: &[&str]) -> Vec<TrackInput> {
        ids.iter().map(|id| track(id)).collect()
    }

    fn ids(list: &[TrackInput]) -> Vec<&str> {
        list.iter().map(|t| t.video_id.as_str()).collect()
    }

    fn playlist_ctx(id: &str, name: &str) -> PlayContext {
        PlayContext::new(id, name, ContextKind::Playlist)
    }

    #[test]
    fn play_from_context_starts_and_populates_auto() {
        let mut q = Queue::new();
        let ctx = PlayContext::new("pl-1", "Late Night Mix", ContextKind::SmartPlaylist);
        let outcome = q.play_from_context(ctx.clone(), tracks(&["a", "b", "c", "d"]), 1);

        assert_eq!(outcome, PlayFromContextOutcome::Played);
        assert_eq!(q.current().map(|t| t.video_id.as_str()), Some("b"));
        assert!(q.manual().is_empty());
        assert_eq!(ids(q.auto()), vec!["c", "d"]);
        assert_eq!(q.context(), Some(&ctx));
        assert_eq!(q.context_name(), Some("Late Night Mix"));
        assert_eq!(ids(q.context_tracks()), vec!["a", "b", "c", "d"]);
        assert!(!q.needs_choice());
    }

    #[test]
    fn play_next_stacks_in_order_and_resets_cursor_on_song_change() {
        let mut q = Queue::new();
        q.play_from_context(playlist_ctx("pl", "Focus"), tracks(&["s0", "s1", "s2"]), 0);

        // Default add_to_queue goes to end of manual.
        q.add_to_queue(tracks(&["q1", "q2"]));
        assert_eq!(ids(q.manual()), vec!["q1", "q2"]);

        // Stacked play_next calls insert at cursor in order chosen, before q1/q2.
        q.play_next(tracks(&["n1"]));
        q.play_next(tracks(&["n2"]));
        q.play_next(tracks(&["n3", "n4"]));
        assert_eq!(ids(q.manual()), vec!["n1", "n2", "n3", "n4", "q1", "q2"]);
        assert_eq!(q.play_next_cursor(), 4);

        // Further add_to_queue still goes to end without moving cursor.
        q.add_to_queue(tracks(&["q3"]));
        assert_eq!(ids(q.manual()), vec!["n1", "n2", "n3", "n4", "q1", "q2", "q3"]);
        assert_eq!(q.play_next_cursor(), 4);

        // Changing current song resets play_next_cursor back to top (0).
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("n1"));
        assert_eq!(q.play_next_cursor(), 0);

        q.play_next(tracks(&["n_top"]));
        assert_eq!(ids(q.manual()), vec!["n_top", "n2", "n3", "n4", "q1", "q2", "q3"]);
        assert_eq!(q.play_next_cursor(), 1);
    }

    #[test]
    fn needs_choice_blocks_play_from_context_when_manual_non_empty() {
        let mut q = Queue::new();
        q.play_from_context(playlist_ctx("pl1", "First"), tracks(&["a", "b"]), 0);
        q.add_to_queue(tracks(&["m1"]));
        assert!(q.needs_choice());
        assert!(q.snapshot().needs_choice);

        let before = q.clone();
        let outcome = q.play_from_context(
            PlayContext::new("alb1", "Album", ContextKind::Album),
            tracks(&["x", "y", "z"]),
            1,
        );
        assert_eq!(outcome, PlayFromContextOutcome::NeedsChoice);
        assert_eq!(q, before);

        // Empty track list returns Empty and leaves state untouched.
        assert_eq!(
            q.play_from_context(playlist_ctx("empty", "Empty"), Vec::new(), 0),
            PlayFromContextOutcome::Empty
        );
        assert_eq!(q, before);
    }

    #[test]
    fn play_now_keeps_manual_intact_and_replaces_auto() {
        let mut q = Queue::new();
        q.play_from_context(playlist_ctx("pl1", "Old"), tracks(&["a", "b", "c"]), 0);
        q.play_next(tracks(&["m1"]));
        q.add_to_queue(tracks(&["m2"]));
        assert_eq!(q.play_next_cursor(), 1);

        let radio = PlayContext::new("rad1", "Radio", ContextKind::Radio);
        assert!(q.play_now(radio.clone(), tracks(&["r0", "r1", "r2", "r3"]), 1));

        assert_eq!(q.current().map(|t| t.video_id.as_str()), Some("r1"));
        assert_eq!(ids(q.manual()), vec!["m1", "m2"]);
        assert_eq!(ids(q.auto()), vec!["r2", "r3"]);
        assert_eq!(q.context(), Some(&radio));
        assert_eq!(q.play_next_cursor(), 0);

        // Playback finishes manual first, then new auto.
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("m1"));
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("m2"));
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("r2"));
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("r3"));
        assert_eq!(q.advance(), None);
    }

    #[test]
    fn advance_and_previous_history_stack() {
        let mut q = Queue::new();
        q.play_from_context(playlist_ctx("pl", "List"), tracks(&["a", "b", "c"]), 0);
        q.add_to_queue(tracks(&["m1"]));

        assert_eq!(q.previous(), None);
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("m1"));
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("b"));
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("c"));
        assert!(q.manual().is_empty());
        assert!(q.auto().is_empty());

        // Step backwards restores displaced tracks to their section fronts.
        assert_eq!(q.previous().map(|t| t.video_id.as_str()), Some("b"));
        assert_eq!(ids(q.auto()), vec!["c"]);
        assert_eq!(q.previous().map(|t| t.video_id.as_str()), Some("m1"));
        assert_eq!(ids(q.auto()), vec!["b", "c"]);
        assert_eq!(q.previous().map(|t| t.video_id.as_str()), Some("a"));
        assert_eq!(ids(q.manual()), vec!["m1"]);
        assert_eq!(ids(q.auto()), vec!["b", "c"]);
        assert_eq!(q.previous(), None);

        // Advancing again replays manual then auto in order.
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("m1"));
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("b"));
    }

    #[test]
    fn shuffle_applies_to_auto_only_and_restores_context_order_on_off() {
        let mut q = Queue::new();
        let all = tracks(&["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"]);
        q.play_from_context(playlist_ctx("pl", "Ordered"), all, 1);
        q.add_to_queue(tracks(&["m1", "m2", "m3"]));

        assert!(!q.shuffle());
        assert_eq!(ids(q.auto()), vec!["2", "3", "4", "5", "6", "7", "8", "9"]);

        assert!(q.toggle_shuffle());
        assert!(q.shuffle());
        // Manual order must never be affected by shuffle.
        assert_eq!(ids(q.manual()), vec!["m1", "m2", "m3"]);

        // Auto still contains the exact remaining tracks.
        let mut auto_sorted: Vec<&str> = ids(q.auto());
        auto_sorted.sort();
        assert_eq!(auto_sorted, vec!["2", "3", "4", "5", "6", "7", "8", "9"]);
        // With 8 items, probability of preserving exact sorted order is 1/40320.
        assert_ne!(ids(q.auto()), vec!["2", "3", "4", "5", "6", "7", "8", "9"]);

        // Advance through manual, then advance into shuffled auto and stop at track "5" (if found) or first auto.
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("m1"));
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("m2"));
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("m3"));

        // Turning shuffle off while a manual track was playing would restore from context index 1;
        // advance into an auto track and verify unshuffle restores from that track onwards.
        let played = q.advance().unwrap().video_id.clone();
        let played_num: usize = played.parse().unwrap();
        q.set_shuffle(false);
        assert!(!q.shuffle());
        let expected_after: Vec<String> = ((played_num + 1)..=9).map(|n| n.to_string()).collect();
        let actual_after: Vec<String> = q.auto().iter().map(|t| t.video_id.clone()).collect();
        assert_eq!(actual_after, expected_after);
    }

    #[test]
    fn play_from_context_while_shuffle_on_shuffles_auto() {
        let mut q = Queue::new();
        q.set_shuffle(true);
        let all = tracks(&["0", "1", "2", "3", "4", "5", "6", "7", "8"]);
        assert_eq!(
            q.play_from_context(playlist_ctx("pl", "Shuffled"), all, 0),
            PlayFromContextOutcome::Played
        );
        assert_eq!(q.current().map(|t| t.video_id.as_str()), Some("0"));
        assert_eq!(q.auto().len(), 8);
        assert_ne!(ids(q.auto()), vec!["1", "2", "3", "4", "5", "6", "7", "8"]);
    }

    #[test]
    fn repeat_one_replays_on_advance_but_next_skips() {
        let mut q = Queue::new();
        q.play_from_context(playlist_ctx("pl", "List"), tracks(&["a", "b", "c"]), 0);
        q.play_next(tracks(&["m1"]));
        q.set_repeat(Repeat::One);

        // advance() replays current and preserves play_next_cursor & queues.
        assert_eq!(q.peek_next().map(|t| t.video_id.as_str()), Some("a"));
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("a"));
        assert_eq!(q.current().map(|t| t.video_id.as_str()), Some("a"));
        assert_eq!(ids(q.manual()), vec!["m1"]);
        assert_eq!(q.play_next_cursor(), 1);
        assert!(!q.can_go_previous());

        // Explicit next() skips despite Repeat::One.
        assert_eq!(q.next().map(|t| t.video_id.as_str()), Some("m1"));
        assert_eq!(q.play_next_cursor(), 0);
        assert!(q.can_go_previous());
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("m1"));
        assert_eq!(q.next().map(|t| t.video_id.as_str()), Some("b"));
    }

    #[test]
    fn repeat_all_refills_auto_when_manual_and_auto_exhausted() {
        let mut q = Queue::new();
        q.play_from_context(playlist_ctx("pl", "Cycle"), tracks(&["a", "b", "c"]), 1);
        q.add_to_queue(tracks(&["m1"]));
        q.set_repeat(Repeat::All);

        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("m1"));
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("c"));
        assert!(q.manual().is_empty());
        assert!(q.auto().is_empty());

        // Refills from the full context list [a, b, c] and starts at a.
        assert_eq!(q.peek_next().map(|t| t.video_id.as_str()), Some("a"));
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("a"));
        assert_eq!(ids(q.auto()), vec!["b", "c"]);
    }

    #[test]
    fn peek_next_agrees_with_advance_in_every_mode() {
        let modes = [
            (Repeat::Off, false),
            (Repeat::Off, true),
            (Repeat::All, false),
            (Repeat::All, true),
            (Repeat::One, false),
            (Repeat::One, true),
        ];

        for (repeat, shuffle) in modes {
            let mut q = Queue::new();
            q.set_repeat(repeat);
            q.set_shuffle(shuffle);
            q.play_from_context(
                playlist_ctx("pl", "Matrix"),
                tracks(&["t1", "t2", "t3", "t4"]),
                0,
            );
            q.add_to_queue(tracks(&["m1"]));

            for step in 0..10 {
                let peeked = q.peek_next().cloned();
                let advanced = q.advance().cloned();
                assert_eq!(
                    peeked, advanced,
                    "mismatch at step {step} for repeat={repeat:?}, shuffle={shuffle}"
                );
            }
        }
    }

    #[test]
    fn editing_remove_move_clear_and_jump_semantics() {
        let mut q = Queue::new();
        q.play_from_context(
            playlist_ctx("pl", "Edits"),
            tracks(&["c0", "c1", "c2", "c3", "c4"]),
            0,
        );
        q.play_next(tracks(&["p0", "p1"]));
        q.add_to_queue(tracks(&["q0", "q1"]));
        assert_eq!(ids(q.manual()), vec!["p0", "p1", "q0", "q1"]);
        assert_eq!(ids(q.auto()), vec!["c1", "c2", "c3", "c4"]);

        // Move within manual (across play_next_cursor = 2).
        assert!(q.move_manual(3, 1)); // q1 -> index 1
        assert_eq!(ids(q.manual()), vec!["p0", "q1", "p1", "q0"]);
        assert_eq!(q.play_next_cursor(), 3);
        assert!(!q.move_manual(0, 10));

        // Remove from manual & auto.
        assert_eq!(q.remove_manual(1).map(|t| t.video_id), Some("q1".to_owned()));
        assert_eq!(ids(q.manual()), vec!["p0", "p1", "q0"]);
        assert_eq!(q.play_next_cursor(), 2);
        assert_eq!(q.remove_manual(99), None);

        assert_eq!(q.remove_auto(1).map(|t| t.video_id), Some("c2".to_owned()));
        assert_eq!(ids(q.auto()), vec!["c1", "c3", "c4"]);
        assert_eq!(q.remove_auto(99), None);

        // Move from auto into manual.
        assert!(q.move_auto_to_manual(1, 3)); // c3 -> end of manual
        assert_eq!(ids(q.manual()), vec!["p0", "p1", "q0", "c3"]);
        assert_eq!(ids(q.auto()), vec!["c1", "c4"]);
        assert!(!q.move_auto_to_manual(0, 99));

        // Jump to manual drops manual songs before it, keeps auto intact.
        assert_eq!(q.jump_to_manual(2).map(|t| t.video_id.as_str()), Some("q0"));
        assert_eq!(ids(q.manual()), vec!["c3"]);
        assert_eq!(ids(q.auto()), vec!["c1", "c4"]);
        assert_eq!(q.play_next_cursor(), 0);

        // Jump to auto drops auto songs before it, keeps manual intact.
        assert_eq!(q.jump_to_auto(1).map(|t| t.video_id.as_str()), Some("c4"));
        assert_eq!(ids(q.manual()), vec!["c3"]);
        assert!(q.auto().is_empty());

        // Clear manual empties manual and resets cursor.
        q.play_next(tracks(&["p_new"]));
        q.clear_manual();
        assert!(q.manual().is_empty());
        assert_eq!(q.play_next_cursor(), 0);
    }

    #[test]
    fn serde_roundtrip_preserves_state_and_behavior() {
        let mut q = Queue::new();
        q.set_shuffle(true);
        q.set_repeat(Repeat::All);
        q.play_from_context(
            PlayContext::new("alb-9", "Midnight", ContextKind::Album),
            tracks(&["a1", "a2", "a3", "a4", "a5"]),
            0,
        );
        q.play_next(tracks(&["pn1"]));
        q.add_to_queue(tracks(&["q1"]));
        q.advance(); // now playing pn1, history = [a1]

        let json = serde_json::to_string(&q).expect("serialize queue");
        let mut restored: Queue = serde_json::from_str(&json).expect("deserialize queue");

        assert_eq!(restored, q);
        assert_eq!(restored.peek_next(), q.peek_next());
        assert_eq!(restored.advance(), q.advance()); // q1
        assert_eq!(restored.previous(), q.previous()); // back to pn1

        // Advance through manual (q1) and into auto, then turn shuffle off.
        assert_eq!(restored.advance().map(|t| t.video_id.as_str()), Some("q1"));
        let cur_id = restored.advance().unwrap().video_id.clone();
        restored.set_shuffle(false);
        let pos = ["a1", "a2", "a3", "a4", "a5"]
            .iter()
            .position(|&id| id == cur_id)
            .unwrap();
        let expected: Vec<&str> = ["a1", "a2", "a3", "a4", "a5"][pos + 1..].to_vec();
        assert_eq!(ids(restored.auto()), expected);
    }
}

