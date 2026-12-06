//! Platform-independent playback queue model shared by desktop ytm-rs and iOS.
//!
//! Models a two-section upcoming queue after the current song:
//! - `manual`: tracks explicitly queued by the user ("Next in queue"), supporting
//!   `add_to_queue` (append to end) and `play_next` (stacking insert at a cursor
//!   that resets when the current song changes).
//! - `auto`: the remainder of the active playback context ("Next from: <name>"),
//!   supporting shuffle (auto only), repeat off/all/one, and restoring context
//!   order from the current song onwards when shuffle is turned off.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

pub use crate::library_db::TrackInput;

const MAX_HISTORY: usize = 500;
const MAX_CONTEXT_HISTORY: usize = 5;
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
    /// `start_index` was out of bounds for the provided track list; nothing changed.
    InvalidIndex,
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct StoredContext {
    context: PlayContext,
    #[serde(default)]
    tracks: Vec<TrackInput>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct HistoryMeta {
    #[serde(default)]
    origin: TrackOrigin,
    #[serde(default)]
    context: Option<PlayContext>,
    #[serde(default)]
    context_index: Option<usize>,
    #[serde(default)]
    last_context_index: Option<usize>,
}

#[derive(Deserialize)]
struct QueueWire {
    current: Option<TrackInput>,
    #[serde(default)]
    current_origin: TrackOrigin,
    #[serde(default)]
    current_context_index: Option<usize>,
    manual: Vec<TrackInput>,
    auto: Vec<TrackInput>,
    #[serde(default)]
    auto_indices: Vec<Option<usize>>,
    history: Vec<TrackInput>,
    #[serde(default)]
    history_meta: Vec<HistoryMeta>,
    context: Option<PlayContext>,
    #[serde(default)]
    context_tracks: Vec<TrackInput>,
    #[serde(default)]
    context_history: Vec<StoredContext>,
    #[serde(default)]
    last_context_index: Option<usize>,
    play_next_cursor: usize,
    shuffle: bool,
    repeat: Repeat,
    #[serde(default = "seed_rng")]
    rng_state: u64,
}

impl From<QueueWire> for Queue {
    fn from(wire: QueueWire) -> Self {
        let mut queue = Self {
            current: wire.current,
            current_origin: wire.current_origin,
            current_context_index: wire.current_context_index,
            manual: wire.manual,
            auto: wire.auto,
            auto_indices: wire.auto_indices,
            history: wire.history,
            history_meta: wire.history_meta,
            context: wire.context,
            context_tracks: wire.context_tracks,
            context_history: wire.context_history,
            last_context_index: wire.last_context_index,
            play_next_cursor: wire.play_next_cursor,
            shuffle: wire.shuffle,
            repeat: wire.repeat,
            rng_state: wire.rng_state,
        };
        queue.normalize();
        queue
    }
}

/// Pure, serializable playback queue model shared across platforms.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "QueueWire")]
pub struct Queue {
    current: Option<TrackInput>,
    current_origin: TrackOrigin,
    current_context_index: Option<usize>,
    manual: Vec<TrackInput>,
    auto: Vec<TrackInput>,
    /// Tracks each `auto` element's original index in `context_tracks` so duplicate
    /// video IDs in a playlist still unshuffle and update context position accurately.
    auto_indices: Vec<Option<usize>>,
    history: Vec<TrackInput>,
    history_meta: Vec<HistoryMeta>,
    context: Option<PlayContext>,
    context_tracks: Vec<TrackInput>,
    context_history: Vec<StoredContext>,
    last_context_index: Option<usize>,
    play_next_cursor: usize,
    shuffle: bool,
    repeat: Repeat,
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
        Self::with_rng_state(seed_rng())
    }

    #[cfg(test)]
    pub(crate) fn with_seed(seed: u64) -> Self {
        let state = if seed == 0 { SPLITMIX_GAMMA } else { seed };
        Self::with_rng_state(state)
    }

    fn with_rng_state(rng_state: u64) -> Self {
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
            context_history: Vec::new(),
            last_context_index: None,
            play_next_cursor: 0,
            shuffle: false,
            repeat: Repeat::Off,
            rng_state,
        }
    }

    /// Normalize deserialized or externally constructed queue invariants so
    /// subsequent mutations never index out of bounds or overflow.
    pub fn normalize(&mut self) {
        self.play_next_cursor = self.play_next_cursor.min(self.manual.len());

        // Deduplicate stored contexts by id, keeping the most recent entry.
        let mut seen = HashSet::new();
        let mut deduped = Vec::with_capacity(self.context_history.len());
        for entry in self.context_history.drain(..).rev() {
            if seen.insert(entry.context.id.clone()) {
                deduped.push(entry);
            }
        }
        deduped.reverse();
        self.context_history = deduped;

        if let Some(active_ctx) = self.context.clone() {
            self.remember_context(&active_ctx, &self.context_tracks.clone());
        } else if self.context_history.len() > MAX_CONTEXT_HISTORY {
            let excess = self.context_history.len() - MAX_CONTEXT_HISTORY;
            self.context_history.drain(..excess);
        }

        let active_len = self.context_tracks.len();
        if self.current.is_none()
            || self.current_context_index.is_some_and(|idx| idx >= active_len)
        {
            self.current_context_index = None;
        }
        if self.last_context_index.is_some_and(|idx| idx >= active_len) {
            self.last_context_index = None;
        }

        self.auto_indices.resize(self.auto.len(), None);
        for idx_opt in &mut self.auto_indices {
            if idx_opt.is_some_and(|idx| idx >= active_len) {
                *idx_opt = None;
            }
        }

        self.history_meta
            .resize_with(self.history.len(), HistoryMeta::default);
        if self.history.len() > MAX_HISTORY {
            let excess = self.history.len() - MAX_HISTORY;
            self.history.drain(..excess);
            self.history_meta.drain(..excess);
        }
        let active_ctx_ref = self.context.as_ref();
        let active_tracks = &self.context_tracks;
        let ctx_history = &self.context_history;
        for meta in &mut self.history_meta {
            let ctx_len = match &meta.context {
                Some(ctx) => {
                    if active_ctx_ref.is_some_and(|c| c.id == ctx.id) {
                        active_len
                    } else {
                        ctx_history
                            .iter()
                            .find(|entry| entry.context.id == ctx.id)
                            .map_or(0, |entry| entry.tracks.len())
                    }
                }
                None => active_tracks.len(),
            };
            if meta.context_index.is_some_and(|idx| idx >= ctx_len) {
                meta.context_index = None;
            }
            if meta.last_context_index.is_some_and(|idx| idx >= ctx_len) {
                meta.last_context_index = None;
            }
        }

        if self.rng_state == 0 {
            self.rng_state = SPLITMIX_GAMMA;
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
    /// Returns [`PlayFromContextOutcome::Empty`] when `tracks` is empty,
    /// [`PlayFromContextOutcome::InvalidIndex`] when `start_index >= tracks.len()`,
    /// or [`PlayFromContextOutcome::NeedsChoice`] when `manual` is non-empty,
    /// leaving state unchanged in all non-playing cases.
    pub fn play_from_context(
        &mut self,
        context: PlayContext,
        tracks: Vec<TrackInput>,
        start_index: usize,
    ) -> PlayFromContextOutcome {
        if tracks.is_empty() {
            return PlayFromContextOutcome::Empty;
        }
        if start_index >= tracks.len() {
            return PlayFromContextOutcome::InvalidIndex;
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
    /// Returns `false` if `tracks` is empty or `start_index` is out of bounds
    /// (leaving state unchanged).
    pub fn play_now(
        &mut self,
        context: PlayContext,
        tracks: Vec<TrackInput>,
        start_index: usize,
    ) -> bool {
        if tracks.is_empty() || start_index >= tracks.len() {
            return false;
        }
        self.start_context_playback(context, tracks, start_index);
        true
    }

    /// Append incrementally loaded tracks to `context_id`.
    ///
    /// - For the active context, appends to `context_tracks` and `auto`
    ///   (inserting at random positions among unplayed `auto` tracks if shuffle is on).
    /// - For a context in the 5-context history cache, appends to its stored list.
    /// - For an unknown `context_id`, does nothing.
    pub fn append_to_context(&mut self, context_id: &str, tracks: Vec<TrackInput>) {
        if tracks.is_empty() {
            return;
        }

        let is_active = self
            .context
            .as_ref()
            .is_some_and(|ctx| ctx.id == context_id);
        if is_active {
            let base = self.context_tracks.len();
            self.context_tracks.extend(tracks.iter().cloned());
            if let Some(stored) = self
                .context_history
                .iter_mut()
                .find(|entry| entry.context.id == context_id)
            {
                stored.tracks.extend(tracks.iter().cloned());
            }

            self.auto_indices.resize(self.auto.len(), None);
            for (offset, track) in tracks.into_iter().enumerate() {
                let ctx_idx = Some(base + offset);
                if self.shuffle {
                    let pos = (next_u64(&mut self.rng_state) as usize) % (self.auto.len() + 1);
                    self.auto.insert(pos, track);
                    self.auto_indices.insert(pos, ctx_idx);
                } else {
                    self.auto.push(track);
                    self.auto_indices.push(ctx_idx);
                }
            }
            return;
        }

        if let Some(stored) = self
            .context_history
            .iter_mut()
            .find(|entry| entry.context.id == context_id)
        {
            stored.tracks.extend(tracks);
        }
    }

    fn start_context_playback(
        &mut self,
        context: PlayContext,
        tracks: Vec<TrackInput>,
        start_index: usize,
    ) {
        let Some(picked) = tracks.get(start_index).cloned() else {
            return;
        };
        self.push_current_to_history();
        self.remember_context(&context, &tracks);
        self.context = Some(context);
        self.context_tracks = tracks;
        self.current = Some(picked);
        self.current_origin = TrackOrigin::Auto;
        self.current_context_index = Some(start_index);
        self.last_context_index = Some(start_index);
        self.play_next_cursor = 0;
        if self.shuffle {
            // Shuffled, the picked track plays first and every other track of the
            // context (those before it too) is shuffled behind it.
            self.auto.clear();
            self.auto_indices.clear();
            for (idx, track) in self.context_tracks.iter().enumerate() {
                if idx != start_index {
                    self.auto.push(track.clone());
                    self.auto_indices.push(Some(idx));
                }
            }
            self.shuffle_auto();
        } else {
            self.populate_auto_from_context(start_index + 1);
        }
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
    /// Within the active context, keeps existing `auto` edits intact and pushes a
    /// displaced `Auto` current track back to `auto[0]`. When crossing into a
    /// different cached context, restores that context's label and rebuilds `auto`
    /// from its stored track list after that position (reshuffled if shuffle is on).
    /// When the target context was evicted from the 5-context history cache, keeps
    /// the current `auto` and label. Never clears, replaces, or reorders existing
    /// `manual` tracks (a displaced `Manual` current track returns to `manual[0]`).
    pub fn previous(&mut self) -> Option<&TrackInput> {
        let prev = self.history.pop()?;
        let meta = self.history_meta.pop().unwrap_or_default();

        let displaced_origin = self.current_origin;
        let displaced_ctx_idx = self.current_context_index;
        let displaced_auto = match (self.current.take(), displaced_origin) {
            (Some(cur), TrackOrigin::Manual) => {
                self.manual.insert(0, cur);
                None
            }
            (Some(cur), TrackOrigin::Auto) => Some(cur),
            (None, _) => None,
        };

        self.current = Some(prev);
        self.current_origin = meta.origin;
        self.play_next_cursor = 0;

        match meta.context {
            Some(ref ctx) => {
                if let Some(stored) = self.take_stored_context(&ctx.id) {
                    let was_same_active = self
                        .context
                        .as_ref()
                        .is_some_and(|active| active.id == stored.context.id);
                    if !was_same_active {
                        self.context = Some(stored.context);
                        self.context_tracks = stored.tracks;
                    }

                    let restore_idx = match meta.origin {
                        TrackOrigin::Auto => {
                            let valid_idx = meta
                                .context_index
                                .filter(|&idx| idx < self.context_tracks.len());
                            self.current_context_index = valid_idx;
                            self.last_context_index = valid_idx.or_else(|| {
                                meta.last_context_index
                                    .filter(|&idx| idx < self.context_tracks.len())
                            });
                            valid_idx
                        }
                        TrackOrigin::Manual => {
                            self.current_context_index = None;
                            let valid_last = meta
                                .last_context_index
                                .filter(|&idx| idx < self.context_tracks.len());
                            self.last_context_index = valid_last;
                            valid_last
                        }
                    };

                    if was_same_active {
                        if let Some(cur) = displaced_auto {
                            self.push_auto_front(cur, displaced_ctx_idx);
                        }
                    } else if let Some(idx) = restore_idx {
                        self.populate_auto_from_context(idx + 1);
                    } else {
                        self.auto.clear();
                        self.auto_indices.clear();
                    }
                } else {
                    // Context track list was dropped from the 5-context cache:
                    // keep current auto and current context label together, with the
                    // displaced track back at the front so `next` returns to it.
                    self.current_context_index = None;
                    if let Some(cur) = displaced_auto {
                        self.push_auto_front(cur, displaced_ctx_idx);
                    }
                }
            }
            None => {
                if self.context.is_none() {
                    self.current_context_index = None;
                } else if meta.context_index.is_some() {
                    let valid_idx = meta
                        .context_index
                        .filter(|&idx| idx < self.context_tracks.len());
                    self.current_context_index = valid_idx;
                    self.last_context_index = valid_idx;
                    if let Some(idx) = valid_idx {
                        self.populate_auto_from_context(idx + 1);
                    }
                } else {
                    self.current_context_index = None;
                    if let Some(cur) = displaced_auto {
                        self.push_auto_front(cur, displaced_ctx_idx);
                    }
                }
            }
        }

        self.current.as_ref()
    }

    /// Enable or disable shuffle.
    ///
    /// Shuffle applies only to `auto`; `manual` always preserves its order.
    /// Turning shuffle off restores context order for the tracks still in `auto`,
    /// starting right after the current song's context position.
    pub fn set_shuffle(&mut self, enabled: bool) {
        if self.shuffle == enabled {
            return;
        }
        self.shuffle = enabled;
        if enabled {
            self.shuffle_auto();
        } else {
            self.unshuffle_auto();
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

    /// Put `auto` in a new order (DJ mixing's harmonic order): `order[i]` is the index in
    /// `auto` of the track that goes `i`th. `manual` is left as the user queued it.
    /// Returns `false`, changing nothing, unless `order` names each index once.
    pub fn reorder_auto(&mut self, order: &[usize]) -> bool {
        let len = self.auto.len();
        let mut seen = vec![false; len];
        if order.len() != len || order.iter().any(|&i| i >= len || std::mem::replace(&mut seen[i], true)) {
            return false;
        }
        self.apply_auto_order(order);
        true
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

        let cursor = self.play_next_cursor.min(self.manual.len());
        if from < cursor && to >= cursor {
            self.play_next_cursor = cursor - 1;
        } else if from >= cursor && to < cursor {
            self.play_next_cursor = cursor + 1;
        } else {
            self.play_next_cursor = cursor;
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

    fn remember_context(&mut self, context: &PlayContext, tracks: &[TrackInput]) {
        self.context_history
            .retain(|entry| entry.context.id != context.id);
        self.context_history.push(StoredContext {
            context: context.clone(),
            tracks: tracks.to_vec(),
        });
        if self.context_history.len() > MAX_CONTEXT_HISTORY {
            let excess = self.context_history.len() - MAX_CONTEXT_HISTORY;
            self.context_history.drain(..excess);
        }
    }

    fn take_stored_context(&mut self, context_id: &str) -> Option<StoredContext> {
        let pos = self
            .context_history
            .iter()
            .position(|entry| entry.context.id == context_id)?;
        let entry = self.context_history.remove(pos);
        self.context_history.push(entry.clone());
        Some(entry)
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
            context: self.context.clone(),
            context_index: self.current_context_index,
            last_context_index: self.last_context_index,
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

    fn unshuffle_auto(&mut self) {
        if self.auto.len() <= 1 {
            return;
        }
        self.auto_indices.resize(self.auto.len(), None);
        let anchor = self.current_context_index.or(self.last_context_index);

        let mut paired: Vec<(TrackInput, Option<usize>)> = self
            .auto
            .drain(..)
            .zip(self.auto_indices.drain(..))
            .collect();

        paired.sort_by_key(|(_, idx_opt)| match (idx_opt, anchor) {
            (Some(idx), Some(a)) if *idx > a => (0u8, *idx),
            (Some(idx), Some(_)) => (1u8, *idx),
            (Some(idx), None) => (0u8, *idx),
            (None, _) => (2u8, 0),
        });

        for (track, idx_opt) in paired {
            self.auto.push(track);
            self.auto_indices.push(idx_opt);
        }
    }

    fn shuffle_auto(&mut self) {
        let len = self.auto.len();
        if len <= 1 {
            return;
        }
        let (order, next_rng) = shuffled_indices(len, self.rng_state);
        self.rng_state = next_rng;
        self.apply_auto_order(&order);
    }

    /// `auto` (and each track's context position) in `order`, a permutation of its indices.
    fn apply_auto_order(&mut self, order: &[usize]) {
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
            ..Default::default()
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
    fn reorder_auto_leaves_manual_and_keeps_context_positions() {
        let mut q = Queue::new();
        q.play_from_context(playlist_ctx("pl", "Mix"), tracks(&["a", "b", "c", "d", "e"]), 0);
        q.add_to_queue(tracks(&["m1", "m2"]));

        assert!(q.reorder_auto(&[3, 1, 0, 2]));
        assert_eq!(ids(q.manual()), vec!["m1", "m2"]);
        assert_eq!(ids(q.auto()), vec!["e", "c", "b", "d"]);

        // Not a permutation: nothing changes.
        for bad in [&[0, 1, 2][..], &[0, 0, 1, 2], &[0, 1, 2, 9]] {
            assert!(!q.reorder_auto(bad));
            assert_eq!(ids(q.auto()), vec!["e", "c", "b", "d"]);
        }

        // Each track still knows its place in the list: shuffle off puts it back.
        q.set_shuffle(true);
        q.set_shuffle(false);
        assert_eq!(ids(q.auto()), vec!["b", "c", "d", "e"]);
        assert_eq!(ids(q.manual()), vec!["m1", "m2"]);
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
        let mut q = Queue::with_seed(42);
        let all = tracks(&["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"]);
        q.play_from_context(playlist_ctx("pl", "Ordered"), all, 1);
        q.add_to_queue(tracks(&["m1", "m2", "m3"]));

        assert!(!q.shuffle());
        assert_eq!(ids(q.auto()), vec!["2", "3", "4", "5", "6", "7", "8", "9"]);

        assert!(q.toggle_shuffle());
        assert!(q.shuffle());
        // Manual order must never be affected by shuffle.
        assert_eq!(ids(q.manual()), vec!["m1", "m2", "m3"]);

        // Auto matches the exact non-identity permutation for seed 42 and the same multiset.
        let expected_shuffled = vec!["5", "3", "8", "4", "6", "2", "9", "7"];
        assert_ne!(ids(q.auto()), vec!["2", "3", "4", "5", "6", "7", "8", "9"]);
        assert_eq!(ids(q.auto()), expected_shuffled);
        let mut auto_sorted: Vec<&str> = ids(q.auto());
        auto_sorted.sort();
        assert_eq!(auto_sorted, vec!["2", "3", "4", "5", "6", "7", "8", "9"]);

        // Advance through manual, then advance into shuffled auto.
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("m1"));
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("m2"));
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("m3"));

        let played = q.advance().unwrap().video_id.clone();
        assert_eq!(played, "5");
        let played_num: usize = played.parse().unwrap();
        q.set_shuffle(false);
        assert!(!q.shuffle());
        let expected_after: Vec<String> = ((played_num + 1)..=9)
            .chain(2..played_num)
            .map(|n| n.to_string())
            .collect();
        let actual_after: Vec<String> = q.auto().iter().map(|t| t.video_id.clone()).collect();
        assert_eq!(actual_after, expected_after);
    }

    #[test]
    fn play_from_context_while_shuffle_on_shuffles_auto() {
        let mut q = Queue::with_seed(1337);
        q.set_shuffle(true);
        let all = tracks(&["0", "1", "2", "3", "4", "5", "6", "7", "8"]);
        assert_eq!(
            q.play_from_context(playlist_ctx("pl", "Shuffled"), all, 0),
            PlayFromContextOutcome::Played
        );
        assert_eq!(q.current().map(|t| t.video_id.as_str()), Some("0"));
        assert!(q.manual().is_empty());

        let expected_shuffled = vec!["5", "2", "6", "1", "8", "3", "7", "4"];
        assert_ne!(ids(q.auto()), vec!["1", "2", "3", "4", "5", "6", "7", "8"]);
        assert_eq!(ids(q.auto()), expected_shuffled);
        let mut auto_sorted = ids(q.auto());
        auto_sorted.sort();
        assert_eq!(auto_sorted, vec!["1", "2", "3", "4", "5", "6", "7", "8"]);
    }

    #[test]
    fn play_now_while_shuffle_on_shuffles_auto_and_preserves_manual() {
        let mut q = Queue::with_seed(1337);
        q.add_to_queue(tracks(&["m1", "m2"]));
        q.set_shuffle(true);
        let all = tracks(&["0", "1", "2", "3", "4", "5", "6", "7", "8"]);
        assert!(q.play_now(playlist_ctx("pl", "Shuffled"), all, 0));
        assert_eq!(q.current().map(|t| t.video_id.as_str()), Some("0"));
        assert_eq!(ids(q.manual()), vec!["m1", "m2"]);

        let expected_shuffled = vec!["5", "2", "6", "1", "8", "3", "7", "4"];
        assert_ne!(ids(q.auto()), vec!["1", "2", "3", "4", "5", "6", "7", "8"]);
        assert_eq!(ids(q.auto()), expected_shuffled);
        let mut auto_sorted = ids(q.auto());
        auto_sorted.sort();
        assert_eq!(auto_sorted, vec!["1", "2", "3", "4", "5", "6", "7", "8"]);
    }

    /// Shuffled, a track picked partway down a context plays first with every other
    /// track of the context shuffled behind it, those before it too.
    #[test]
    fn shuffled_start_partway_keeps_every_other_context_track() {
        let all = ["0", "1", "2", "3", "4", "5"];
        for start in [2, all.len() - 1] {
            let mut expected: Vec<&str> = all.iter().copied().filter(|&id| id != all[start]).collect();
            expected.sort();
            for now in [false, true] {
                let mut q = Queue::with_seed(7);
                if now {
                    q.add_to_queue(tracks(&["m1"]));
                }
                q.set_shuffle(true);
                if now {
                    assert!(q.play_now(playlist_ctx("pl", "Shuffled"), tracks(&all), start));
                    assert_eq!(ids(q.manual()), vec!["m1"]);
                } else {
                    assert_eq!(
                        q.play_from_context(playlist_ctx("pl", "Shuffled"), tracks(&all), start),
                        PlayFromContextOutcome::Played
                    );
                }
                assert_eq!(q.current().map(|t| t.video_id.as_str()), Some(all[start]));
                let mut auto = ids(q.auto());
                assert_eq!(auto.len(), all.len() - 1, "start {start}, play_now {now}");
                auto.sort();
                assert_eq!(auto, expected, "start {start}, play_now {now}");
            }
        }
        // Unshuffled, only the tracks after the picked one follow.
        let mut q = Queue::with_seed(7);
        q.play_from_context(playlist_ctx("pl", "Plain"), tracks(&all), 2);
        assert_eq!(ids(q.auto()), vec!["3", "4", "5"]);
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
        let mut q = Queue::with_seed(99);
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
        let all = ["a1", "a2", "a3", "a4", "a5"];
        let pos = all.iter().position(|&id| id == cur_id).unwrap();
        let expected: Vec<&str> = ((pos + 1)..all.len())
            .chain(1..pos)
            .map(|i| all[i])
            .collect();
        assert_eq!(ids(restored.auto()), expected);
    }

    #[test]
    fn unshuffle_preserves_edits_and_never_readds_removed_or_moved_tracks() {
        let mut q = Queue::with_seed(7);
        q.play_from_context(playlist_ctx("pl", "Three"), tracks(&["A", "B", "C"]), 0);
        q.set_shuffle(true);

        let b_pos = q.auto().iter().position(|t| t.video_id == "B").unwrap();
        assert!(q.move_auto_to_manual(b_pos, 0));
        let c_pos = q.auto().iter().position(|t| t.video_id == "C").unwrap();
        assert_eq!(q.remove_auto(c_pos).map(|t| t.video_id), Some("C".into()));

        q.set_shuffle(false);
        assert!(q.auto().is_empty());
        assert_eq!(ids(q.manual()), vec!["B"]);

        // With more tracks remaining, removed/moved stay gone and remaining sort from anchor.
        let mut q2 = Queue::with_seed(2025);
        q2.play_from_context(
            playlist_ctx("pl2", "Five"),
            tracks(&["t0", "t1", "t2", "t3", "t4", "t5"]),
            0,
        );
        q2.set_shuffle(true);
        let idx_t2 = q2.auto().iter().position(|t| t.video_id == "t2").unwrap();
        q2.remove_auto(idx_t2);
        let idx_t4 = q2.auto().iter().position(|t| t.video_id == "t4").unwrap();
        assert!(q2.move_auto_to_manual(idx_t4, 0));

        // Advance past the moved manual track, then one auto track, then unshuffle.
        assert_eq!(q2.advance().map(|t| t.video_id.as_str()), Some("t4"));
        let cur = q2.advance().unwrap().video_id.clone();
        q2.set_shuffle(false);

        let remaining_expected: Vec<&str> = match cur.as_str() {
            "t1" => vec!["t3", "t5"],
            "t3" => vec!["t5", "t1"],
            "t5" => vec!["t1", "t3"],
            other => panic!("unexpected track {other}"),
        };
        assert_eq!(ids(q2.auto()), remaining_expected);
        assert!(q2.manual().is_empty());
    }

    #[test]
    fn unshuffle_with_duplicate_video_ids_preserves_edits_and_order() {
        let mut q = Queue::with_seed(11);
        let list = vec![
            TrackInput {
                video_id: "dup".into(),
                title: "Dup 0".into(),
                ..track("dup")
            },
            TrackInput {
                video_id: "b".into(),
                title: "B 1".into(),
                ..track("b")
            },
            TrackInput {
                video_id: "dup".into(),
                title: "Dup 2".into(),
                ..track("dup")
            },
            TrackInput {
                video_id: "c".into(),
                title: "C 3".into(),
                ..track("c")
            },
            TrackInput {
                video_id: "dup".into(),
                title: "Dup 4".into(),
                ..track("dup")
            },
        ];
        q.play_from_context(playlist_ctx("pl-dup", "Dups"), list, 0);
        q.set_shuffle(true);

        // Remove "b" (index 1) and move "Dup 2" (index 2) to manual.
        let b_pos = q.auto().iter().position(|t| t.title == "B 1").unwrap();
        assert!(q.remove_auto(b_pos).is_some());
        let dup2_pos = q.auto().iter().position(|t| t.title == "Dup 2").unwrap();
        assert!(q.move_auto_to_manual(dup2_pos, 0));

        q.set_shuffle(false);
        let auto_titles: Vec<&str> = q.auto().iter().map(|t| t.title.as_str()).collect();
        assert_eq!(auto_titles, vec!["C 3", "Dup 4"]);
        assert_eq!(
            q.manual().iter().map(|t| t.title.as_str()).collect::<Vec<_>>(),
            vec!["Dup 2"]
        );
    }

    #[test]
    fn previous_restores_per_context_label_and_auto_without_mixing() {
        let mut q = Queue::with_seed(55);
        q.play_from_context(
            playlist_ctx("ctx-a", "Playlist A"),
            tracks(&["A1", "A2", "A3"]),
            0,
        );
        q.add_to_queue(tracks(&["M1"]));
        // Play A2 (advance pops M1 first, so jump or play without manual, or advance twice).
        // Start fresh without M1 first, then add M1 after A2 to verify manual stays untouched.
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("M1"));
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("A2"));

        // Switch to context B via play_now while queuing M2 in manual.
        q.add_to_queue(tracks(&["M2"]));
        assert!(q.play_now(
            PlayContext::new("ctx-b", "Album B", ContextKind::Album),
            tracks(&["B1", "B2"]),
            0,
        ));
        assert_eq!(q.current().map(|t| t.video_id.as_str()), Some("B1"));
        assert_eq!(q.context_name(), Some("Album B"));
        assert_eq!(ids(q.auto()), vec!["B2"]);
        assert_eq!(ids(q.manual()), vec!["M2"]);

        // First previous: back to A2 in Playlist A, auto=[A3], no B songs, manual=[M2] untouched.
        assert_eq!(q.previous().map(|t| t.video_id.as_str()), Some("A2"));
        assert_eq!(q.context_name(), Some("Playlist A"));
        assert_eq!(q.context().map(|c| c.id.as_str()), Some("ctx-a"));
        assert_eq!(ids(q.auto()), vec!["A3"]);
        assert_eq!(ids(q.manual()), vec!["M2"]);

        // Second previous: back to M1 (Manual in Playlist A), manual=[M2] untouched.
        assert_eq!(q.previous().map(|t| t.video_id.as_str()), Some("M1"));
        assert_eq!(q.context_name(), Some("Playlist A"));
        assert_eq!(ids(q.auto()), vec!["A2", "A3"]);
        assert_eq!(ids(q.manual()), vec!["M2"]);

        // Third previous: back to A1 in Playlist A; displaced M1 returns to manual[0] ahead of M2.
        assert_eq!(q.previous().map(|t| t.video_id.as_str()), Some("A1"));
        assert_eq!(q.context_name(), Some("Playlist A"));
        assert_eq!(ids(q.auto()), vec!["A2", "A3"]);
        assert_eq!(ids(q.manual()), vec!["M1", "M2"]);

        // Direct two-step cross-context previous: play A1, advance to A2, play B1, previous twice -> A1.
        let mut q2 = Queue::new();
        q2.play_from_context(
            playlist_ctx("ctx-a", "Playlist A"),
            tracks(&["A1", "A2", "A3"]),
            0,
        );
        assert_eq!(q2.advance().map(|t| t.video_id.as_str()), Some("A2"));
        assert!(q2.play_now(
            playlist_ctx("ctx-b", "Album B"),
            tracks(&["B1", "B2"]),
            0,
        ));
        assert_eq!(q2.previous().map(|t| t.video_id.as_str()), Some("A2"));
        assert_eq!(q2.previous().map(|t| t.video_id.as_str()), Some("A1"));
        assert_eq!(q2.context_name(), Some("Playlist A"));
        assert_eq!(ids(q2.auto()), vec!["A2", "A3"]);
    }

    #[test]
    fn previous_across_contexts_with_shuffle_on_reshuffles_restored_context() {
        let mut q = Queue::with_seed(123);
        q.set_shuffle(true);
        q.play_from_context(
            playlist_ctx("ctx-a", "Context A"),
            tracks(&["A1", "A2", "A3", "A4"]),
            0,
        );
        assert!(q.play_now(
            playlist_ctx("ctx-b", "Context B"),
            tracks(&["B1", "B2"]),
            0,
        ));
        assert_eq!(q.previous().map(|t| t.video_id.as_str()), Some("A1"));
        assert_eq!(q.context_name(), Some("Context A"));
        let mut auto_sorted = ids(q.auto());
        auto_sorted.sort();
        assert_eq!(auto_sorted, vec!["A2", "A3", "A4"]);
    }

    #[test]
    fn previous_keeps_auto_and_label_when_context_dropped_after_five_contexts() {
        let mut q = Queue::new();
        for i in 1..=6 {
            let ctx = playlist_ctx(&format!("c{i}"), &format!("Ctx {i}"));
            assert!(q.play_now(ctx, tracks(&[&format!("t{i}_1"), &format!("t{i}_2")]), 0));
        }
        // Kept 5 contexts total: c2, c3, c4, c5, c6 (c1 was dropped).
        assert_eq!(q.context_name(), Some("Ctx 6"));

        // Walk back through c5..c2; each restores its own context and auto.
        for i in (2..=5).rev() {
            assert_eq!(
                q.previous().map(|t| t.video_id.as_str()),
                Some(format!("t{i}_1").as_str())
            );
            assert_eq!(q.context_name(), Some(format!("Ctx {i}").as_str()));
            assert_eq!(ids(q.auto()), vec![format!("t{i}_2")]);
        }

        // Stepping back to c1 (dropped): current becomes t1_1, while auto and label stay on
        // Ctx 2, the displaced t2_1 back at the front of auto.
        assert_eq!(q.previous().map(|t| t.video_id.as_str()), Some("t1_1"));
        assert_eq!(q.context_name(), Some("Ctx 2"));
        assert_eq!(ids(q.auto()), vec!["t2_1", "t2_2"]);
        // Next returns to the displaced track, then carries on through Ctx 2.
        assert_eq!(q.next().map(|t| t.video_id.as_str()), Some("t2_1"));
        assert_eq!(ids(q.auto()), vec!["t2_2"]);
        assert_eq!(q.next().map(|t| t.video_id.as_str()), Some("t2_2"));

        // Verify LRU refresh: re-playing an older kept context keeps it alive over newer-but-unused ones.
        let mut lru = Queue::new();
        for i in 1..=5 {
            lru.play_now(
                playlist_ctx(&format!("l{i}"), &format!("L{i}")),
                tracks(&[&format!("s{i}_1"), &format!("s{i}_2")]),
                0,
            );
        }
        // Refresh l1 so l2 becomes least recently used, then start l6 (evicts l2).
        lru.play_now(playlist_ctx("l1", "L1"), tracks(&["s1_1", "s1_2"]), 0);
        lru.play_now(playlist_ctx("l6", "L6"), tracks(&["s6_1", "s6_2"]), 0);
        assert_eq!(lru.previous().map(|t| t.video_id.as_str()), Some("s1_1"));
        assert_eq!(lru.context_name(), Some("L1"));
        assert_eq!(ids(lru.auto()), vec!["s1_2"]);
    }

    #[test]
    fn normalize_fixes_corrupt_deserialized_state_and_prevents_panics() {
        let mut q = Queue::new();
        q.play_from_context(playlist_ctx("pl", "Norm"), tracks(&["a", "b", "c"]), 0);
        q.play_next(tracks(&["m1", "m2"]));

        let mut val = serde_json::to_value(&q).unwrap();
        val["play_next_cursor"] = serde_json::json!(usize::MAX);
        val["current_context_index"] = serde_json::json!(999);
        val["last_context_index"] = serde_json::json!(888);
        val["auto_indices"] = serde_json::json!([99, 1, 2, 3, 4]);
        val["rng_state"] = serde_json::json!(0);

        let mut restored: Queue = serde_json::from_value(val).expect("deserialize normalized");
        assert_eq!(restored.play_next_cursor(), 2);
        assert!(restored.move_manual(1, 0));
        assert!(restored.remove_manual(0).is_some());
        restored.play_next(tracks(&["m3"]));
        restored.set_shuffle(true);
        restored.set_shuffle(false);

        // Also test direct Queue::normalize() call on mutated internal fields.
        restored.play_next_cursor = usize::MAX;
        restored.auto_indices = vec![Some(500); restored.auto.len() + 3];
        restored.normalize();
        assert_eq!(restored.play_next_cursor(), restored.manual().len());
        assert_eq!(restored.auto_indices.len(), restored.auto().len());
        assert!(restored.auto_indices.iter().all(Option::is_none));
    }

    #[test]
    fn out_of_range_start_index_returns_error_and_leaves_state_unchanged() {
        let mut q = Queue::new();
        q.play_from_context(playlist_ctx("pl", "Init"), tracks(&["a", "b"]), 0);
        let before = q.clone();

        // Out-of-range when manual is empty -> InvalidIndex, state unchanged.
        assert_eq!(
            q.play_from_context(playlist_ctx("pl2", "Two"), tracks(&["x", "y"]), 2),
            PlayFromContextOutcome::InvalidIndex
        );
        assert_eq!(q, before);

        // Out-of-range when manual is non-empty -> InvalidIndex (error takes precedence), unchanged.
        q.add_to_queue(tracks(&["m1"]));
        let before_with_manual = q.clone();
        assert_eq!(
            q.play_from_context(playlist_ctx("pl2", "Two"), tracks(&["x", "y"]), 99),
            PlayFromContextOutcome::InvalidIndex
        );
        assert_eq!(q, before_with_manual);

        // play_now with out-of-range index returns false and leaves state unchanged.
        assert!(!q.play_now(playlist_ctx("pl2", "Two"), tracks(&["x", "y"]), 2));
        assert_eq!(q, before_with_manual);
    }

    #[test]
    fn append_to_context_handles_active_history_and_unknown_contexts() {
        // 1. Active context with shuffle off.
        let mut q = Queue::with_seed(314);
        q.play_from_context(playlist_ctx("ctx-a", "A"), tracks(&["a1", "a2"]), 0);
        q.add_to_queue(tracks(&["m1"]));
        q.append_to_context("ctx-a", tracks(&["a3", "a4"]));
        assert_eq!(ids(q.context_tracks()), vec!["a1", "a2", "a3", "a4"]);
        assert_eq!(ids(q.auto()), vec!["a2", "a3", "a4"]);
        assert_eq!(ids(q.manual()), vec!["m1"]);

        // Empty tracks does nothing.
        let snap_before = q.clone();
        q.append_to_context("ctx-a", Vec::new());
        assert_eq!(q, snap_before);

        // Unknown id does nothing.
        q.append_to_context("unknown", tracks(&["u1"]));
        assert_eq!(q, snap_before);

        // 2. Switch to ctx-b, then append to ctx-a (now in history).
        assert!(q.play_now(playlist_ctx("ctx-b", "B"), tracks(&["b1", "b2"]), 0));
        q.append_to_context("ctx-a", tracks(&["a5"]));
        // Active ctx-b is untouched.
        assert_eq!(ids(q.auto()), vec!["b2"]);
        // Stepping back to ctx-a restores its auto including a3, a4, a5.
        assert_eq!(q.previous().map(|t| t.video_id.as_str()), Some("a1"));
        assert_eq!(q.context_name(), Some("A"));
        assert_eq!(ids(q.auto()), vec!["a2", "a3", "a4", "a5"]);

        // 3. Active context with shuffle on inserts new tracks among unplayed auto songs.
        q.set_shuffle(true);
        q.append_to_context("ctx-a", tracks(&["a6", "a7"]));
        assert_eq!(
            ids(q.context_tracks()),
            vec!["a1", "a2", "a3", "a4", "a5", "a6", "a7"]
        );
        let mut auto_sorted = ids(q.auto());
        auto_sorted.sort();
        assert_eq!(auto_sorted, vec!["a2", "a3", "a4", "a5", "a6", "a7"]);

        // Unshuffling keeps the appended tracks in context order too.
        q.set_shuffle(false);
        assert_eq!(ids(q.auto()), vec!["a2", "a3", "a4", "a5", "a6", "a7"]);
    }

    #[test]
    fn previous_within_active_context_preserves_auto_edits_and_manual() {
        let mut q = Queue::new();
        q.play_from_context(
            playlist_ctx("ctx-a", "Playlist A"),
            tracks(&["A1", "A2", "A3", "A4", "A5", "A6"]),
            0,
        );
        // Advance to A2 -> auto=[A3, A4, A5, A6].
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("A2"));
        // Remove A3 and move A4 to manual -> auto=[A5, A6], manual=[A4].
        assert_eq!(q.remove_auto(0).map(|t| t.video_id), Some("A3".to_owned()));
        assert!(q.move_auto_to_manual(0, 0));
        assert_eq!(ids(q.manual()), vec!["A4"]);
        assert_eq!(ids(q.auto()), vec!["A5", "A6"]);

        // Stepping back within the same context puts displaced A2 at auto[0]
        // without restoring removed A3 or duplicating moved A4.
        assert_eq!(q.previous().map(|t| t.video_id.as_str()), Some("A1"));
        assert_eq!(ids(q.manual()), vec!["A4"]);
        assert_eq!(ids(q.auto()), vec!["A2", "A5", "A6"]);
    }

    #[test]
    fn previous_within_active_context_shuffled_keeps_unplayed_when_history_was_last() {
        let mut q = Queue::with_seed(123);
        q.set_shuffle(true);
        q.play_from_context(
            playlist_ctx("ctx-a", "Shuffled A"),
            tracks(&["A1", "A2", "A3", "A4"]),
            0,
        );
        // Seed 123 shuffles ["A2", "A3", "A4"] to ["A4", "A2", "A3"], so A4 (last in context) plays first.
        assert_eq!(ids(q.auto()), vec!["A4", "A2", "A3"]);
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("A4"));
        assert_eq!(q.advance().map(|t| t.video_id.as_str()), Some("A2"));
        assert_eq!(ids(q.auto()), vec!["A3"]);

        // Previous to A4 (index 3, last in context order) must not drop unplayed A3.
        assert_eq!(q.previous().map(|t| t.video_id.as_str()), Some("A4"));
        assert_eq!(ids(q.auto()), vec!["A2", "A3"]);

        // Unshuffling keeps the remaining tracks [A2, A3] rotated after A4.
        q.set_shuffle(false);
        assert_eq!(ids(q.auto()), vec!["A2", "A3"]);
    }

    #[test]
    fn deserialize_rejects_non_queue_json() {
        for raw in ["{}", "[]", r#"{"unrelated":true}"#, r#"{"manual":[]}"#] {
            assert!(
                serde_json::from_str::<Queue>(raw).is_err(),
                "expected {raw} to be rejected"
            );
        }
    }
}

