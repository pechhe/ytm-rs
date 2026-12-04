//! Undo for what has no button to take it back: songs out of the queue, the queue
//! cleared, songs out of your playlist, a like taken away, a playlist deleted. The toast
//! saying so has the Undo (Ctrl+Z too, while it shows). YouTube Music is only told once
//! the toast goes, the next one comes or the app closes: until then it's all here, and
//! Undo just puts it back as it was.

use std::collections::HashSet;

use crate::backend::{Req, UnlikeVersions};
use crate::library_db::LibraryDb;
use crate::model::{Card, Target, Track};

use super::lists::{LIKED_MUSIC, Lists, Taken, Unliked};
use super::ratings::{Loved, Loves};
use super::{App, LibTab, Page, queue};


pub enum Undo {
    Queue(queue::Saved),
    /// The exact uploads being unrated, their prior liked state and rows, and the request.
    Unlike(PendingUnlike),
    /// Rows taken out of a playlist.
    Removal { id: String, rows: Vec<Taken> },
    /// A playlist deleted, and its card with its place in the library.
    Delete { id: String, card: Option<(usize, Card)> },
}

impl Undo {
    /// What tells YouTube Music, now that it stands.
    fn into_req(self) -> Option<(Req, Option<u64>)> {
        match self {
            Undo::Queue(_) => None,
            Undo::Unlike(pending) => {
                let epoch = pending.epoch;
                Some((pending.into_req(), Some(epoch)))
            }
            Undo::Removal { id, rows } => Some((Req::RemoveFromPlaylist { items: items(&rows), playlist_id: id }, None)),
            Undo::Delete { id, .. } => Some((Req::DeletePlaylist(id), None)),
        }
    }
}

enum UnlikeWrite {
    Now(Box<Req>),
    AfterNotice(PendingUnlike),
}

pub struct PendingUnlike {
    epoch: u64,
    targets: Vec<String>,
    liked: Vec<String>,
    loves: Loves,
    was: Unliked,
    send: Box<Req>,
    /// Fresh ratings must survive even if a remaining unlike finds them as counterparts.
    keep: HashSet<String>,
}

impl PendingUnlike {
    fn notice(&self) -> String {
        if let Req::LikeMany { video_ids, .. } = &*self.send {
            let count = video_ids.iter().filter(|id| self.targets.contains(id)).count().max(1);
            tr!("likes-removed", count = count)
        } else {
            crate::tr!("status-removed-liked").to_owned()
        }
    }

    fn into_req(self) -> Req {
        if self.keep.is_empty() || matches!(*self.send, Req::RemoveRating { .. })
            || matches!(&*self.send, Req::UnlikeBoth { song, video } if !self.keep.contains(song) && !self.keep.contains(video))
        {
            return *self.send;
        }
        let (primary, mut versions) = match *self.send {
            Req::LikeMany { video_ids, versions, .. } => (video_ids, versions),
            Req::UnlikeBoth { song, video } => {
                let stand_ins = [(song.clone(), video.clone()), (video, song)].into();
                (Vec::new(), UnlikeVersions { stand_ins, ..Default::default() })
            }
            _ => (Vec::new(), UnlikeVersions::default()),
        };
        let mut video_ids = self.targets;
        versions.stand_ins.retain(|song, _| video_ids.contains(song));
        video_ids.retain(|id| primary.contains(id) || !versions.stand_ins.values().any(|video| video == id));
        versions.keep.extend(self.keep);
        Req::LikeMany { video_ids, like: false, versions }
    }
}

/// The like transition shared by row, player, and selection actions. Only a real Undo
/// restores loves, and a new like never takes back someone else's pending unlike.
struct LikeState<'a> {
    undo: &'a mut Option<Undo>,
    liked: &'a mut HashSet<String>,
    loved: &'a mut Loved,
    lists: &'a mut Lists,
    db: &'a LibraryDb,
}

impl LikeState<'_> {
    fn settle_now(&mut self, backend: &crate::backend::Backend, req: Option<(Req, Option<u64>)>) -> Vec<String> {
        let cleared = backend.settle_now(req, self.db);
        self.loved.forget(&cleared);
        for id in &cleared {
            self.liked.remove(id);
            self.lists.confirm_unliked(id);
        }
        cleared
    }

    fn snapshot(&self, tracks: &[Track], send: Req, epoch: u64) -> anyhow::Result<PendingUnlike> {
        let targets: Vec<_> = tracks.iter().map(|t| t.id.clone()).collect();
        Ok(PendingUnlike {
            epoch,
            liked: targets.iter().filter(|id| self.liked.contains(*id)).cloned().collect(),
            loves: self.loved.saved(self.db, &targets)?,
            was: self.lists.unliking(tracks),
            targets,
            send: Box::new(send),
            keep: HashSet::new(),
        })
    }

    fn begin_unlike(&mut self, tracks: &[Track], send: Req, notices: bool, epoch: u64) -> anyhow::Result<(UnlikeWrite, bool)> {
        let write = if notices {
            // Snapshot the old edits before replacing the toast or changing the lists.
            UnlikeWrite::AfterNotice(self.snapshot(tracks, send, epoch)?)
        } else {
            UnlikeWrite::Now(Box::new(send))
        };
        Ok((write, self.unlike(tracks)?))
    }

    fn unlike(&mut self, tracks: &[Track]) -> anyhow::Result<bool> {
        let changed = self.loved.clear(self.db, tracks.iter().map(|t| t.id.as_str()))?;
        for t in tracks {
            self.liked.remove(&t.id);
        }
        self.lists.set_liked(tracks, false);
        Ok(changed)
    }

    fn undo_unlike(&mut self) -> anyhow::Result<bool> {
        let Some(Undo::Unlike(pending)) = self.undo.as_ref() else { return Ok(false) };
        let changed = self.loved.put_back(self.db, &pending.loves)?;
        if let Some(Undo::Unlike(pending)) = self.undo.take() {
            self.liked.extend(pending.liked);
            self.lists.unlike_undone(pending.was);
        }
        Ok(changed)
    }

    fn like(&mut self, tracks: Vec<Track>, paired: Option<&str>, many: bool, mut send: impl FnMut(Req)) -> anyhow::Result<(Vec<Track>, bool)> {
        let keep: HashSet<_> = tracks.iter().map(|t| t.id.clone()).chain(paired.map(str::to_owned)).collect();
        // A player heart is empty only when neither version has a like. Starting a
        // new like must remove stale love marks on both, not just the upload we write.
        let changed = if let Some(pair) = paired {
            if keep.iter().any(|id| self.liked.contains(id)) { false }
            else { self.loved.clear(self.db, tracks.iter().map(|t| t.id.as_str()).chain([pair]))? }
        } else {
            self.loved.clear(self.db, tracks.iter().filter(|t| !self.liked.contains(&t.id)).map(|t| t.id.as_str()))?
        };
        let paired_restored = self.restore_reliked(keep, paired);
        let mut seen = HashSet::new();
        let tracks: Vec<_> = tracks.into_iter().filter(|t| !self.liked.contains(&t.id) && !paired_restored && seen.insert(t.id.clone())).collect();
        if !tracks.is_empty() {
            self.liked.extend(tracks.iter().map(|t| t.id.clone()));
            self.lists.set_liked(&tracks, true);
            send(if many {
                Req::LikeMany { video_ids: tracks.iter().map(|t| t.id.clone()).collect(), like: true, versions: UnlikeVersions::default() }
            } else {
                Req::Like { video_id: tracks[0].id.clone(), like: true }
            });
        }
        Ok((tracks, changed))
    }

    fn love(&mut self, track: Track, send: impl FnOnce(Req)) -> anyhow::Result<Option<Track>> {
        // This transaction already saves the local like. Don't change the UI or
        // reserve a remote rating until it commits.
        self.loved.love(self.db, &track)?;
        self.restore_reliked([track.id.clone()].into(), None);
        if self.liked.insert(track.id.clone()) {
            self.lists.set_liked(std::slice::from_ref(&track), true);
            send(Req::Like { video_id: track.id.clone(), like: true });
            Ok(Some(track))
        } else {
            send(Req::EnsureLiked { video_id: track.id });
            Ok(None)
        }
    }

    fn restore_reliked(&mut self, keep: HashSet<String>, paired: Option<&str>) -> bool {
        let Some(Undo::Unlike(pending)) = self.undo.as_mut() else { return false };
        pending.targets.retain(|id| !keep.contains(id));
        pending.loves.retain(|(id, _)| !keep.contains(id));
        let mut paired_restored = false;
        for id in pending.liked.extract_if(.., |id| keep.contains(id)) {
            paired_restored |= paired == Some(id.as_str());
            self.liked.insert(id);
        }
        self.lists.unlike_undone(pending.was.take(&keep));
        pending.keep.extend(keep);
        if pending.targets.is_empty() {
            *self.undo = None;
        }
        paired_restored
    }
}

/// Rows taken out, as YouTube Music is told of them.
pub(super) fn items(rows: &[Taken]) -> Vec<(String, String)> {
    rows.iter().map(|t| (t.track.id.clone(), t.set_id.clone().unwrap_or_default())).collect()
}

impl App {
    fn like_state(&mut self) -> LikeState<'_> {
        LikeState { undo: &mut self.undo, liked: &mut self.liked, loved: &mut self.loved, lists: &mut self.lists, db: &self.library_db }
    }

    pub(super) fn rating_db_error(&mut self, e: anyhow::Error) {
        log::warn!("saving song rating: {e:#}");
        self.toast(crate::tr!("status-rating-save-failed"));
    }

    pub(super) fn like_tracks(&mut self, tracks: Vec<Track>, paired: Option<&str>, many: bool, epoch: u64) {
        if !self.logged_in {
            self.toast(crate::tr!("status-sign-in-like"));
            return;
        }
        let before = self.pending_unlikes().len();
        let backend = self.backend.clone();
        match self.like_state().like(tracks, paired, many, |req| backend.request_at(req, epoch)) {
            Ok((tracks, changed)) => self.after_liking(before, &tracks, changed, !many),
            Err(e) => self.rating_db_error(e),
        }
    }

    pub(super) fn love_track(&mut self, track: Track, epoch: u64) {
        if !self.logged_in {
            self.toast(crate::tr!("status-sign-in-like"));
            return;
        }
        let before = self.pending_unlikes().len();
        let backend = self.backend.clone();
        match self.like_state().love(track, |req| backend.request_at(req, epoch)) {
            Ok(track) => self.after_liking(before, track.as_slice(), true, true),
            Err(e) => self.rating_db_error(e),
        }
    }

    fn after_liking(&mut self, before: usize, tracks: &[Track], loves_changed: bool, offer_single: bool) {
        if before != self.pending_unlikes().len() {
            self.sync_pending_unlikes();
            match (&self.undo, &mut self.toast) {
                (Some(Undo::Unlike(pending)), Some((msg, _))) => *msg = pending.notice(),
                (None, _) => self.toast = None,
                _ => {},
            }
        }
        if loves_changed {
            self.smart_ui.mark_dirty();
        }
        if before != self.pending_unlikes().len() || !tracks.is_empty() {
            self.after_put_back(LIKED_MUSIC);
        }
        if !tracks.is_empty() {
            self.download_kept(LIKED_MUSIC, tracks);
            self.note_likes(tracks);
            if offer_single && let [track] = tracks {
                self.offer_targets(track);
            }
        }
        if tracks.len() > 10 {
            self.toast(crate::tr!("status-liking", count = tracks.len()));
        }
    }

    pub(super) fn toast_undo(&mut self, msg: impl Into<String>, undo: Undo) {
        self.toast = None;
        self.settle();
        self.toast = Some((msg.into(), -1.0));
        self.undo = Some(undo);
        self.sync_pending_unlikes();
    }

    fn sync_pending_unlikes(&self) {
        let epoch = match &self.undo {
            Some(Undo::Unlike(pending)) => pending.epoch,
            _ => self.account_epoch,
        };
        self.backend.set_pending_unlikes(epoch, self.pending_unlikes());
    }

    fn take_undo_request(&mut self) -> Option<(Req, Option<u64>)> {
        let undo = self.undo.take()?;
        if let Undo::Unlike(pending) = &undo {
            self.confirm_unliked(&pending.targets);
        }
        undo.into_req()
    }

    /// The toast's Undo is gone (or about to be): what it could take back stands, and
    /// YouTube Music is told.
    pub(super) fn settle(&mut self) {
        let Some((req, epoch)) = self.take_undo_request() else { return };
        // Hidden through loads until YouTube Music lists them gone: it's only told now.
        if let Req::RemoveFromPlaylist { playlist_id, items } = &req {
            self.lists.edits.remove(playlist_id, items);
        }
        if let Some(epoch) = epoch {
            self.backend.request_at(req, epoch);
        } else {
            self.backend.request(req);
        }
        self.sync_pending_unlikes();
    }

    /// The same, waited for: the app closing, or signing out or switching channel,
    /// can't leave it to go after.
    pub(super) fn settle_now(&mut self) {
        if self.undo.is_some() {
            self.toast = None;
        }
        let req = self.take_undo_request();
        let backend = self.backend.clone();
        let cleared = self.like_state().settle_now(&backend, req);
        if !cleared.is_empty() {
            self.smart_ui.mark_dirty();
            for id in &cleared {
                self.ratings.invalidate(id);
            }
        }
        self.sync_pending_unlikes();
    }

    /// Likes of `tracks` taken away here at once, and from YouTube Music (by `send`) once
    /// the Undo is gone.
    pub(super) fn unlike_soon(&mut self, mut tracks: Vec<Track>, send: Req, epoch: u64) {
        let mut ids = HashSet::new();
        tracks.retain(|t| ids.insert(t.id.clone()));
        if let Req::LikeMany { versions, .. } = &send {
            for (song, video) in &versions.stand_ins {
                if ids.insert(video.clone())
                    && let Some(t) = tracks.iter().find(|t| &t.id == song)
                {
                    tracks.push(Track { id: video.clone(), video: true, stands_for: None, ..t.clone() });
                }
            }
        }
        if ids.iter().all(|id| self.unliking_soon(id)) {
            return;
        }
        let notices = self.rating_settings.unlike_notices && !self.mini.busy();
        let (write, changed) = match self.like_state().begin_unlike(&tracks, send, notices, epoch) {
            Ok(result) => result,
            Err(e) => return self.rating_db_error(e),
        };
        self.after_unliking(changed);
        self.suggest.unoffer(|id| ids.contains(id));
        self.rating(|id| ids.contains(id));
        match write {
            UnlikeWrite::AfterNotice(pending) => self.toast_undo(pending.notice(), Undo::Unlike(pending)),
            UnlikeWrite::Now(send) => {
                self.confirm_unliked(&tracks.into_iter().map(|t| t.id).collect::<Vec<_>>());
                self.backend.request_at(*send, epoch);
            }
        }
    }

    pub(super) fn set_unliked(&mut self, tracks: &[Track]) -> anyhow::Result<()> {
        let changed = self.like_state().unlike(tracks)?;
        self.after_unliking(changed);
        self.suggest.unoffer(|id| tracks.iter().any(|t| t.id == id));
        Ok(())
    }

    fn after_unliking(&mut self, changed: bool) {
        if changed {
            self.smart_ui.mark_dirty();
        }
        if self.page_list() == Some(LIKED_MUSIC) {
            self.selection.clear();
        }
    }

    fn confirm_unliked(&mut self, targets: &[String]) {
        for id in targets {
            self.ratings.confirm(id, crate::ytm::SongRating::Indifferent);
        }
    }

    pub(super) fn pending_unlikes(&self) -> &[String] {
        match &self.undo {
            Some(Undo::Unlike(pending)) => &pending.targets,
            _ => &[],
        }
    }

    /// Clicking the same heart again before its removal was sent cancels the undoable edit.
    pub(super) fn unliking_soon(&self, id: &str) -> bool {
        self.pending_unlikes().iter().any(|target| target == id)
    }

    /// Songs about to be rated anew while an unlike waits for its Undo. That unlike doesn't
    /// go for them (sent after, it would take the new rating away), but it still goes, now,
    /// for the rest of what it was taking away: those stay unliked.
    pub(super) fn rating(&mut self, rated: impl Fn(&str) -> bool) {
        if !self.pending_unlikes().iter().any(|id| rated(id)) {
            return;
        }
        let Some(Undo::Unlike(mut pending)) = self.undo.take() else { return };
        self.toast = None;
        pending.targets.retain(|id| {
            if !rated(id) { return true; }
            pending.keep.insert(id.clone());
            false
        });
        if !pending.targets.is_empty() {
            self.confirm_unliked(&pending.targets);
            let epoch = pending.epoch;
            self.backend.request_at(pending.into_req(), epoch);
        }
        self.sync_pending_unlikes();
    }

    /// Gone from here at once, and from YouTube Music once the Undo is: it can't bring
    /// a deleted playlist back.
    pub(super) fn delete_soon(&mut self, id: String) {
        let card = self.playlist_cards().and_then(|cards| {
            let i = cards.iter().position(|c| matches!(&c.target, Target::Playlist(p) if *p == id))?;
            Some((i, cards.remove(i)))
        });
        self.leave_playlist(&id);
        self.toast_undo(crate::tr!("status-playlist-deleted"), Undo::Delete { id, card });
    }

    /// Off a deleted playlist's page, and Back and Forward skip it.
    pub(super) fn leave_playlist(&mut self, id: &str) {
        let gone = Page::Playlist(id.to_owned());
        if self.page == gone {
            self.go(Page::Library(LibTab::Playlists));
        }
        self.back.retain(|p| *p != gone);
        self.back.dedup();
        self.forward.retain(|p| *p != gone);
        self.forward.dedup();
    }

    /// Taking songs out of playlist `id` failed: they come back with a reload, but not
    /// ones still waiting for their Undo.
    pub(super) fn removal_failed(&mut self, id: &str) {
        self.lists.edits.removal_failed(id);
        if let Some(Undo::Removal { id: p, rows }) = &self.undo && p == id {
            self.lists.edits.remove(id, &items(rows));
        }
    }

    /// Whether the Undo standing is for song `video_id` taken out of playlist `id`.
    pub(super) fn removal_pending(&self, id: &str, video_id: &str) -> bool {
        matches!(&self.undo, Some(Undo::Removal { id: p, rows }) if p == id && rows.iter().any(|r| r.track.id == video_id))
    }

    /// Settled before playlist `id` changes order: rows put back go by the rows near them.
    pub(super) fn settle_removal(&mut self, id: &str) {
        if matches!(&self.undo, Some(Undo::Removal { id: p, .. }) if p == id) {
            self.settle();
        }
    }

    /// Playlist `id` waits to be deleted: a library load still listing it leaves it out.
    pub(super) fn deleting_soon(&self, id: &str) -> bool {
        matches!(&self.undo, Some(Undo::Delete { id: d, .. }) if d == id)
    }

    pub(super) fn undo(&mut self) {
        if matches!(self.undo, Some(Undo::Unlike(_))) {
            match self.like_state().undo_unlike() {
                Ok(changed) => {
                    self.sync_pending_unlikes();
                    self.toast = None;
                    if changed { self.smart_ui.mark_dirty(); }
                    self.after_put_back(LIKED_MUSIC);
                }
                Err(e) => self.rating_db_error(e),
            }
            return;
        }
        let Some(undo) = self.undo.take() else { return };
        match undo {
            Undo::Queue(_) if self.jam.guest() => self.toast(crate::tr!("jam-host-only-queue")),
            Undo::Queue(saved) => {
                let source = &self.queue_source;
                let Some(go_on) = self.queue.restore(saved, |id| matches!(source, Some(Target::Playlist(p)) if p == id)) else {
                    return self.toast(crate::tr!("status-queue-changed"));
                };
                // Its load ended or gave way to another meanwhile: nothing more comes.
                let live = self.queue.fill.as_ref().is_some_and(|f| self.receiving(&f.id) && self.opened(&f.id).is_some_and(|o| o.load == f.load));
                if !live {
                    self.queue.fill = None;
                }
                super::jam::queue_came_back(self);
                self.toast = None;
                if go_on {
                    self.next();
                } else {
                    self.prefetch_next();
                }
            }
            Undo::Unlike(_) => unreachable!(),
            Undo::Removal { id, rows } => {
                self.toast = None;
                // Unticked in the Add to playlist dialog, still open: ticked again.
                if let Some(super::Dialog::PickPlaylist { tracks, ticks, .. }) = &mut self.dialog
                    && tracks.first().is_some_and(|x| rows.iter().any(|t| t.track.id == x.id))
                {
                    ticks.put_back(&id);
                }
                self.lists.put_back(&id, rows);
                self.after_put_back(&id);
            }
            Undo::Delete { card, .. } => {
                self.toast = None;
                match (self.playlist_cards(), card) {
                    (Some(cards), Some((i, card))) => cards.insert(i.min(cards.len()), card),
                    // Not among the cards shown: it comes back with the library.
                    _ => self.request_library(),
                }
            }
        }
    }

    /// The playlists the sidebar and Library show: the library's, or last launch's.
    fn playlist_cards(&mut self) -> Option<&mut Vec<Card>> {
        self.library.as_mut().map(|l| &mut l.playlists).or(self.sidebar_cache.as_mut())
    }

    /// Rows came back into `list`: its count, and picks (by row number) on its page.
    fn after_put_back(&mut self, list: &str) {
        self.sync_card_count(list);
        if self.page_list() == Some(list) {
            self.selection.clear();
        }
    }
}


#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::{Action, ratings::Heart};
    use super::*;

    struct Hearts {
        db: Arc<LibraryDb>,
        liked: HashSet<String>,
        loved: Loved,
        lists: Lists,
        undo: Option<Undo>,
        sent: Vec<Req>,
        dir: std::path::PathBuf,
    }

    #[test]
    fn only_new_likes_feed_single_song_offers() {
        let mut hearts = Hearts::new();
        let song = Track { id: "song".into(), title: "Song".into(), ..Default::default() };
        let newly_liked = |hearts: &mut Hearts| hearts.state().like(vec![song.clone()], None, false, |_| {}).unwrap().0;
        assert_eq!(newly_liked(&mut hearts), vec![song.clone()]);
        assert!(newly_liked(&mut hearts).is_empty(), "a second like must not re-offer");
        assert!(hearts.state().love(song.clone(), |_| {}).unwrap().is_none(), "loving a liked song must not re-offer");
        hearts.state().unlike(std::slice::from_ref(&song)).unwrap();
        assert_eq!(newly_liked(&mut hearts), vec![song]);
    }

    #[test]
    fn confirmed_non_playing_unlike_clears_the_smart_playlist_rating() {
        use crate::smart_playlist::LikeLevel;

        let mut hearts = Hearts::new();
        let song = Track { id: "song".into(), title: "Song".into(), ..Default::default() };
        hearts.love(&song);
        let req = Req::Like { video_id: song.id.clone(), like: false };
        hearts.state().begin_unlike(std::slice::from_ref(&song), req, false, 1).unwrap();
        assert_eq!(LikeLevel::of(&hearts.db.all_tracks().unwrap()[0]), LikeLevel::Liked);

        hearts.loved.confirm_unliked(&hearts.db, std::slice::from_ref(&song.id)).unwrap();
        let tracks = hearts.db.all_tracks().unwrap();
        assert_eq!(LikeLevel::of(&tracks[0]), LikeLevel::NotLiked);
        assert_eq!(tracks[0].title, "Song");
    }

    impl Drop for Hearts {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Hearts {
        fn new() -> Self {
            static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("ytm-rs-hearts-{}-{n}", std::process::id()));
            let db = LibraryDb::open(&dir).unwrap();
            Self { loved: Loved::load(&db), db, liked: HashSet::new(), lists: Lists::default(), undo: None, sent: Vec::new(), dir }
        }

        fn state(&mut self) -> LikeState<'_> {
            LikeState { undo: &mut self.undo, liked: &mut self.liked, loved: &mut self.loved, lists: &mut self.lists, db: &self.db }
        }

        fn like(&mut self, t: Track, paired: Option<&str>) {
            let mut sent = Vec::new();
            self.state().like(vec![t], paired, false, |req| sent.push(req)).unwrap();
            self.sent.extend(sent);
        }

        fn love(&mut self, t: &Track) {
            self.loved.love(&self.db, t).unwrap();
            self.liked.insert(t.id.clone());
        }

        fn unlike(&mut self, tracks: &[Track], req: Req, notices: bool) {
            match self.state().begin_unlike(tracks, req, notices, 1).unwrap().0 {
                UnlikeWrite::AfterNotice(pending) => {
                    self.settle();
                    self.undo = Some(Undo::Unlike(pending));
                }
                UnlikeWrite::Now(req) => self.sent.push(*req),
            }
        }

        fn settle(&mut self) {
            self.sent.extend(self.undo.take().and_then(Undo::into_req).map(|(req, _)| req));
        }

        fn heart(&self, ids: &[&str]) -> Heart {
            Heart::of(ids.iter().any(|id| self.liked.contains(*id)), ids.iter().any(|id| self.loved.contains(id)))
        }

        fn assert_loved(&self, ids: &[&str]) {
            let expected: HashSet<_> = ids.iter().map(|id| (*id).to_owned()).collect();
            assert_eq!(self.db.loved_ids().unwrap(), expected);
            for id in ["audio", "video", "a", "b"] {
                assert_eq!(self.loved.contains(id), expected.contains(id), "{id}");
            }
        }
    }

    fn song(id: &str) -> Track {
        Track { id: id.into(), title: id.into(), ..Default::default() }
    }

    fn batch(ids: &[&str], versions: UnlikeVersions) -> Req {
        Req::LikeMany { video_ids: ids.iter().map(|id| (*id).to_owned()).collect(), like: false, versions }
    }

    #[test]
    fn quit_before_channel_response_does_not_send_the_previous_channels_unlike() {
        let mut h = Hearts::new();
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let api = crate::ytmapi::Api::mocked({
            let sent = sent.clone();
            move |endpoint, body, _| {
                sent.lock().unwrap().push((endpoint.to_owned(), body["target"]["videoId"].as_str().unwrap().to_owned()));
                Ok(serde_json::json!({"status": "STATUS_SUCCEEDED"}))
            }
        });
        api.switch_mock_account("old-channel");
        let epoch = api.epoch();
        let backend = crate::backend::Backend::mocked(api, h.dir.clone());
        let t = song("old-song");
        h.like(t.clone(), None);
        let req = Req::RemoveRating { video_id: t.id.clone(), was_disliked: false };
        let UnlikeWrite::AfterNotice(pending) = h.state().begin_unlike(&[t], req, true, epoch).unwrap().0 else {
            panic!("expected an undo notice");
        };
        h.undo = Some(Undo::Unlike(pending));
        // The backend switched but the old rating UI and its notice are still visible.
        backend.api().switch_mock_account("new-channel");
        backend.settle_now(h.undo.take().and_then(Undo::into_req), &h.db);
        assert!(sent.lock().unwrap().is_empty());

        let req = Req::RemoveRating { video_id: "new-song".into(), was_disliked: false };
        backend.settle_now(Some((req, Some(backend.api().epoch()))), &h.db);
        assert_eq!(*sent.lock().unwrap(), [("like/removelike".into(), "new-song".into())]);
    }

    #[test]
    fn unlike_settled_during_closing_clears_the_smart_playlist_rating() {
        use crate::smart_playlist::LikeLevel;

        let mut h = Hearts::new();
        let api = crate::ytmapi::Api::mocked(|endpoint, body, _| {
            assert_eq!(endpoint, "like/removelike");
            assert_eq!(body["target"]["videoId"], "song");
            Ok(serde_json::json!({"status": "STATUS_SUCCEEDED"}))
        });
        api.switch_mock_account("channel");
        let epoch = api.epoch();
        let backend = crate::backend::Backend::mocked(api, h.dir.clone());
        let track = song("song");
        h.love(&track);
        let req = Req::RemoveRating { video_id: track.id.clone(), was_disliked: false };
        let UnlikeWrite::AfterNotice(pending) = h.state().begin_unlike(&[track], req, true, epoch).unwrap().0 else {
            panic!("expected an undo notice");
        };
        assert_eq!(LikeLevel::of(&h.db.all_tracks().unwrap()[0]), LikeLevel::Liked);

        backend.settle_now(Undo::Unlike(pending).into_req(), &h.db);
        assert_eq!(LikeLevel::of(&h.db.all_tracks().unwrap()[0]), LikeLevel::NotLiked);
    }

    #[test]
    fn unlike_settled_before_a_channel_switch_clears_the_discovered_counterparts_heart() {
        use serde_json::json;

        let mut h = Hearts::new();
        let api = crate::ytmapi::Api::mocked(|endpoint, body, _| match endpoint {
            "like/removelike" => Ok(json!({"status": "STATUS_SUCCEEDED"})),
            "next" => {
                assert_eq!(body["videoId"], "video");
                Ok(json!({"contents": {"singleColumnMusicWatchNextResultsRenderer": {"tabbedRenderer": {"watchNextTabbedResultsRenderer": {"tabs": [{"tabRenderer": {"content": {"musicQueueRenderer": {"content": {"playlistPanelRenderer": {"contents": [{
                    "playlistPanelVideoWrapperRenderer": {
                        "primaryRenderer": {"playlistPanelVideoRenderer": {"videoId": "video"}},
                        "counterpart": [{"counterpartRenderer": {"playlistPanelVideoRenderer": {"videoId": "audio"}}}],
                    },
                }]}}}}}}]}}}}}))
            }
            _ => panic!("unexpected request: {endpoint}"),
        });
        api.switch_mock_account("old-channel");
        let backend = crate::backend::Backend::mocked(api, h.dir.clone());
        let (audio, video) = (song("audio"), song("video"));
        h.love(&audio);
        h.love(&video);
        let req = Req::Like { video_id: video.id.clone(), like: false };
        let epoch = backend.api().epoch();
        let UnlikeWrite::AfterNotice(pending) = h.state().begin_unlike(&[video], req, true, epoch).unwrap().0 else {
            panic!("expected an undo notice");
        };
        assert_eq!(h.heart(&["audio"]), Heart::Loved);

        h.state().settle_now(&backend, Undo::Unlike(pending).into_req());
        backend.api().switch_mock_account("new-channel");
        assert_eq!(h.db.love_dates("audio").unwrap(), None, "settling must discover and unlike the audio");
        assert_eq!(h.heart(&["audio"]), Heart::None);
        h.liked.insert(audio.id);
        assert_eq!(h.heart(&["audio"]), Heart::Liked, "a like on the new channel is not a love");
    }

    #[test]
    fn row_heart_cycles_through_love_and_both_removal_paths_with_or_without_notices() {
        use Heart::{Liked, Loved};
        for notices in [true, false] {
            let mut h = Hearts::new();
            let track = song("a");
            for (step, want) in [Liked, Loved, Heart::None, Liked, Loved, Heart::None, Liked].into_iter().enumerate() {
                let action = if step == 5 {
                    // The song menu's Unlike entry, as opposed to the row heart's RemoveLike.
                    Action::Like(track.clone(), false, 0)
                } else {
                    h.heart(&[&track.id]).next(track.clone(), 0)
                };
                match action {
                    Action::Like(t, true, _) => h.like(t, None),
                    Action::Love(t, _) => {
                        let mut sent = Vec::new();
                        h.state().love(t, |req| sent.push(req)).unwrap();
                        h.sent.extend(sent);
                    }
                    Action::RemoveLike(t, _) => h.unlike(&[t], Req::RemoveRating { video_id: track.id.clone(), was_disliked: false }, notices),
                    Action::Like(t, false, _) => h.unlike(&[t], Req::Like { video_id: track.id.clone(), like: false }, notices),
                    _ => panic!("unexpected row or menu action"),
                }
                assert_eq!(h.heart(&[&track.id]), want, "step {step}, notices {notices}");
                assert_eq!(h.undo.is_some(), want == Heart::None && notices);
                h.assert_loved(if want == Loved { &["a"] } else { &[] });
            }
            let removals: Vec<_> = h.sent.iter().filter(|req| matches!(req, Req::RemoveRating { .. } | Req::Like { like: false, .. })).collect();
            if notices {
                assert!(removals.is_empty(), "re-liking before settlement cancels both unlikes");
            } else {
                assert!(matches!(removals[..], [Req::RemoveRating { .. }, Req::Like { like: false, .. }]));
            }
        }
    }

    #[test]
    fn loving_liked_audio_preserves_it_from_a_parked_counterpart_unlike() {
        let mut h = Hearts::new();
        let (audio, video) = (song("audio"), song("video"));
        h.liked.extend([audio.id.clone(), video.id.clone()]);
        h.unlike(&[video], Req::Like { video_id: "video".into(), like: false }, true);
        let mut sent = Vec::new();
        h.state().love(audio, |req| sent.push(req)).unwrap();
        h.sent.extend(sent);
        h.settle();
        let [Req::EnsureLiked { video_id }, Req::LikeMany { video_ids, like: false, versions }] = &h.sent[..] else { panic!("expected the audio like and the parked video unlike") };
        assert_eq!(video_id, "audio");
        assert_eq!(video_ids, &["video"]);
        assert!(versions.keep.contains("audio"));
        h.assert_loved(&["audio"]);
    }

    #[test]
    fn reliking_a_song_keeps_the_rest_pending_and_sends_it_once() {
        let mut h = Hearts::new();
        let (a, b) = (song("a"), song("b"));
        h.love(&a);
        h.love(&b);
        // B's unlike is also allowed to look for its counterpart, but must not touch A.
        let versions = UnlikeVersions { stand_ins: [("b".into(), "a".into())].into(), ..Default::default() };
        h.unlike(&[a.clone(), b], batch(&["a", "b"], versions), true);
        h.like(a, None);
        assert_eq!(h.heart(&["a"]), Heart::Liked);
        assert_eq!(h.heart(&["b"]), Heart::None);
        h.assert_loved(&[]);
        assert!(h.sent.is_empty(), "the remaining unlike still has its Undo");
        h.settle();
        h.settle();
        let [Req::LikeMany { video_ids, like: false, versions }] = &h.sent[..] else { panic!("expected exactly one unlike request") };
        assert_eq!(video_ids, &["b"]);
        assert!(versions.keep.contains("a"));
        assert_eq!(versions.stand_ins.get("b").map(String::as_str), Some("a"));
    }

    #[test]
    fn undo_restores_only_the_loves_still_pending_after_a_relike() {
        let mut h = Hearts::new();
        let (a, b) = (song("a"), song("b"));
        h.love(&a);
        h.love(&b);
        let before = h.db.love_dates("b").unwrap();
        h.unlike(&[a.clone(), b], batch(&["a", "b"], Default::default()), true);
        h.like(a, None);
        assert!(h.state().undo_unlike().unwrap());
        h.settle();
        assert!(h.sent.is_empty());
        assert_eq!(h.heart(&["a"]), Heart::Liked);
        assert_eq!(h.heart(&["b"]), Heart::Loved);
        assert_eq!(h.db.love_dates("b").unwrap(), before);
        h.assert_loved(&["b"]);
    }

    #[test]
    fn a_fresh_player_like_clears_stale_love_on_both_uploads() {
        let mut h = Hearts::new();
        let (audio, video) = (song("audio"), song("video"));
        h.love(&audio);
        h.love(&video);
        h.liked.clear(); // Liked Music was loaded after the likes were removed elsewhere.
        h.like(audio, Some("video"));
        let [Req::Like { video_id, like: true }] = &h.sent[..] else { panic!("expected one like for the heard version") };
        assert_eq!(video_id, "audio");
        assert_eq!(h.heart(&["audio", "video"]), Heart::Liked);
        h.assert_loved(&[]);
    }

    #[test]
    fn paired_player_relike_restores_a_like_while_the_unlike_waits() {
        for notices in [false, true] {
            let mut h = Hearts::new();
            let (audio, video) = (song("audio"), song("video"));
            h.love(&video);
            h.unlike(&[audio.clone(), video], Req::UnlikeBoth { song: "audio".into(), video: "video".into() }, notices);
            h.like(audio, Some("video"));
            assert_eq!(h.heart(&["audio", "video"]), Heart::Liked);
            h.assert_loved(&[]);
            match (notices, h.sent.as_slice()) {
                (true, []) => {}
                (false, [Req::UnlikeBoth { song, video }, Req::Like { video_id, like: true }]) => {
                    assert_eq!((song.as_str(), video.as_str(), video_id.as_str()), ("audio", "video", "audio"));
                }
                _ => panic!("unexpected request sequence ({} requests, unlike notices: {notices})", h.sent.len()),
            }
            assert!(h.undo.is_none());
        }
    }

    #[test]
    fn a_failed_player_love_does_not_like_the_audio_upload() {
        let mut h = Hearts::new();
        let audio = song("audio");
        h.liked.insert("video".into());
        let conn = rusqlite::Connection::open(h.dir.join("library.db")).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fail_audio_love BEFORE UPDATE OF loved_at ON tracks
             WHEN NEW.video_id = 'audio' BEGIN SELECT RAISE(ABORT, 'test failure'); END;",
        ).unwrap();

        // The player shows the video and audio as one heart, targeting audio for Love.
        let Action::Love(track, _) = h.heart(&["audio", "video"]).next(audio, 0) else { panic!("expected the player's Love action") };
        let mut sent = Vec::new();
        assert!(h.state().love(track, |req| sent.push(req)).is_err());
        assert_eq!(h.liked, ["video".into()].into());
        assert!(sent.is_empty(), "the rejected action must not send a like");
        assert_eq!(h.heart(&["audio", "video"]), Heart::Liked);
        h.assert_loved(&[]);
        let inserted: u32 = conn.query_row("SELECT count(*) FROM tracks WHERE video_id = 'audio'", [], |r| r.get(0)).unwrap();
        assert_eq!(inserted, 0, "the track upsert must roll back too");
    }

    #[test]
    fn failed_love_and_failed_batch_leave_disk_and_memory_unchanged() {
        let mut h = Hearts::new();
        let (audio, a, b) = (song("audio"), song("a"), song("b"));
        h.love(&a);
        h.love(&b);
        let conn = rusqlite::Connection::open(h.dir.join("library.db")).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fail_love BEFORE UPDATE OF loved_at ON tracks
             WHEN NEW.video_id IN ('audio', 'b') BEGIN SELECT RAISE(ABORT, 'test failure'); END;",
        ).unwrap();

        assert!(h.loved.love(&h.db, &audio).is_err());
        let inserted: u32 = conn.query_row("SELECT count(*) FROM tracks WHERE video_id = 'audio'", [], |r| r.get(0)).unwrap();
        assert_eq!(inserted, 0, "the track upsert must roll back too");
        assert!(h.state().unlike(&[a, b]).is_err());
        assert_eq!(h.liked, ["a".into(), "b".into()].into());
        h.assert_loved(&["a", "b"]);
    }

    #[test]
    fn failed_batch_undo_does_not_restore_a_subset_or_consume_undo() {
        let mut h = Hearts::new();
        let (a, b) = (song("a"), song("b"));
        h.love(&a);
        h.love(&b);
        h.unlike(&[a, b], batch(&["a", "b"], Default::default()), true);
        let conn = rusqlite::Connection::open(h.dir.join("library.db")).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fail_restore BEFORE UPDATE OF loved_at ON tracks
             WHEN NEW.video_id = 'b' BEGIN SELECT RAISE(ABORT, 'test failure'); END;",
        ).unwrap();
        assert!(h.state().undo_unlike().is_err());
        assert!(h.liked.is_empty());
        h.assert_loved(&[]);
        conn.execute_batch("DROP TRIGGER fail_restore").unwrap();
        assert!(h.state().undo_unlike().unwrap());
        h.assert_loved(&["a", "b"]);
    }
}
