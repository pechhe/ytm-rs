//! Undo for what has no button to take it back: songs out of the queue, the queue
//! cleared, songs out of your playlist, a like taken away, a playlist deleted. The toast
//! saying so has the Undo (Ctrl+Z too, while it shows). YouTube Music is only told once
//! the toast goes, the next one comes or the app closes: until then it's all here, and
//! Undo just puts it back as it was.

use crate::backend::{Req, UnlikeVersions};
use crate::model::{Card, Target, Track};

use super::lists::{LIKED_MUSIC, Taken, Unliked};
use super::ratings::Loves;
use super::{App, LibTab, Page, queue};


pub enum Undo {
    Queue(queue::Saved),
    /// The exact uploads being unrated, their prior liked state and rows, and the request.
    Unlike { targets: Vec<String>, liked: Vec<String>, loves: Loves, was: Unliked, send: Box<Req> },
    /// Rows taken out of a playlist.
    Removal { id: String, rows: Vec<Taken> },
    /// A playlist deleted, and its card with its place in the library.
    Delete { id: String, card: Option<(usize, Card)> },
}

impl Undo {
    /// What tells YouTube Music, now that it stands.
    fn into_req(self) -> Option<Req> {
        match self {
            Undo::Queue(_) => None,
            Undo::Unlike { send, .. } => Some(*send),
            Undo::Removal { id, rows } => Some(Req::RemoveFromPlaylist { items: items(&rows), playlist_id: id }),
            Undo::Delete { id, .. } => Some(Req::DeletePlaylist(id)),
        }
    }

    /// A heart liked `ids` again while this unlike waits: it puts their likes back, not
    /// their loves. A heart goes not liked -> liked, never straight back to loved.
    fn liked_again(&mut self, ids: &[&str]) {
        if let Undo::Unlike { loves, .. } = self {
            loves.retain(|(id, _)| !ids.contains(&id.as_str()));
        }
    }
}

/// Rows taken out, as YouTube Music is told of them.
pub(super) fn items(rows: &[Taken]) -> Vec<(String, String)> {
    rows.iter().map(|t| (t.track.id.clone(), t.set_id.clone().unwrap_or_default())).collect()
}

impl App {
    pub(super) fn toast_undo(&mut self, msg: impl Into<String>, undo: Undo) {
        self.toast = None;
        self.settle();
        self.toast = Some((msg.into(), -1.0));
        self.undo = Some(undo);
    }

    fn take_undo_request(&mut self) -> Option<Req> {
        let undo = self.undo.take()?;
        if let Undo::Unlike { targets, .. } = &undo {
            self.confirm_unliked(targets);
        }
        undo.into_req()
    }

    /// The toast's Undo is gone (or about to be): what it could take back stands, and
    /// YouTube Music is told.
    pub(super) fn settle(&mut self) {
        let Some(req) = self.take_undo_request() else { return };
        // Hidden through loads until YouTube Music lists them gone: it's only told now.
        if let Req::RemoveFromPlaylist { playlist_id, items } = &req {
            self.lists.edits.remove(playlist_id, items);
        }
        self.backend.request(req);
    }

    /// The same, waited for: the app closing, or signing out or switching channel,
    /// can't leave it to go after.
    pub(super) fn settle_now(&mut self) {
        if self.undo.is_some() {
            self.toast = None;
        }
        if let Some(req) = self.take_undo_request() {
            self.backend.request_now(req);
        }
    }

    /// Likes of `tracks` taken away here at once, and from YouTube Music (by `send`) once
    /// the Undo is gone.
    pub(super) fn unlike_soon(&mut self, tracks: Vec<Track>, send: Req) {
        let mut targets: Vec<_> = tracks.iter().map(|t| t.id.clone()).collect();
        if let Req::LikeMany { versions, .. } = &send {
            targets.extend(versions.stand_ins.values().cloned());
        }
        if targets.iter().all(|id| self.unliking_soon(id)) {
            return;
        }
        self.rating(|id| targets.iter().any(|target| target == id));
        if !self.rating_settings.unlike_notices || self.mini.busy() {
            self.set_liked(&tracks, false);
            self.confirm_unliked(&targets);
            self.backend.request(send);
            return;
        }
        let liked = tracks.iter().filter(|t| self.liked.contains(&t.id)).map(|t| t.id.clone()).collect();
        let loves = self.loved.saved(&self.library_db, &tracks);
        let was = self.lists.unliking(&tracks);
        self.set_liked(&tracks, false);
        let msg = match send {
            Req::LikeMany { .. } => tr!("likes-removed", count = tracks.len()),
            _ => crate::tr!("status-removed-liked").to_owned(),
        };
        self.toast_undo(msg, Undo::Unlike { targets, liked, loves, was, send: Box::new(send) });
    }

    fn confirm_unliked(&mut self, targets: &[String]) {
        for id in targets {
            self.ratings.confirm(id, crate::ytm::SongRating::Indifferent);
        }
    }

    pub(super) fn pending_unlikes(&self) -> &[String] {
        match &self.undo {
            Some(Undo::Unlike { targets, .. }) => targets,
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
        let Some(Undo::Unlike { targets, .. }) = self.undo.take() else { return };
        // Its toast's Undo has nothing left to take back.
        self.toast = None;
        let (keep, rest): (Vec<_>, Vec<_>) = targets.into_iter().partition(|id| rated(id));
        if rest.is_empty() {
            return;
        }
        self.confirm_unliked(&rest);
        let versions = UnlikeVersions { keep: keep.into_iter().collect(), ..Default::default() };
        self.backend.request(Req::LikeMany { video_ids: rest, like: false, versions });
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

    /// `ids` liked again by a heart (not the Undo) while their unlike waits: that unlike
    /// doesn't go, and they come back liked.
    pub(super) fn like_again(&mut self, ids: &[&str]) {
        if let Some(undo) = &mut self.undo {
            undo.liked_again(ids);
        }
        self.undo();
    }

    pub(super) fn undo(&mut self) {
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
            Undo::Unlike { liked, loves, was, .. } => {
                self.toast = None;
                self.liked.extend(liked);
                if self.loved.put_back(&self.library_db, loves) {
                    self.smart_ui.mark_dirty();
                }
                self.lists.unlike_undone(was);
                self.after_put_back(LIKED_MUSIC);
            }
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
    use std::collections::HashSet;
    use std::sync::Arc;

    use super::super::Action;
    use super::super::lists::Lists;
    use super::super::ratings::{Heart, Loved};
    use super::*;
    use crate::library_db::LibraryDb;

    /// The hearts as the app keeps them: likes, loves (in library.db too) and an unlike
    /// waiting for its Undo. `App` itself can't be built in a test (audio, the keychain),
    /// so each step does what its `App` counterpart does with them.
    struct Hearts {
        db: Arc<LibraryDb>,
        liked: HashSet<String>,
        loved: Loved,
        undo: Option<Undo>,
        /// Settings › Ratings' unlike notices: an unlike waits for its Undo.
        notices: bool,
        dir: std::path::PathBuf,
    }

    impl Drop for Hearts {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Hearts {
        fn new(notices: bool) -> Self {
            static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("ytm-rs-hearts-{}-{n}", std::process::id()));
            let db = LibraryDb::open(&dir).unwrap();
            Self { loved: Loved::load(&db), db, liked: HashSet::new(), undo: None, notices, dir }
        }

        fn heart(&self, t: &Track) -> Heart {
            Heart::of(self.liked.contains(&t.id), self.loved.contains(&t.id))
        }

        /// The player's heart: what's heard, and the music video it stands in for.
        fn player(&self, heard: &Track, video: &Track) -> Heart {
            let ids = [&heard.id, &video.id];
            Heart::of(ids.iter().any(|id| self.liked.contains(*id)), ids.iter().any(|id| self.loved.contains(id)))
        }

        fn unliking_soon(&self, id: &str) -> bool {
            matches!(&self.undo, Some(Undo::Unlike { targets, .. }) if targets.iter().any(|t| t == id))
        }

        /// `App::set_liked`.
        fn set_liked(&mut self, tracks: &[Track], like: bool) {
            self.loved.follow_likes(&self.db, &self.liked, tracks, like);
            for t in tracks {
                if like { self.liked.insert(t.id.clone()) } else { self.liked.remove(&t.id) };
            }
        }

        /// `App::unlike_soon`.
        fn unlike_soon(&mut self, tracks: Vec<Track>) {
            if !self.notices {
                return self.set_liked(&tracks, false);
            }
            let targets = tracks.iter().map(|t| t.id.clone()).collect();
            let liked = tracks.iter().filter(|t| self.liked.contains(&t.id)).map(|t| t.id.clone()).collect();
            let loves = self.loved.saved(&self.db, &tracks);
            let was = Lists::default().unliking(&tracks);
            self.set_liked(&tracks, false);
            let send = Box::new(Req::Like { video_id: tracks[0].id.clone(), like: false });
            self.undo = Some(Undo::Unlike { targets, liked, loves, was, send });
        }

        /// `App::like_again` and `App::undo`'s unlike.
        fn like_again(&mut self, ids: &[&str]) {
            if let Some(undo) = &mut self.undo {
                undo.liked_again(ids);
            }
            self.undo();
        }

        fn undo(&mut self) {
            if let Some(Undo::Unlike { liked, loves, .. }) = self.undo.take() {
                self.liked.extend(liked);
                self.loved.put_back(&self.db, loves);
            }
        }

        /// `App::apply`, for what hearts and menus send.
        fn apply(&mut self, action: Action) {
            match action {
                Action::Like(t, true) if self.unliking_soon(&t.id) => self.like_again(&[&t.id]),
                Action::Like(t, true) => self.set_liked(&[t], true),
                Action::Love(t) => {
                    if !self.liked.contains(&t.id) {
                        self.apply(Action::Like(t.clone(), true));
                    }
                    self.loved.love(&self.db, &t);
                }
                Action::Like(t, false) | Action::RemoveLike(t) => self.unlike_soon(vec![t]),
                Action::LikeMany(tracks, false) => self.unlike_soon(tracks),
                _ => unreachable!(),
            }
        }

        /// The player's heart clicked (`player_heart`, then `Action::LikeHeard`).
        fn click_player(&mut self, heard: &Track, video: &Track) {
            match self.player(heard, video) {
                Heart::None if self.unliking_soon(&heard.id) || self.unliking_soon(&video.id) => self.like_again(&[&heard.id, &video.id]),
                Heart::None => self.set_liked(std::slice::from_ref(heard), true),
                Heart::Liked => self.apply(Action::Love(heard.clone())),
                // `Unlike::Versions`: both likes go.
                Heart::Loved => self.unlike_soon(vec![heard.clone(), video.clone()]),
            }
        }

        fn loved_in_db(&self, id: &str) -> bool {
            self.db.loved_ids().unwrap().contains(id)
        }
    }

    fn song(id: &str) -> Track {
        Track { id: id.into(), title: id.into(), ..Default::default() }
    }

    #[test]
    fn a_heart_goes_liked_loved_unliked_then_liked_again_not_loved() {
        use Heart::{Liked, Loved};

        for notices in [true, false] {
            // A row's heart, its next click each time; then a menu's Remove from liked
            // songs takes a love away the same way.
            let mut h = Hearts::new(notices);
            let t = song("row");
            let menu = Some(Action::Like(t.clone(), false));
            for (want, unlike) in [(Liked, None), (Loved, None), (Heart::None, None), (Liked, None), (Loved, None), (Heart::None, menu), (Liked, None)] {
                let action = unlike.unwrap_or_else(|| h.heart(&t).next(t.clone()));
                h.apply(action);
                assert_eq!(h.heart(&t), want, "notices {notices}");
                assert_eq!(h.loved_in_db(&t.id), want == Loved, "notices {notices}");
            }

            // The player's heart, for a song version standing in for a music video.
            let (heard, video) = (song("audio"), song("video"));
            for want in [Liked, Loved, Heart::None, Liked, Loved, Heart::None, Liked] {
                h.click_player(&heard, &video);
                assert_eq!(h.player(&heard, &video), want, "notices {notices}");
                assert_eq!(h.loved_in_db(&heard.id), want == Loved, "notices {notices}");
            }
        }
    }

    #[test]
    fn the_undo_puts_a_love_back_and_a_heart_only_the_like() {
        use Heart::{Liked, Loved, None};

        let mut h = Hearts::new(true);
        let (a, b) = (song("a"), song("b"));
        for t in [&a, &b] {
            h.apply(Action::Love(t.clone()));
        }
        // Taken out of Liked Music together, then the Undo: both loved, as they were.
        h.apply(Action::LikeMany(vec![a.clone(), b.clone()], false));
        assert_eq!((h.heart(&a), h.heart(&b)), (None, None));
        assert!(!h.loved_in_db("a") && !h.loved_in_db("b"));
        h.undo();
        assert_eq!((h.heart(&a), h.heart(&b)), (Loved, Loved));
        assert!(h.loved_in_db("a") && h.loved_in_db("b"));
        // Again, then one's heart: that one's liked, the other back as it was.
        h.apply(Action::LikeMany(vec![a.clone(), b.clone()], false));
        h.apply(h.heart(&a).next(a.clone()));
        assert_eq!((h.heart(&a), h.heart(&b)), (Liked, Loved));
        assert!(!h.loved_in_db("a") && h.loved_in_db("b"));
    }

    #[test]
    fn a_love_left_by_a_like_taken_away_elsewhere_does_not_come_back() {
        let mut h = Hearts::new(true);
        let t = song("song");
        h.apply(Action::Love(t.clone()));
        // Liked Music came in without it: unliked on another device.
        h.liked.clear();
        assert_eq!(h.heart(&t), Heart::None);
        h.apply(h.heart(&t).next(t.clone()));
        assert_eq!(h.heart(&t), Heart::Liked);
        assert!(!h.loved_in_db("song"));
    }
}
