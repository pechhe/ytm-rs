//! The play queue: its songs, the one playing, repeat, shuffle, and the songs of a
//! playlist still coming in. Only the state: the app starts the songs these pick, prefetches,
//! and asks for radio.
//!
//! What's to come is in two parts, as on the iPhone (`ytm_core::queue`, whose rules these
//! follow): "Next in queue", the songs added by hand, right after the one playing, then
//! "Next from", the rest of the list it was played from (and autoplay's songs).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::jam::QueueEntry as JamEntry;
use crate::model::Track;

/// A song at one place in the playback queue.
#[derive(Clone)]
pub struct Entry {
    pub track: Track,
    pub jam: Option<Arc<JamEntry>>,
    /// Identity of this occurrence, kept by queue moves and Undo snapshots.
    pub(super) id: u64,
    /// Added by hand (Add to queue, Play next): playing, it goes back into "Next in queue"
    /// when Previous is pressed.
    queued: bool,
}

impl Entry {
    pub fn new(track: Track, jam: Option<JamEntry>) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self { track, jam: jam.map(Arc::new), id: NEXT_ID.fetch_add(1, Ordering::Relaxed), queued: false }
    }

    pub fn jam_id(&self) -> Option<&str> {
        self.jam.as_ref().map(|e| e.id.as_str())
    }
}

impl Default for Entry {
    fn default() -> Self {
        Track::default().into()
    }
}

impl From<Track> for Entry {
    fn from(track: Track) -> Self {
        Self::new(track, None)
    }
}

/// What a click on a song in a list does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PickDoes {
    /// It plays, from its list, as it did before "Next in queue" was a thing.
    Play,
    /// Songs wait in "Next in queue": Add to queue, Play next or Play now is asked.
    Ask,
}

/// A song in a list clicked (not the one playing, whose click pauses it): asked about
/// while songs are `queued`, as `ytm_core::queue::Queue::play_from_context` does.
pub fn pick_does(queued: bool, playing_it: bool) -> PickDoes {
    if queued && !playing_it { PickDoes::Ask } else { PickDoes::Play }
}

/// The answers to a song clicked with songs queued.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Choice {
    /// At the end of "Next in queue": the answer offered first.
    AddToQueue,
    /// At the top of "Next in queue", after any other Play next.
    PlayNext,
    /// Plays now, from its list, "Next in queue" still after it.
    PlayNow,
}

impl Choice {
    /// What the answer does with `track`, whose click would `play` it.
    pub fn action(self, track: Track, play: Box<super::Action>) -> super::Action {
        match self {
            Self::AddToQueue => super::Action::Enqueue(track),
            Self::PlayNext => super::Action::PlayNext(track),
            Self::PlayNow => *play,
        }
    }
}

/// A song row's click, `play` being how it plays the song: with ⌘ (Ctrl elsewhere) held,
/// it's added to the queue instead.
pub fn row_click(command: bool, track: &Track, play: super::Action) -> super::Action {
    if command { super::Action::Enqueue(track.clone()) } else { super::Action::Pick(track.clone(), Box::new(play)) }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Repeat {
    Off,
    All,
    One,
}

impl Repeat {
    /// Where a Repeat button goes next: off, all, one, off.
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::All,
            Self::All => Self::One,
            Self::One => Self::Off,
        }
    }
}

/// A playlist's load whose next pages also go to the queue (mixed into what's still to
/// come while shuffle is on). `ran_out`: playback reached the end of what had come, and
/// carries on when more does (or the load ends).
#[derive(Clone)]
pub struct QueueFill {
    pub id: String,
    pub load: u64,
    pub ran_out: bool,
}

/// More of a playlist joined the queue.
pub struct Filled {
    /// Playback was waiting for it: go on to the next song.
    pub ran_out: bool,
    /// The song playing was the last one before.
    pub was_at_end: bool,
}

pub struct Queue {
    pub entries: Vec<Entry>,
    /// Songs that joined after it started (autoplay's, Play next, Add to queue): while one
    /// plays, it isn't the album or playlist it was started from that's playing.
    elsewhere: std::collections::HashSet<String>,
    /// The song playing (or paused, or loading).
    pub index: Option<usize>,
    pub repeat: Repeat,
    /// Shuffle is on: the songs' ids in the order they had, to go back to when it's off.
    /// A new queue starts with it off.
    unshuffled: Option<Vec<String>>,
    /// The queue is a playlist played while its songs were still coming in: the rest
    /// join the queue as they arrive.
    pub fill: Option<QueueFill>,
    /// Explicit songs are hidden: none join, and a queue started with some leaves them out.
    pub hide_explicit: bool,
    /// Smart shuffle's songs mixed in since shuffle went on (see `mix_in`).
    mixed: std::collections::HashSet<String>,
    /// How many of the songs right after the one playing are "Next in queue" (see
    /// `manual_range`).
    manual: usize,
    /// Where in "Next in queue" the next Play next goes: after the songs Play next put there
    /// since the song playing started, so they play in the order they were picked.
    next_at: usize,
}

/// Smart shuffle mixes one song in after every this many.
const MIX_EVERY: usize = 3;

/// The queue as it was before a removal or a clear, for Undo: it comes back only onto
/// the queue that change left, untouched since.
pub struct Saved {
    entries: Vec<Entry>,
    elsewhere: std::collections::HashSet<String>,
    index: Option<usize>,
    fill: Option<QueueFill>,
    /// Shuffle as it was: the order to go back to.
    unshuffled: Option<Vec<String>>,
    /// "Next in queue" as it was: how many songs, and where Play next went.
    manual: (usize, usize),
    /// What the change left: its songs and the one playing.
    left: Fingerprint,
    /// Pages of the playlist it was filling from that came in since (and whether more
    /// were to come): they join it as it comes back.
    pages: Vec<(Vec<Track>, bool)>,
}

type Fingerprint = (Vec<(String, Option<String>)>, Option<usize>);

/// How many songs before and after the current one a saved session keeps: liked-songs
/// queues can run to 1000+ songs.
const SAVED_BEFORE: usize = 50;
const SAVED_AFTER: usize = 150;

impl Queue {
    pub fn new(repeat: Repeat) -> Self {
        Self { entries: Vec::new(), elsewhere: Default::default(), index: None, repeat, unshuffled: None, fill: None, hide_explicit: false, mixed: Default::default(), manual: 0, next_at: 0 }
    }

    /// Where "Next in queue" is in `entries`: the songs added by hand, right after the one
    /// playing. Empty with nothing playing.
    pub fn manual_range(&self) -> std::ops::Range<usize> {
        let Some(i) = self.index.filter(|&i| i < self.entries.len()) else { return 0..0 };
        i + 1..i + 1 + self.manual.min(self.entries.len() - i - 1)
    }

    /// Songs are waiting in "Next in queue": a song picked from a list asks what to do.
    pub fn has_queued(&self) -> bool {
        !self.manual_range().is_empty()
    }

    /// "Next in queue" taken out, for the rest to change around it (`put_manual` puts it
    /// back). Where Play next goes in it stays.
    fn take_manual(&mut self) -> Vec<Entry> {
        let r = self.manual_range();
        self.manual = 0;
        self.entries.drain(r).collect()
    }

    /// `kept` (`take_manual`) back as "Next in queue", right after the song playing.
    fn put_manual(&mut self, kept: Vec<Entry>) {
        let Some(i) = self.index else {
            self.next_at = 0;
            return;
        };
        for e in &kept {
            self.note_added(&e.track.id);
        }
        let at = (i + 1).min(self.entries.len());
        self.manual = kept.len();
        self.next_at = self.next_at.min(self.manual);
        self.entries.splice(at..at, kept.into_iter().map(|e| Entry { queued: true, ..e }));
    }

    /// Take out the entry at `at` (not the one playing), "Next in queue" and the song
    /// playing's place keeping up.
    fn take_at(&mut self, at: usize) -> Entry {
        let r = self.manual_range();
        self.manual = r.len();
        if r.contains(&at) {
            self.manual -= 1;
            if at - r.start < self.next_at {
                self.next_at -= 1;
            }
        }
        if let Some(c) = self.index.as_mut().filter(|c| **c > at) {
            *c -= 1;
        }
        self.entries.remove(at)
    }

    /// Play song `i` of the queue: one in "Next in queue" plays from there; any other
    /// (one to come from the list, or one played before) plays with "Next in queue" still
    /// after it. False when there's no such song.
    pub fn jump(&mut self, i: usize) -> bool {
        if i >= self.entries.len() {
            return false;
        }
        let r = self.manual_range();
        if r.contains(&i) {
            self.manual = r.end - i - 1;
            self.index = Some(i);
        } else {
            let kept = self.take_manual();
            self.index = Some(if i >= r.end { i - r.len() } else { i });
            self.put_manual(kept);
        }
        self.next_at = 0;
        self.drop_explicit();
        true
    }

    /// A queue from elsewhere (a jam's host) took this one's place: none of it is
    /// "Next in queue".
    pub fn forget_manual(&mut self) {
        self.manual = 0;
        self.next_at = 0;
    }

    /// How many songs after the one playing a saved session's "Next in queue" had (`saved`).
    pub fn saved_manual(&self) -> usize {
        self.manual_range().len().min(SAVED_AFTER.saturating_sub(1))
    }


    pub fn shuffled(&self) -> bool {
        self.unshuffled.is_some()
    }

    /// Shuffle off, leaving the songs as they are.
    pub fn clear_shuffle(&mut self) {
        self.unshuffled = None;
        self.mixed.clear();
    }

    pub fn current(&self) -> Option<&Track> {
        self.current_entry().map(|e| &e.track)
    }

    pub fn current_entry(&self) -> Option<&Entry> {
        self.index.and_then(|i| self.entries.get(i))
    }

    /// The song playing joined after the queue started, rather than being what it was
    /// started with.
    pub fn plays_elsewhere(&self) -> bool {
        self.current().is_some_and(|t| self.elsewhere.contains(&t.id))
    }

    fn note_added(&mut self, id: &str) {
        if !self.entries.iter().any(|e| e.track.id == id) {
            self.elsewhere.insert(id.to_owned());
        }
    }

    /// The song playing is the last one.
    pub fn at_end(&self) -> bool {
        self.index.is_some_and(|i| i + 1 >= self.entries.len())
    }

    /// Play `tracks` from `start`; `fill`: a playlist still coming in, whose other songs
    /// follow. False (and nothing changes) when there are none. With explicit songs hidden
    /// they're left out, and an explicit `start` plays the next song that isn't.
    /// "Next in queue" stays, after the song picked: only "Next from" is the new list's.
    pub fn replace(&mut self, mut tracks: Vec<Track>, mut start: usize, fill: Option<QueueFill>) -> bool {
        if self.hide_explicit {
            start = tracks.iter().take(start).filter(|t| !t.explicit).count();
            tracks.retain(|t| !t.explicit);
        }
        if tracks.is_empty() {
            return false;
        }
        let kept = self.take_manual();
        self.fill = fill;
        self.index = Some(start.min(tracks.len() - 1));
        self.entries = tracks.into_iter().map(Entry::from).collect();
        self.elsewhere.clear();
        self.unshuffled = None;
        self.mixed.clear();
        self.next_at = 0;
        self.put_manual(kept);
        true
    }

    /// `replace`, with shuffle carrying over as repeat does: on, the song picked plays first
    /// and the rest are shuffled behind it, as the Shuffle button would (#376).
    pub fn replace_keeping_shuffle(&mut self, tracks: Vec<Track>, start: usize, fill: Option<QueueFill>) -> bool {
        let shuffled = self.shuffled();
        let played = self.replace(tracks, start, fill);
        if played && shuffled {
            self.toggle_shuffle();
        }
        played
    }

    /// Only the song playing is left, for a radio from it to follow, without it starting
    /// over. Unlike `replace` it stays when it's an explicit one left to finish.
    /// "Next in queue" stays after it.
    pub fn keep_current(&mut self) -> Option<Track> {
        let cur = self.current_entry()?.clone();
        let track = cur.track.clone();
        let kept = self.take_manual();
        self.entries = vec![cur];
        self.index = Some(0);
        self.elsewhere.clear();
        self.unshuffled = None;
        self.mixed.clear();
        self.fill = None;
        self.put_manual(kept);
        Some(track)
    }

    /// Play `tracks` shuffled, with shuffle on (see `shuffle_to_play`): false as `replace`.
    pub fn replace_shuffled(&mut self, mut tracks: Vec<Track>, fill: Option<QueueFill>) -> bool {
        let order = tracks.iter().map(|t| t.id.clone()).collect();
        super::shuffle_to_play(&mut tracks, self);
        let played = self.replace(tracks, 0, fill);
        if played {
            self.unshuffled = Some(order);
            self.mixed.clear();
        }
        played
    }

    /// Take up a queue from elsewhere (last session, another device), at `index`, which
    /// the caller has checked is one of `tracks`, the `manual` songs after it its "Next in
    /// queue" (a saved session's `saved_manual`; none from elsewhere).
    /// `unshuffled`: shuffled, the order to go back to (see `saved_order`).
    pub fn adopt(&mut self, tracks: Vec<Track>, index: usize, unshuffled: Option<Vec<String>>, manual: usize) {
        self.entries = tracks.into_iter().map(Entry::from).collect();
        self.elsewhere.clear();
        self.index = Some(index);
        self.forget_manual();
        self.manual = manual;
        let r = self.manual_range();
        self.manual = r.len();
        for e in &mut self.entries[r.clone()] {
            e.queued = true;
        }
        // Queued songs joined after the list started, unless the list has them too.
        for i in r.clone() {
            let id = &self.entries[i].track.id;
            if !self.entries.iter().enumerate().any(|(j, e)| !r.contains(&j) && e.track.id == *id) {
                self.elsewhere.insert(id.clone());
            }
        }
        self.fill = None;
        self.unshuffled = unshuffled;
        self.mixed.clear();
        // Marked first, so the hidden songs taken out leave the rest of "Next in queue" as it
        // was and none of the list's join it.
        self.drop_explicit();
    }

    /// With explicit songs hidden, take them out, all but the one playing.
    pub fn drop_explicit(&mut self) {
        if !self.hide_explicit {
            return;
        }
        let cur = self.index;
        let gone: Vec<usize> = (0..self.entries.len()).filter(|&i| self.entries[i].track.explicit && Some(i) != cur).collect();
        for i in gone.into_iter().rev() {
            self.take_at(i);
        }
    }

    /// Next, or the end of a song: true when there's a song to play. At the end of a
    /// playlist still coming in, playback waits for its next songs. (Repeating one song
    /// is the caller's: a song's end replays it rather than coming here.)
    pub fn advance(&mut self) -> bool {
        let Some(i) = self.index else { return false };
        if i + 1 < self.entries.len() {
            // The next song is the first of "Next in queue", if it has any.
            self.manual = self.manual_range().len().saturating_sub(1);
            self.index = Some(i + 1);
        } else if let Some(fill) = &mut self.fill {
            fill.ran_out = true;
            return false;
        } else if self.repeat == Repeat::All && !self.entries.is_empty() {
            self.manual = 0;
            self.index = Some(0);
        } else {
            return false;
        }
        self.next_at = 0;
        // An explicit song left to finish when those were hidden goes once it has.
        self.drop_explicit();
        !self.current().is_some_and(|t| self.hide_explicit && t.explicit)
    }

    /// Back to the song before: false at the first. The song that was playing comes next
    /// again: first in "Next in queue" when it was added by hand, otherwise after it, first
    /// of what's next from the list.
    pub fn back(&mut self) -> bool {
        match self.index.filter(|&i| i > 0 && i < self.entries.len()) {
            Some(i) => {
                let m = self.manual_range().len();
                self.index = Some(i - 1);
                if self.entries[i].queued {
                    self.manual = m + 1;
                } else {
                    let cur = self.entries.remove(i);
                    self.entries.insert(i + m, cur);
                    self.manual = m;
                }
                self.next_at = 0;
                self.drop_explicit();
                true
            }
            None => false,
        }
    }

    /// What plays after the current song, to fetch ahead.
    pub fn upcoming(&self) -> Option<&Track> {
        self.upcoming_entry().map(|e| &e.track)
    }

    pub(super) fn upcoming_entry(&self) -> Option<&Entry> {
        let i = self.index?;
        match self.repeat {
            Repeat::One => None,
            Repeat::All => self.entries.get(i + 1).or(self.entries.first()),
            Repeat::Off => self.entries.get(i + 1),
        }
    }

    /// The incoming deck was heard before a queue edit could cancel it. Keep the
    /// queue's remaining order, consuming the exact occurrence played by the deck.
    pub(super) fn heard_mix(&mut self, entry: Entry) {
        if self.upcoming_entry().is_some_and(|next| next.id == entry.id) {
            self.advance();
        }
        if self.current_entry().is_some_and(|current| current.id == entry.id) {
            return;
        }
        let entry = if let Some(i) = self.entries.iter().position(|e| e.id == entry.id) {
            self.take_at(i)
        } else {
            entry
        };
        if let Some(current) = self.index.and_then(|i| self.entries.get_mut(i)) {
            *current = entry;
        } else {
            self.entries.insert(0, entry);
            self.index = Some(0);
        }
    }

    /// A song started: it no longer waits for a playlist's next songs.
    pub fn started(&mut self) {
        if let Some(fill) = &mut self.fill {
            fill.ran_out = false;
        }
    }

    /// Shuffle on: the song playing first, then all the others shuffled, those already
    /// played too (and what of a playlist is still coming in, as it comes). Off: the songs
    /// back in the order they had, going on from the song playing (see `unshuffle`).
    /// "Next in queue" stays as it is, next: shuffle is only for the list's songs.
    pub fn toggle_shuffle(&mut self) {
        let kept = self.take_manual();
        self.toggle_shuffle_list();
        self.put_manual(kept);
    }

    fn toggle_shuffle_list(&mut self) {
        if let Some(order) = self.unshuffled.take() {
            self.drop_mixed();
            return self.unshuffle(&order);
        }
        // Nothing to shuffle: the next queue would turn it off anyway.
        if self.entries.is_empty() {
            return;
        }
        self.unshuffled = Some(self.entries.iter().map(|e| e.track.id.clone()).collect());
        self.mixed.clear();
        let cur = self.index.filter(|&i| i < self.entries.len());
        if let Some(c) = cur {
            self.entries[..=c].rotate_right(1);
            self.index = Some(0);
        }
        let (done, rest) = self.entries.split_at_mut(usize::from(cur.is_some()));
        super::shuffle(rest, done, |e| &e.track);
    }

    /// Put the songs in `order` (ids, of the songs shuffle started with and those that came
    /// in since), the song playing in its place there, so what comes after it plays next.
    /// Songs that joined while shuffled (Play next, Add to queue, autoplay) stay beside it:
    /// those that were to come right after it, those that played right before.
    fn unshuffle(&mut self, order: &[String]) {
        // Nothing playing: the songs in their order, any that joined last.
        let cur = self.index.filter(|&i| i < self.entries.len());
        // Each song's place in `order`, a song in it twice taking its places in turn.
        let mut places: std::collections::HashMap<&str, std::collections::VecDeque<usize>> = Default::default();
        for (i, id) in order.iter().enumerate() {
            places.entry(id).or_default().push_back(i);
        }
        let place: Vec<Option<usize>> = self.entries.iter().map(|e| places.get_mut(e.track.id.as_str()).and_then(|p| p.pop_front())).collect();
        // Where the song playing goes: its place, or (one that joined) after the nearest
        // song before it that has one.
        let at = match cur {
            None => (order.len(), 2),
            Some(cur) => match place[cur] {
                Some(p) => (p, 1),
                None => place[..cur].iter().rev().flatten().next().map_or((0, 0), |&p| (p, 2)),
            },
        };
        let key = |i: usize| match place[i] {
            Some(p) => (p, 1),
            None if at.1 != 1 => at,
            None => (at.0, if Some(i) < cur { 0 } else { 2 }),
        };
        // Stable: songs with one key keep the order they had.
        let mut new: Vec<usize> = (0..self.entries.len()).collect();
        new.sort_by_key(|&i| key(i));
        self.index = cur.and_then(|cur| new.iter().position(|&i| i == cur));
        let mut old: Vec<Entry> = self.entries.iter_mut().map(std::mem::take).collect();
        self.entries = new.into_iter().map(|i| std::mem::take(&mut old[i])).collect();
    }

    /// Play next: the entry goes at the top of "Next in queue", after any other Play next
    /// since the current song started, so they play in the order picked. True when nothing
    /// was playing, so it starts now.
    pub fn play_next(&mut self, entry: impl Into<Entry>) -> bool {
        let entry = Entry { queued: true, ..entry.into() };
        self.note_added(&entry.track.id);
        let Some(i) = self.index else {
            self.entries.insert(0, entry);
            self.index = Some(0);
            return true;
        };
        let m = self.manual_range().len();
        let at = self.next_at.min(m);
        self.entries.insert((i + 1 + at).min(self.entries.len()), entry);
        self.manual = m + 1;
        self.next_at = at + 1;
        false
    }

    /// Entries by Play next (`next`) or Add to queue, in their order: true when nothing was
    /// playing, so the first starts now.
    pub fn add_many(&mut self, entries: Vec<Entry>, next: bool) -> bool {
        let mut start = false;
        for e in entries {
            start |= if next { self.play_next(e) } else { self.enqueue(e) };
        }
        start
    }

    /// The entry is the current song, the one before it played, and "Next in queue" and
    /// what was to come still after it.
    pub fn play_now(&mut self, entry: impl Into<Entry>) {
        let entry = entry.into();
        self.note_added(&entry.track.id);
        let Some(i) = self.index.filter(|&i| i < self.entries.len()) else {
            self.entries.insert(0, entry);
            self.index = Some(0);
            return;
        };
        let m = self.manual_range().len();
        self.entries.insert(i + 1, entry);
        self.index = Some(i + 1);
        self.manual = m;
        self.next_at = 0;
    }

    /// Add to queue: the entry goes at the end of "Next in queue". True when nothing was
    /// playing, so it starts now.
    pub fn enqueue(&mut self, entry: impl Into<Entry>) -> bool {
        let entry = Entry { queued: true, ..entry.into() };
        self.note_added(&entry.track.id);
        let Some(i) = self.index else {
            self.entries.push(entry);
            self.index = Some(self.entries.len() - 1);
            return true;
        };
        let m = self.manual_range().len();
        self.entries.insert((i + 1 + m).min(self.entries.len()), entry);
        self.manual = m + 1;
        false
    }

    /// Take song `i` out, unless it's the one playing: the queue before, for Undo.
    pub fn remove(&mut self, i: usize) -> Option<Saved> {
        if i >= self.entries.len() || Some(i) == self.index {
            return None;
        }
        let before = self.save();
        self.take_at(i);
        Some(self.left(before))
    }

    /// Everything but the song playing goes, the songs played before it too, and a
    /// playlist still coming in stops joining: the queue before, for Undo. `None` when
    /// there's nothing to take out.
    pub fn clear(&mut self) -> Option<Saved> {
        let keep = self.current_entry().cloned();
        if self.entries.len() <= usize::from(keep.is_some()) && self.fill.is_none() {
            return None;
        }
        let before = self.save();
        self.entries = keep.into_iter().collect();
        self.index = self.index.map(|_| 0);
        self.fill = None;
        self.forget_manual();
        Some(self.left(before))
    }

    /// "Next in queue" goes, the song playing and what's next from its list staying: the
    /// queue before, for Undo. `None` when nothing is queued.
    pub fn clear_manual(&mut self) -> Option<Saved> {
        if !self.has_queued() {
            return None;
        }
        let before = self.save();
        self.take_manual();
        self.next_at = 0;
        Some(self.left(before))
    }

    /// The queue as it was before a change, if nothing has changed it since: `None`
    /// (and nothing changes) otherwise. True when playback was waiting at the end for more
    /// and now has a next song to go on to.
    /// `playing_it`: what's playing is the playlist it was filling from.
    pub fn restore(&mut self, s: Saved, playing_it: impl Fn(&str) -> bool) -> Option<bool> {
        if self.fingerprint() != s.left {
            return None;
        }
        let waiting = self.fill.as_ref().is_some_and(|f| f.ran_out);
        (self.entries, self.elsewhere, self.index, self.fill, self.unshuffled) = (s.entries, s.elsewhere, s.index, s.fill, s.unshuffled);
        (self.manual, self.next_at) = s.manual;
        self.mixed.clear();
        for (tracks, more) in s.pages {
            let Some(f) = &self.fill else { break };
            let (id, load) = (f.id.clone(), f.load);
            self.fill_from(&id, load, tracks, more, playing_it(&id));
        }
        if !waiting {
            return Some(false);
        }
        if self.at_end() && let Some(f) = &mut self.fill {
            f.ran_out = true;
        }
        Some(!self.at_end())
    }

    /// [`Self::fill_from`], with `saved` (the queue before a change, for Undo) getting
    /// the page too when it was filling from that load. Joining this queue then isn't a
    /// change that keeps it from coming back.
    pub fn fill_saved(&mut self, saved: Option<&mut Saved>, id: &str, load: u64, tracks: Vec<Track>, more: bool, playing_it: bool) -> Option<Filled> {
        let Some(s) = saved.filter(|s| s.fill.as_ref().is_some_and(|f| f.id == id && f.load == load)) else {
            return self.fill_from(id, load, tracks, more, playing_it);
        };
        let untouched = self.fingerprint() == s.left;
        s.pages.push((tracks.clone(), more));
        let filled = self.fill_from(id, load, tracks, more, playing_it);
        if untouched {
            s.left = self.fingerprint();
        }
        filled
    }

    fn save(&self) -> Saved {
        Saved { entries: self.entries.clone(), elsewhere: self.elsewhere.clone(), index: self.index, fill: self.fill.clone(), unshuffled: self.unshuffled.clone(), manual: (self.manual, self.next_at), left: Default::default(), pages: Vec::new() }
    }

    fn left(&self, mut before: Saved) -> Saved {
        before.left = self.fingerprint();
        before
    }

    fn fingerprint(&self) -> Fingerprint {
        (self.entries.iter().map(|e| (e.track.id.clone(), e.jam_id().map(str::to_owned))).collect(), self.index)
    }

    /// Move song `from` to the gap `gap` between songs (0 is above the first), both counted
    /// before the move, as YouTube Music's own queue does: a song already played can come
    /// back after the one playing, and one to come can go before it. The song playing goes
    /// on playing wherever it ends up. False when it wouldn't change anything.
    /// A song let go at its edges or between its songs joins "Next in queue" (one taken out
    /// of it leaves it); the song playing takes "Next in queue" with it.
    pub fn move_track(&mut self, from: usize, gap: usize) -> bool {
        if from >= self.entries.len() || gap > self.entries.len() || gap == from || gap == from + 1 {
            return false;
        }
        if Some(from) == self.index {
            // "Next in queue" out of the way, the gap counted without it.
            let r = self.manual_range();
            let gap = if gap >= r.end { gap - r.len() } else { gap.min(r.start) };
            // Let go among its own "Next in queue": it stays where it is.
            if gap == from || gap == from + 1 {
                return false;
            }
            let kept = self.take_manual();
            self.move_entry(from, gap);
            self.put_manual(kept);
            return true;
        }
        let r = self.manual_range();
        let was = r.contains(&from);
        let lands = !r.is_empty() && (r.start..=r.end).contains(&gap);
        let to = self.move_entry(from, gap);
        let start = self.index.map_or(0, |i| i + 1);
        // Where Play next goes moves with the songs, as in `ytm_core::queue::Queue`.
        let at = self.next_at.min(r.len());
        let at = match (was, lands) {
            (true, true) => match (from - r.start, to - start) {
                (f, t) if f < at && t >= at => at - 1,
                (f, t) if f >= at && t < at => at + 1,
                _ => at,
            },
            (true, false) if from - r.start < at => at - 1,
            (false, true) if to - start < at => at + 1,
            _ => at,
        };
        self.manual = r.len() + usize::from(lands) - usize::from(was);
        self.next_at = at.min(self.manual);
        self.entries[to].queued = lands || (self.entries[to].queued && to < start);
        true
    }

    /// `move_track` within the list as it is: where the entry ends up.
    fn move_entry(&mut self, from: usize, gap: usize) -> usize {
        let t = self.entries.remove(from);
        let to = if gap > from { gap - 1 } else { gap };
        self.entries.insert(to, t);
        self.index = self.index.map(|i| match i {
            _ if i == from => to,
            _ if from < i && to >= i => i - 1,
            _ if from > i && to <= i => i + 1,
            _ => i,
        });
        to
    }

    /// Put an entry dragged in from another list at the gap `gap` between songs (0 is above the
    /// first). The song playing goes on playing. Let go right after it, or at or between the
    /// songs of "Next in queue", it joins those.
    pub fn insert_at(&mut self, gap: usize, entry: impl Into<Entry>) {
        let gap = gap.min(self.entries.len());
        let r = self.manual_range();
        let lands = self.index.is_some_and(|i| i < self.entries.len()) && (r.start..=r.end).contains(&gap);
        let entry = Entry { queued: lands, ..entry.into() };
        self.note_added(&entry.track.id);
        self.entries.insert(gap, entry);
        if let Some(i) = &mut self.index
            && gap <= *i
        {
            *i += 1;
        }
        if lands {
            self.manual = r.len() + 1;
            if gap - r.start < self.next_at {
                self.next_at += 1;
            }
        }
    }

    /// Smart shuffle: `tracks` (a radio's) mixed into what's still to come while shuffled,
    /// one after every `MIX_EVERY` songs past the next one (it may be loading already),
    /// without songs already queued. They go again with shuffle (see `drop_mixed`).
    pub fn mix_in(&mut self, tracks: Vec<Track>) {
        let Some(i) = self.index.filter(|_| self.unshuffled.is_some()) else { return };
        let mut have: std::collections::HashSet<String> = self.entries.iter().map(|e| e.track.id.clone()).collect();
        // Among the list's songs, past "Next in queue".
        let mut at = i + 1 + self.manual_range().len();
        for t in tracks.into_iter().filter(|t| !(self.hide_explicit && t.explicit) && have.insert(t.id.clone())) {
            at += MIX_EVERY;
            if at > self.entries.len() {
                break;
            }
            self.mixed.insert(t.id.clone());
            self.elsewhere.insert(t.id.clone());
            self.entries.insert(at, t.into());
            at += 1;
        }
    }

    /// Whether Smart shuffle mixed this song in.
    pub fn is_mixed(&self, id: &str) -> bool {
        self.mixed.contains(id)
    }

    /// Smart shuffle's songs still to come go (shuffle went off, or Smart shuffle did).
    pub fn drop_mixed(&mut self) {
        let Some(cur) = self.index else { return };
        let mixed = std::mem::take(&mut self.mixed);
        let mut i = 0;
        self.entries.retain(|e| {
            i += 1;
            i - 1 <= cur || e.jam.is_some() || !mixed.contains(&e.track.id)
        });
    }

    /// Radio songs for `seed` join the end, without the seed or songs already queued.
    /// Returns whether the song playing was the last one.
    pub fn add_radio(&mut self, seed: &str, tracks: Vec<Track>) -> bool {
        let have: std::collections::HashSet<String> = self.entries.iter().map(|e| e.track.id.clone()).collect();
        let was_at_end = self.at_end();
        let added: Vec<Track> = tracks.into_iter().filter(|t| t.id != seed && !have.contains(&t.id) && !(self.hide_explicit && t.explicit)).collect();
        self.elsewhere.extend(added.iter().map(|t| t.id.clone()));
        self.entries.extend(added.into_iter().map(Entry::from));
        was_at_end
    }

    /// The next page of the playlist the queue fills from (`id`, `load`) joins it; `more`:
    /// pages still follow. `playing_it`: the queue still plays that playlist. `None` when
    /// the page doesn't apply (though the last one still ends the fill); an empty last
    /// page that does still says whether playback was waiting for it.
    pub fn fill_from(&mut self, id: &str, load: u64, tracks: Vec<Track>, more: bool, playing_it: bool) -> Option<Filled> {
        let fill = self.fill.as_mut().filter(|f| f.id == id && f.load == load)?;
        let ran_out = std::mem::take(&mut fill.ran_out);
        if !more {
            self.fill = None;
        }
        if !playing_it {
            return None;
        }
        let hide = self.hide_explicit;
        // A song Smart shuffle mixed in is the playlist's own after all: its copy from here
        // stays, and the mixed-in one, if still to come, goes.
        for t in tracks.iter().filter(|t| !(hide && t.explicit)) {
            if self.mixed.remove(&t.id) {
                self.elsewhere.remove(&t.id);
                let past = self.index.map_or(0, |i| i + 1) + self.manual_range().len();
                if let Some(at) = self.entries.iter().skip(past).position(|e| e.jam.is_none() && e.track.id == t.id) {
                    self.entries.remove(past + at);
                }
            }
        }
        let was_at_end = self.at_end();
        if let Some(order) = &mut self.unshuffled {
            order.extend(tracks.iter().map(|t| t.id.clone()));
        }
        self.entries.extend(tracks.into_iter().filter(|t| !(hide && t.explicit)).map(Entry::from));
        if self.unshuffled.is_some() {
            // Mixed into what's still to come, past the next song (it may be loading already)
            // and "Next in queue".
            let from = self.index.map_or(0, |i| i + if was_at_end { 1 } else { 2 }).max(self.manual_range().end).min(self.entries.len());
            let (done, rest) = self.entries.split_at_mut(from);
            super::shuffle(rest, done, |e| &e.track);
        }
        Some(Filled { ran_out, was_at_end })
    }

    /// Every song in the queue, in its order and each once: what Save queue puts in a
    /// playlist. Play next and Add to queue can queue a song again, and it'd go in twice.
    pub fn songs_once(&self) -> Vec<Track> {
        let mut seen = std::collections::HashSet::new();
        self.entries.iter().map(|e| &e.track).filter(|t| seen.insert(t.id.as_str())).cloned().collect()
    }

    /// The part of the queue a saved session keeps, and the current song's place in it.
    pub fn saved(&self) -> Option<(Vec<Track>, usize)> {
        let (entries, index) = self.saved_entries()?;
        Some((entries.iter().map(|e| e.track.clone()).collect(), index))
    }

    fn saved_entries(&self) -> Option<(&[Entry], usize)> {
        let i = self.index?;
        let from = i.saturating_sub(SAVED_BEFORE);
        let to = (i + SAVED_AFTER).min(self.entries.len());
        Some((&self.entries[from..to], i - from))
    }

    /// Shuffled, the order to go back to of the songs a saved session keeps (`saved`).
    pub fn saved_order(&self) -> Option<Vec<String>> {
        let (kept, _) = self.saved_entries()?;
        let ids: std::collections::HashSet<&str> = kept.iter().map(|e| e.track.id.as_str()).collect();
        Some(self.unshuffled.as_ref()?.iter().filter(|id| ids.contains(id.as_str())).cloned().collect())
    }

    /// Of the songs a saved session keeps, those Smart shuffle mixed in, so they're still
    /// its after a restart: shuffle going off takes them out again.
    pub fn saved_mixed(&self) -> Vec<String> {
        let Some((kept, _)) = self.saved_entries() else { return Vec::new() };
        kept.iter().filter(|e| e.jam.is_none() && self.mixed.contains(&e.track.id)).map(|e| e.track.id.clone()).collect()
    }

    /// A restored session's Smart shuffle songs (`saved_mixed`), while it's still shuffled.
    pub fn restore_mixed(&mut self, ids: Vec<String>) {
        if self.shuffled() {
            self.mixed = ids.into_iter().filter(|id| self.entries.iter().any(|e| e.track.id == *id)).collect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Queue, QueueFill, Repeat, Track};

    #[test]
    fn autoplay_and_added_songs_arent_what_the_queue_was_started_from() {
        let mut q = Queue::new(Repeat::Off);
        q.replace(vec![track("a"), track("b")], 0, None);
        assert!(!q.plays_elsewhere());
        q.play_next(track("next"));
        q.enqueue(track("last"));
        q.add_radio("b", vec![track("radio"), track("a")]);
        let ids: Vec<&str> = q.entries.iter().map(|e| e.track.id.as_str()).collect();
        // Play next and Add to queue are "Next in queue", ahead of the rest of the list.
        assert_eq!(ids, ["a", "next", "last", "b", "radio"]);
        for (i, elsewhere) in [false, true, true, false, true].into_iter().enumerate() {
            q.index = Some(i);
            assert_eq!(q.plays_elsewhere(), elsewhere, "{}", ids[i]);
        }
        // Back to a song of its own, and a new queue forgets them.
        assert!(q.back());
        assert!(!q.plays_elsewhere());
        q.replace(vec![track("radio")], 0, None);
        assert!(!q.plays_elsewhere());
    }

    #[test]
    fn smart_shuffle_mixes_one_in_every_three_and_takes_them_out_with_shuffle() {
        let mut q = Queue::new(Repeat::Off);
        let songs: Vec<Track> = ["a", "b", "c", "d", "e", "f", "g", "h"].map(track).into();
        // Not shuffled: nothing joins.
        q.replace(songs.clone(), 0, None);
        q.mix_in(vec![track("r1")]);
        assert_eq!(q.entries.len(), 8);
        q.replace_shuffled(songs, None);
        let before: Vec<String> = q.entries.iter().map(|e| e.track.id.clone()).collect();
        // Songs already queued don't come again, and none goes past the end.
        q.mix_in(vec![track("r1"), track(&before[3]), track("r1"), track("r2"), track("r3")]);
        let mixed: Vec<usize> = q.entries.iter().enumerate().filter(|(_, e)| e.track.id.starts_with('r')).map(|(i, _)| i).collect();
        assert_eq!(mixed, [4, 8], "{:?}", ids(&q));
        assert!(q.is_mixed(&q.entries[4].track.id) && !q.is_mixed(&q.entries[3].track.id));
        assert!(q.advance() && q.advance());
        let playing = q.current().unwrap().id.clone();
        q.toggle_shuffle();
        // Off: the ones still to come go, the song playing stays playing.
        assert_eq!(q.current().unwrap().id, playing);
        assert!(!q.entries.iter().any(|e| e.track.id.starts_with('r')), "{:?}", ids(&q));
        assert_eq!(q.entries.len(), 8);
    }

    #[test]
    fn smart_shuffles_songs_dont_carry_over_into_the_next_queue() {
        let songs: Vec<Track> = ["a", "b", "c", "d", "e", "f", "g", "h"].map(track).into();
        let mut q = Queue::new(Repeat::Off);
        q.replace_shuffled(songs, None);
        q.mix_in(vec![track("r1")]);
        assert!(q.entries.iter().any(|e| e.track.id == "r1"));
        // An album with that song in it, played in order: it's the album's own now.
        q.replace(vec![track("x"), track("r1"), track("y")], 0, None);
        q.drop_mixed();
        assert_eq!(ids(&q), ["x", "r1", "y"]);
    }

    #[test]
    fn shuffle_carries_over_to_a_song_picked_from_a_list() {
        let list: Vec<Track> = ["a", "b", "c", "d", "e", "f"].map(track).into();
        let mut q = Queue::new(Repeat::Off);
        // Off: the list in its order, from the song picked.
        assert!(q.replace_keeping_shuffle(list.clone(), 3, None));
        assert!(!q.shuffled());
        assert_eq!((ids(&q), q.index), (vec!["a", "b", "c", "d", "e", "f"], Some(3)));
        // On: still on, the song picked first and the whole list behind it.
        q.toggle_shuffle();
        assert!(q.replace_keeping_shuffle(list.clone(), 3, None));
        assert!(q.shuffled());
        assert_eq!((q.index, q.current().unwrap().id.as_str()), (Some(0), "d"));
        let mut all = ids(&q);
        all.sort();
        assert_eq!(all, ["a", "b", "c", "d", "e", "f"]);
        // Turning it off puts the list back in order, going on from the song playing.
        q.toggle_shuffle();
        assert_eq!((ids(&q), q.index), (vec!["a", "b", "c", "d", "e", "f"], Some(3)));
        // A plain replace (a radio) still turns it off.
        q.toggle_shuffle();
        q.replace(vec![track("r")], 0, None);
        assert!(!q.shuffled());
    }

    #[test]
    fn a_mixed_in_song_the_playlist_has_too_stays_once_with_shuffle_off() {
        let songs: Vec<Track> = ["a", "b", "c", "d", "e", "f", "g", "h"].map(track).into();
        let mut q = Queue::new(Repeat::Off);
        q.replace_shuffled(songs, filling("PL1", 1));
        q.mix_in(vec![track("p9")]);
        // The playlist's next page has it: the mixed-in copy still to come goes.
        q.fill_from("PL1", 1, vec![track("p9"), track("i")], false, true);
        assert_eq!(q.entries.iter().filter(|e| e.track.id == "p9").count(), 1, "{:?}", ids(&q));
        q.toggle_shuffle();
        assert_eq!(q.entries.iter().filter(|e| e.track.id == "p9").count(), 1, "{:?}", ids(&q));
        assert_eq!(q.entries.len(), 10);
    }

    #[test]
    fn clearing_the_queue_during_preroll_keeps_the_audible_song_current() {
        use super::super::MixingIn;
        use crate::audio::AudioCmd;

        let mut q = Queue::new(Repeat::Off);
        q.replace(vec![track("a"), track("b"), track("c")], 0, None);
        let mut preroll = MixingIn { generation: 2, entry: q.upcoming_entry().unwrap().clone(), cancel: None, playing_as: None };
        assert!(preroll.cancel_if_replaced(&q).is_none());
        q.clear().unwrap();
        assert!(matches!(preroll.cancel_if_replaced(&q), Some(AudioCmd::CancelDjPreroll { generation: Some(2) })));
        assert!(preroll.cancel_if_replaced(&q).is_none());
        // If the engine canceled before B was heard, there is no MixedIn to adopt.
        assert_eq!(q.current().map(|t| t.id.as_str()), Some("a"));
        assert!(q.upcoming().is_none());

        // If B became audible just before cancellation, MixedIn must show B instead
        // without restoring any of the cleared queue.
        q.heard_mix(preroll.entry);
        assert_eq!(q.current().map(|t| t.id.as_str()), Some("b"));
        assert_eq!(ids(&q), ["b"]);
        assert!(q.upcoming().is_none());
    }

    #[test]
    fn a_queued_play_error_after_disc_off_does_not_adopt_or_remove_b() {
        use super::super::{MixCancel, MixingIn};
        use crate::{audio::AudioEvent, backend::Resp};

        let mut q = Queue::new(Repeat::Off);
        q.replace(vec![track("a"), track("b"), track("c")], 0, None);
        let mut pending = Some(MixingIn { generation: 2, entry: q.upcoming_entry().unwrap().clone(), cancel: None, playing_as: None });
        pending.as_mut().unwrap().mark_cancel_requested();
        let (backend_tx, backend_rx) = crossbeam_channel::unbounded();
        let (audio_tx, audio_rx) = crossbeam_channel::unbounded();
        backend_tx.send(Resp::PlayError { generation: 2, msg: "late error".into(), offer_backup_at: None }).unwrap();
        audio_tx.send(AudioEvent::MixCanceled { generation: 2, exhausted: false }).unwrap();

        // The UI drains the backend before the pending audio event.
        let Resp::PlayError { generation, msg, .. } = backend_rx.try_recv().unwrap() else { unreachable!() };
        let mix = pending.as_mut().filter(|m| m.generation == generation).unwrap();
        assert!(mix.request_cancel(MixCancel::LoadFailed(msg)).is_none());
        assert_eq!(q.current().map(|t| t.id.as_str()), Some("a"));
        let AudioEvent::MixCanceled { generation, exhausted } = audio_rx.try_recv().unwrap() else { unreachable!() };
        assert!(MixingIn::finish_cancel(&mut pending, generation, exhausted, &mut q).is_none());
        assert!(pending.is_none());
        assert_eq!(q.current().map(|t| t.id.as_str()), Some("a"));
        assert_eq!(ids(&q), ["a", "b", "c"]);
    }

    #[test]
    fn a_genuine_preroll_failure_skips_only_that_entry_and_leaves_a_for_the_next_mix() {
        use super::super::{MixCancel, MixingIn};
        use crate::audio::AudioCmd;

        let mut q = Queue::new(Repeat::Off);
        q.replace(vec![track("a"), track("b"), track("c"), track("b")], 0, None);
        let mut pending = Some(MixingIn { generation: 2, entry: q.upcoming_entry().unwrap().clone(), cancel: None, playing_as: None });
        assert!(matches!(pending.as_mut().unwrap().request_cancel(MixCancel::LoadFailed("failed".into())), Some(AudioCmd::CancelDjPreroll { generation: Some(2) })));
        assert_eq!(q.current().map(|t| t.id.as_str()), Some("a"));
        assert_eq!(ids(&q), ["a", "b", "c", "b"]);
        assert!(MixingIn::finish_cancel(&mut pending, 2, false, &mut q).is_some());
        assert_eq!(q.current().map(|t| t.id.as_str()), Some("a"));
        assert_eq!(ids(&q), ["a", "c", "b"]);
        let next = q.upcoming_entry().unwrap().clone();
        assert_eq!(next.track.id, "c");
        q.heard_mix(next);
        assert_eq!(q.current().map(|t| t.id.as_str()), Some("c"));
    }

    #[test]
    fn an_exhausted_unheard_deck_removes_only_its_entry_unless_canceled_by_the_listener() {
        use super::super::MixingIn;
        for requested in [false, true] {
            let mut q = Queue::new(Repeat::Off);
            q.replace(vec![track("a"), track("b"), track("c"), track("b")], 0, None);
            let duplicate = q.entries[3].id;
            let mut mix = MixingIn { generation: 2, entry: q.upcoming_entry().unwrap().clone(), cancel: None, playing_as: None };
            if requested {
                mix.mark_cancel_requested();
            }
            let mut pending = Some(mix);
            assert!(MixingIn::finish_cancel(&mut pending, 3, true, &mut q).is_none(), "stale generation");
            assert_eq!(MixingIn::finish_cancel(&mut pending, 2, true, &mut q).is_some(), !requested);
            assert!(pending.is_none());
            assert_eq!(q.current().unwrap().id, "a");
            assert_eq!(q.upcoming().unwrap().id, if requested { "b" } else { "c" });
            assert_eq!(q.entries.last().unwrap().id, duplicate);
        }
    }

    #[test]
    fn hearing_a_moved_mix_consumes_only_the_original_occurrence() {
        let mut q = Queue::new(Repeat::Off);
        q.replace(vec![track("a"), track("b"), track("c"), track("b"), track("d")], 0, None);
        let incoming = q.upcoming_entry().unwrap().clone();
        let (played, duplicate) = (incoming.id, q.entries[3].id);
        assert!(q.move_track(1, 4));
        q.heard_mix(incoming);
        assert_eq!(q.current_entry().map(|e| e.id), Some(played));
        assert_eq!(ids(&q), ["b", "c", "b", "d"]);
        assert_eq!(q.entries[2].id, duplicate);
    }

    #[test]
    fn a_song_already_queued_stays_part_of_it_when_added_again() {
        let mut q = Queue::new(Repeat::Off);
        q.replace(vec![track("a"), track("b")], 0, None);
        q.enqueue(track("b"));
        q.index = Some(1);
        assert!(!q.plays_elsewhere());
    }

    #[test]
    fn hidden_explicit_songs_stay_out_of_the_queue() {
        let e = |id: &str| Track { explicit: true, ..track(id) };
        let mut q = Queue::new(Repeat::Off);
        q.hide_explicit = true;
        // Started at an explicit song: the next clean one plays, or else the last.
        assert!(q.replace(vec![e("a"), track("b"), e("c"), track("d"), e("f")], 2, None));
        assert_eq!((ids(&q), q.current().unwrap().id.as_str()), (vec!["b", "d"], "d"));
        assert!(q.replace(vec![track("b"), e("c")], 1, None));
        assert_eq!(q.current().unwrap().id, "b");
        assert!(!q.replace(vec![e("c")], 0, None));
        // Radio and a playlist's next pages leave them out too.
        q.add_radio("b", vec![e("r1"), track("r2")]);
        q.fill = filling("PL1", 1);
        q.fill_from("PL1", 1, vec![e("p1"), track("p2")], false, true);
        assert_eq!(ids(&q), ["b", "r2", "p2"]);
        // Turned on with some queued: all go but the one playing.
        let mut q = queue(&["a", "b", "c", "d"], 2, Repeat::Off);
        for i in [0, 2, 3] {
            q.entries[i].track.explicit = true;
        }
        q.drop_explicit();
        assert_eq!(ids(&q).len(), 4);
        q.hide_explicit = true;
        q.drop_explicit();
        assert_eq!((ids(&q), q.index), (vec!["b", "c"], Some(1)));
        // It goes once playback moves on, and Repeat All doesn't come back to it.
        q.repeat = Repeat::All;
        assert!(q.advance());
        assert_eq!((ids(&q), q.index), (vec!["b"], Some(0)));
        let mut q = queue(&["a"], 0, Repeat::All);
        q.entries[0].track.explicit = true;
        q.hide_explicit = true;
        assert!(!q.advance());
    }

    #[test]
    fn save_queue_takes_every_song_once_in_queue_order() {
        let mut q = queue(&["a", "b", "c"], 1, Repeat::Off);
        q.play_next(track("c"));
        q.enqueue(track("a"));
        q.enqueue(track("d"));
        assert_eq!(ids(&q), ["a", "b", "c", "a", "d", "c"]);
        let saved: Vec<String> = q.songs_once().into_iter().map(|t| t.id).collect();
        assert_eq!(saved, ["a", "b", "c", "d"]);
        assert!(Queue::new(Repeat::Off).songs_once().is_empty());
    }

    /// An album's songs go next in their order, or at the end of "Next in queue"; into an
    /// empty queue, the first plays.
    #[test]
    fn a_collection_goes_next_or_last_in_its_order() {
        let album = || ["x", "y", "z"].map(|id| super::Entry::from(track(id))).to_vec();
        let mut q = queue(&["a", "b", "c"], 1, Repeat::Off);
        assert!(!q.add_many(album(), true));
        assert_eq!((ids(&q), q.index), (vec!["a", "b", "x", "y", "z", "c"], Some(1)));
        let mut q = queue(&["a", "b", "c"], 1, Repeat::Off);
        assert!(!q.add_many(album(), false));
        assert_eq!((ids(&q), q.index), (vec!["a", "b", "x", "y", "z", "c"], Some(1)));
        // Then Play next goes ahead of them, Add to queue after them.
        assert!(!q.add_many(vec![track("n").into()], true) && !q.add_many(vec![track("l").into()], false));
        assert_eq!(ids(&q), ["a", "b", "n", "x", "y", "z", "l", "c"]);
        for next in [true, false] {
            let mut q = Queue::new(Repeat::Off);
            assert!(q.add_many(album(), next));
            assert_eq!((ids(&q), q.index), (vec!["x", "y", "z"], Some(0)));
        }
    }

    /// What was to come stays after a song played at once, empty or not.
    #[test]
    fn a_song_played_now_keeps_the_queue() {
        let mut q = queue(&["a", "b", "c"], 1, Repeat::Off);
        q.play_now(track("x"));
        assert_eq!((ids(&q), q.index), (vec!["a", "b", "x", "c"], Some(2)));
        let mut q = Queue::new(Repeat::Off);
        q.play_now(track("x"));
        assert_eq!((ids(&q), q.index), (vec!["x"], Some(0)));
    }

    /// The queue as the iPhone's shared model shows it: the song playing, "Next in queue",
    /// and what's next from the list.
    fn parts(q: &Queue) -> (Option<&str>, Vec<&str>, Vec<&str>) {
        let r = q.manual_range();
        let rest = q.index.map_or(0, |i| r.end.max(i + 1)).min(q.entries.len());
        let ids = |range: std::ops::Range<usize>| q.entries[range].iter().map(|e| e.track.id.as_str()).collect::<Vec<_>>();
        (q.current().map(|t| t.id.as_str()), ids(r), ids(rest..q.entries.len()))
    }

    #[test]
    fn play_next_stacks_in_the_order_picked_ahead_of_add_to_queue() {
        let mut q = queue(&["a", "b", "c"], 0, Repeat::Off);
        q.enqueue(track("q1"));
        q.play_next(track("n1"));
        q.play_next(track("n2"));
        q.enqueue(track("q2"));
        assert_eq!(parts(&q), (Some("a"), vec!["n1", "n2", "q1", "q2"], vec!["b", "c"]));
        // A new song playing: the next Play next goes at the top again.
        q.advance();
        q.play_next(track("n3"));
        assert_eq!(parts(&q), (Some("n1"), vec!["n3", "n2", "q1", "q2"], vec!["b", "c"]));
    }

    /// A list played while songs are queued keeps them next; only "Next from" changes.
    #[test]
    fn a_new_list_keeps_next_in_queue() {
        let mut q = queue(&["a", "b", "c"], 0, Repeat::Off);
        q.enqueue(track("q1"));
        q.replace(["x", "y", "z"].map(track).into(), 1, None);
        assert_eq!(parts(&q), (Some("y"), vec!["q1"], vec!["z"]));
        assert!(q.has_queued());
        q.advance();
        assert_eq!(parts(&q), (Some("q1"), vec![], vec!["z"]));
        assert!(!q.has_queued());
    }

    #[test]
    fn previous_puts_the_song_back_where_it_came_from() {
        let mut q = queue(&["a", "b", "c"], 0, Repeat::Off);
        q.enqueue(track("q1"));
        q.enqueue(track("q2"));
        q.advance();
        // A queued song goes back to the top of "Next in queue".
        assert!(q.back());
        assert_eq!(parts(&q), (Some("a"), vec!["q1", "q2"], vec!["b", "c"]));
        q.jump(q.manual_range().end);
        assert_eq!(parts(&q), (Some("b"), vec!["q1", "q2"], vec!["c"]));
        // One from the list goes back to the top of what's next from it.
        assert!(q.back());
        assert_eq!(parts(&q), (Some("a"), vec!["q1", "q2"], vec!["b", "c"]));
    }

    #[test]
    fn shuffle_leaves_next_in_queue_as_it_is() {
        let mut q = queue(&["a", "b", "c", "d", "e", "f"], 0, Repeat::Off);
        q.enqueue(track("q1"));
        q.play_next(track("n1"));
        q.toggle_shuffle();
        assert_eq!(parts(&q).1, ["n1", "q1"]);
        q.toggle_shuffle();
        assert_eq!(parts(&q), (Some("a"), vec!["n1", "q1"], vec!["b", "c", "d", "e", "f"]));
    }

    #[test]
    fn songs_dragged_join_or_leave_next_in_queue() {
        let mut q = queue(&["a", "b", "c", "d"], 0, Repeat::Off);
        q.enqueue(track("q1"));
        // "c" dragged to the end of "Next in queue".
        assert!(q.move_track(3, 2));
        assert_eq!(parts(&q), (Some("a"), vec!["q1", "c"], vec!["b", "d"]));
        // "q1" dragged below "b": it's the list's now.
        assert!(q.move_track(1, 4));
        assert_eq!(parts(&q), (Some("a"), vec!["c"], vec!["b", "q1", "d"]));
        // One dragged in from a page right under the song playing joins too.
        q.insert_at(1, track("x"));
        assert_eq!(parts(&q), (Some("a"), vec!["x", "c"], vec!["b", "q1", "d"]));
        // Removing one keeps the rest.
        q.remove(2).unwrap();
        assert_eq!(parts(&q), (Some("a"), vec!["x"], vec!["b", "q1", "d"]));
    }

    #[test]
    fn a_click_asks_only_while_songs_are_queued() {
        use super::{PickDoes, pick_does};
        assert_eq!(pick_does(false, false), PickDoes::Play);
        assert_eq!(pick_does(true, false), PickDoes::Ask);
        // The song playing pauses rather than asking.
        assert_eq!(pick_does(true, true), PickDoes::Play);
    }

    #[test]
    fn next_in_queue_survives_a_restart() {
        let mut q = queue(&["a", "b", "c"], 0, Repeat::Off);
        q.enqueue(track("q1"));
        let (saved, i) = q.saved().unwrap();
        let manual = q.saved_manual();
        let mut back = Queue::new(Repeat::Off);
        back.adopt(saved, i, None, manual);
        assert_eq!(parts(&back), (Some("a"), vec!["q1"], vec!["b", "c"]));
        // The queued song joined after the list started.
        back.advance();
        assert!(back.plays_elsewhere());
        assert!(back.back());
        assert_eq!(parts(&back), (Some("a"), vec!["q1"], vec!["b", "c"]));
        assert!(!back.plays_elsewhere());
    }

    /// With explicit songs hidden, a restored "Next in queue" loses its explicit songs
    /// without taking any of the list's in their place.
    #[test]
    fn a_restart_hiding_explicit_songs_keeps_the_list_out_of_next_in_queue() {
        let mut q = queue(&["a", "b", "c"], 0, Repeat::Off);
        q.enqueue(Track { explicit: true, ..track("x") });
        q.enqueue(track("q1"));
        let (saved, i) = q.saved().unwrap();
        let manual = q.saved_manual();
        assert_eq!(manual, 2);
        let mut back = Queue::new(Repeat::Off);
        back.hide_explicit = true;
        back.adopt(saved, i, None, manual);
        assert_eq!(parts(&back), (Some("a"), vec!["q1"], vec!["b", "c"]));
        back.advance();
        assert!(back.plays_elsewhere());
        back.advance();
        assert!(!back.plays_elsewhere(), "the list's song counts as queued");
    }

    /// Clear on "Next in queue" takes only its songs: the song playing and what's next from
    /// the list stay, and Undo brings them back.
    #[test]
    fn clearing_next_in_queue_keeps_the_rest() {
        let mut q = queue(&["a", "b", "c"], 1, Repeat::Off);
        assert!(q.clear_manual().is_none(), "nothing queued to clear");
        q.enqueue(track("q1"));
        q.play_next(track("n1"));
        let saved = q.clear_manual().unwrap();
        assert_eq!(parts(&q), (Some("b"), vec![], vec!["c"]));
        assert_eq!(ids(&q), ["a", "b", "c"]);
        assert!(!q.has_queued());
        // Play next starts at the top again.
        q.play_next(track("n2"));
        q.play_next(track("n3"));
        assert_eq!(parts(&q).1, ["n2", "n3"]);
        // Undo only onto the queue the clear left.
        assert!(q.restore(saved, |_| false).is_none());
        let saved = q.clear_manual().unwrap();
        assert_eq!(q.restore(saved, |_| false), Some(false));
        assert_eq!(parts(&q), (Some("b"), vec!["n2", "n3"], vec!["c"]));
        // Where Play next goes came back too.
        q.play_next(track("n4"));
        assert_eq!(parts(&q).1, ["n2", "n3", "n4"]);
    }

    /// The song playing let go among its own "Next in queue" stays where it was.
    #[test]
    fn the_song_playing_dropped_in_next_in_queue_moves_nothing() {
        let mut q = queue(&["a", "b", "c"], 1, Repeat::Off);
        q.enqueue(track("q1"));
        q.enqueue(track("q2"));
        for gap in 2..=4 {
            assert!(!q.move_track(1, gap), "gap {gap}");
        }
        assert_eq!(parts(&q), (Some("b"), vec!["q1", "q2"], vec!["c"]));
        // Past it, it moves, taking "Next in queue" with it.
        assert!(q.move_track(1, 5));
        assert_eq!(parts(&q), (Some("b"), vec!["q1", "q2"], vec![]));
    }

    /// The Mac's queue and the iPhone's (`ytm_core::queue::Queue`) through the same steps:
    /// the song playing, "Next in queue" and what's next from the list stay the same.
    #[test]
    fn the_mac_queue_matches_the_shared_model() {
        use ytm_core::library_db::TrackInput;
        use ytm_core::queue::{ContextKind, PlayContext, PlayFromContextOutcome, Queue as Core};
        let inputs = |ids: &[&str]| ids.iter().map(|id| TrackInput { video_id: (*id).into(), title: (*id).into(), ..Default::default() }).collect::<Vec<_>>();
        let tracks = |ids: &[&str]| ids.iter().map(|id| track(id)).collect::<Vec<_>>();
        let core_parts = |c: &Core| {
            let ids = |ts: &[TrackInput]| ts.iter().map(|t| t.video_id.clone()).collect::<Vec<_>>();
            (c.current().map(|t| t.video_id.clone()), ids(c.manual()), ids(c.auto()))
        };
        let same = |mac: &Queue, core: &Core, step: &str| {
            let (cur, manual, auto) = parts(mac);
            let mac = (cur.map(str::to_owned), manual.into_iter().map(str::to_owned).collect::<Vec<_>>(), auto.into_iter().map(str::to_owned).collect::<Vec<_>>());
            assert_eq!(mac, core_parts(core), "after {step}");
        };
        let list = ["s0", "s1", "s2", "s3", "s4", "s5"];
        let mut mac = Queue::new(Repeat::Off);
        let mut core = Core::new();
        mac.replace(tracks(&list), 0, None);
        assert_eq!(core.play_from_context(PlayContext::new("pl", "Focus", ContextKind::Playlist), inputs(&list), 0), PlayFromContextOutcome::Played);
        same(&mac, &core, "playing a list");

        mac.add_many(tracks(&["q1", "q2"]).into_iter().map(super::Entry::from).collect(), false);
        core.add_to_queue(inputs(&["q1", "q2"]));
        same(&mac, &core, "add to queue");

        mac.add_many(tracks(&["n1", "n2"]).into_iter().map(super::Entry::from).collect(), true);
        core.play_next(inputs(&["n1", "n2"]));
        same(&mac, &core, "play next");
        assert!(mac.has_queued() && core.needs_choice());

        mac.advance();
        core.next();
        same(&mac, &core, "next");

        mac.play_next(track("n3"));
        core.play_next(inputs(&["n3"]));
        same(&mac, &core, "play next after a new song");

        let at = mac.manual_range().start;
        mac.remove(at + 1).unwrap();
        core.remove_manual(1);
        same(&mac, &core, "removing from next in queue");

        mac.move_track(at + 2, at);
        core.move_manual(2, 0);
        same(&mac, &core, "moving within next in queue");

        let end = mac.manual_range().end;
        mac.remove(end).unwrap();
        core.remove_auto(0);
        same(&mac, &core, "removing from next from");

        let end = mac.manual_range().end;
        mac.move_track(end + 1, end);
        core.move_auto_to_manual(1, 3);
        same(&mac, &core, "moving from next from into next in queue");

        mac.advance();
        core.next();
        same(&mac, &core, "next to a queued song");

        for step in ["previous to a queued song", "previous to a listed song"] {
            assert!(mac.back());
            core.previous();
            same(&mac, &core, step);
        }

        let end = mac.manual_range().end;
        mac.jump(end + 1);
        core.jump_to_auto(1);
        same(&mac, &core, "jumping into next from");

        let start = mac.manual_range().start;
        mac.jump(start + 2);
        core.jump_to_manual(2);
        same(&mac, &core, "jumping into next in queue");

        let saved = mac.clear_manual().unwrap();
        core.clear_manual();
        same(&mac, &core, "clearing next in queue");
        // Undo on the Mac; the iPhone queues the same songs again.
        assert!(mac.restore(saved, |_| false).is_some());
        let back: Vec<&str> = parts(&mac).1;
        core.add_to_queue(inputs(&back));
        same(&mac, &core, "undoing the clear");

        let other = ["t0", "t1", "t2"];
        mac.replace(tracks(&other), 1, None);
        assert_eq!(core.play_from_context(PlayContext::new("al", "Album", ContextKind::Album), inputs(&other), 1), PlayFromContextOutcome::NeedsChoice);
        assert!(core.play_now(PlayContext::new("al", "Album", ContextKind::Album), inputs(&other), 1));
        same(&mac, &core, "play now from another list");

        for k in 0..3 {
            mac.advance();
            core.next();
            same(&mac, &core, &format!("next {k} to the end"));
        }
    }

    fn track(id: &str) -> Track {
        Track { id: id.into(), title: id.into(), artists: vec![], ..Default::default() }
    }

    fn queue(songs: &[&str], index: usize, repeat: Repeat) -> Queue {
        let mut q = Queue::new(repeat);
        assert!(q.replace(songs.iter().map(|s| track(s)).collect(), index, None));
        q
    }

    fn ids(q: &Queue) -> Vec<&str> {
        q.entries.iter().map(|e| e.track.id.as_str()).collect()
    }

    fn filling(id: &str, load: u64) -> Option<QueueFill> {
        Some(QueueFill { id: id.into(), load, ran_out: false })
    }

    #[test]
    fn songs_to_come_move_between_others() {
        let mut q = queue(&["a", "b", "c", "d", "e"], 1, Repeat::Off);
        // Down: the gap above "e", counted before the move.
        assert!(q.move_track(2, 4));
        assert_eq!(ids(&q), ["a", "b", "d", "c", "e"]);
        // Up: right after the song playing.
        assert!(q.move_track(4, 2));
        assert_eq!(ids(&q), ["a", "b", "e", "d", "c"]);
        // To the very end.
        assert!(q.move_track(2, 5));
        assert_eq!(ids(&q), ["a", "b", "d", "c", "e"]);
        assert_eq!(q.index, Some(1));
    }

    #[test]
    fn songs_played_and_to_come_move_round_the_song_playing() {
        // A song already played comes back right after the one playing.
        let mut q = queue(&["a", "b", "c", "d"], 2, Repeat::Off);
        assert!(q.move_track(0, 3));
        assert_eq!(ids(&q), ["b", "c", "a", "d"]);
        assert_eq!(q.current().unwrap().id, "c");
        // One to come goes before it, among those played.
        assert!(q.move_track(3, 0));
        assert_eq!(ids(&q), ["d", "b", "c", "a"]);
        assert_eq!(q.current().unwrap().id, "c");
        // The song playing itself, down and back up: it goes on playing.
        assert!(q.move_track(2, 4));
        assert_eq!(ids(&q), ["d", "b", "a", "c"]);
        assert_eq!(q.current().unwrap().id, "c");
        assert!(q.move_track(3, 0));
        assert_eq!(ids(&q), ["c", "d", "b", "a"]);
        assert_eq!(q.index, Some(0));
        // Where it already is, and out of range.
        let before = ids(&q).join("");
        assert!(!q.move_track(2, 2));
        assert!(!q.move_track(2, 3));
        assert!(!q.move_track(4, 2));
        assert!(!q.move_track(2, 5));
        assert_eq!(ids(&q).join(""), before);
    }

    #[test]
    fn a_song_dragged_in_goes_where_it_was_let_go() {
        let mut q = queue(&["a", "b", "c"], 1, Repeat::Off);
        // Above the song playing, which goes on playing.
        q.insert_at(0, track("x"));
        assert_eq!(ids(&q), ["x", "a", "b", "c"]);
        assert_eq!(q.current().unwrap().id, "b");
        // Right after it: it plays next.
        q.insert_at(3, track("y"));
        assert_eq!(ids(&q), ["x", "a", "b", "y", "c"]);
        assert_eq!(q.upcoming().unwrap().id, "y");
        // Past the end goes at the end.
        q.insert_at(99, track("z"));
        assert_eq!(ids(&q).last(), Some(&"z"));
        assert_eq!(q.current().unwrap().id, "b");
    }

    #[test]
    fn with_nothing_playing_every_song_moves() {
        let mut q = queue(&["a", "b", "c"], 0, Repeat::Off);
        q.index = None;
        assert!(q.move_track(2, 0));
        assert_eq!(ids(&q), ["c", "a", "b"]);
    }

    #[test]
    fn next_and_back_follow_repeat() {
        let mut q = queue(&["a", "b"], 0, Repeat::Off);
        assert!(q.advance());
        assert_eq!(q.index, Some(1));
        // At the end: stays there, unless repeating all.
        assert!(!q.advance());
        assert_eq!(q.index, Some(1));
        q.repeat = Repeat::All;
        assert!(q.advance());
        assert_eq!(q.index, Some(0));
        // Next moves on even when repeating one song (the song's own end replays it).
        q.repeat = Repeat::One;
        assert!(q.advance());
        assert_eq!(q.index, Some(1));
        assert!(q.back());
        assert!(!q.back());
        assert_eq!(q.index, Some(0));
        // Nothing queued: nothing to do.
        assert!(!Queue::new(Repeat::All).advance());
    }

    #[test]
    fn what_plays_next_is_fetched_ahead() {
        let q = queue(&["a", "b"], 1, Repeat::Off);
        assert!(q.upcoming().is_none());
        let q = queue(&["a", "b"], 1, Repeat::All);
        assert_eq!(q.upcoming().unwrap().id, "a");
        let q = queue(&["a", "b"], 0, Repeat::One);
        assert!(q.upcoming().is_none());
        let q = queue(&["a", "b"], 0, Repeat::Off);
        assert_eq!(q.upcoming().unwrap().id, "b");
    }

    #[test]
    fn playing_nothing_leaves_the_queue_as_it_was() {
        let mut q = Queue::new(Repeat::Off);
        q.replace(vec![track("a")], 0, filling("PL1", 1));
        assert!(!q.replace(vec![], 0, None));
        assert_eq!(ids(&q), ["a"]);
        assert_eq!(q.fill.as_ref().unwrap().id, "PL1");
        // A start past the end plays the last song.
        assert!(q.replace(vec![track("x"), track("y")], 9, None));
        assert_eq!(q.current().unwrap().id, "y");
    }

    #[test]
    fn songs_added_by_hand() {
        let mut q = Queue::new(Repeat::Off);
        // Into an empty queue: it starts.
        assert!(q.enqueue(track("a")));
        assert_eq!(q.index, Some(0));
        assert!(!q.enqueue(track("c")));
        assert!(!q.play_next(track("b")));
        assert_eq!(ids(&q), ["a", "b", "c"]);
        let mut empty = Queue::new(Repeat::Off);
        assert!(empty.play_next(track("x")));
        assert_eq!(empty.current().unwrap().id, "x");

        // Taking one out keeps the song playing where it is; the one playing stays.
        q.index = Some(2);
        assert!(q.remove(0).is_some());
        assert_eq!(ids(&q), ["b", "c"]);
        assert_eq!(q.current().unwrap().id, "c");
        assert!(q.remove(1).is_none());
        assert!(q.remove(5).is_none());
        assert_eq!(ids(&q), ["b", "c"]);
    }

    #[test]
    fn undoing_a_removal_brings_back_the_queue_as_it_was() {
        // A song played before the current one: the current one moves up a place.
        let mut q = queue(&["a", "b", "c", "d"], 2, Repeat::Off);
        q.enqueue(track("e"));
        let saved = q.remove(0).unwrap();
        assert_eq!((ids(&q), q.index), (vec!["b", "c", "e", "d"], Some(1)));
        assert!(q.restore(saved, |_| true).is_some());
        assert_eq!((ids(&q), q.index, q.manual_range()), (vec!["a", "b", "c", "e", "d"], Some(2), 3..4));
        // "e" still counts as added, not as what the queue was started from.
        q.index = Some(3);
        assert!(q.plays_elsewhere());
    }

    #[test]
    fn undoing_a_clear_brings_back_what_played_and_whats_to_come() {
        let mut q = queue(&["a", "b", "c", "d"], 1, Repeat::Off);
        q.fill = filling("PL1", 7);
        let saved = q.clear().unwrap();
        assert_eq!((ids(&q), q.index, q.fill.is_none()), (vec!["b"], Some(0), true));
        assert!(q.clear().is_none(), "only the song playing is left");
        assert!(q.restore(saved, |_| true).is_some());
        assert_eq!((ids(&q), q.index), (vec!["a", "b", "c", "d"], Some(1)));
        let fill = q.fill.as_ref().unwrap();
        assert_eq!((fill.id.as_str(), fill.load), ("PL1", 7));
        // With nothing playing, all of it goes.
        q.index = None;
        q.clear().unwrap();
        assert!(q.entries.is_empty() && q.index.is_none());
        assert!(Queue::new(Repeat::Off).clear().is_none());
    }

    #[test]
    fn pages_that_come_in_while_an_undo_waits_join_the_queue_it_brings_back() {
        // Cleared: the page goes nowhere now, and joins the queue back from Undo.
        let mut q = queue(&["a", "b"], 0, Repeat::Off);
        q.fill = filling("PL1", 7);
        let mut saved = q.clear().unwrap();
        assert!(q.fill_saved(Some(&mut saved), "PL2", 7, vec![track("x")], true, true).is_none());
        assert!(q.fill_saved(Some(&mut saved), "PL1", 7, vec![track("c")], true, true).is_none());
        assert!(q.restore(saved, |_| true).is_some());
        assert_eq!(ids(&q), ["a", "b", "c"]);
        assert!(q.fill.is_some(), "more is to come");
        // Taken out of: the page joins now, and isn't a change that stops the Undo.
        let mut saved = q.remove(1).unwrap();
        q.fill_saved(Some(&mut saved), "PL1", 7, vec![track("d")], false, true).unwrap();
        assert_eq!(ids(&q), ["a", "c", "d"]);
        assert!(q.restore(saved, |_| true).is_some());
        assert_eq!(ids(&q), ["a", "b", "c", "d"]);
        assert!(q.fill.is_none(), "that was the last page");
    }

    #[test]
    fn playback_waiting_at_the_end_still_waits_or_goes_on_after_an_undo() {
        // The song after it taken out, then playback reached the end and waits: Undo brings
        // that song back to go on to.
        let mut q = queue(&["a", "b", "c"], 1, Repeat::Off);
        q.fill = filling("PL1", 7);
        let saved = q.remove(2).unwrap();
        assert!(!q.advance());
        assert_eq!(q.restore(saved, |_| true), Some(true));
        assert_eq!(ids(&q), ["a", "b", "c"]);
        // An earlier song taken out: still at the end, so it waits on for the next page.
        let mut q = queue(&["a", "b", "c"], 2, Repeat::Off);
        q.fill = filling("PL1", 7);
        let saved = q.remove(0).unwrap();
        assert!(!q.advance());
        assert_eq!(q.restore(saved, |_| true), Some(false));
        let f = q.fill_from("PL1", 7, vec![track("d")], false, true).unwrap();
        assert!(f.ran_out);
    }

    #[test]
    fn undoing_a_clear_brings_back_shuffle_as_it_was() {
        let songs = numbered(20);
        let refs: Vec<&str> = songs.iter().map(String::as_str).collect();
        let mut q = queue(&refs, 0, Repeat::Off);
        q.toggle_shuffle();
        let shuffled = ids(&q).iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let saved = q.clear().unwrap();
        // Off and on again with only the song playing left: the same songs, still undoable.
        q.toggle_shuffle();
        q.toggle_shuffle();
        assert!(q.restore(saved, |_| true).is_some());
        assert!(q.shuffled());
        assert_eq!(ids(&q), shuffled);
        q.toggle_shuffle();
        assert_eq!(ids(&q), refs);
    }

    #[test]
    fn a_queue_changed_since_isnt_undone() {
        let mut q = queue(&["a", "b", "c"], 0, Repeat::Off);
        let saved = q.remove(2).unwrap();
        q.enqueue(track("x"));
        assert!(q.restore(saved, |_| true).is_none());
        assert_eq!(ids(&q), ["a", "x", "b"]);
        // Playback moving on counts too: the song playing would be another.
        let saved = q.clear().unwrap();
        q.enqueue(track("y"));
        q.advance();
        assert!(q.restore(saved, |_| true).is_none());
        assert_eq!((ids(&q), q.index), (vec!["a", "y"], Some(1)));
    }

    #[test]
    fn radio_adds_only_new_songs() {
        let mut q = queue(&["seed", "a"], 1, Repeat::Off);
        assert!(q.add_radio("seed", vec![track("seed"), track("a"), track("b"), track("c")]));
        assert_eq!(ids(&q), ["seed", "a", "b", "c"]);
        assert!(!q.add_radio("seed", vec![track("d")]));
    }

    #[test]
    fn radio_from_the_song_playing_keeps_it() {
        let mut q = queue(&["a", "b", "c"], 1, Repeat::Off);
        q.fill = filling("PL1", 1);
        q.unshuffled = Some(vec!["c".into(), "b".into(), "a".into()]);
        assert_eq!(q.keep_current().unwrap().id, "b");
        assert_eq!((ids(&q), q.index), (vec!["b"], Some(0)));
        assert!(q.fill.is_none() && !q.shuffled());
        // Its radio follows it, and a later one adds only what's new.
        assert!(q.add_radio("b", vec![track("b"), track("x"), track("y")]));
        assert_eq!(ids(&q), ["b", "x", "y"]);
        assert_eq!(q.current().unwrap().id, "b");

        // An explicit song left to finish once those were hidden stays too.
        let mut q = queue(&["a", "e"], 1, Repeat::Off);
        q.entries[1].track.explicit = true;
        q.hide_explicit = true;
        assert_eq!(q.keep_current().unwrap().id, "e");
        assert_eq!(ids(&q), ["e"]);
        assert!(Queue::new(Repeat::Off).keep_current().is_none());
    }

    #[test]
    fn a_playlist_still_coming_in_fills_the_queue() {
        let mut q = Queue::new(Repeat::Off);
        q.replace(vec![track("a"), track("b")], 0, filling("PL1", 3));
        // Another playlist's page, or another load's, doesn't join.
        assert!(q.fill_from("PL2", 3, vec![track("x")], true, true).is_none());
        assert!(q.fill_from("PL1", 2, vec![track("x")], true, true).is_none());
        let f = q.fill_from("PL1", 3, vec![track("c")], true, true).unwrap();
        assert!(!f.ran_out && !f.was_at_end);
        assert_eq!(ids(&q), ["a", "b", "c"]);

        // Playback reached the end before the next page: it waits, then carries on.
        q.index = Some(2);
        assert!(!q.advance());
        assert!(q.fill.as_ref().unwrap().ran_out);
        let f = q.fill_from("PL1", 3, vec![track("d")], false, true).unwrap();
        assert!(f.ran_out && f.was_at_end);
        assert!(q.fill.is_none());
        assert!(q.advance());
        assert_eq!(q.current().unwrap().id, "d");
    }

    #[test]
    fn waiting_for_a_playlist_comes_before_repeating_it() {
        let mut q = Queue::new(Repeat::All);
        q.replace(vec![track("a"), track("b")], 1, filling("PL1", 1));
        // At the end of what came: it waits rather than starting over.
        assert!(!q.advance());
        assert_eq!(q.index, Some(1));
        // The load ends with nothing more: playback goes on, and now starts over.
        let f = q.fill_from("PL1", 1, vec![], false, true).unwrap();
        assert!(f.ran_out && f.was_at_end);
        assert!(q.fill.is_none());
        assert!(q.advance());
        assert_eq!(q.index, Some(0));
    }

    #[test]
    fn filling_stops_when_something_else_plays() {
        let mut q = Queue::new(Repeat::Off);
        q.replace(vec![track("a")], 0, filling("PL1", 1));
        // The queue plays something else now: the page doesn't join, and the last one ends the fill.
        assert!(q.fill_from("PL1", 1, vec![track("b")], true, false).is_none());
        assert!(q.fill.is_some());
        assert!(q.fill_from("PL1", 1, vec![track("c")], false, false).is_none());
        assert!(q.fill.is_none());
        assert_eq!(ids(&q), ["a"]);
        // A song starting means it no longer waits.
        q.replace(vec![track("a")], 0, filling("PL1", 2));
        q.advance();
        q.started();
        assert!(!q.fill.as_ref().unwrap().ran_out);
    }

    fn numbered(n: usize) -> Vec<String> {
        (0..n).map(|i| i.to_string()).collect()
    }

    #[test]
    fn shuffle_on_puts_the_song_playing_first_and_off_puts_the_order_back() {
        let songs = numbered(40);
        let refs: Vec<&str> = songs.iter().map(String::as_str).collect();
        let mut q = queue(&refs, 5, Repeat::Off);
        q.toggle_shuffle();
        assert!(q.shuffled());
        // The song playing first, then all the others, those played too.
        assert_eq!((ids(&q)[0], q.index), ("5", Some(0)));
        let mut rest: Vec<&str> = ids(&q)[1..].to_vec();
        let others: Vec<&str> = refs.iter().copied().filter(|&s| s != "5").collect();
        // 39 songs coming back in their order by chance is too unlikely to happen.
        assert_ne!(rest, others);
        rest.sort_by_key(|s| s.parse::<u32>().unwrap());
        assert_eq!(rest, others);
        // A few shuffled songs later, off goes on from the song playing in its own place.
        q.advance();
        q.advance();
        let playing = q.current().unwrap().id.clone();
        q.toggle_shuffle();
        assert!(!q.shuffled());
        assert_eq!(ids(&q), refs);
        assert_eq!(q.current().unwrap().id, playing);
        // With nothing playing, all of it shuffles and comes back.
        q.index = None;
        q.toggle_shuffle();
        assert_ne!(ids(&q), refs);
        q.toggle_shuffle();
        assert_eq!((ids(&q), q.index), (refs.clone(), None));
        // An empty queue has nothing to shuffle.
        let mut empty = Queue::new(Repeat::Off);
        empty.toggle_shuffle();
        assert!(!empty.shuffled());
        // A new queue starts with it off.
        q.toggle_shuffle();
        q.replace(vec![track("a")], 0, None);
        assert!(!q.shuffled());
    }

    #[test]
    fn songs_added_while_shuffled_stay_beside_the_song_playing() {
        let mut q = queue(&["a", "b", "c", "d", "e"], 0, Repeat::Off);
        q.toggle_shuffle();
        // "x" played between two of the shuffled songs, "y" is up next, "z" last.
        let at = q.index.unwrap() + 1;
        q.entries.insert(at, track("x").into());
        q.advance();
        q.advance();
        q.play_next(track("y"));
        q.enqueue(track("z"));
        let playing = q.current().unwrap().id.clone();
        q.toggle_shuffle();
        let order = ids(&q);
        let i = q.index.unwrap();
        assert_eq!(order[i], playing);
        assert_eq!(order[i - 1], "x");
        assert_eq!(order[i + 1..i + 3], ["y", "z"]);
        let theirs: Vec<&str> = order.iter().copied().filter(|s| !["x", "y", "z"].contains(s)).collect();
        assert_eq!(theirs, ["a", "b", "c", "d", "e"]);
        // A song that joined, playing: after the nearest one before it that didn't.
        let mut q = queue(&["a", "b", "c"], 0, Repeat::Off);
        q.toggle_shuffle();
        let before = q.entries[2].track.id.clone();
        q.advance();
        q.advance();
        q.enqueue(track("z"));
        q.advance();
        q.toggle_shuffle();
        let order = ids(&q);
        let i = q.index.unwrap();
        assert_eq!(order[i], "z");
        assert_eq!(order[i - 1], before);
    }

    #[test]
    fn a_shuffled_playlists_next_pages_mix_in_and_come_back_in_order() {
        let songs = numbered(40);
        let refs: Vec<&str> = songs.iter().map(String::as_str).collect();
        let mut q = Queue::new(Repeat::Off);
        assert!(q.replace_shuffled(refs[..10].iter().map(|s| track(s)).collect(), filling("PL1", 1)));
        q.advance();
        q.advance();
        // The song after the current one stays: it may be loading already.
        let first: Vec<String> = ids(&q)[..4].iter().map(|s| s.to_string()).collect();
        let more: Vec<Track> = (10..40).map(|i| track(&i.to_string())).collect();
        q.fill_from("PL1", 1, more, true, true).unwrap();
        assert_eq!(ids(&q)[..4], first);
        assert_ne!(ids(&q)[4..], refs[4..]);
        let mut all = ids(&q);
        all.sort_by_key(|s| s.parse::<u32>().unwrap());
        assert_eq!(all, refs);
        q.toggle_shuffle();
        assert_eq!(ids(&q), refs);
        // Pages after it's off join in order.
        q.fill_from("PL1", 1, vec![track("40")], false, true).unwrap();
        assert_eq!(ids(&q).last(), Some(&"40"));
    }

    #[test]
    fn a_saved_session_keeps_the_songs_around_the_current_one() {
        let songs: Vec<String> = (0..300).map(|i| i.to_string()).collect();
        let refs: Vec<&str> = songs.iter().map(String::as_str).collect();
        let q = queue(&refs, 120, Repeat::Off);
        let (saved, i) = q.saved().unwrap();
        assert_eq!((saved.len(), i), (200, 50));
        assert_eq!(saved[i].id, "120");
        let q = queue(&refs[..10], 3, Repeat::Off);
        let (saved, i) = q.saved().unwrap();
        assert_eq!((saved.len(), i), (10, 3));
        assert!(Queue::new(Repeat::Off).saved().is_none());
    }

    #[test]
    fn a_saved_session_stays_shuffled() {
        let songs: Vec<String> = (0..300).map(|i| i.to_string()).collect();
        let refs: Vec<&str> = songs.iter().map(String::as_str).collect();
        let mut q = queue(&refs, 0, Repeat::Off);
        q.toggle_shuffle();
        let (saved, i) = q.saved().unwrap();
        let order = q.saved_order().unwrap();
        // Only the songs it keeps, in the order they had.
        let mut kept: Vec<String> = saved.iter().map(|t| t.id.clone()).collect();
        kept.sort_by_key(|s| s.parse::<u32>().unwrap());
        assert_eq!(order, kept);

        let mut back = Queue::new(Repeat::Off);
        back.adopt(saved, i, Some(order), 0);
        assert!(back.shuffled());
        back.toggle_shuffle();
        assert_eq!(ids(&back), kept);
        assert!(queue(&refs, 0, Repeat::Off).saved_order().is_none());
    }

    #[test]
    fn smart_shuffles_songs_are_still_its_after_a_restart() {
        let songs: Vec<Track> = ["a", "b", "c", "d", "e", "f", "g", "h"].map(track).into();
        let mut q = Queue::new(Repeat::Off);
        q.replace_shuffled(songs, None);
        q.mix_in(vec![track("r1"), track("r2")]);
        let (saved, i) = q.saved().unwrap();
        let (order, mixed) = (q.saved_order(), q.saved_mixed());
        assert_eq!(mixed, ["r1", "r2"]);

        let mut back = Queue::new(Repeat::Off);
        back.adopt(saved, i, order, 0);
        back.restore_mixed(mixed);
        assert!(back.is_mixed("r1"));
        // Shuffle off: they go, rather than all landing after the song playing.
        back.toggle_shuffle();
        assert!(!back.entries.iter().any(|e| e.track.id.starts_with('r')), "{:?}", ids(&back));
        assert_eq!(back.entries.len(), 8);
    }
}
