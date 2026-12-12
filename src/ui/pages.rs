//! Page bodies. Every page fades and slides in when navigated to.

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::atomic::Ordering;

use egui::{Align2, Color32, Rect, RichText, Sense, Ui, Vec2, pos2, vec2};

use super::arrive;
use super::widgets::{self, RowOpts, card, chip, h_scroll, named, paint_cover, pill, shelf_arrows, shelf_header, track_row};
use super::find::{ListFind, Sort};
use super::row_drag::{self, RowDrag};
use super::{Action, App, LibTab, Page, Selection, queue};
use crate::backend::{ArtistReleaseLoad, PlaylistSort, SearchResults, SearchSection, compact};
use crate::model::{Card, ShelfKind, Target, Track};
use crate::theme::{self, icon};
use crate::ytm::Scope;

pub(super) const CARD: f32 = 180.0;

pub fn page(app: &mut App, ui: &mut Ui, now: f64) {
    arrive::page(ui.ctx(), app.page_changed);
    super::comet::visit(ui.ctx(), &app.page);
    let t = if theme::anim_off() { 1.0 } else { theme::ease_out(((now - app.page_changed) / theme::secs(0.32)) as f32) };
    let rise = app.look().app.page_rise_px * (1.0 - t);
    if rise > 0.0 {
        ui.add_space(rise);
    }
    if t < 1.0 {
        // The fade-in finishes even when nothing else is drawing frames.
        ui.ctx().request_repaint();
    }
    ui.set_opacity(0.15 + 0.85 * t);
    let page = app.page.clone();
    let insets = app.page_insets;
    if page == Page::Home && app.look().app.scrollbar_home_hidden {
        let bar = &mut ui.spacing_mut().scroll;
        (bar.dormant_handle_opacity, bar.active_handle_opacity, bar.interact_handle_opacity) = (0.0, 0.0, 0.0);
    }
    // Each page (each album, each search) keeps its own scroll position.
    // A search's Show all too, so closing it goes back to where the results were.
    let radio_view = (page == Page::Radio).then(|| {
        ui.add_space(18.0 * (1.0 - t) + insets[0]);
        ui.scope(|ui| {
            ui.set_max_width((ui.available_width() - 20.0).max(0.0));
            super::radio::tabs(app, ui)
        }).inner
    });
    let radio_snap = radio_view.map(|_| super::radio::prepare(app, ui));
    let area = egui::ScrollArea::vertical().auto_shrink(false);
    let mut area = if let Some(view) = radio_view { area.id_salt(("radio", view)) } else { area.id_salt(("page", &page, app.search_all_shown())) };
    // At the window's right edge: clear of where it resizes the window.
    ui.spacing_mut().scroll.bar_outer_margin += super::titlebar::edge_inset();
    // Dev hook: YTM_SCROLL=<px> pins the page scroll, for screenshots of lower sections.
    if let Some(y) = super::dev_var("YTM_SCROLL").and_then(|v| v.parse::<f32>().ok()) {
        area = area.vertical_scroll_offset(y);
    }
    let out = area.show(ui, |ui| {
        ui.set_max_width((ui.available_width() - 20.0).max(0.0));
        if radio_view.is_none() {
            ui.add_space(18.0 * (1.0 - t) + insets[0]);
        }
        match &page {
            Page::Home | Page::Explore => home(app, ui, now),
            Page::Mood(p) => mood(app, ui, p, now),
            Page::Search(q) => search(app, ui, q, now),
            Page::Album(id) | Page::Playlist(id) => collection(app, ui, id, now),
            Page::Artist(id) => artist(app, ui, id, now),
            Page::Label { id, name } => label_page(app, ui, id, name, now),
            Page::Library(tab) => library(app, ui, *tab, now),
            Page::Settings => {}
            Page::Transfer => super::transfer::page(app, ui, now),
            Page::Smart(id) => super::smart_playlists::page(app, ui, id, now),
            Page::SmartSeries(id) => smart_series(app, ui, id),
            Page::AlbumList(id) => super::album_lists::page(app, ui, id),
            Page::Uploader => super::uploader_ui::page(app, ui),
            Page::Radio => super::radio::page(app, ui, radio_snap.as_ref().expect("radio snapshot")),
            Page::Jam => super::jam::page(app, ui),
            Page::ListenLater => super::listen_later::page(app, ui, now),
        }
        ui.add_space(40.0 + insets[1]);
    });
    app.page_scrolled = out.state.clamped_offset().y;
    selection_bar(app, ui.ctx(), &page, out.inner_rect);
    // Infinite scroll on home: fetch the next shelves when nearing the bottom.
    if page == Page::Home {
        let remaining = out.content_size.y - (out.state.clamped_offset().y + out.inner_rect.height());
        if let Some(h) = &mut app.home {
            // A failed fetch reports nothing (it's a quiet request): allow a retry later.
            if h.loading_more.is_some_and(|t| now - t > 20.0) {
                h.loading_more = None;
            }
            if remaining < 700.0 && h.loading_more.is_none()
                && let Some(token) = h.continuation.clone()
            {
                h.loading_more = Some(now);
                app.backend.request(crate::backend::Req::HomeMore(token));
            }
        }
    }
}

/// What every song row needs from the app, gathered once per frame.
pub(super) struct Rows {
    current: widgets::PlayingSong,
    playing: bool,
    accent: Color32,
    now: f64,
    hide_explicit: bool,
}

impl Rows {
    pub(super) fn new(app: &App, now: f64) -> Self {
        Self {
            current: app.playing_song(),
            playing: app.audio.status.playing.load(Ordering::Relaxed),
            accent: app.accent_color(),
            now,
            hide_explicit: app.hide_explicit,
        }
    }

    /// `t` is listed: it isn't an explicit song while those are hidden.
    pub(super) fn shows(&self, t: &Track) -> bool {
        !(self.hide_explicit && t.explicit)
    }

    pub(super) fn opts(&self, liked: &HashSet<String>, t: &Track, number: Option<usize>, show_album: bool) -> RowOpts {
        RowOpts {
            number,
            show_album,
            plays_col: t.plays.is_some(),
            show_dates: false,
            current: self.current.is(&t.id),
            playing: self.playing,
            accent: self.accent,
            time: self.now,
            liked: liked.contains(&t.id),
            added: None,
            pick: false,
            selected: None,
            remove: None,
            queue_remove: None,
            in_queue: false,
        }
    }
}

/// A page's data hasn't arrived: shimmering placeholders while it loads, a retry if the
/// request failed.
fn placeholder(app: &mut App, ui: &mut Ui, now: f64, rows: usize, card: f32) {
    if app.load_failed {
        // Offline: asked again quietly, less often the longer it lasts; reachable, it loads (#366).
        if app.offline {
            let mut next = *app.online_check.get_or_insert(now + app.online_wait);
            if now >= next {
                app.online_wait = (app.online_wait * 2.0).min(super::ONLINE_WAIT_MOST);
                next = now + app.online_wait;
                app.online_check = Some(next);
                app.backend.request(crate::backend::Req::Reachable);
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64((next - now).max(0.1)));
        }
        if app.offline {
            offline(app, ui);
            return;
        }
        ui.add_space(40.0);
        ui.add(egui::Label::new(RichText::new(crate::tr!("nav-load-failed")).color(theme::text_dim())).wrap());
        ui.add_space(12.0);
        if pill(ui, crate::tr!("ui-try-again"), None, false).clicked() {
            app.refresh();
        }
    } else {
        widgets::skeleton(ui, now, rows, card);
    }
}

/// A page that couldn't load because YouTube Music can't be reached: a centered block
/// that says so, with a retry and the way to the songs that still play. In the middle of
/// what's seen of the page, by the block's height last frame (it wraps with the width).
fn offline(app: &mut App, ui: &mut Ui) {
    let height_id = ui.scope_id().with("offline-height");
    let height = ui.ctx().data(|d| d.get_temp::<f32>(height_id)).unwrap_or(200.0);
    let room = ui.clip_rect().bottom() - app.page_insets[1] - ui.cursor().top();
    ui.add_space(((room - height) / 2.0).max(24.0));
    let top = ui.cursor().top();
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
        super::vector::lucide(ui, super::vector::WIFI_OFF, rect.center(), 56.0, theme::text_dim());
        ui.add_space(18.0);
        let heading = if crate::proxy::in_use() { crate::tr!("nav-offline-proxy") } else { crate::tr!("nav-offline") };
        ui.label(RichText::new(heading).font(theme::bold(20.0)).color(theme::text()));
        ui.add_space(8.0);
        ui.add(egui::Label::new(RichText::new(super::offline_text(false)).color(theme::text_dim())).wrap());
    });
    ui.add_space(20.0);
    let (retry, downloads) = (crate::tr!("ui-try-again"), LibTab::Downloads.label());
    let gap = 8.0 + ui.spacing().item_spacing.x;
    let row = widgets::pill_width(ui, retry, None) + gap + widgets::pill_width(ui, downloads, Some(icon::DOWNLOAD));
    let bottom = ui.horizontal(|ui| {
        ui.add_space(((ui.available_width() - row) / 2.0).max(0.0));
        if pill(ui, retry, None, false).clicked() {
            app.refresh();
        }
        ui.add_space(8.0);
        if pill(ui, downloads, Some(icon::DOWNLOAD), false).clicked() {
            app.go(Page::Library(LibTab::Downloads));
        }
    }).response.rect.bottom();
    if (bottom - top - height).abs() > 0.5 {
        ui.ctx().data_mut(|d| d.insert_temp(height_id, bottom - top));
        ui.ctx().request_repaint();
    }
}

/// A page's main Play button. Shows Pause while this page's album / playlist / artist
/// is playing, and toggles instead of restarting when it's already loaded.
fn play_pill(ui: &mut Ui, acts: &mut Vec<Action>, target: &Target, tracks: &[Track], find: &ListFind, page: &Page) {
    let active = widgets::active_state(ui, target);
    let (label, glyph) = if active == Some(true) { (crate::tr!("ui-pause"), icon::PAUSE) } else { (crate::tr!("ui-play"), icon::PLAY) };
    // Under the button, placed once the button has said where it is.
    let shadow_at = ui.painter().add(egui::Shape::Noop);
    let resp = pill(ui, label, Some(glyph), true);
    if let Some([y, blur, a]) = crate::preset::active().app.header_play_shadow {
        let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
        let s = egui::epaint::Shadow { offset: [0, y as i8], blur: blur as u8, spread: 0, color: theme::with_alpha(accent, a) };
        ui.painter().set(shadow_at, s.as_shape(resp.rect, egui::CornerRadius::same((resp.rect.height() / 2.0) as u8)));
    }
    if resp.clicked() {
        if active.is_some() {
            acts.push(Action::TogglePlay);
        } else if !tracks.is_empty() {
            acts.push(play_all(ui.ctx(), find, page, tracks));
        }
    }
}

/// A list's Play button: all of it from the top, in the order it's sorted on `page`.
fn play_all(ctx: &egui::Context, find: &ListFind, page: &Page, tracks: &[Track]) -> Action {
    let dates = super::find::date_index(ctx);
    match find.sorted_with_dates(page, tracks, dates.as_deref()) {
        Some(order) => Action::PlayFound(order.iter().map(|&i| tracks[i].clone()).collect(), 0),
        None => Action::Play(tracks.to_vec(), 0),
    }
}

fn card_row(ui: &mut Ui, id: &str, title: &str, cards: &[Card], acts: &mut Vec<Action>) {
    release_card_row(ui, id, title, cards, None, acts, false);
}

/// On `artist`'s page, a release's subtitle leaves out their name, and its kind when the
/// row's title says it ([`crate::model::release_subtitle`]).
fn release_card_row(ui: &mut Ui, id: &str, title: &str, cards: &[Card], artist: Option<&str>, acts: &mut Vec<Action>, more: bool) -> bool {
    if cards.is_empty() {
        return false;
    }
    let g = arrive::group(ui, id);
    let (l, r) = arrive::item(ui, g, 0, 10.0, |ui| shelf_header(ui, title, None, None, Some(shelf_arrows(ui, id, more))));
    let nudge = r as i32 - l as i32;
    h_scroll(ui, id, nudge, cards.len(), CARD, 18.0, |ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        for (i, c) in cards.iter().enumerate() {
            arrive::item(ui, g, 1 + i, 16.0, |ui| match artist {
                Some(own) => {
                    let subtitle = crate::model::release_subtitle(&c.subtitle, &c.links, Some(own), Some(title));
                    widgets::card_with(ui, widgets::CardView { subtitle: &subtitle, ..c.into() }, CARD, false, None, acts, Default::default());
                }
                None => card(ui, c, CARD, false, None, acts),
            });
        }
    }).1
}

/// Songs laid out in columns of `rows`, scrolling sideways (Quick picks). Clicking a
/// song starts its radio. Returns whether the arrows reached the end, where there can be
/// `more` to bring in.
#[allow(clippy::too_many_arguments)]
fn song_grid(ui: &mut Ui, rows_ctx: &Rows, liked: &HashSet<String>, acts: &mut Vec<Action>, id: &str, title: &str, strap: Option<&str>, tracks: &[Track], rows: usize, more: bool) -> bool {
    let g = arrive::group(ui, id);
    let (l, r) = arrive::item(ui, g, 0, 10.0, |ui| shelf_header(ui, title, strap, None, Some(shelf_arrows(ui, id, more))));
    let nudge = r as i32 - l as i32;
    let col_w = (ui.available_width() / 2.6).clamp(300.0, 420.0);
    let tracks: Vec<&Track> = tracks.iter().filter(|t| rows_ctx.shows(t)).collect();
    let mut picked = None;
    let (_, reached_end) = h_scroll(ui, id, nudge, tracks.len().div_ceil(rows.max(1)), col_w, 16.0, |ui| {
        ui.spacing_mut().item_spacing.x = 16.0;
        for (c, col) in tracks.chunks(rows.max(1)).enumerate() {
            ui.allocate_ui(vec2(col_w, rows as f32 * 60.0), |ui| {
                ui.set_width(col_w);
                ui.vertical(|ui| {
                    for (i, t) in col.iter().enumerate() {
                        let o = rows_ctx.opts(liked, t, None, false);
                        if arrive::item(ui, g, 1 + c + i, 10.0, |ui| track_row(ui, t, &o, acts)).clicked() {
                            picked = Some(c * rows + i);
                        }
                    }
                });
            });
        }
    });
    if let Some(i) = picked {
        let t = Track::clone(tracks[i]);
        acts.push(queue::row_click(ui.input(|i| i.modifiers.command), &t, Action::Open(Target::Song(t.clone()))));
    }
    reached_end
}

/// Where a song list lives: the page its selection belongs to, and whether it's your own
/// playlist (so songs can be taken out of it).
struct ListCtx<'a> {
    sel: &'a mut Selection,
    find: &'a mut ListFind,
    drag: &'a mut Option<RowDrag>,
    /// Rows can be dragged into another order.
    movable: bool,
    page: &'a Page,
    own: bool,
}

/// A long song list; only the rows on screen are built. Clicking one plays `tracks` from it
/// (asking first while songs are queued, see `queue::pick_does`), and ⌘-click (Ctrl-click
/// elsewhere) adds it to the queue. Shift-click starts selecting; while selecting, a click
/// or ⌘-click picks one song, Shift-click a run of them.
#[allow(clippy::too_many_arguments)]
fn list(ui: &mut Ui, rows: &Rows, liked: &HashSet<String>, tracks: &[Track], show_album: bool, number: impl Fn(usize, &Track) -> Option<usize>, cx: ListCtx, acts: &mut Vec<Action>) {
    let ListCtx { sel, find, drag, movable, page, own } = cx;
    let dates = super::find::date_index(ui.ctx());
    let shown = find.rows_with_dates(page, tracks, dates.as_deref());
    let selecting = sel.on(page);
    let mods = ui.input(|i| i.modifiers);
    let plays_col = tracks.iter().any(|t| t.plays.is_some());
    let show_dates = !plays_col && !sort_options(page).is_empty();
    // Only the whole list in its own order has an order to change. Hidden explicit songs
    // aside: rows are dragged among the ones on show, then counted back in the whole list.
    let reordered = find.reordered(page);
    let movable = movable && !selecting && !find.searching(page) && !reordered;
    let n = shown.as_ref().map_or(tracks.len(), |s| s.len());
    // Reserve a 32px slot for the frozen clickable column headers on sortable song lists.
    let show_col_head = !tracks.is_empty() && !sort_options(page).is_empty() && !find.holding(page);
    let head_slot = show_col_head.then(|| ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover()).0);
    // Rows on show changing mid-drag (find typed into) make it another list: the drag ends.
    let (drag_list, top) = (egui::Id::unique(("list", page)).with(shown.as_ref().map(|_| find.order_hash())), ui.cursor().top());
    let g = arrive::group(ui, ("list", page));
    widgets::visible_rows(ui, n, |ui, k| {
        let i = shown.as_ref().map_or(k, |s| s[k]);
        let t = &tracks[i];
        // Keyed on the song as well as the place: a song's open menu closes when the order
        // changes under it, instead of turning into another song's.
        ui.push_id(&t.id, |ui| {
            // Any song can be dragged onto a playlist in the sidebar.
            row_drag::grip(ui, drag, drag_list, k, t);
            let o = RowOpts {
                selected: selecting.then(|| sel.rows.contains(&i)),
                remove: own.then_some(i),
                plays_col,
                show_dates,
                ..rows.opts(liked, t, number(i, t), show_album)
            };
            if arrive::item(ui, g, k, 10.0, |ui| track_row(ui, t, &o, acts)).clicked() {
                if selecting || mods.shift {
                    // A run of picks is of the rows on show, in their order on screen.
                    sel.pick(page, i, mods.shift, shown.as_deref().map(Vec::as_slice));
                } else if let Some(s) = shown.as_ref().filter(|_| reordered || find.searching(page)) {
                    // What's on show plays, in its order. (Hidden explicit songs alone: the queue
                    // leaves those out.)
                    acts.push(queue::row_click(mods.command, t, Action::PlayFound(s.iter().map(|&r| tracks[r].clone()).collect(), k)));
                } else {
                    acts.push(queue::row_click(mods.command, t, Action::Play(tracks.to_vec(), i)));
                }
            }
        });
    });
    if !movable {
        row_drag::carry(ui, drag, drag_list);
    } else if let Some(d) = row_drag::feedback(ui, drag, drag_list, row_drag::Rows { top, first: 0, lowest: 0, end: n, accent: rows.accent, spaced: [None; 2] }) {
        // Past the last row on show is the end of the whole list.
        let whole = |r: usize| shown.as_ref().map_or(r, |s| s.get(r).copied().unwrap_or(tracks.len()));
        acts.push(Action::PlaylistMove { from: whole(d.from), gap: whole(d.gap), id: d.id });
    }
    if let Some(slot) = head_slot {
        sticky_sort_header(ui, slot, find, page, show_album, plays_col, show_dates, selecting, rows.accent);
    }
}

/// Frozen, clickable table column headers aligned pixel-for-pixel with `track_row`.
/// Stays pinned at the top edge of the scroll viewport while scrolling through long lists.
#[allow(clippy::too_many_arguments)]
fn sticky_sort_header(ui: &mut Ui, slot: Rect, find: &mut ListFind, page: &Page, show_album: bool, plays_col: bool, show_dates: bool, selecting: bool, accent: Color32) {
    use super::find::SortCol;
    let clip = ui.clip_rect();
    if clip.bottom() <= slot.top() {
        return;
    }
    let stuck = slot.top() < clip.top();
    let rect = if stuck {
        Rect::from_min_size(pos2(slot.left(), clip.top()), slot.size())
    } else {
        slot
    };
    let rl = &crate::preset::active().app.row_look;
    let light = theme::light();
    let painter = ui.painter().with_clip_rect(clip);

    if stuck {
        // Frosted solid backdrop when frozen over scrolling rows so text underneath never bleeds through.
        let bg = theme::with_alpha(theme::card(), if light { 0.94 } else { 0.92 });
        painter.rect_filled(rect.expand2(vec2(6.0, 0.0)), 0.0, bg);
    }
    // Crisp bottom hairline separating the column header from the rows.
    painter.line_segment(
        [pos2(rect.left() + rl.pad, rect.bottom() - 0.5), pos2(rect.right() - rl.pad, rect.bottom() - 0.5)],
        egui::Stroke::new(1.0, theme::with_alpha(theme::text_dim(), if stuck { 0.22 } else { 0.14 })),
    );

    let (own_label, newest_first) = match page {
        Page::Playlist(id) if id == super::LIKED_MUSIC => (crate::tr!("ui-recently-liked"), true),
        Page::Playlist(_) => ("#", false),
        Page::Library(LibTab::Songs) => (crate::tr!("ui-recently-liked"), true),
        Page::Library(LibTab::Saved | LibTab::Uploads) => (crate::tr!("ui-recently-added"), true),
        Page::Library(LibTab::History) => (crate::tr!("ui-recently-played"), true),
        Page::Library(LibTab::Downloads) => (crate::tr!("ui-newest-first"), true),
        _ => ("#", false),
    };
    let cur = find.sort(page);
    let active_sort = cur.column(newest_first);
    let cy = rect.center().y;

    // Match `track_row` exact horizontal geometry via shared `track_col_layout`.
    let lead_x = rect.left() + rl.pad + if selecting { 30.0 } else { 0.0 };
    let cover_w = rl.thumb_px + 14.0;
    let x = lead_x + cover_w;
    let right = rect.right() - 41.0 - rl.pad;
    let dur_w = 56.0;
    let rating_w = 40.0;
    let text_right = right - dur_w - rating_w;
    let cols = widgets::track_col_layout(x, text_right, show_album, plays_col, show_dates);

    let mut draw_col = |id_salt: &str, label: &str, col: SortCol, hit: Rect, align_right: bool, tooltip: &str| {
        let resp = ui.interact(hit, ui.scope_id().with(("col-head", id_salt, page)), Sense::click())
            .on_hover_text(tooltip)
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let active_dir = active_sort.filter(|(c, _)| *c == col).map(|(_, asc)| asc);
        let active = active_dir.is_some();
        let color = if active {
            if light { theme::deepen(accent, theme::card(), 4.5) } else { accent }
        } else if resp.hovered() {
            theme::text()
        } else {
            theme::with_alpha(theme::text_dim(), 0.85)
        };
        let arrow = match active_dir {
            Some(true) => " ▲",
            Some(false) => " ▼",
            None => "",
        };
        let text = format!("{label}{arrow}");
        let font = if active { theme::semibold(12.0) } else { theme::regular(12.0) };
        let (pos, align) = if align_right {
            (pos2(hit.right(), cy), egui::Align2::RIGHT_CENTER)
        } else {
            (pos2(hit.left(), cy), egui::Align2::LEFT_CENTER)
        };
        painter.text(pos, align, text, font, color);
        if resp.clicked() {
            let next = cur.toggle_column(col, newest_first);
            find.set_sort(page, next);
        }
    };

    // 1. Order / Recent column (over thumbnail gutter)
    let order_label = if newest_first {
        if cur == Sort::Reversed { crate::tr!("ui-oldest-first") } else { "#" }
    } else {
        "#"
    };
    let order_hit = Rect::from_min_max(pos2(lead_x, rect.top()), pos2(lead_x + cover_w - 6.0, rect.bottom()));
    let order_tip = if newest_first {
        format!("{own_label} / {}", crate::tr!("ui-oldest-first"))
    } else {
        crate::tr!("ui-custom-order").to_owned()
    };
    draw_col("order", order_label, SortCol::Order, order_hit, false, &order_tip);

    // 2. Title & Artist columns side-by-side in the primary track column
    let title_hit = Rect::from_min_max(pos2(x, rect.top()), pos2(x + 56.0, rect.bottom()));
    draw_col("title", crate::tr!("ui-title"), SortCol::Title, title_hit, false, crate::tr!("ui-title"));
    painter.text(pos2(x + 60.0, cy), egui::Align2::CENTER_CENTER, "·", theme::regular(12.0), theme::with_alpha(theme::text_dim(), 0.45));
    let artist_hit = Rect::from_min_max(pos2(x + 68.0, rect.top()), pos2(x + 136.0, rect.bottom()));
    draw_col("artist", crate::tr!("ui-artist"), SortCol::Artist, artist_hit, false, crate::tr!("ui-artist"));

    // 3. Album column (when wide & shown)
    if let Some(ax) = cols.album_x {
        let max_x = cols.added_x.or(cols.played_x).unwrap_or(text_right) - 8.0;
        let album_hit = Rect::from_min_max(pos2(ax, rect.top()), pos2((ax + 110.0).min(max_x), rect.bottom()));
        draw_col("album", crate::tr!("ui-album"), SortCol::Album, album_hit, false, crate::tr!("ui-album"));
    }

    // 4. Date added column
    if let Some(dx) = cols.added_x {
        let max_x = cols.played_x.unwrap_or(text_right) - 6.0;
        let added_hit = Rect::from_min_max(pos2(dx, rect.top()), pos2((dx + 108.0).min(max_x), rect.bottom()));
        draw_col("date-added", "Date added", SortCol::DateAdded, added_hit, false, "Sort by date added (Asc → Desc → Off)");
    }

    // 5. Last played column
    if let Some(lx) = cols.played_x {
        let played_hit = Rect::from_min_max(pos2(lx, rect.top()), pos2((lx + 108.0).min(text_right), rect.bottom()));
        draw_col("last-played", "Last played", SortCol::LastPlayed, played_hit, false, "Sort by last played (Asc → Desc → Off)");
    }

    // 6. Duration column (right-aligned directly over track durations)
    let dur_hit = Rect::from_min_max(pos2(right - 76.0, rect.top()), pos2(right, rect.bottom()));
    draw_col("duration", crate::tr!("ui-duration"), SortCol::Duration, dur_hit, true, crate::tr!("ui-duration"));
}

/// The Sort button and the box that narrow a page's song list, against the right edge of
/// its row of buttons.
fn find_box_right(ui: &mut Ui, find: &mut ListFind, sel: &mut Selection, page: &Page, tracks: &[Track]) {
    find_tools(ui, find, sel, page, tracks, &[], false, false, &mut Vec::new(), true);
}

/// The Sort button, then the find box; `right`: against the right edge of the row. Your own
/// playlist (`saved` has its orders) gets YouTube Music's Sort, the rest the app's own;
/// `busy`: it can't be sorted for now; `sorting`: because a sort of it is under way.
#[allow(clippy::too_many_arguments)]
fn find_tools(ui: &mut Ui, find: &mut ListFind, sel: &mut Selection, page: &Page, tracks: &[Track], saved: &[PlaylistSort], busy: bool, sorting: bool, acts: &mut Vec<Action>, right: bool) {
    let layout = if right { egui::Layout::right_to_left(egui::Align::Center) } else { egui::Layout::left_to_right(egui::Align::Center) };
    // A row of its own height: on a line of its own (under the page's buttons) the rest of
    // the page's height would be taken, with the row centred in it.
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 38.0), layout, |ui| {
        if right {
            find_field(ui, find, sel, page, tracks);
        }
        match page {
            Page::Playlist(id) if !saved.is_empty() => saved_sort_pill(ui, find, page, id, saved, busy, sorting, acts),
            // Song lists now sort directly via frozen clickable column headers; keep sort_pill for card grids only.
            Page::Library(LibTab::Playlists | LibTab::Albums | LibTab::Artists | LibTab::Podcasts) => sort_pill(ui, find, page),
            _ => {}
        }
        if !right {
            find_field(ui, find, sel, page, tracks);
        }
    });
}

/// What's looked for changing leaves no picks behind that can't be seen.
fn find_field(ui: &mut Ui, find: &mut ListFind, sel: &mut Selection, page: &Page, tracks: &[Track]) {
    if find.show(ui, page, tracks) && sel.page.as_ref() == Some(page) {
        sel.rows.clear();
        sel.anchor = None;
    }
}

/// The room [`sort_pill`] takes, at its widest.
const SORT_W: f32 = 175.0;

/// The orders `page`'s list can be shown in, its own order first. None for an album, which
/// keeps its track order.
fn sort_options(page: &Page) -> Vec<(Sort, &'static str)> {
    // Lists that come newest first can turn around. Loading YouTube Music's own sorts just to
    // look can't be used: past the first 100 songs its pages come back unsorted. (Your own
    // playlists use its menu instead, which saves the order: see `saved_sort_pill`.)
    let (own, newest_first) = match page {
        Page::Playlist(id) if id == super::LIKED_MUSIC => (crate::tr!("ui-recently-liked"), true),
        Page::Playlist(_) => (crate::tr!("ui-custom-order"), false),
        Page::Library(LibTab::Songs) => (crate::tr!("ui-recently-liked"), true),
        Page::Library(LibTab::Saved) => (crate::tr!("ui-recently-added"), true),
        Page::Library(LibTab::History) => (crate::tr!("ui-recently-played"), true),
        Page::Library(LibTab::Uploads) => (crate::tr!("ui-recently-added"), true),
        Page::Library(LibTab::Downloads) => (crate::tr!("ui-newest-first"), true),
        Page::Library(LibTab::Playlists | LibTab::Albums | LibTab::Artists | LibTab::Podcasts) => return vec![(Sort::Default, crate::tr!("ui-recent")), (Sort::Title, "A–Z"), (Sort::TitleDesc, "Z–A")],
        _ => return Vec::new(),
    };
    let mut options = vec![(Sort::Default, own)];
    if newest_first {
        options.push((Sort::Reversed, crate::tr!("ui-oldest-first")));
    }
    options.extend([(Sort::Title, crate::tr!("ui-title")), (Sort::Artist, crate::tr!("ui-artist")), (Sort::Album, crate::tr!("ui-album")), (Sort::Duration, crate::tr!("ui-duration"))]);
    options
}

/// A list's Sort button, with its orders in a menu. Away while the list is still coming in.
fn sort_pill(ui: &mut Ui, find: &mut ListFind, page: &Page) {
    let options = sort_options(page);
    if options.is_empty() || find.holding(page) {
        return;
    }
    let now = find.sort(page);
    let label = match options.iter().find(|(s, _)| *s == now && now != Sort::Default) {
        Some((_, name)) => tr!("ui-sort-by", name = *name),
        None => crate::tr!("ui-sort").to_owned(),
    };
    let resp = pill(ui, &label, None, false);
    widgets::menu_popup(&resp).show(|ui| {
        widgets::menu_body(ui, 190.0);
        for (s, name) in options {
            if widgets::menu_choice(ui, name, s == now) {
                find.set_sort(page, s);
            }
        }
    });
}

/// Your own playlist's Sort button: YouTube Music's orders, saved to the playlist as there,
/// which then loads again in the new order. Away while the list is still coming in.
#[allow(clippy::too_many_arguments)]
fn saved_sort_pill(ui: &mut Ui, find: &mut ListFind, page: &Page, id: &str, saved: &[PlaylistSort], busy: bool, sorting: bool, acts: &mut Vec<Action>) {
    if find.holding(page) {
        return;
    }
    // It comes in the order picked here: none of the app's own sorts on top.
    if find.sort(page) != Sort::Default {
        find.set_sort(page, Sort::Default);
    }
    // One sort at a time: what's ticked is stale until the playlist has loaded again.
    let label = match saved.iter().find(|s| s.on && !s.manual) {
        _ if sorting => crate::tr!("ui-sorting").to_owned(),
        Some(s) => tr!("ui-sort-by", name = s.name.as_str()),
        None => crate::tr!("ui-sort").to_owned(),
    };
    let resp = ui.add_enabled_ui(!busy, |ui| pill(ui, &label, None, false)).inner;
    widgets::menu_popup(&resp).show(|ui| {
        widgets::menu_body(ui, 190.0);
        for s in saved {
            if widgets::menu_choice(ui, &s.name, s.on) && !s.on {
                acts.push(Action::SortPlaylist(id.to_owned(), s.actions.clone()));
            }
        }
    });
}

/// A list page's "Select" button: turns select mode on and off.
fn select_pill(ui: &mut Ui, sel: &mut Selection, page: &Page) {
    let on = sel.on(page);
    let resp = pill(ui, if on { crate::tr!("ui-done") } else { crate::tr!("ui-select") }, Some(icon::LIST_CHECKS), false);
    let resp = if on { resp } else { resp.on_hover_text(crate::tr!("ui-select-tip", key = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl" })) };
    if resp.clicked() {
        if on { sel.clear() } else { sel.start(page) }
    }
}

/// The songs a page lists, and whether they're your own playlist's.
fn selectable<'a>(app: &'a App, page: &Page) -> Option<(&'a [Track], bool)> {
    match page {
        Page::Album(id) | Page::Playlist(id) => {
            app.opened(id).map(|o| &o.c).map(|c| (c.tracks.as_slice(), app.logged_in && c.owned && !c.is_album))
        }
        Page::Library(LibTab::Songs) => app.opened(super::LIKED_MUSIC).map(|o| (o.c.tracks.as_slice(), false)),
        Page::Library(LibTab::Saved) => app.opened(super::LIBRARY_SONGS).map(|o| (o.c.tracks.as_slice(), false)),
        Page::Library(LibTab::History) => app.history.as_deref().map(|h| (h, false)),
        Page::Library(LibTab::Uploads) => app.uploads.as_deref().map(|u| (u, false)),
        Page::Library(LibTab::Downloads) => app.downloads.as_deref().map(|d| (d, false)),
        _ => None,
    }
}

/// While selecting: a bar floating over the bottom of the page with what to do with the picks.
fn selection_bar(app: &mut App, ctx: &egui::Context, page: &Page, area: Rect) {
    if !app.selection.on(page) {
        return;
    }
    let Some((tracks, own)) = selectable(app, page) else { return };
    // With a list narrowed by find, "all" is what's on show.
    let dates = super::find::date_index(ctx);
    let shown = app.find.rows_with_dates(page, tracks, dates.as_deref());
    let n = shown.as_ref().map_or(tracks.len(), |s| s.len());
    // In the order on screen.
    let picked: Vec<Track> = match &shown {
        Some(s) => s.iter().filter(|i| app.selection.rows.contains(i)).map(|&i| tracks[i].clone()).collect(),
        None => app.selection.rows.iter().filter_map(|&i| tracks.get(i).cloned()).collect(),
    };
    let all = !picked.is_empty() && picked.len() == n;
    let all_liked = !picked.is_empty() && picked.iter().all(|t| app.liked.contains(&t.id));
    let unlike_target = all_liked.then(|| egui::Id::unique((page, picked.iter().map(|track| (&track.id, &track.stands_for)).collect::<Vec<_>>())));
    // Labelled buttons when there's room, icons with tooltips when the window is narrow.
    let wide = area.width() > 820.0;
    let button = |ui: &mut Ui, label: &str, glyph: char, primary: bool| {
        if wide { pill(ui, label, Some(glyph), primary) } else { widgets::icon_button(ui, glyph, 18.0, label, false) }
    };
    let mut acts = Vec::new();
    let mut toggle_all = false;
    let mut done = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    egui::Area::new(egui::Id::unique("selection-bar"))
        .order(egui::Order::Foreground)
        .pivot(Align2::CENTER_BOTTOM)
        // Above a floating player bar the page runs under.
        .fixed_pos(pos2(area.center().x, area.bottom() - 18.0 - app.page_insets[1]))
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(theme::menu_fill_solid())
                .corner_radius(ui.visuals().menu_corner_radius)
                .inner_margin(egui::Margin { left: 20, right: 10, top: 8, bottom: 8 })
                .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: theme::shade(0.45) })
                .show(ui, |ui| {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let count = if picked.is_empty() { crate::tr!("ui-select-songs").to_owned() } else { tr!("ui-selected-count", count = picked.len()) };
                        ui.label(RichText::new(count).font(theme::semibold(14.0)).color(theme::text()));
                        ui.add_space(10.0);
                        if !picked.is_empty() {
                            if button(ui, crate::tr!("ui-add-playlist"), icon::LIST_PLUS, true).clicked() {
                                acts.push(Action::AddToPlaylist(picked.clone()));
                            }
                            if own && button(ui, crate::tr!("ui-remove-playlist"), icon::LIST_MINUS, false).clicked() {
                                acts.push(Action::RemoveFromPlaylist(app.selection.rows.iter().copied().collect()));
                            }
                            let rate = match unlike_target {
                                Some(target) => widgets::unlike_pill(ui, crate::tr!("ui-unlike"), wide, target),
                                None => button(ui, crate::tr!("ui-like"), icon::HEART, false).clicked(),
                            };
                            if rate {
                                acts.push(Action::LikeMany(picked.clone(), !all_liked, app.account_epoch));
                            }
                            if button(ui, crate::tr!("ui-add-queue"), icon::LIST_MUSIC, false).clicked() {
                                acts.extend(picked.iter().cloned().map(Action::Enqueue));
                            }
                            if button(ui, crate::tr!("listen-later-title"), icon::LIST_CHECKS, false).clicked() {
                                acts.push(Action::SaveListenLaterSongs(picked.clone()));
                            }
                            if !matches!(page, Page::Library(LibTab::Downloads)) && button(ui, crate::tr!("settings-download"), icon::DOWNLOAD, false).clicked() {
                                acts.push(Action::DownloadMany(None, String::new(), Some(picked.clone())));
                            }
                        }
                        toggle_all = button(ui, if all { crate::tr!("ui-select-none") } else { crate::tr!("ui-select-all") }, icon::LIST_CHECKS, false).clicked();
                        done |= widgets::icon_button(ui, icon::X, 18.0, crate::tr!("ui-done-selecting"), false).clicked();
                    });
                });
        });
    if toggle_all {
        let page = page.clone();
        app.selection.start(&page);
        if !all {
            app.selection.rows = shown.map_or_else(|| (0..n).collect(), |s| s.iter().copied().collect());
        }
    }
    if done || !acts.is_empty() {
        app.selection.clear();
    }
    app.actions.extend(acts);
}

// ------------------------------------------------------------------ home

fn home(app: &mut App, ui: &mut Ui, now: f64) {
    // Keep local "Your Music" shelves fresh without querying SQLite every frame.
    if app.local_home.is_none() || now - app.local_home_at > 15.0 {
        app.refresh_local_home();
        app.local_home_at = now;
    }
    // Kick off Explore alongside Home once so New releases & Moods are ready.
    if app.explore.is_none() && app.home.is_some() && !app.loading {
        app.backend.request(crate::backend::Req::Explore(app.preferred_artist_ids()));
    }
    if !cfg!(target_os = "macos") && super::comet::titles(app) {
        super::comet::mark(ui, super::comet::Mark::Home, tr!("settings-home"), 52.0);
        ui.add_space(10.0);
    }
    let chip_selected = app.home.as_ref().is_some_and(|h| h.chips.iter().any(|c| c.selected));
    let rows = Rows::new(app, now);

    // ---- Part 1: Local shelves (flat heading hierarchy on macOS; "Your Music" elsewhere)
    let mut showed_jump_back_in = false;
    if !chip_selected {
        let local_home = app.local_home.clone();
        let has_new_albums = app.explore.as_ref().is_some_and(|e| !e.new_albums.is_empty());
        let has_local = local_home.as_ref().is_some_and(|lh| {
            !lh.jump_back_in.is_empty()
                || !lh.listen_later.is_empty()
                || !lh.forgotten_favorites.is_empty()
                || !lh.recent_uploads.is_empty()
        }) || has_new_albums;
        if has_local {
            if !cfg!(target_os = "macos") {
                page_title(ui, crate::tr!("home-your-music"));
            }
            if let Some(lh) = &local_home {
                if !lh.jump_back_in.is_empty() {
                    let tracks: Vec<Track> = lh.jump_back_in.iter().map(crate::library_db::TrackRecordExt::to_track).collect();
                    let row_count = tracks.len().clamp(1, 4);
                    song_grid(ui, &rows, &app.liked, &mut app.actions, "local-jump-back", crate::tr!("home-jump-back-in"), None, &tracks, row_count, false);
                    showed_jump_back_in = true;
                }
                if cfg!(target_os = "macos") && lh.listen_later.len() == 1 {
                    listen_later_single_row(ui, &app.liked, &mut app.actions, &lh.listen_later[0]);
                } else if !lh.listen_later.is_empty() {
                    let cards: Vec<Card> = lh.listen_later.iter().map(listen_later_home_card).collect();
                    let refs: Vec<&Card> = cards.iter().collect();
                    let title = format!("{} ({})", crate::tr!("listen-later-title"), lh.listen_later_total);
                    cards_shelf(ui, &app.liked, &mut app.actions, "local-listen-later", &title, None, None, &refs);
                }
                if !lh.forgotten_favorites.is_empty() {
                    let tracks: Vec<Track> = lh.forgotten_favorites.iter().map(crate::library_db::TrackRecordExt::to_track).collect();
                    let row_count = tracks.len().clamp(1, 4);
                    song_grid(ui, &rows, &app.liked, &mut app.actions, "local-forgotten", crate::tr!("home-forgotten-favorites"), None, &tracks, row_count, false);
                }
            }
            if let Some(e) = &app.explore
                && !e.new_albums.is_empty()
            {
                let label = if app.logged_in {
                    crate::tr!("nav-new-releases-for-you")
                } else {
                    crate::tr!("nav-new-releases")
                };
                card_row(ui, "home-new-releases", label, &e.new_albums, &mut app.actions);
            }
            if let Some(lh) = &local_home
                && !lh.recent_uploads.is_empty()
            {
                let tracks: Vec<Track> = lh.recent_uploads.iter().map(crate::library_db::TrackRecordExt::to_track).collect();
                let row_count = tracks.len().clamp(1, 4);
                song_grid(ui, &rows, &app.liked, &mut app.actions, "local-uploads", crate::tr!("home-recent-uploads"), None, &tracks, row_count, false);
            }
            ui.add_space(18.0);
        }
    }

    // ---- Part 2: YouTube Music's recommendation engine + Moods & Charts
    if !cfg!(target_os = "macos") {
        page_title(ui, crate::tr!("home-discover"));
    }
    if let Some(h) = &app.home
        && !h.chips.is_empty()
    {
        ui.add_space(if cfg!(target_os = "macos") { 6.0 } else { 4.0 });
        let g = arrive::group(ui, "home-chips");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
            for (i, c) in h.chips.iter().enumerate() {
                if arrive::item(ui, g, i, 6.0, |ui| chip(ui, browse_label(&c.title), c.selected)).clicked() {
                    let params = if c.selected { None } else { c.params.clone() };
                    app.actions.push(Action::HomeChip(params));
                }
            }
        });
    }
    // A refresh keeps showing the current feed; the skeleton is only for an empty one.
    if app.home.as_ref().is_none_or(|h| app.home_loading && h.shelves.is_empty()) {
        placeholder(app, ui, now, 3, CARD);
        return;
    }
    let Some(h) = &app.home else { return };
    if h.shelves.is_empty() {
        ui.add_space(40.0);
        ui.label(RichText::new(crate::tr!("nav-empty")).color(theme::text_dim()));
    }
    let mut more_picks = None;
    let picks = crate::model::quick_picks(&h.shelves, app.locale.hl);
    // Each chip's feed scrolls on its own.
    let chip = h.chips.iter().find(|c| c.selected).map(|c| c.title.as_str());
    for (i, s) in h.shelves.iter().enumerate() {
        // Avoid repeating YTM's "Listen again" right below our local "Jump back in".
        if showed_jump_back_in && !chip_selected && s.title == "Listen again" {
            continue;
        }
        let id = format!("{:?}", ("home", i, &s.title, chip));
        let title = match s.title.as_str() {
            "Listen again" => tr!("nav-listen-again"),
            "Quick picks" => tr!("nav-quick-picks"),
            "Your mixes" => tr!("nav-your-mixes"),
            _ => browse_label(&s.title),
        };
        match &s.kind {
            ShelfKind::Cards(cards) => {
                let cards: Vec<&Card> = cards.iter().filter(|c| !matches!(&c.target, Target::Song(t) if !rows.shows(t))).collect();
                if cards.is_empty() {
                    continue;
                }
                let (strap, thumb) = if s.own { (None, None) } else { (s.strapline.as_deref(), s.strap_thumb.as_deref()) };
                cards_shelf(ui, &app.liked, &mut app.actions, &id, title, strap, thumb, &cards);
            }
            ShelfKind::Songs { tracks, rows: n } => {
                let more = picks == Some(i) && !h.picks_loading && !h.picks_expanded;
                if song_grid(ui, &rows, &app.liked, &mut app.actions, &id, title, s.strapline.as_deref(), tracks, *n, more) && more {
                    more_picks = tracks.last().map(|t| t.id.clone());
                }
            }
        }
    }
    let loading_more = h.loading_more.is_some();
    if let Some(seed) = more_picks
        && let Some(h) = &mut app.home
    {
        h.picks_loading = true;
        app.backend.request(crate::backend::Req::MoreQuickPicks(seed));
    }
    if loading_more {
        widgets::skeleton(ui, now, 1, CARD);
    }
    if !chip_selected
        && let Some(e) = &app.explore
    {
        if !e.top.is_empty() {
            song_grid(ui, &rows, &app.liked, &mut app.actions, "home-top-songs", crate::tr!("nav-top-songs"), None, &e.top, 4, false);
        }
        if !e.charts.is_empty() {
            card_row(ui, "home-charts", crate::tr!("nav-charts"), &e.charts, &mut app.actions);
        }
        for g in &e.moods {
            mood_grid(ui, g, &mut app.actions);
        }
    }
}

fn listen_later_single_subtitle(item: &ytm_core::listen_later::ListenLaterItem) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !item.artist.is_empty() {
        parts.push(item.artist.clone());
    }
    match item.kind {
        ytm_core::listen_later::ListenLaterKind::Album => {
            parts.push(crate::tr!("listen-later-album-badge").to_owned());
            let total = item.total_track_count();
            let heard = item.listened_track_count();
            if total > 0 {
                if heard > 0 && heard < total {
                    parts.push(crate::tr!("listen-later-album-progress", heard = heard, total = total));
                } else {
                    parts.push(crate::tr!("listen-later-album-tracks", count = total));
                }
            }
        }
        ytm_core::listen_later::ListenLaterKind::Song => {
            if let Some(alb) = item.album_name.as_deref().filter(|a| !a.is_empty()) {
                parts.push(alb.to_owned());
            }
            if let Some(secs) = item.duration_secs {
                parts.push(super::fmt_time(secs));
            }
        }
    }
    parts.join(" · ")
}

/// Single-item Listen Later section on Home: clickable "Listen Later ›" heading plus one
/// compact row with artwork, details, Play/Pause action, and the existing card menu.
fn listen_later_single_row(
    ui: &mut Ui,
    liked: &HashSet<String>,
    acts: &mut Vec<Action>,
    item: &ytm_core::listen_later::ListenLaterItem,
) {
    let look = &crate::preset::active().app;
    ui.add_space(26.0);
    let title = crate::tr!("listen-later-title");
    let mut head_job = egui::text::LayoutJob::default();
    head_job.append(
        title,
        0.0,
        egui::text::TextFormat {
            font_id: theme::weighted(look.heading_weight, look.heading_px),
            color: theme::text(),
            extra_letter_spacing: look.heading_tracking_em * look.heading_px,
            ..Default::default()
        },
    );
    let head_galley = ui.painter().layout_job(head_job);
    let head_w = (head_galley.size().x + 26.0).min(ui.available_width());
    let head_h = head_galley.size().y.max(24.0);
    let (hdr_rect, hdr_resp) = ui.allocate_exact_size(vec2(head_w, head_h), Sense::click());
    let hdr_resp = named(hdr_resp, title).on_hover_cursor(egui::CursorIcon::PointingHand);
    let hh = theme::anim_bool(ui.ctx(), hdr_resp.id.with("h"), hdr_resp.hovered(), 0.14);
    let chev_col = theme::lerp_color(theme::text_dim(), theme::text(), hh);
    ui.painter().galley(
        pos2(hdr_rect.left(), hdr_rect.center().y - head_galley.size().y * 0.5),
        head_galley,
        theme::text(),
    );
    widgets::icon_at(
        ui,
        pos2((hdr_rect.right() - 10.0).max(hdr_rect.left() + 8.0), hdr_rect.center().y + 1.0),
        icon::CHEVRON_RIGHT,
        18.0,
        chev_col,
    );
    if hdr_resp.clicked() {
        acts.push(Action::Go(Page::ListenLater));
    }
    ui.add_space(12.0);

    let card = listen_later_home_card(item);
    let is_liked = matches!(&card.target, Target::Song(t) if liked.contains(&t.id));
    let active = widgets::active_state(ui, &card.target);
    let row_h = 64.0;
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, row_h), Sense::click());
    if !ui.is_rect_visible(rect) {
        return;
    }

    let more_id = ui.scope_id().with(("home-ll-single-more", &item.id));
    let play_id = ui.scope_id().with(("home-ll-single-play", &item.id));
    let more_rect = Rect::from_center_size(pos2(rect.right() - 20.0, rect.center().y), Vec2::splat(30.0));
    let (play_glyph, play_label) = if active == Some(true) {
        (icon::PAUSE, crate::tr!("ui-pause"))
    } else if item.kind == ytm_core::listen_later::ListenLaterKind::Album {
        (icon::PLAY, crate::tr!("home-play-album"))
    } else {
        (icon::PLAY, crate::tr!("ui-play"))
    };
    let show_play_text = w >= 380.0;
    let play_font = theme::semibold(13.0);
    let play_w = if show_play_text {
        ui.fonts_mut(|f| f.layout_no_wrap(play_label.to_owned(), play_font.clone(), Color32::WHITE).size().x) + 34.0
    } else {
        32.0
    };
    let play_rect = Rect::from_min_size(
        pos2(more_rect.left() - 8.0 - play_w, rect.center().y - 16.0),
        vec2(play_w, 32.0),
    );

    let menu_open = egui::Popup::is_id_open(ui.ctx(), more_id);
    let pointer_in = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| rect.contains(p));
    let hovered = resp.hovered() || pointer_in || menu_open;
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), hovered, 0.14);
    if h > 0.0 || active.is_some() {
        let alpha = (0.06 * h + if active.is_some() { 0.05 } else { 0.0 }).min(0.12);
        ui.painter().rect_filled(rect, 10.0, theme::glass(alpha));
    }

    let cover = Rect::from_center_size(pos2(rect.left() + 33.0, rect.center().y), Vec2::splat(50.0));
    paint_cover(ui, cover, &card.thumbs, theme::thumb_radius(), 1.0);
    if h > 0.05 {
        ui.painter().rect_filled(cover, theme::thumb_radius(), theme::shade(0.40 * h));
        if active == Some(true) {
            widgets::icon_at(ui, cover.center(), icon::PAUSE, 15.0, Color32::WHITE.gamma_multiply(h));
        } else {
            widgets::play_triangle(ui, cover.center(), 7.5, Color32::WHITE.gamma_multiply(h));
        }
    }

    let text_left = cover.right() + 12.0;
    let text_right = (play_rect.left() - 12.0).max(text_left + 40.0);
    let text_w = text_right - text_left;
    let title_galley = widgets::galley_based(ui, &item.title, theme::semibold(14.5), theme::text(), text_w, widgets::ui_base());
    let sub = listen_later_single_subtitle(item);
    let sub_galley = widgets::galley_based(ui, &sub, theme::regular(12.5), theme::text_dim(), text_w, widgets::ui_base());
    let stack_h = title_galley.size().y + 3.0 + sub_galley.size().y;
    let top_y = rect.center().y - stack_h * 0.5;
    ui.painter().galley(pos2(text_left, top_y), title_galley, theme::text());
    ui.painter().galley(pos2(text_left, top_y + stack_h - sub_galley.size().y), sub_galley, theme::text_dim());

    let play_resp = named(ui.interact(play_rect, play_id, Sense::click()), play_label)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let ph = theme::anim_bool(ui.ctx(), play_resp.id.with("h"), play_resp.hovered(), 0.14);
    if ph > 0.0 {
        ui.painter().rect_filled(play_rect, 8.0, theme::glass(0.14 * ph));
    }
    let play_fg = theme::lerp_color(theme::text_dim(), theme::text(), ph);
    if show_play_text {
        widgets::icon_at(ui, pos2(play_rect.left() + 14.0, play_rect.center().y), play_glyph, 13.0, play_fg);
        ui.painter().text(
            pos2(play_rect.left() + 26.0, play_rect.center().y),
            Align2::LEFT_CENTER,
            play_label,
            play_font,
            play_fg,
        );
    } else {
        widgets::icon_at(ui, play_rect.center(), play_glyph, 14.0, play_fg);
    }

    let more_resp = widgets::more_button(ui, more_rect, more_id, crate::tr!("ui-more-options"));
    widgets::menu_popup(&more_resp).show(|ui| widgets::card_menu_contents(ui, &card, is_liked, None, acts));
    widgets::context_popup(&resp).show(|ui| widgets::card_menu_contents(ui, &card, is_liked, None, acts));

    let resp = named(resp, &item.title).on_hover_cursor(egui::CursorIcon::PointingHand);
    let click_pos = resp.interact_pointer_pos();
    let on_buttons = click_pos.is_some_and(|p| play_rect.contains(p) || more_rect.contains(p));
    let cover_clicked = resp.clicked() && click_pos.is_some_and(|p| cover.contains(p));
    if play_resp.clicked() || cover_clicked {
        if active.is_some() {
            acts.push(Action::TogglePlay);
        } else if !matches!(&card.target, Target::Song(_)) {
            acts.push(Action::PlayCollection(card.target.clone(), false));
        } else {
            acts.push(Action::Open(card.target.clone()));
        }
    } else if resp.clicked() && !on_buttons {
        match &card.target {
            Target::Song(t) => {
                acts.push(queue::row_click(ui.input(|i| i.modifiers.command), t, Action::Open(card.target.clone())));
            }
            _ => acts.push(Action::Open(card.target.clone())),
        }
    }
}

fn listen_later_home_card(item: &ytm_core::listen_later::ListenLaterItem) -> Card {
    let thumbs = item
        .art_url
        .as_ref()
        .map(|u| vec![crate::model::Thumb { url: u.clone(), width: 226, height: 226 }])
        .unwrap_or_default();
    let target = match item.kind {
        ytm_core::listen_later::ListenLaterKind::Album => Target::Album(item.item_id.clone()),
        ytm_core::listen_later::ListenLaterKind::Song => Target::Song(Track {
            id: item.item_id.clone(),
            title: item.title.clone(),
            artists: vec![crate::model::Link { name: item.artist.clone(), id: item.artist_id.clone() }],
            album: item.album_name.as_ref().map(|n| crate::model::Link { name: n.clone(), id: item.album_id.clone() }),
            duration: item.duration_secs,
            thumbs: thumbs.clone(),
            explicit: item.explicit,
            ..Default::default()
        }),
    };
    let subtitle = match item.kind {
        ytm_core::listen_later::ListenLaterKind::Album if item.total_track_count() > 0 => {
            format!("{} • {} tracks", item.artist, item.total_track_count())
        }
        _ => item.artist.clone(),
    };
    Card {
        title: item.title.clone(),
        subtitle,
        thumbs,
        cover_kind: Default::default(),
        target,
        round: false,
        links: Vec::new(),
        album: item.album_id.clone(),
    }
}

/// Cards scrolling sideways under a shelf's title.
#[allow(clippy::too_many_arguments)]
fn cards_shelf(ui: &mut Ui, liked: &HashSet<String>, acts: &mut Vec<Action>, id: &str, title: &str, strap: Option<&str>, thumb: Option<&str>, cards: &[&Card]) {
    let g = arrive::group(ui, id);
    let (l, r) = arrive::item(ui, g, 0, 10.0, |ui| shelf_header(ui, title, strap, thumb, Some(shelf_arrows(ui, id, false))));
    let nudge = r as i32 - l as i32;
    h_scroll(ui, id, nudge, cards.len(), CARD, 18.0, |ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        for (i, c) in cards.iter().enumerate() {
            let is_liked = matches!(&c.target, Target::Song(t) if liked.contains(&t.id));
            arrive::item(ui, g, 1 + i, 16.0, |ui| card(ui, c, CARD, is_liked, None, acts));
        }
    });
}

// ------------------------------------------------------------------ explore



/// Translate standard browse labels while keeping YouTube's titles and filter params intact.
pub(super) fn browse_label(title: &str) -> &str {
    match title {
        "Moods & genres" => tr!("nav-mood-genres"),
        "Podcasts" => tr!("nav-podcasts"),
        "Moods & moments" => tr!("mood-group-moments"),
        "Genres" => tr!("mood-group-genres"),
        "Autumn" => tr!("mood-autumn"),
        "Chill" => tr!("mood-chill"),
        "Commute" => tr!("mood-commute"),
        "Energize" => tr!("mood-energize"),
        "Feel good" => tr!("mood-feel-good"),
        "Focus" => tr!("mood-focus"),
        "Gaming" => tr!("mood-gaming"),
        "Party" => tr!("mood-party"),
        "Relax" => tr!("mood-relax"),
        "Romance" => tr!("mood-romance"),
        "Sad" => tr!("mood-sad"),
        "Sleep" => tr!("mood-sleep"),
        "Summer" => tr!("mood-summer"),
        "Winter" => tr!("mood-winter"),
        "Workout" => tr!("mood-workout"),
        "African" => tr!("genre-african"),
        "Arabic" => tr!("genre-arabic"),
        "Blues" => tr!("genre-blues"),
        "Bollywood & Indian" => tr!("genre-bollywood"),
        "Classical" => tr!("genre-classical"),
        "Country & Americana" => tr!("genre-country"),
        "Dance & electronic" => tr!("genre-dance"),
        "Decades" => tr!("genre-decades"),
        "Family" => tr!("genre-family"),
        "Folk & acoustic" => tr!("genre-folk"),
        "German hip-hop" => tr!("genre-german-hip-hop"),
        "German pop" => tr!("genre-german-pop"),
        "Hip-hop" => tr!("genre-hip-hop"),
        "Indie & alternative" => tr!("genre-indie"),
        "J-Pop" => tr!("genre-j-pop"),
        "Jazz" => tr!("genre-jazz"),
        "K-Pop" => tr!("genre-k-pop"),
        "Latin" => tr!("genre-latin"),
        "Mandopop & cantopop" => tr!("genre-mandopop"),
        "Metal" => tr!("genre-metal"),
        "Pop" => tr!("genre-pop"),
        "R&B & soul" => tr!("genre-rnb"),
        "Reggae & caribbean" => tr!("genre-reggae"),
        "Rock" => tr!("genre-rock"),
        "Schlager" => tr!("genre-schlager"),
        "Soundtracks & musicals" => tr!("genre-soundtracks"),
        "Throwback" => tr!("home-throwback"),
        "Song mixes" => tr!("home-song-mixes"),
        _ => title,
    }
}

/// A group of Moods & genres: its categories in as many columns as fit, each opening its page.
fn mood_grid(ui: &mut Ui, g: &crate::ytm::MoodGroup, acts: &mut Vec<Action>) {
    let arr = arrive::group(ui, ("moods", &g.title));
    arrive::item(ui, arr, 0, 10.0, |ui| shelf_header(ui, browse_label(&g.title), None, None, None));
    let gap = 14.0;
    let w = ui.available_width();
    let cols = ((w + gap) / (190.0 + gap)).floor().max(1.0);
    // A little under the exact share, so rounding never pushes the last one to a new line.
    let bw = ((w - gap * (cols - 1.0)) / cols - 0.5).max(60.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(gap, gap);
        for (i, m) in g.moods.iter().enumerate() {
            if arrive::item(ui, arr, 1 + i / 2, 10.0, |ui| mood_button(ui, m, bw)).clicked() {
                acts.push(Action::Go(Page::Mood(m.params.clone())));
            }
        }
    });
}

/// A category's button: its name, and the stripe of its own colour down the left edge.
fn mood_button(ui: &mut Ui, m: &crate::ytm::Mood, w: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 48.0), Sense::click());
    let title = browse_label(&m.title);
    let resp = named(resp, title).on_hover_cursor(egui::CursorIcon::PointingHand);
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let radius = (crate::preset::active().chrome.radius * 0.4).clamp(4.0, 12.0) as u8;
    let p = ui.painter();
    p.rect_filled(rect, radius, theme::glass(0.08 + 0.06 * h));
    let [_, r, g, b] = m.color.to_be_bytes();
    let stripe = Rect::from_min_size(rect.min, vec2(6.0, rect.height()));
    p.rect_filled(stripe, egui::CornerRadius { nw: radius, sw: radius, ne: 0, se: 0 }, Color32::from_rgb(r, g, b));
    let font = theme::semibold(14.5);
    let y = rect.center().y - ui.fonts_mut(|f| f.row_height(&font)) / 2.0;
    widgets::text_at(ui, pos2(rect.left() + 20.0, y), title, font, theme::text(), w - 28.0);
    resp
}

/// A Moods & genres category: its shelves of playlists.
fn mood(app: &mut App, ui: &mut Ui, params: &str, now: f64) {
    let Some(m) = app.mood.as_ref().filter(|m| m.params == params) else {
        placeholder(app, ui, now, 3, CARD);
        return;
    };
    page_title(ui, browse_label(&m.title));
    let rows = Rows::new(app, now);
    for (i, s) in m.shelves.iter().enumerate() {
        let id = format!("{:?}", ("mood", i, &s.title, params));
        match &s.kind {
            ShelfKind::Cards(cards) => {
                let cards: Vec<&Card> = cards.iter().filter(|c| !matches!(&c.target, Target::Song(t) if !rows.shows(t))).collect();
                if !cards.is_empty() {
                    cards_shelf(ui, &app.liked, &mut app.actions, &id, &s.title, s.strapline.as_deref(), s.strap_thumb.as_deref(), &cards);
                }
            }
            ShelfKind::Songs { tracks, rows: n } => {
                song_grid(ui, &rows, &app.liked, &mut app.actions, &id, &s.title, s.strapline.as_deref(), tracks, *n, false);
            }
        }
    }
}

pub(super) fn page_title(ui: &mut Ui, title: &str) {
    ui.add_space(14.0);
    ui.label(RichText::new(title).font(theme::bold(34.0)).color(theme::text()));
}

// ------------------------------------------------------------------ search

fn search(app: &mut App, ui: &mut Ui, q: &str, now: f64) {
    let pick = super::transfer::pick_banner(app, ui);
    if let Some(section) = app.search_all_shown() {
        search_all(app, ui, q, section, pick, now);
        return;
    }
    if super::comet::titles(app) {
        super::comet::mark(ui, super::comet::Mark::Search, tr!("comet-search"), 52.0);
        ui.add_space(10.0);
    }
    if app.logged_in {
        scope_tabs(app, ui, q);
    }
    let scope = app.scope_for(q);
    if shown_results(&app.search, &app.scoped, q, scope).is_none() {
        placeholder(app, ui, now, 2, CARD);
        return;
    }
    let rows = Rows::new(app, now);
    // A song played from here starts its radio, as in YouTube Music, rather than the other
    // results queued after it; the one playing pauses or resumes.
    let current = app.playing_song();
    let play = |t: &Track| search_play(t, pick, &current);
    let Some(r) = shown_results(&app.search, &app.scoped, q, scope) else { return };
    // Songs and Videos open in full from their Show all.
    let mut show_all: Option<SearchSection> = None;
    let acts = &mut app.actions;
    let liked = &app.liked;
    // Songs here can be dragged onto a playlist in the sidebar, but not into another order.
    let drag = &mut app.row_drag;
    let ids = |section: &str| egui::Id::unique(("search", section));
    // Each search's shelves scroll on their own: one scrolled for an earlier query
    // doesn't open scrolled here.
    let shelf = |name: &str| format!("s-{name}-{scope:?}-{q}");
    let tracks: Vec<&Track> = r.tracks.iter().filter(|t| rows.shows(t)).collect();
    let videos: Vec<&Track> = r.videos.iter().filter(|t| rows.shows(t)).collect();
    let episodes: Vec<&Track> = r.episodes.iter().filter(|t| rows.shows(t)).collect();
    // A list whose rows are all hidden (explicit ones, say) can still have more to show.
    let more = r.tracks_more.is_some() || r.videos_more.is_some();
    if !more && tracks.is_empty() && videos.is_empty() && r.artists.is_empty() && r.labels.is_empty() && r.albums.is_empty() && r.playlists.is_empty() && r.community.is_empty() && r.podcasts.is_empty() && episodes.is_empty() {
        page_title(
            ui,
            match scope {
                Scope::Everywhere => crate::tr!("nav-no-results"),
                Scope::Library => crate::tr!("nav-no-library-results"),
                Scope::Uploads => crate::tr!("nav-no-upload-results"),
            },
        );
        return;
    }
    ui.add_space(8.0);
    // Top result: the first artist when the query names one, otherwise the first song.
    let top_card = |ui: &mut Ui, acts: &mut Vec<Action>| {
        if let Some(top) = r.artists.first().filter(|a| a.title.eq_ignore_ascii_case(q.trim())) {
            top_result(ui, top, false, false, acts);
        } else if let Some(t) = tracks.first().copied() {
            let c = Card {
                title: t.title.clone(),
                subtitle: format!("{} • {}", tr!("ui-song"), t.artist_line()),
                thumbs: t.thumbs.clone(),
                cover_kind: Default::default(),
                target: Target::Song(t.clone()),
                round: false,
                links: t.artists.clone(),
                album: None,
            };
            top_result(ui, &c, liked.contains(&t.id), pick, acts);
        }
    };
    let mut songs = |ui: &mut Ui, acts: &mut Vec<Action>| {
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                // The pill's height from the start, so the heading is centred beside it.
                if !pick && !tracks.is_empty() {
                    ui.set_min_height(38.0);
                }
                ui.label(RichText::new(crate::tr!("nav-songs")).font(theme::bold(24.0)));
                // A song played alone starts its radio; this plays the songs found, in order
                // (these and More songs), as a list does.
                if !pick && !tracks.is_empty() && pill(ui, crate::tr!("ui-play"), Some(icon::PLAY), true).clicked() {
                    acts.push(Action::PlayFound(tracks.iter().map(|&t| t.clone()).collect(), 0));
                }
                // Here when there's no More songs to put it on.
                if tracks.len() <= 4 && r.tracks_more.is_some() && show_all_pill(ui) {
                    show_all = Some(SearchSection::Songs);
                }
            });
            ui.add_space(8.0);
            let plays_col = tracks.iter().take(4).any(|t| t.plays.is_some());
            let g = arrive::group(ui, "search-songs");
            for (i, t) in tracks.iter().copied().take(4).enumerate() {
                // Its own scope, so a picked-up row dims alone.
                ui.push_id(i, |ui| {
                    row_drag::grip(ui, drag, ids("songs"), i, t);
                    let o = RowOpts { pick, plays_col, ..rows.opts(liked, t, None, false) };
                    if arrive::item(ui, g, i, 10.0, |ui| track_row(ui, t, &o, acts)).clicked() {
                        acts.push(queue::row_click(ui.input(|i| i.modifiers.command), t, play(t)));
                    }
                });
            }
            row_drag::carry(ui, drag, ids("songs"));
        });
    };
    // Songs beside it while there's room for their rows, else under it.
    if ui.available_width() >= TOP_RESULT_W + TOP_RESULT_GAP + SONGS_MIN_W {
        ui.horizontal_top(|ui| {
            top_card(ui, acts);
            ui.add_space(TOP_RESULT_GAP);
            songs(ui, acts);
        });
    } else {
        top_card(ui, acts);
        if !tracks.is_empty() || r.tracks_more.is_some() {
            ui.add_space(26.0);
            songs(ui, acts);
        }
    }
    card_row(ui, &shelf("artists"), crate::tr!("nav-artists"), &r.artists, acts);
    if !r.labels.is_empty() {
        ui.add_space(24.0);
        shelf_header(ui, crate::tr!("labels-section-title"), None, None, None);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(12.0, 12.0);
            for label in &r.labels {
                label_card(ui, label, app.label_pages.get(&label.id).map(|p| p.as_ref()), acts, false);
            }
        });
    }
    card_row(ui, &shelf("albums"), crate::tr!("nav-albums"), &r.albums, acts);
    if (!videos.is_empty() || r.videos_more.is_some()) && !app.hide_search_videos {
        ui.add_space(26.0);
        if search_heading(ui, crate::tr!("nav-videos"), videos.len() > VIDEOS_SHOWN || r.videos_more.is_some()) {
            show_all = Some(SearchSection::Videos);
        }
        ui.add_space(10.0);
        let plays_col = videos.iter().take(VIDEOS_SHOWN).any(|t| t.plays.is_some());
        for (i, t) in videos.iter().copied().take(VIDEOS_SHOWN).enumerate() {
            ui.push_id(("videos", i), |ui| {
                row_drag::grip(ui, drag, ids("videos"), i, t);
                let o = RowOpts { pick, plays_col, ..rows.opts(liked, t, None, false) };
                if track_row(ui, t, &o, acts).clicked() {
                    acts.push(queue::row_click(ui.input(|i| i.modifiers.command), t, play(t)));
                }
            });
        }
        row_drag::carry(ui, drag, ids("videos"));
    }
    if tracks.len() > 4 {
        ui.add_space(26.0);
        if search_heading(ui, crate::tr!("nav-more-songs"), r.tracks_more.is_some()) {
            show_all = Some(SearchSection::Songs);
        }
        ui.add_space(10.0);
        let plays_col = tracks.iter().skip(4).any(|t| t.plays.is_some());
        let g = arrive::group(ui, "search-more");
        for (i, t) in tracks.iter().copied().skip(4).enumerate() {
            ui.push_id(("more", i), |ui| {
                row_drag::grip(ui, drag, ids("more"), i, t);
                let o = RowOpts { pick, plays_col, ..rows.opts(liked, t, None, true) };
                if arrive::item(ui, g, i, 10.0, |ui| track_row(ui, t, &o, acts)).clicked() {
                    acts.push(queue::row_click(ui.input(|i| i.modifiers.command), t, play(t)));
                }
            });
        }
        row_drag::carry(ui, drag, ids("more"));
    }
    card_row(ui, &shelf("pl"), crate::tr!("nav-playlists"), &r.playlists, acts);
    card_row(ui, &shelf("community"), crate::tr!("nav-community-playlists"), &r.community, acts);
    card_row(ui, &shelf("podcasts"), crate::tr!("nav-podcasts"), &r.podcasts, acts);
    if !episodes.is_empty() {
        ui.add_space(26.0);
        ui.label(RichText::new(crate::tr!("nav-episodes")).font(theme::bold(24.0)));
        ui.add_space(10.0);
        for (i, t) in episodes.iter().copied().take(6).enumerate() {
            ui.push_id(("episodes", i), |ui| {
                row_drag::grip(ui, drag, ids("episodes"), i, t);
                let o = RowOpts { pick, ..rows.opts(liked, t, None, false) };
                if track_row(ui, t, &o, acts).clicked() {
                    // An episode plays alone: a radio from it would queue songs after it.
                    let alone = match play(t) {
                        Action::Open(Target::Song(t)) => Action::Play(vec![t], 0),
                        other => other,
                    };
                    acts.push(queue::row_click(ui.input(|i| i.modifiers.command), t, alone));
                }
            });
        }
        row_drag::carry(ui, drag, ids("episodes"));
    }
    if show_all.is_some() {
        app.show_search_all(show_all);
    }
}

/// The videos the search page shows: Show all has the rest.
const VIDEOS_SHOWN: usize = 10;

/// What clicking a found song does: picking a transfer match picks it, the one playing
/// pauses or resumes, any other starts its radio.
fn search_play(t: &Track, pick: bool, current: &widgets::PlayingSong) -> Action {
    if pick {
        Action::TransferPick(t.clone())
    } else if current.is(&t.id) {
        Action::TogglePlay
    } else {
        Action::Open(Target::Song(t.clone()))
    }
}

fn show_all_pill(ui: &mut Ui) -> bool {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| pill(ui, crate::tr!("nav-show-all"), None, false).clicked()).inner
}

/// A search section's heading, with Show all at its end when there's more than it shows.
fn search_heading(ui: &mut Ui, title: &str, show_all: bool) -> bool {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).font(theme::bold(24.0)));
        show_all && show_all_pill(ui)
    })
    .inner
}

/// A search's Show all: every song or video found, the next page loading as the end of
/// the list comes near, until YouTube Music has no more.
fn search_all(app: &mut App, ui: &mut Ui, q: &str, section: SearchSection, pick: bool, now: f64) {
    let scope = app.scope_for(q);
    if shown_results(&app.search, &app.scoped, q, scope).is_none() {
        placeholder(app, ui, now, 2, CARD);
        return;
    }
    let rows = Rows::new(app, now);
    let current = app.playing_song();
    let Some(r) = shown_results(&app.search, &app.scoped, q, scope) else { return };
    let (title, found, more, loading) = match section {
        SearchSection::Songs => (crate::tr!("nav-songs"), &r.tracks, r.tracks_more.is_some(), r.tracks_more_loading),
        SearchSection::Videos => (crate::tr!("nav-videos"), &r.videos, r.videos_more.is_some(), r.videos_more_loading),
    };
    let found: Vec<&Track> = found.iter().filter(|t| rows.shows(t)).collect();
    let acts = &mut app.actions;
    let liked = &app.liked;
    let drag = &mut app.row_drag;
    let mut close = false;
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.set_min_height(38.0);
        if widgets::icon_button(ui, icon::CHEVRON_LEFT, 20.0, crate::tr!("nav-back"), false).clicked() {
            close = true;
        }
        ui.label(RichText::new(title).font(theme::bold(24.0)));
        if !pick && section == SearchSection::Songs && !found.is_empty() && pill(ui, crate::tr!("ui-play"), Some(icon::PLAY), true).clicked() {
            acts.push(Action::PlayFound(found.iter().map(|&t| t.clone()).collect(), 0));
        }
    });
    ui.add_space(10.0);
    let list = egui::Id::unique(("search-all", section));
    let plays_col = found.iter().any(|t| t.plays.is_some());
    let g = arrive::group(ui, ("search-all", section));
    for (i, t) in found.iter().copied().enumerate() {
        ui.push_id(i, |ui| {
            row_drag::grip(ui, drag, list, i, t);
            let o = RowOpts { pick, plays_col, ..rows.opts(liked, t, None, section == SearchSection::Songs) };
            if arrive::item(ui, g, i, 10.0, |ui| track_row(ui, t, &o, acts)).clicked() {
                acts.push(queue::row_click(ui.input(|i| i.modifiers.command), t, search_play(t, pick, &current)));
            }
        });
    }
    row_drag::carry(ui, drag, list);
    // While there's another page, rows still to come end the list; the next page is
    // asked for once they're less than a screen away, one page at a time.
    let mut load = false;
    if more {
        let top = ui.cursor().top();
        widgets::skeleton_rows(ui, now, 2);
        let near = Rect::from_x_y_ranges(ui.max_rect().x_range(), top - 600.0..=ui.cursor().top());
        load = !loading && ui.is_rect_visible(near);
    }
    if close {
        app.show_search_all(None);
    } else if load {
        search_more(app, q, scope, section);
    }
}

/// Ask for the next page of a search's songs or videos, while there is one and none is
/// on its way.
fn search_more(app: &mut App, q: &str, scope: Scope, section: SearchSection) {
    // Only YouTube Music's own results come in pages.
    if scope != Scope::Everywhere {
        return;
    }
    let Some(r) = app.search.as_mut().filter(|r| r.query == q) else { return };
    let (more, loading) = match section {
        SearchSection::Songs => (&r.tracks_more, &mut r.tracks_more_loading),
        SearchSection::Videos => (&r.videos_more, &mut r.videos_more_loading),
    };
    if let Some(token) = more.clone().filter(|_| !*loading) {
        *loading = true;
        app.backend.request(crate::backend::Req::SearchMore { query: q.to_owned(), scope, section, token });
    }
}

/// YT Music, Library and Uploads over a search's results, as on music.youtube.com: all of
/// YouTube Music, or only what's in your library or what you uploaded. Like the library's
/// tabs they swap in place, and the one shown refreshes.
fn scope_tabs(app: &mut App, ui: &mut Ui, q: &str) {
    let shown = app.scope_for(q);
    let mut picked = None;
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        for (scope, label) in [(Scope::Everywhere, "YT Music"), (Scope::Library, crate::tr!("nav-library")), (Scope::Uploads, crate::tr!("nav-uploads"))] {
            if chip(ui, label, scope == shown).clicked() {
                picked = Some(scope);
            }
        }
    });
    ui.add_space(6.0);
    match picked {
        Some(scope) if scope == shown => app.refresh(),
        Some(scope) => {
            app.search_scope = (q.to_owned(), scope);
            app.page_loaded();
        }
        None => {}
    }
}

/// The results of the search tab shown, once they're in.
fn shown_results<'a>(search: &'a Option<SearchResults>, scoped: &'a [SearchResults], q: &str, scope: Scope) -> Option<&'a SearchResults> {
    match scope {
        Scope::Everywhere => search.as_ref().filter(|r| r.query == q),
        _ => scoped.iter().find(|r| r.query == q && r.scope == scope),
    }
}

/// The Top result card's width, and the gap after it when Songs are beside it.
const TOP_RESULT_W: f32 = 420.0;
const TOP_RESULT_GAP: f32 = 24.0;
/// The narrowest Songs column shown beside Top result: below it, Songs go under it.
const SONGS_MIN_W: f32 = 320.0;

/// `pick`: choosing a transfer match, so clicking a song picks it.
fn top_result(ui: &mut Ui, c: &Card, liked: bool, pick: bool, acts: &mut Vec<Action>) {
    ui.vertical(|ui| {
        ui.label(RichText::new(crate::tr!("nav-top-result")).font(theme::bold(24.0)));
        ui.add_space(8.0);
        // Narrower in a window too narrow for it.
        let w = ui.available_width().clamp(260.0, TOP_RESULT_W);
        let (rect, resp) = ui.allocate_exact_size(vec2(w, 236.0), Sense::click());
        let resp = named(resp, &c.title).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), widgets::pointer_on(&resp), 0.2);
        ui.painter().rect_filled(rect, 14.0, theme::glass(0.07 + 0.05 * h));
        let img = Rect::from_min_size(rect.min + vec2(20.0, 20.0), Vec2::splat(110.0));
        paint_cover(ui, img, &c.thumbs, if c.round { 55.0 } else { theme::card_radius() }, 1.0);
        let x = rect.left() + 20.0;
        widgets::text_at(ui, pos2(x, img.bottom() + 16.0), &c.title, theme::bold(26.0), theme::text(), rect.width() - 40.0);
        // The subtitle stops short of the play button, which sits on its line.
        widgets::linked_text(ui, pos2(x, img.bottom() + 52.0), &c.subtitle, &c.links, theme::regular(14.0), theme::text_dim(), rect.width() - 20.0 - 82.0, acts);
        // Floating play button
        let pc = rect.right_bottom() + vec2(-44.0, -44.0 + 6.0 * (1.0 - h));
        let pr = Rect::from_center_size(pc, Vec2::splat(52.0));
        let active = widgets::active_state(ui, &c.target);
        let playing = active == Some(true);
        let label = if playing { tr!("player-pause-item", title = c.title.as_str()) } else { tr!("player-play-item", title = c.title.as_str()) };
        let p = named(ui.interact(pr, resp.id.with("play"), Sense::click()), &label).on_hover_cursor(egui::CursorIcon::PointingHand);
        ui.painter().circle_filled(pc, 26.0, theme::with_alpha(Color32::WHITE, 0.4 + 0.6 * h));
        widgets::play_pause_glyph(ui, pc, 10.0, Color32::from_gray(15), playing);
        let behavior = if matches!(c.target, Target::Song(_)) { egui::PopupCloseBehavior::CloseOnClickOutside } else { egui::PopupCloseBehavior::CloseOnClick };
        // Right-click anywhere on the card opens its menu, even over the play button or a linked name.
        widgets::right_click_menu(&resp)
            .close_behavior(behavior)
            .show(|ui| widgets::card_menu_contents(ui, c, liked, None, acts));
        if p.clicked() {
            acts.push(match &c.target {
                _ if active.is_some() => Action::TogglePlay,
                Target::Song(t) => Action::Open(Target::Song(t.clone())),
                t => Action::PlayCollection(t.clone(), false),
            });
        } else if resp.clicked() {
            acts.push(match &c.target {
                Target::Song(t) if pick => Action::TransferPick(t.clone()),
                t => Action::Open(t.clone()),
            });
        }
    });
}

// ------------------------------------------------------------------ album / playlist

/// An album's, playlist's or artist's Radio button: its own mix, as YouTube Music's
/// Start mix plays, starting with its first song. Without one (Liked Music, uploads),
/// the first song's radio.
fn radio(first: &Track, mix: &Option<String>) -> Action {
    match mix {
        Some(mix) => Action::Mix(first.clone(), mix.clone()),
        None => Action::Radio(first.clone()),
    }
}

fn collection(app: &mut App, ui: &mut Ui, id: &str, now: f64) {
    if app.opened(id).is_none() {
        placeholder(app, ui, now, 1, 232.0);
        return;
    }
    let rows = Rows::new(app, now);
    let downloaded = all_downloaded(app, id);
    let run = app.download_runs.iter().find(|r| r.key == id).map(|r| (r.done, r.total, r.cancelled));
    // A playlist can be kept downloaded, signed in; an album doesn't change, so its Download is enough.
    let kept = app.lists.get(id).filter(|o| app.logged_in && !o.c.is_album).map(|_| app.wants_downloaded(id));
    // A playlist's DJ switch: its songs mix into each other when it plays.
    let dj = app.lists.get(id).is_some_and(|o| !o.c.is_album && !o.c.is_show()).then(|| app.dj_playlist(id));
    let Some(o) = app.lists.get(id) else { return };
    // Sorted once all of it is here: until then it plays as it arrives.
    app.find.hold(&app.page, !o.complete);
    let (c, more) = (&o.c, app.receiving(id));
    // A sort of it is under way. None starts while it loads (what's ticked may be stale) or a
    // drag is still being saved (the load after the sort would wait for it).
    let sorting = app.sorting.contains_key(id);
    let busy = sorting || app.lists.loading(id) || app.lists.moving(id);
    let acts = &mut app.actions;
    let album_ui = &app.album_ui;
    let tracks = &c.tracks;
    let is_album = c.is_album;
    let look = &crate::preset::active();
    // Under the art, fading out down the header: one more picture, already loaded for the cover.
    if let Some(a) = look.app.immersive_header {
        let top = ui.cursor().min;
        let band = Rect::from_min_max(pos2(ui.max_rect().left(), top.y), pos2(ui.max_rect().right(), top.y + 340.0));
        // On a pale page the picture stays faint: dark text goes over it.
        let shown = look.app.header_image_alpha.unwrap_or(a) * if theme::light() { 0.35 } else { 1.0 };
        widgets::paint_cover_fill(ui, band, &c.thumbs, theme::with_alpha(Color32::WHITE, shown));
        match look.app.header_gradient {
            Some([from, to]) => super::shell::vgradient(ui.painter(), band, theme::shade(from), theme::shade(to)),
            None => super::shell::vgradient(ui.painter(), band, Color32::TRANSPARENT, look.solid()),
        }
    }
    ui.add_space(18.0);
    // Your own playlist's cover opens Edit playlist, where its picture changes too.
    let editable = app.logged_in && !is_album && c.owned && !matches!(id, "LM" | "SE");
    ui.horizontal_top(|ui| {
        let (img, img_resp) = ui.allocate_exact_size(Vec2::splat(232.0), if editable { Sense::click() } else { Sense::hover() });
        let img = if look.app.header_art_hover != 1.0 { Rect::from_center_size(img.center(), img.size() * (1.0 + (look.app.header_art_hover - 1.0) * theme::anim_bool(ui.ctx(), "header-art-h", img_resp.hovered(), 0.2))) } else { img };
        let [sy, sb, sa] = look.app.header_art_shadow.unwrap_or([0.0, 40.0, 0.5]);
        widgets::soft_shadow(ui, img.translate(vec2(0.0, sy)), 10.0, sb, sa);
        paint_cover(ui, img, &c.thumbs, theme::card_radius() + 2.0, 1.0);
        widgets::download_veil(ui, img, theme::card_radius() + 2.0, id);
        // Over the download's veil, so the pencil isn't split by it.
        if editable {
            let resp = widgets::named(img_resp, tr!("dialog-edit-playlist")).on_hover_cursor(egui::CursorIcon::PointingHand);
            let h = theme::anim_bool(ui.ctx(), resp.id.with("edit"), resp.hovered() || resp.has_focus(), 0.15);
            if h > 0.0 {
                ui.painter().rect_filled(img, theme::card_radius() + 2.0, theme::shade(0.45 * h));
                super::vector::pencil(ui, img.center(), 36.0, theme::with_alpha(Color32::WHITE, h));
            }
            if resp.clicked() {
                acts.push(Action::EditPlaylist);
            }
        }
        ui.add_space(26.0);
        ui.vertical(|ui| {
            let full = ui.available_width();
            ui.add_space(24.0);
            ui.vertical(|ui| {
                ui.set_max_width(full.min(760.0));
                let kind = if is_album { tr!("ui-album") } else if c.is_show() { tr!("ui-podcast") } else { tr!("transfer-playlist") };
                ui.label(RichText::new(kind.to_uppercase()).font(theme::semibold(12.0)).color(theme::text_dim()));
                let ren_key = egui::Id::unique(("pl-inline-rename", id));
                let mut editing_title: Option<String> = if editable { ui.ctx().data(|d| d.get_temp(ren_key)) } else { None };
                if let Some(mut draft) = editing_title.take() {
                    let te = egui::TextEdit::singleline(&mut draft)
                        .font(theme::weighted(look.app.header_title_weight, look.app.header_title_px))
                        .desired_width(ui.available_width().min(620.0));
                    let resp = ui.add(te);
                    let init_key = ren_key.with("init");
                    if !ui.ctx().data(|d| d.get_temp::<bool>(init_key).unwrap_or(false)) {
                        resp.request_focus();
                        ui.ctx().data_mut(|d| d.insert_temp(init_key, true));
                    }
                    let cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
                    let commit = ui.input(|i| i.key_pressed(egui::Key::Enter)) || (resp.lost_focus() && !cancel);
                    if cancel {
                        ui.ctx().data_mut(|d| {
                            d.remove::<String>(ren_key);
                            d.remove::<bool>(init_key);
                        });
                    } else if commit {
                        let new_title = draft.trim().to_owned();
                        if !new_title.is_empty() && new_title != c.title {
                            app.backend.request(crate::backend::Req::EditPlaylist {
                                id: id.to_owned(),
                                title: new_title,
                                description: c.description.clone().unwrap_or_default(),
                                privacy: None,
                                cover: None,
                            });
                        }
                        ui.ctx().data_mut(|d| {
                            d.remove::<String>(ren_key);
                            d.remove::<bool>(init_key);
                        });
                    } else {
                        ui.ctx().data_mut(|d| d.insert_temp(ren_key, draft));
                    }
                } else {
                    let lbl = ui.add(
                        egui::Label::new(
                            RichText::new(&c.title)
                                .font(theme::weighted(look.app.header_title_weight, look.app.header_title_px))
                                .color(theme::text()),
                        )
                        .sense(if editable { Sense::click() } else { Sense::hover() }),
                    );
                    if editable {
                        let lbl = lbl.on_hover_text("Double-click to rename").on_hover_cursor(egui::CursorIcon::Text);
                        if lbl.double_clicked() {
                            ui.ctx().data_mut(|d| {
                                d.insert_temp(ren_key, c.title.clone());
                                d.insert_temp(ren_key.with("init"), false);
                            });
                        }
                    }
                }
                ui.add_space(2.0);
                let total: u32 = tracks.iter().filter_map(|t| t.duration).sum();
                let by = if count_said_below(c.count, tracks.len(), total > 0) { c.subtitle.clone() } else { c.byline() };
                if !by.is_empty() {
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
                    widgets::linked_text(ui, r.min, &by, &c.artists, theme::regular(15.0), theme::text_dim(), r.width(), acts);
                }
                if total > 0 {
                    ui.label(RichText::new(format!("{} • {}", c.item_count(tracks.len() as u64), tr!("transfer-minutes", count = total / 60))).font(theme::regular(13.5)).color(theme::text_faint()));
                }
                if let Some(d) = c.description.as_deref().filter(|d| !d.trim().is_empty()) {
                    ui.add_space(6.0);
                    let trimmed = d.trim();
                    let g = widgets::galley_wrapped(ui, trimmed, theme::regular(13.5), theme::text_dim(), ui.available_width(), 2);
                    let resp = ui.label(g.clone());
                    if widgets::is_elided(&g, trimmed) {
                        resp.on_hover_text(trimmed);
                    }
                }
            });
            ui.add_space(16.0);
            let page = &app.page;
            let (selection, find) = (&mut app.selection, &mut app.find);
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(vec2(full, 38.0), egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true), |ui| {
                    ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
                    let target = if is_album { Target::Album(id.to_owned()) } else { Target::Playlist(id.to_owned()) };
                    play_pill(ui, acts, &target, tracks, find, page);
                    if pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() && !tracks.is_empty() {
                        acts.push(Action::Shuffle(tracks.clone()));
                    }
                    // Liked Music and Episodes for later are the account's own lists: they can't be
                    // saved, removed, edited or deleted.
                    let auto = matches!(id, "LM" | "SE");
                    if app.logged_in && !auto {
                        let saved = app.library.as_ref().is_some_and(|l| {
                            let cards = if is_album { &l.albums } else { &l.playlists };
                            cards.iter().any(|card| card.target == target)
                        });
                        // Saving only applies to someone else's playlist or an album.
                        let save_id = if is_album { c.save_id.clone() } else { (!c.owned).then(|| id.to_owned()) };
                        if let Some(save_id) = save_id
                            && pill(ui, if saved { crate::tr!("ui-remove-library") } else { crate::tr!("ui-save-library") }, None, false).clicked() {
                                acts.push(Action::SaveCollection(save_id, !saved));
                            }
                    }
                    if is_album {
                        let ll_state = app.listen_later.album_state(id);
                        let (ll_label, ll_icon, ll_primary) = match ll_state {
                            super::listen_later::ItemState::Unlistened => (crate::tr!("listen-later-saved-pill"), icon::CHECK, true),
                            super::listen_later::ItemState::NotSaved | super::listen_later::ItemState::Listened => (crate::tr!("listen-later-title"), icon::LIST_CHECKS, false),
                        };
                        if pill(ui, ll_label, Some(ll_icon), ll_primary).clicked() {
                            if ll_state == super::listen_later::ItemState::Unlistened {
                                acts.push(Action::RemoveListenLater(ytm_core::listen_later::album_entry_id(id)));
                            } else {
                                let artist = c.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
                                acts.push(Action::SaveListenLaterAlbum {
                                    id: id.to_owned(),
                                    title: c.title.clone(),
                                    artist,
                                    artist_id: c.artists.first().and_then(|a| a.id.clone()),
                                    art_url: c.thumbs.last().map(|t| t.url.clone()),
                                    tracks: tracks.clone(),
                                });
                            }
                        }
                    }
                    if is_album {
                        if !app.album_label_requested.contains(id) {
                            let artist_name = c.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
                            if !artist_name.is_empty() && !c.title.is_empty() {
                                app.album_label_requested.insert(id.to_owned());
                                app.backend.request(crate::backend::Req::AlbumLabel {
                                    album_id: id.to_owned(),
                                    artist: artist_name,
                                    title: c.title.clone(),
                                });
                            }
                        }
                        if let Some(Some(label)) = app.album_labels.get(id)
                            && pill(ui, &label.name, Some(icon::DISC_3), false).clicked()
                        {
                            acts.push(Action::OpenLabel { id: label.id.clone(), name: label.name.clone() });
                        }
                    }
                    // Rated here, on this computer: 1-5 stars, the one it has again clears it.
                    if is_album {
                        let stars = app.album_stars.get(id).copied().unwrap_or(0);
                        if let Some(n) = album_stars(ui, stars) {
                            let artist = c.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
                            acts.push(Action::RateAlbum { id: id.to_owned(), title: c.title.clone(), artist, stars: if n == stars { 0 } else { n } });
                        }
                    }
                    if let Some((.., true)) = run {
                        // Cancelled: the songs on their way finish first.
                        pill(ui, crate::tr!("ui-stopping"), None, false);
                    } else if let Some((done, total, _)) = run {
                        if pill(ui, &tr!("ui-download-progress", done = done, total = total), Some(icon::X), false).on_hover_text(crate::tr!("ui-cancel-download")).clicked() {
                            acts.push(Action::CancelDownload(id.to_owned()));
                        }
                    } else if downloaded {
                        let tip = format!("{} — {}", crate::tr!("ui-downloaded"), if c.is_show() { tr!("ui-all-episodes-downloaded") } else { tr!("ui-all-downloaded") });
                        widgets::download_circle(ui, true, &tip);
                    } else if !tracks.is_empty() && widgets::download_circle(ui, false, crate::tr!("settings-download")).clicked() {
                        // A whole list goes as it is; a partial one is fetched in full by the backend.
                        acts.push(Action::DownloadMany(Some(target.clone()), c.title.clone(), o.complete.then(|| tracks.clone())));
                    }
                    // On, it says so here and a click turns it off; it's turned on from the menu.
                    if dj == Some(true) && pill(ui, crate::tr!("dj-playlist-switch"), Some(icon::DISC_3), true).on_hover_text(crate::tr!("dj-playlist-switch-tip")).clicked() {
                        acts.push(Action::DjPlaylist(id.to_owned(), false));
                    }
                    // Only your own playlists can be edited or deleted (mixes and others' playlists can't).
                    let own = app.logged_in && !auto && !is_album && c.owned;
                    // Songs added to it from here are liked too, unless this is off.
                    let more = widgets::more_pill(ui, crate::tr!("ui-more-options"));
                    widgets::menu_popup(&more).show(|ui| {
                        widgets::menu_body(ui, 210.0);
                        if let Some(first) = tracks.first()
                            && widgets::menu_action(ui, Some(icon::RADIO), crate::tr!("player-start-radio"))
                        {
                            acts.push(radio(first, &c.mix));
                        }
                        if !tracks.is_empty() {
                            let on = selection.on(page);
                            if widgets::menu_action(ui, Some(icon::LIST_CHECKS), if on { crate::tr!("ui-done-selecting") } else { crate::tr!("ui-select-songs") }) {
                                if on { selection.clear() } else { selection.start(page) }
                            }
                        }
                        if let Some(on) = dj
                            && widgets::menu_action(ui, Some(if on { icon::CHECK } else { icon::DISC_3 }), crate::tr!("dj-playlist-mix"))
                        {
                            acts.push(Action::DjPlaylist(id.to_owned(), !on));
                        }
                        if !tracks.is_empty() {
                            widgets::menu_divider(ui);
                            if widgets::menu_action(ui, Some(icon::SKIP_FORWARD), crate::tr!("player-play-next")) {
                                acts.push(Action::QueueCollection(target.clone(), true));
                            }
                            if widgets::menu_action(ui, Some(icon::LIST_MUSIC), crate::tr!("ui-add-queue")) {
                                acts.push(Action::QueueCollection(target.clone(), false));
                            }
                            if is_album {
                                let ll_state = app.listen_later.album_state(id);
                                match ll_state {
                                    super::listen_later::ItemState::Unlistened => {
                                        if widgets::menu_action(ui, Some(icon::CHECK), crate::tr!("listen-later-remove-short")) {
                                            acts.push(Action::RemoveListenLater(ytm_core::listen_later::album_entry_id(id)));
                                        }
                                    }
                                    super::listen_later::ItemState::NotSaved | super::listen_later::ItemState::Listened => {
                                        let lbl = if ll_state == super::listen_later::ItemState::Listened {
                                            crate::tr!("listen-later-save-again")
                                        } else {
                                            crate::tr!("listen-later-save")
                                        };
                                        if widgets::menu_action(ui, Some(icon::LIST_CHECKS), lbl) {
                                            let artist = c.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
                                            acts.push(Action::SaveListenLaterAlbum {
                                                id: id.to_owned(),
                                                title: c.title.clone(),
                                                artist,
                                                artist_id: c.artists.first().and_then(|a| a.id.clone()),
                                                art_url: c.thumbs.last().map(|t| t.url.clone()),
                                                tracks: tracks.clone(),
                                            });
                                        }
                                    }
                                }
                            }
                        }
                        if super::actions::shareable(&target) && widgets::menu_action(ui, Some(icon::LINK), crate::tr!("ui-share")) {
                            acts.push(Action::Share(target.clone()));
                        }
                        if (crate::downloads::has_list_folder(id) || crate::downloads::any_listed(tracks))
                            && widgets::menu_action(ui, Some(icon::FOLDER_OPEN), tr!("widget-show-in-folder"))
                        {
                            crate::downloads::show_list(id, tracks);
                        }
                        if let Some(kept) = kept
                            && widgets::menu_action(ui, Some(if kept { icon::CHECK } else { icon::DOWNLOAD }), crate::tr!("ui-keep-downloaded"))
                        {
                            acts.push(Action::KeepDownloaded(id.to_owned(), !kept));
                        }
                        // An album goes in album lists, kept here.
                        if is_album {
                            let card = Card { title: c.title.clone(), subtitle: c.subtitle.clone(), thumbs: c.thumbs.clone(), cover_kind: Default::default(), target: target.clone(), round: false, links: c.artists.clone(), album: None };
                            super::album_lists::add_to_menu(album_ui, ui, &card, acts);
                        }
                        if own {
                            if widgets::menu_action(ui, Some(icon::SETTINGS), crate::tr!("ui-edit")) { acts.push(Action::EditPlaylist); }
                            if widgets::menu_action(ui, Some(icon::USERS), crate::tr!("ui-collaborate")) { acts.push(Action::Collaborate); }
                            if widgets::menu_action(ui, Some(icon::TRASH_2), crate::tr!("ui-delete")) { acts.push(Action::DeletePlaylist); }
                        }
                    });
                });
            });
            // Songs added to your own playlist from here are liked too, unless this is off.
            if app.logged_in && !matches!(id, "LM" | "SE") && !is_album && c.owned {
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let mut on = !app.like_on_add_off.contains(id);
                    if toggle(ui, &mut on, tr!("playlist-like-on-add")).changed() {
                        acts.push(Action::LikeOnAdd(id.to_owned(), on));
                    }
                    ui.label(RichText::new(tr!("playlist-like-on-add")).font(theme::regular(13.5)).color(theme::text_dim()));
                });
            }
            // Liked songs are suggested for the playlists this is on for (see `suggest`).
            if app.logged_in && !matches!(id, "LM" | "SE") && !is_album && c.owned && crate::smart_mirror::can_add_manually(&app.library_db, id) {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let mut on = app.suggest.is_target(id);
                    if toggle(ui, &mut on, tr!("suggest-use-for")).changed() {
                        acts.push(Action::SortTarget(id.to_owned(), c.title.clone(), on));
                    }
                    ui.label(RichText::new(tr!("suggest-use-for")).font(theme::regular(13.5)).color(theme::text_dim()));
                });
            }
        });
    });
    ui.add_space(20.0);
    // Sort and Find, over the list they act on.
    find_tools(ui, &mut app.find, &mut app.selection, &app.page, tracks, &c.sorts, busy, sorting, acts, true);
    ui.add_space(8.0);
    let number = |i: usize, t: &Track| is_album.then(|| t.track_nr.map_or(i + 1, |n| n as usize));
    let own = app.logged_in && c.owned && !is_album;
    // Only with all of it here and no load that would bring the old order back.
    // And in the custom order, not one of YouTube Music's sorts.
    let movable = own && o.complete && !app.lists.loading(id) && !matches!(id, "LM" | "SE") && c.sorts.iter().all(|s| !s.on || s.manual);
    list(ui, &rows, &app.liked, tracks, !is_album, number, ListCtx { sel: &mut app.selection, find: &mut app.find, drag: &mut app.row_drag, movable, page: &app.page, own }, acts);
    if !is_album {
        let placeholders = app.library_db.list_playlist_placeholders(id, &c.title).unwrap_or_default();
        if !placeholders.is_empty() {
            ui.add_space(16.0);
            ui.label(RichText::new(format!("MISSING TRACKS TO UPLOAD ({})", placeholders.len())).font(theme::semibold(11.5)).color(theme::text_faint()));
            ui.add_space(6.0);
            let mut remove_ph: Option<String> = None;
            let mut upload_ph: Option<crate::library_db::PlaylistPlaceholder> = None;
            for ph in placeholders {
                let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 54.0), Sense::hover());
                ui.painter().rect_filled(rect, 8.0, theme::glass(0.03));
                ui.painter().rect_stroke(rect, 8.0, egui::Stroke::new(1.0, theme::glass(0.09)), egui::StrokeKind::Inside);
                let art = Rect::from_center_size(pos2(rect.left() + 28.0, rect.center().y), Vec2::splat(38.0));
                let thumbs: Vec<crate::model::Thumb> = ph.art_url.iter().map(|u| crate::model::Thumb { url: u.clone(), width: 64, height: 64 }).collect();
                widgets::paint_cover(ui, art, &thumbs, theme::thumb_radius(), 0.45);
                let text_x = art.right() + 12.0;
                let btn_area_w = 156.0;
                let text_w = (rect.right() - text_x - btn_area_w).max(40.0);
                widgets::text_at(ui, pos2(text_x, rect.top() + 9.0), &ph.title, theme::semibold(13.5), theme::with_alpha(theme::text(), 0.6), text_w);
                widgets::text_at(ui, pos2(text_x, rect.top() + 28.0), &format!("{} · Missing — upload audio file", ph.artist), theme::regular(12.0), theme::text_faint(), text_w);
                let up_rect = Rect::from_center_size(pos2(rect.right() - 88.0, rect.center().y), vec2(108.0, 28.0));
                let mut up_ui = ui.new_child(egui::UiBuilder::new().max_rect(up_rect));
                if pill(&mut up_ui, "Upload file", Some(icon::UPLOAD), false).clicked() {
                    upload_ph = Some(ph.clone());
                }
                let del_rect = Rect::from_center_size(pos2(rect.right() - 18.0, rect.center().y), Vec2::splat(26.0));
                let mut del_ui = ui.new_child(egui::UiBuilder::new().max_rect(del_rect));
                if widgets::icon_button(&mut del_ui, icon::X, 14.0, "Remove placeholder", false).clicked() {
                    remove_ph = Some(ph.id.clone());
                }
                ui.add_space(4.0);
            }
            if let Some(pid) = remove_ph {
                let _ = app.library_db.remove_playlist_placeholder(&pid);
            }
            if let Some(ph) = upload_ph
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("Audio", &["mp3", "m4a", "flac", "wav", "ogg", "opus", "aac"])
                    .pick_file()
            {
                app.uploader_ui.add_paths(vec![path]);
                let _ = app.library_db.remove_playlist_placeholder(&ph.id);
                acts.push(Action::Go(Page::Library(LibTab::Uploads)));
            }
        }
    }
    if more {
        widgets::skeleton_rows(ui, now, 3);
    }
}

/// Whether a list's own count goes unsaid beside whose it is: the line under that one says
/// how many songs are listed (once they're `timed`), and the same number isn't said twice.
/// A count that says something else stays: songs still arriving, or ones that can't play.
fn count_said_below(reported: Option<u64>, listed: usize, timed: bool) -> bool {
    timed && reported.is_none_or(|n| n == listed as u64)
}

/// Whether every song of a fully loaded album or playlist is downloaded; worked out once
/// per list (its songs and the downloads folder) and kept until a download changes it.
fn all_downloaded(app: &mut App, id: &str) -> bool {
    use std::hash::{Hash, Hasher};
    let Some(o) = app.lists.get(id).filter(|o| o.complete) else { return false };
    // Not while it downloads: its files land one by one, and the run says how far it is.
    if app.download_runs.iter().any(|r| r.key == id) {
        return false;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    crate::downloads::folder().hash(&mut h);
    crate::downloads::looks().hash(&mut h);
    o.c.tracks.iter().for_each(|t| t.id.hash(&mut h));
    let seen = h.finish();
    if let Some(&(s, all)) = app.all_downloaded.get(id)
        && s == seen
    {
        return all;
    }
    let all = !o.c.tracks.is_empty() && crate::downloads::all_listed(&o.c.tracks);
    app.all_downloaded.insert(id.to_owned(), (seen, all));
    all
}

/// The cover of an album or playlist being downloaded, from its kept copy or its card.
fn run_thumbs<'a>(app: &'a App, key: &str) -> &'a [crate::model::Thumb] {
    if let Some(o) = app.opened(key) {
        return &o.c.thumbs;
    }
    let lib = app.library.iter().flat_map(|l| l.playlists.iter().chain(&l.albums));
    lib.chain(app.sidebar_cache.iter().flatten())
        .find(|c| matches!(&c.target, Target::Album(id) | Target::Playlist(id) if id == key))
        .map_or(&[], |c| &c.thumbs)
}

/// A download of many songs in Library › Downloads: its cover (veiled as it goes), its
/// name, how far it's got, and a button to cancel it. True when cancelled.
fn download_run(ui: &mut Ui, r: &crate::backend::DownloadRun, thumbs: &[crate::model::Thumb], width: f32) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 64.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 10.0, theme::glass(0.04));
    let img = Rect::from_min_size(rect.min + vec2(10.0, 10.0), Vec2::splat(44.0));
    if r.title.is_empty() {
        p.rect_filled(img, theme::thumb_radius(), theme::glass_panel(0.07));
        widgets::icon_at(ui, img.center(), icon::DOWNLOAD, 20.0, theme::text_dim());
    } else {
        paint_cover(ui, img, thumbs, theme::thumb_radius(), 1.0);
        widgets::download_veil(ui, img, theme::thumb_radius(), &r.key);
    }
    let close = Rect::from_center_size(pos2(rect.right() - 26.0, rect.center().y), Vec2::splat(32.0));
    let x = img.right() + 14.0;
    let w = close.left() - 14.0 - x;
    let title = if r.title.is_empty() { crate::tr!("ui-selected-songs") } else { &r.title };
    widgets::text_at(ui, pos2(x, rect.top() + 11.0), title, theme::semibold(14.0), theme::text(), w);
    widgets::text_at(ui, pos2(x, rect.top() + 30.0), &if r.cancelled { crate::tr!("ui-stopping").to_owned() } else { tr!("ui-download-count-progress", done = r.done, total = r.total) }, theme::regular(12.5), theme::text_dim(), w);
    let bar = Rect::from_min_size(pos2(x, rect.bottom() - 12.0), vec2(w, 3.0));
    let f = theme::anim(ui.ctx(), ("download-run-bar", &r.key), r.done as f32 / r.total.max(1) as f32, 0.4);
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    p.rect_filled(bar, 1.5, theme::glass(0.1));
    p.rect_filled(Rect::from_min_size(bar.min, vec2(w * f, bar.height())), 1.5, accent);
    if r.cancelled {
        return false;
    }
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(close));
    widgets::icon_button(&mut child, icon::X, 16.0, crate::tr!("ui-cancel-download"), false).clicked()
}

// ------------------------------------------------------------------ record label

fn label_art(ui: &Ui, badge: Rect, url: Option<&str>) {
    ui.painter().rect_filled(badge, 10.0, theme::glass(0.10));
    widgets::icon_at(ui, badge.center(), icon::DISC_3, badge.width() * 0.45, theme::text_dim());
    if let Some(url) = url {
        widgets::paint_when_ready(ui, url, badge, 10.0, Rect::from_min_max(pos2(0.,0.), pos2(1.,1.)));
    }
}

fn label_card(ui: &mut Ui, label: &crate::labels::LabelHit, page: Option<&crate::labels::LabelPage>, acts: &mut Vec<Action>, saved: bool) -> bool {
    let (w, h, side) = if saved { (340.0, 100.0, 72.0) } else { (250.0, 76.0, 48.0) };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    if !ui.is_rect_visible(rect) { return false; }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if resp.hovered() { theme::glass(0.11) } else { theme::glass(0.06) };
    ui.painter().rect_filled(rect, 12.0, fill);
    ui.painter().rect_stroke(
        rect,
        12.0,
        egui::Stroke::new(1.0, theme::glass(if resp.hovered() { 0.16 } else { 0.08 })),
        egui::StrokeKind::Inside,
    );
    let badge = Rect::from_min_size(rect.min + vec2(14.0, 14.0), vec2(side, side));
    label_art(ui, badge, page.and_then(|p| p.artwork()));
    let tx = badge.right() + 12.0;
    let tw = (rect.right() - tx - 12.0).max(60.0);
    let secondary = page.and_then(|p| p.disambiguation.as_deref()).unwrap_or_default();
    let line = if secondary.is_empty() { label.subtitle() } else { secondary.to_string() };
    widgets::text_at(ui, pos2(tx, rect.top() + 17.0), &label.name, theme::semibold(if saved { 17.0 } else { 14.5 }), theme::text(), tw);
    widgets::text_at(ui, pos2(tx, rect.top() + 41.0), &line, theme::regular(12.5), theme::text_dim(), tw);
    if saved && let Some(page) = page {
        let genres = page.genres.iter().take(3).cloned().collect::<Vec<_>>().join(" · ");
        let text = if genres.is_empty() { page.country.clone().unwrap_or_default() } else { genres };
        widgets::text_at(ui, pos2(tx, rect.top() + 63.0), &text, theme::regular(12.0), theme::text_dim(), tw);
    }
    if resp.clicked() {
        acts.push(Action::OpenLabel { id: label.id.clone(), name: label.name.clone() });
    }
    true
}

fn label_page(app: &mut App, ui: &mut Ui, id: &str, fallback_name: &str, now: f64) {
    let pending = app.label_pending.contains(id);
    if app.label_errors.contains(id) {
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!("labels-failed"));
            if pill(ui, tr!("nav-refresh"), None, false).clicked() {
                app.request_label(id, false, true);
            }
        });
    }
    let Some(label) = app.label_pages.get(id).cloned() else {
        page_title(ui, fallback_name);
        if pending { placeholder(app, ui, now, 2, CARD); }
        return;
    };
    ui.add_space(10.);
    ui.horizontal_top(|ui| {
        let side = (ui.available_width() * 0.22).clamp(86., 146.);
        let (art, _) = ui.allocate_exact_size(vec2(side,side), Sense::hover());
        label_art(ui, art, label.artwork());
        ui.add_space(12.);
        ui.vertical(|ui| {
            ui.label(RichText::new(tr!("labels-badge")).color(theme::text_dim()));
            ui.label(RichText::new(&label.name).font(theme::bold(31.)).color(theme::text()));
            let meta = [label.country.as_deref(), label.founded.as_deref(), label.disambiguation.as_deref()]
                .into_iter().flatten().collect::<Vec<_>>();
            if !meta.is_empty() { ui.label(RichText::new(meta.join(" · ")).color(theme::text_dim())); }
            if !label.genres.is_empty() {
                ui.label(RichText::new(label.genres.join(" · ")).color(theme::text_dim()));
            }
            ui.add_space(6.);
            ui.horizontal_wrapped(|ui| {
                let followed = app.library_db.is_label_saved(&label.id);
                let (flabel, ficon, fprimary) = if followed {
                    (crate::tr!("labels-following"), icon::CHECK, true)
                } else {
                    (crate::tr!("labels-follow"), icon::PLUS, false)
                };
                if pill(ui, flabel, Some(ficon), fprimary).clicked() {
                    if followed {
                        let _ = app.library_db.remove_saved_label(&label.id);
                    } else {
                        let _ = app.library_db.save_label(&ytm_core::library_db::SavedLabel {
                            id: label.id.clone(),
                            name: label.name.clone(),
                            label_type: label.label_type.clone(),
                            country: label.country.clone(),
                            founded: label.founded.clone(),
                            disambiguation: label.disambiguation.clone(),
                            saved_at: ytm_core::library_db::now_unix(),
                        });
                    }
                    super::handoff::push_library_delta(app);
                }
                ui.add_space(8.0);
                if pill(ui, crate::tr!("labels-search-ytm"), Some(icon::SEARCH), false).clicked() {
                    app.actions.push(Action::Go(Page::Search(label.name.clone())));
                }
                if pending { ui.spinner(); }
                else if pill(ui, tr!("nav-refresh"), None, false).clicked() { app.refresh(); }
            });
        });
    });
    ui.add_space(18.);
    let key = ui.scope_id().with(("catalog", id));
    let (mut query, mut order) = ui.ctx().data(|d| d.get_temp::<(String, usize)>(key)).unwrap_or_default();
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(tr!("labels-catalogue")).font(theme::bold(20.0)));
        ui.add_space(8.);
        for (i, text) in [tr!("comment-newest"), tr!("labels-oldest"), tr!("ui-artist"), tr!("ui-title")].iter().enumerate() {
            if chip(ui, text, order == i).clicked() { order = i; }
        }
        ui.add(egui::TextEdit::singleline(&mut query).hint_text(tr!("labels-filter")).desired_width(308.0));
    });
    ui.ctx().data_mut(|d| d.insert_temp(key, (query.clone(), order)));
    ui.add_space(14.);
    let query = query.trim().to_lowercase();
    let mut rows: Vec<_> = label.releases.iter().filter(|r| query.is_empty() ||
        super::find::has_words(&format!("{} {} {} {}", r.title, r.artist, r.year.as_deref().unwrap_or_default(),
            r.catalog_number.as_deref().unwrap_or_default()).to_lowercase(), &query)).collect();
    match order {
        1 => rows.reverse(),
        2 => rows.sort_by_cached_key(|r| r.artist.to_lowercase()),
        3 => rows.sort_by_cached_key(|r| r.title.to_lowercase()),
        _ => {}
    }
    if rows.is_empty() {
        ui.label(RichText::new(if query.is_empty() { tr!("labels-empty") } else { tr!("labels-none") }).color(theme::text_dim()));
    }
    let gap = 16.0;
    let avail = ui.available_width();
    let cols = ((avail + gap) / (CARD + gap)).floor().max(1.0) as usize;
    let card_w = ((avail - gap * (cols.saturating_sub(1)) as f32) / cols as f32).clamp(150.0, 210.0);
    for chunk in rows.chunks(cols) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for rel in chunk {
                label_release_card(ui, rel, card_w, &mut app.actions);
            }
        });
        ui.add_space(18.0);
    }
    if label.remaining > 0 {
        if pending { ui.spinner(); }
        else if pill(ui, tr!("labels-more"), Some(icon::PLUS), false).clicked() {
            app.request_label(id, true, false);
        }
    }
}

fn label_release_card(ui: &mut Ui, rel: &crate::labels::LabelRelease, w: f32, acts: &mut Vec<Action>) {
    let h = w + 64.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if !ui.is_rect_visible(rect) { return; }
    let art = Rect::from_min_size(rect.min, vec2(w, w));
    let thumbs: Vec<crate::model::Thumb> = rel
        .cover_url
        .as_ref()
        .map(|u| vec![crate::model::Thumb { url: u.clone(), width: 250, height: 250 }])
        .unwrap_or_default();
    paint_cover(ui, art, &thumbs, theme::card_radius(), if resp.hovered() { 1.03 } else { 1.0 });
    if resp.hovered() {
        ui.painter().rect_filled(art, theme::card_radius(), theme::shade(0.25));
        widgets::play_triangle(ui, art.center(), 14.0, Color32::WHITE);
    }
    widgets::text_at(ui, pos2(rect.left(), art.bottom() + 8.0), &rel.title, theme::semibold(13.5), theme::text(), w);
    let mut sub = rel.artist.clone();
    if let Some(y) = &rel.year {
        if !sub.is_empty() {
            sub.push_str(" • ");
        }
        sub.push_str(y);
    }
    widgets::text_at(ui, pos2(rect.left(), art.bottom() + 27.0), &sub, theme::regular(12.0), theme::text_dim(), w);
    if let Some(cat) = &rel.catalog_number {
        widgets::text_at(ui, pos2(rect.left(), art.bottom() + 45.0), cat, theme::regular(11.0), theme::text_faint(), w);
    }
    if resp.clicked() {
        acts.push(Action::OpenLabelRelease {
            artist: rel.artist.clone(),
            title: rel.title.clone(),
        });
    }
}

// ------------------------------------------------------------------ artist

fn artist(app: &mut App, ui: &mut Ui, id: &str, now: f64) {
    if app.artist.as_ref().is_none_or(|a| a.id != id) {
        placeholder(app, ui, now, 2, CARD);
        return;
    }
    let rows = Rows::new(app, now);
    let tint = page_tint(app).unwrap_or(crate::art::page_tint(app.base_accent(), theme::light()));
    let above = app.page_insets[0];
    let Some(a) = &mut app.artist else { return };
    let subscribing = app.subscriptions.busy();
    let acts = &mut app.actions;
    let drag = &mut app.row_drag;
    let top: Vec<Track> = a.top.iter().filter(|t| rows.shows(t)).cloned().collect();
    let top = &top;
    // Videos stand in for Top songs on a channel with none shown (a user channel, a cover
    // artist), whose page would be empty without them; an artist's page has its songs.
    let videos: Vec<&Card> = if top.is_empty() {
        a.videos.iter().filter(|c| !matches!(&c.target, Target::Song(t) if !rows.shows(t))).collect()
    } else {
        Vec::new()
    };
    let header_tracks: Vec<Track> = if !top.is_empty() {
        top.clone()
    } else {
        videos.iter().filter_map(|c| match &c.target {
            Target::Song(t) => Some(t.clone()),
            _ => None,
        }).collect()
    };
    // An artist of your uploads: all your songs by them, as on the website.
    let uploaded = crate::ytm::uploaded(id);
    artist_hero(ui, a, tint, above);
    ui.add_space(16.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        // Greyed out while a subscribe or unsubscribe runs: a click then wouldn't count.
        if a.channel_id.is_some() {
            let name = if a.subscribed { crate::tr!("ui-subscribed") } else { crate::tr!("ui-subscribe") };
            if ui.add_enabled_ui(!subscribing, |ui| round_button(ui, RoundGlyph::Star(a.subscribed), name, &tint)).inner.clicked() {
                acts.push(Action::Subscribe(!a.subscribed));
            }
        }
        // Every top song: the playlist the heading opens (the page shows five), or the five
        // without one. Playing either, it pauses.
        let full = a.top_playlist.as_ref().filter(|_| !top.is_empty()).map(|pl| Target::Playlist(pl.clone()));
        let active = full.iter().chain([&Target::Artist(id.to_owned())]).find_map(|t| widgets::active_state(ui, t));
        let (name, glyph) = if active == Some(true) { (crate::tr!("ui-pause"), icon::PAUSE) } else { (crate::tr!("ui-play"), icon::PLAY) };
        if round_button(ui, RoundGlyph::Icon(glyph), name, &tint).clicked() {
            if active.is_some() {
                acts.push(Action::TogglePlay);
            } else if let Some(full) = full {
                acts.push(Action::PlayCollection(full, false));
            } else if !header_tracks.is_empty() {
                acts.push(play_all(ui.ctx(), &app.find, &app.page, &header_tracks));
            }
        }
        if let Some(first) = header_tracks.first()
            && round_button(ui, RoundGlyph::Icon(icon::RADIO), crate::tr!("ui-radio"), &tint).clicked() {
                acts.push(radio(first, &a.mix));
            }
        if let Some(s) = a.subscribers {
            ui.add_space(4.0);
            ui.label(RichText::new(crate::tr!("status-subscribers", count = s, shown = crate::i18n::decimal(&compact(s)))).font(theme::regular(14.0)).color(tint.dim));
        }
    });
    if let Some((card, single, shelf)) = featured_release(&a.releases) {
        ui.add_space(20.0);
        let run = app.download_runs.iter().find(|r| matches!(&card.target, Target::Album(id) if *id == r.key));
        featured_card(ui, card, single, (&a.name, shelf), &tint, run.map(|r| r.cancelled), acts);
    }
    if !top.is_empty() {
        ui.add_space(28.0);
        let title = if uploaded { crate::tr!("nav-songs") } else { crate::tr!("nav-top-songs") };
        if heading_link(ui, title, a.top_playlist.is_some()).clicked()
            && let Some(pl) = &a.top_playlist
        {
            acts.push(Action::Open(Target::Playlist(pl.clone())));
        }
        ui.add_space(10.0);
        let plays_col = top.iter().take(5).any(|t| t.plays.is_some());
        // They can be dragged onto a playlist in the sidebar.
        let list = egui::Id::unique(("artist-top", id));
        // Two columns on a wide page, in the themes that have them.
        let cols = crate::preset::active().app.top_songs_cols.clamp(1, 2) as usize;
        if cols == 2 && !uploaded && ui.available_width() >= 900.0 {
            let shown = top.len().min(8);
            ui.columns(2, |c| {
                for (i, t) in top.iter().enumerate().take(shown) {
                    c[i % 2].push_id(i, |ui| {
                        row_drag::grip(ui, drag, list, i, t);
                        let o = RowOpts { plays_col: false, ..rows.opts(&app.liked, t, None, true) };
                        if track_row(ui, t, &o, acts).clicked() {
                            acts.push(queue::row_click(ui.input(|i| i.modifiers.command), t, Action::Play(top.clone(), i)));
                        }
                    });
                }
            });
        } else {
        for (i, t) in top.iter().enumerate().take(if uploaded { top.len() } else { 5 }) {
            // Its own scope, so a picked-up row dims alone.
            ui.push_id(i, |ui| {
                row_drag::grip(ui, drag, list, i, t);
                let o = RowOpts { plays_col, ..rows.opts(&app.liked, t, None, true) };
                if track_row(ui, t, &o, acts).clicked() {
                    acts.push(queue::row_click(ui.input(|i| i.modifiers.command), t, Action::Play(top.clone(), i)));
                }
            });
        }
        }
        row_drag::carry(ui, drag, list);
    }
    for (i, shelf) in a.releases.iter_mut().enumerate() {
        let row_id = format!("a-releases-{id}-{i}");
        let title = if shelf.title.is_empty() { crate::tr!("nav-albums-singles") } else { &shelf.title };
        let more = matches!(shelf.load, ArtistReleaseLoad::Ready(_));
        let reached_end = release_card_row(ui, &row_id, title, &shelf.cards, Some(&a.name), acts, more);
        let clicked = ui.push_id(&row_id, |ui| match shelf.load {
            ArtistReleaseLoad::Ready(_) => pill(ui, crate::tr!("nav-more-releases"), None, false).clicked() || reached_end,
            ArtistReleaseLoad::Loading(_) => {
                ui.label(crate::tr!("ui-loading"));
                false
            }
            ArtistReleaseLoad::Failed(_) => pill(ui, crate::tr!("ui-try-again"), None, false).on_hover_text(crate::tr!("nav-load-failed")).clicked(),
            ArtistReleaseLoad::Exhausted => false,
        }).inner;
        if clicked && let Some(source) = shelf.start() {
            app.backend.request(crate::backend::Req::ArtistReleases { id: a.id.clone(), asked: a.asked, shelf: i, source });
        }
    }
    if !videos.is_empty() {
        cards_shelf(ui, &app.liked, acts, &format!("a-videos-{id}"), crate::tr!("nav-videos"), None, None, &videos);
    }
    // Their songs you've saved, less those hidden as explicit.
    let library: Vec<&Card> = a.library.iter().filter(|c| !matches!(&c.target, Target::Song(t) if !rows.shows(t))).collect();
    if !library.is_empty() {
        cards_shelf(ui, &app.liked, acts, &format!("a-lib-{id}"), crate::tr!("nav-from-library"), None, None, &library);
        // The shelf's songs as one queue: the cards only play one each.
        let songs: Vec<Track> = library.iter().filter_map(|c| if let Target::Song(t) = &c.target { Some(t.clone()) } else { None }).collect();
        if !songs.is_empty() {
            ui.push_id(("a-lib-play", id), |ui| ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if pill(ui, crate::tr!("ui-play"), Some(icon::PLAY), false).clicked() {
                    acts.push(Action::Play(songs.clone(), 0));
                }
                if pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() {
                    acts.push(Action::Shuffle(songs));
                }
            }));
        }
    }
    card_row(ui, &format!("a-pl-{id}"), crate::tr!("nav-featured-on"), &a.playlists, acts);
    card_row(ui, &format!("a-sim-{id}"), crate::tr!("nav-similar-artists"), &a.similar, acts);
    if let Some(d) = a.description.as_deref().filter(|d| !d.trim().is_empty()) {
        shelf_header(ui, crate::tr!("settings-about"), None, None, None);
        let trimmed = d.trim();
        let g = widgets::galley_wrapped(ui, trimmed, theme::regular(14.5), tint.dim, ui.available_width().min(820.0), 8);
        let resp = ui.label(g.clone());
        if widgets::is_elided(&g, trimmed) {
            resp.on_hover_text(trimmed);
        }
    }
}

/// The colours an open artist page is tinted with, after its photo (the app's accent without
/// one); `None` on any other page, or before the artist has loaded.
pub(super) fn page_tint(app: &App) -> Option<crate::art::PageTint> {
    let Page::Artist(id) = &app.page else { return None };
    let a = app.artist.as_ref().filter(|a| a.id == *id)?;
    Some(crate::art::page_tint(a.tint.unwrap_or_else(|| app.base_accent()), theme::light()))
}

/// The artist's photo across the whole width of the page (and up under the top bar when
/// the page runs under it), fading into the page's tint, with their name over its foot.
/// Without a photo, a wash of the tint carries the name instead.
fn artist_hero(ui: &mut Ui, a: &crate::backend::ArtistPage, tint: crate::art::PageTint, above: f32) {
    let clip = ui.clip_rect();
    let (left, right) = (ui.max_rect().left() - f32::from(super::PAGE_LEFT), clip.right());
    let w = right - left;
    let h = (w * 0.4).clamp(280.0, 500.0);
    let (slot, _) = ui.allocate_exact_size(vec2(ui.available_width(), (h - above).max(0.0)), Sense::hover());
    let hero = Rect::from_min_max(pos2(left, slot.bottom() - h), pos2(right, slot.bottom()));
    let mut pic = ui.new_child(egui::UiBuilder::new().max_rect(hero));
    pic.set_clip_rect(Rect::from_x_y_ranges(left..=right, clip.y_range()));
    let p = pic.painter().clone();
    let clear = Color32::TRANSPARENT;
    if let Some(t) = a.banner.iter().max_by_key(|t| t.width) {
        // Cover-fit: the middle of a wider picture, the top of a taller one (faces are high).
        let (img, room) = (if t.height > 0 { t.width as f32 / t.height as f32 } else { 16.0 / 9.0 }, w / h);
        let uv = if img > room {
            let f = room / img;
            Rect::from_min_max(pos2((1.0 - f) / 2.0, 0.0), pos2((1.0 + f) / 2.0, 1.0))
        } else {
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, img / room))
        };
        p.rect_filled(hero, 0.0, tint.raised);
        widgets::paint_remote(&pic, &t.url, hero, 0.0, uv, Color32::WHITE);
    } else {
        super::shell::vgradient(&p, hero, tint.raised, tint.bg);
    }
    // Into the page's colour: gently over the middle, then solid by the foot, where the
    // name sits on what is all but the tint itself (so it reads in either mode).
    let knee = hero.bottom() - h * 0.16;
    super::shell::vgradient(&p, Rect::from_min_max(pos2(left, hero.top() + h * 0.4), pos2(right, knee)), clear, theme::with_alpha(tint.bg, 0.8));
    super::shell::vgradient(&p, Rect::from_min_max(pos2(left, knee), hero.right_bottom()), theme::with_alpha(tint.bg, 0.8), tint.bg);
    let x = slot.left();
    let room = (right - 24.0 - x).max(80.0);
    let size = (w * 0.05).clamp(38.0, 64.0);
    let mut g = p.layout_no_wrap(a.name.clone(), theme::bold(size), theme::text());
    if g.size().x > room {
        // A long name shrinks to fit, down to a point, and is cut short past that.
        g = p.layout(a.name.clone(), theme::bold((size * room / g.size().x).max(28.0)), theme::text(), room);
    }
    let top = hero.bottom() - 14.0 - g.size().y;
    p.galley(pos2(x, top), g, theme::text());
}

/// What a round button on the artist page shows.
enum RoundGlyph {
    Icon(char),
    /// Subscribe: a star, filled while subscribed.
    Star(bool),
}

/// One of the round buttons under the artist's name: a disc of the page's raised tint,
/// named for screen readers and on hover.
fn round_button(ui: &mut Ui, glyph: RoundGlyph, name: &str, tint: &crate::art::PageTint) -> egui::Response {
    const D: f32 = 52.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(D), Sense::click());
    let resp = named(resp, name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let hover = theme::anim_bool(ui.ctx(), ("round-button", resp.id), resp.hovered() && ui.is_enabled(), 0.12);
    let c = rect.center();
    let p = ui.painter();
    p.circle_filled(c, D / 2.0, theme::lerp_color(tint.raised, tint.hover, hover));
    let ink = theme::text();
    match glyph {
        RoundGlyph::Icon(g) => {
            // A play triangle sits a touch right of the middle, where it looks centered.
            let nudge = if g == icon::PLAY { vec2(1.5, 0.0) } else { Vec2::ZERO };
            widgets::icon_at(ui, c + nudge, g, 22.0, ink);
        }
        RoundGlyph::Star(true) => {
            p.add(super::ratings::star_mesh(c, 11.0, 5, 0.45, ink));
        }
        RoundGlyph::Star(false) => {
            p.add(egui::Shape::closed_line(super::ratings::star_points(c, 11.0, 5, 0.45), egui::Stroke::new(1.8, ink)));
        }
    }
    widgets::focus_ring(ui, &resp, rect, D / 2.0);
    resp
}

/// The release to feature: the newest album, or the newest single without one. Newest by
/// the year on its card; between releases of the same year, the first listed (YouTube Music
/// lists the latest first). True for a single; and the title of the shelf it's on.
fn featured_release(shelves: &[crate::backend::ArtistReleaseShelf]) -> Option<(&Card, bool, &str)> {
    let year = |c: &Card| c.subtitle.rsplit(" • ").next().and_then(|y| y.trim().parse::<u16>().ok()).unwrap_or(0);
    let newest = |single: bool| {
        shelves.iter().filter(|s| s.title.starts_with("Single") == single).flat_map(|s| s.cards.iter().map(|c| (c, s.title.as_str())))
            .filter(|(c, _)| matches!(c.target, Target::Album(_)))
            .fold(None, |best: Option<(&Card, &str)>, (c, shelf)| if best.is_none_or(|(b, _)| year(c) > year(b)) { Some((c, shelf)) } else { best })
    };
    newest(false).map(|(c, s)| (c, false, s)).or_else(|| newest(true).map(|(c, s)| (c, true, s)))
}

/// The featured release as a card: its cover, what it is, its title, its kind and year, and
/// a round button that downloads it (or, while it downloads, stops that). The card opens it.
fn featured_card(ui: &mut Ui, card: &Card, single: bool, (artist, shelf): (&str, &str), tint: &crate::art::PageTint, run: Option<bool>, acts: &mut Vec<Action>) {
    let Target::Album(id) = &card.target else { return };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width().min(460.0), 88.0), Sense::click());
    let dl = Rect::from_center_size(pos2(rect.right() - 34.0, rect.center().y), Vec2::splat(36.0));
    let dl_resp = ui.interact(dl, resp.id.with("download"), Sense::click());
    let resp = named(resp, &card.title).on_hover_cursor(egui::CursorIcon::PointingHand);
    let hover = theme::anim_bool(ui.ctx(), ("featured", &card.title), resp.hovered() && !dl_resp.hovered(), 0.12);
    let p = ui.painter();
    p.rect_filled(rect, 18.0, theme::lerp_color(tint.raised, tint.hover, hover));
    let img = Rect::from_min_size(rect.min + vec2(12.0, 12.0), Vec2::splat(64.0));
    paint_cover(ui, img, &card.thumbs, 8.0, 1.0);
    widgets::download_veil(ui, img, 8.0, id);
    let x = img.right() + 14.0;
    let w = dl.left() - 12.0 - x;
    let label = if single { crate::tr!("nav-featured-single") } else { crate::tr!("nav-featured-album") };
    widgets::text_at(ui, pos2(x, rect.top() + 17.0), &label.to_uppercase(), theme::semibold(11.0), tint.dim, w);
    widgets::text_at(ui, pos2(x, rect.top() + 33.0), &card.title, theme::semibold(16.0), theme::text(), w);
    // As on its shelf: "2025" from Albums, "Single • 2025" from Singles & EPs.
    let about = crate::model::release_subtitle(&card.subtitle, &card.links, Some(artist), Some(shelf));
    widgets::text_at(ui, pos2(x, rect.top() + 55.0), &about, theme::regular(13.0), tint.dim, w);
    let (glyph, name) = match run {
        Some(_) => (icon::X, crate::tr!("ui-cancel-download")),
        None => (icon::DOWNLOAD, crate::tr!("settings-download")),
    };
    let dl_resp = named(dl_resp, name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let dl_hover = theme::anim_bool(ui.ctx(), ("featured-dl", &card.title), dl_resp.hovered(), 0.12);
    ui.painter().circle_filled(dl.center(), 18.0, theme::lerp_color(theme::glass(0.08), theme::glass(0.16), dl_hover));
    widgets::icon_at(ui, dl.center(), glyph, 17.0, if run == Some(true) { tint.dim } else { theme::text() });
    widgets::focus_ring(ui, &dl_resp, dl, 18.0);
    if dl_resp.clicked() {
        match run {
            // Cancelled already: the songs on their way finish first.
            Some(true) => {}
            Some(false) => acts.push(Action::CancelDownload(id.clone())),
            None => acts.push(Action::DownloadMany(Some(card.target.clone()), card.title.clone(), None)),
        }
    } else if resp.clicked() {
        acts.push(Action::Open(card.target.clone()));
    }
}

/// A section's heading, with a chevron when it opens more of itself (Top songs › its
/// playlist). Clickable only then.
fn heading_link(ui: &mut Ui, title: &str, more: bool) -> egui::Response {
    let font = theme::bold(22.0);
    let g = ui.painter().layout_no_wrap(title.to_owned(), font, theme::text());
    let size = vec2(g.size().x + if more { 26.0 } else { 0.0 }, g.size().y.max(28.0));
    let (rect, resp) = ui.allocate_exact_size(size, if more { Sense::click() } else { Sense::hover() });
    let resp = if more { named(resp, title).on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
    let ink = if more && resp.hovered() { theme::text_dim() } else { theme::text() };
    let top = rect.center().y - g.size().y / 2.0;
    ui.painter().galley(pos2(rect.left(), top), g, ink);
    if more {
        widgets::icon_at(ui, pos2(rect.right() - 10.0, rect.center().y + 1.0), icon::CHEVRON_RIGHT, 20.0, ink);
        widgets::focus_ring(ui, &resp, rect.expand(4.0), 6.0);
    }
    resp
}

// ------------------------------------------------------------------ library

/// The library's fixed-size cards still wrap at the same widths, but only the rows
/// intersecting the clip need widgets. Reserve the full grid for scrolling.
pub(super) fn library_grid(ui: &mut Ui, len: usize, mut card: impl FnMut(&mut Ui, usize)) {
    if len == 0 {
        ui.horizontal_wrapped(|_| {});
        return;
    }
    let spacing = vec2(20.0, 22.0);
    let width = ui.available_width();
    let cols = (((width + spacing.x) / (CARD + spacing.x)) as usize).max(1);
    let rows = len.div_ceil(cols);
    let card_h = widgets::card_height(CARD);
    let stride = card_h + spacing.y;
    let (_, grid) = ui.allocate_space(vec2(cols.min(len) as f32 * (CARD + spacing.x) - spacing.x, rows as f32 * stride - spacing.y));
    // Allow the same 16-point entrance rise as the cards' drawing below.
    let clip = ui.clip_rect().expand2(vec2(0.0, 16.0));
    let first = (((clip.top() - grid.top()) / stride).floor() as usize).min(rows);
    let end = (((clip.bottom() - grid.top()) / stride).ceil() as usize).clamp(first, rows);
    for row in first..end {
        let start = row * cols;
        let y = grid.top() + row as f32 * stride;
        let rect = Rect::from_min_size(pos2(grid.left(), y), vec2(width, card_h));
        let mut line = ui.new_child(egui::UiBuilder::new().id_salt(row).max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
        line.spacing_mut().item_spacing = spacing;
        for i in start..(start + cols).min(len) {
            card(&mut line, i);
        }
    }
}

/// Library cards in `order`, laid out by `library_grid`. `pinned`: on Library › Playlists,
/// where playlists are pinned.
pub(super) fn library_cards(ui: &mut Ui, cards: &[Card], order: &[usize], pinned: Option<&[String]>, acts: &mut Vec<Action>) {
    let g = arrive::group(ui, "library-grid");
    library_grid(ui, order.len(), |ui, k| {
        let i = order[k];
        let pin = pinned.map(|p| matches!(&cards[i].target, Target::Playlist(id) if p.contains(id)));
        arrive::item(ui, g, k, 16.0, |ui| card(ui, &cards[i], CARD, false, pin, acts));
    });
}

fn smart_series(app: &mut App, ui: &mut Ui, id: &str) {
    let Some(name) = app.smart_ui.series_name(id) else {
        ui.label(RichText::new(tr!("smart-series-gone")).color(theme::text_dim()));
        return;
    };
    let cards: Vec<_> = app.smart_ui.series_cards(id).cloned().collect();
    page_title(ui, name);
    ui.add_space(8.0);
    ui.label(RichText::new(tr!("smart-series-count", count = cards.len())).color(theme::text_dim()));
    ui.add_space(14.0);
    let order: Vec<usize> = (0..cards.len()).collect();
    library_cards(ui, &cards, &order, None, &mut app.actions);
}

/// Where Library › Songs was last, for its tab to open again: the session's.
fn song_view_id() -> egui::Id {
    egui::Id::unique("library-song-view")
}

/// One of Songs' views on its tab: under Songs, "Liked" says what "Liked songs" does.
fn song_view_label(view: LibTab) -> &'static str {
    match view {
        LibTab::Songs => tr!("nav-songs-liked"),
        LibTab::ToSort => tr!("suggest-to-sort"),
        _ => tr!("nav-songs-saved"),
    }
}

/// Library's tabs: the kinds of music it keeps as chips, then where songs have been, by
/// name alone. The tab picked, and the row they took (None where they wrapped onto more).
fn library_tabs(app: &App, ui: &mut Ui, tab: LibTab) -> (Option<LibTab>, Option<Rect>) {
    let mut picked = None;
    let song_view = LibTab::SONG_VIEWS.contains(&tab);
    let last_view = ui.ctx().data(|d| d.get_temp::<LibTab>(song_view_id())).unwrap_or(LibTab::Saved);
    let chips = ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        for t in LibTab::KINDS.into_iter().filter(|t| app.show_podcasts || *t != LibTab::Podcasts) {
            let songs = t == LibTab::Saved;
            let glyph = match t {
                LibTab::Playlists => Some(icon::LIST_MUSIC),
                LibTab::Albums => Some(icon::DISC_3),
                LibTab::Artists => Some(icon::MIC_VOCAL),
                LibTab::Labels => Some(icon::LIBRARY),
                LibTab::Saved => Some(icon::MUSIC),
                LibTab::Podcasts => Some(icon::RADIO),
                _ => None,
            };
            let selected = if songs { song_view } else { tab == t };
            let button = pill(ui, t.label(), glyph, selected);
            if button.clicked() {
                // Songs opens the view it was last on; on one already, that one again.
                picked = Some(if !songs { t } else if song_view { tab } else { last_view });
            }
        }
        // A short line between the two sorts of tab.
        ui.add_space(8.0);
        ui.spacing_mut().item_spacing.x = 18.0;
        let (line, _) = ui.allocate_exact_size(vec2(1.0, crate::preset::active().app.chip_look.height), Sense::hover());
        ui.painter().vline(line.center().x, line.center().y - 9.0..=line.center().y + 9.0, egui::Stroke::new(1.0, theme::glass(0.14)));
        for t in LibTab::PLACES {
            if widgets::text_tab(ui, t.label(), None, tab == t).clicked() {
                picked = Some(t);
            }
        }
        ui.min_rect()
    });
    let used = chips.inner;
    let one_row = used.height() <= crate::preset::active().app.chip_look.height + 1.0;
    (picked, one_row.then(|| Rect::from_min_max(pos2(used.right(), used.top()), pos2(ui.max_rect().right(), used.bottom()))))
}

fn library(app: &mut App, ui: &mut Ui, tab: LibTab, now: f64) {
    if super::comet::titles(app) {
        super::comet::mark(ui, super::comet::Mark::Library, tr!("nav-library"), 52.0);
    } else {
        page_title(ui, tr!("nav-library"));
    }
    ui.add_space(12.0);
    let (mut picked, beside) = library_tabs(app, ui, tab);
    // The grid's buttons go beside the tabs where the row has room for them, else under it.
    let tools_w = SORT_W
        + match tab {
            LibTab::Playlists => widgets::pill_width(ui, crate::tr!("ui-new-playlist"), None) + 10.0,
            LibTab::Albums => widgets::pill_width(ui, crate::tr!("album-list-new"), Some(icon::PLUS)) + widgets::pill_width(ui, crate::tr!("album-list-new-smart"), Some(icon::SPARKLES)) + 20.0,
            _ => 0.0,
        };
    let beside = beside.filter(|r| r.width() >= tools_w + 24.0);
    if LibTab::SONG_VIEWS.contains(&tab) {
        ui.ctx().data_mut(|d| d.insert_temp(song_view_id(), tab));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            // How many liked songs still wait for a playlist: what To sort is for.
            let waiting = app.waiting_to_sort(now);
            for t in LibTab::SONG_VIEWS {
                let count = waiting.filter(|n| *n > 0 && t == LibTab::ToSort);
                if widgets::text_tab(ui, song_view_label(t), count, tab == t).clicked() {
                    picked = Some(t);
                }
            }
        });
    }
    if let Some(t) = picked {
        // Tabs swap in place (no history entry); the current one refreshes.
        if tab == t {
            app.refresh();
        } else {
            app.page = Page::Library(t);
            app.page_loaded();
        }
    }
    ui.add_space(12.0);
    if tab == LibTab::Labels {
        if app.saved_labels.is_empty() {
            ui.label(RichText::new(tr!("labels-follow-hint")).color(theme::text_dim()));
        }
        let mut visible = Vec::new();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(12., 12.);
            for hit in &app.saved_labels {
                if label_card(ui, hit, app.label_pages.get(&hit.id).map(|p| p.as_ref()), &mut app.actions, true)
                    && !app.label_pages.contains_key(&hit.id) && !app.label_errors.contains(&hit.id) && !app.label_pending.contains(&hit.id)
                {
                    visible.push(hit.id.clone());
                }
            }
        });
        if app.label_pending.len() < 2 && let Some(id) = visible.first() {
            app.request_label(id, false, false);
        }
        return;
    }
    // Downloads and smart playlists are on this computer.
    let local_playlists = !app.logged_in && tab == LibTab::Playlists && !app.smart_ui.playlists.is_empty();
    // Album lists are on this computer too.
    let local_albums = !app.logged_in && tab == LibTab::Albums && !app.album_ui.lists.is_empty();
    let local_playlists = local_playlists || local_albums;
    if !app.logged_in && tab != LibTab::Downloads && !local_playlists {
        ui.add_space(10.0);
        widgets::note(ui, crate::tr!("nav-library-sign-in"), egui::TextStyle::Body.resolve(ui.style()), theme::text_dim());
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if pill(ui, crate::tr!("settings-sign-in-with-google"), Some(icon::CIRCLE_USER), true).clicked() {
                app.start_sign_in(ui.ctx());
            }
            // The Uploader stages files until sign-in.
            if tab == LibTab::Uploads && pill(ui, crate::tr!("uploader-nav"), None, false).clicked() {
                app.actions.push(Action::Go(Page::Uploader));
            }
        });
        return;
    }
    let rows = Rows::new(app, now);
    let plain = |_: usize, _: &Track| None;
    match tab {
        LibTab::History => {
            if app.history.is_none() {
                placeholder(app, ui, now, 1, 48.0);
                return;
            }
            let Some(h) = &app.history else { return };
            ui.horizontal(|ui| find_box_right(ui, &mut app.find, &mut app.selection, &app.page, h));
            ui.add_space(8.0);
            list(ui, &rows, &app.liked, h, true, plain, ListCtx { sel: &mut app.selection, find: &mut app.find, drag: &mut app.row_drag, movable: false, page: &app.page, own: false }, &mut app.actions);
        }
        LibTab::Uploads => {
            ui.horizontal(|ui| {
                if pill(ui, crate::tr!("nav-upload-music"), Some(icon::UPLOAD), true).clicked() {
                    app.pick_uploads(ui.ctx());
                }
                if pill(ui, crate::tr!("uploader-nav"), None, false).clicked() {
                    app.actions.push(Action::Go(Page::Uploader));
                }
                if app.uploads.as_ref().is_some_and(|u| !u.is_empty()) && pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() {
                    app.actions.push(Action::Shuffle(app.uploads.clone().unwrap_or_default()));
                }
                if let Some(up) = &app.uploads {
                    find_box_right(ui, &mut app.find, &mut app.selection, &app.page, up);
                }
            });
            ui.add_space(6.0);
            ui.label(RichText::new(crate::tr!("nav-upload-drop")).font(theme::regular(13.0)).color(theme::text_dim()));
            ui.add_space(12.0);
            if app.uploads.is_none() {
                placeholder(app, ui, now, 1, 48.0);
                return;
            }
            let Some(up) = &app.uploads else { return };
            if up.is_empty() {
                ui.add_space(20.0);
                ui.label(RichText::new(crate::tr!("nav-no-uploads")).color(theme::text_dim()));
            }
            list(ui, &rows, &app.liked, up, true, plain, ListCtx { sel: &mut app.selection, find: &mut app.find, drag: &mut app.row_drag, movable: false, page: &app.page, own: false }, &mut app.actions);
        }
        LibTab::Downloads => {
            if super::offline_playlists::draw(app, ui, &rows) {
                return;
            }
            let Some(songs) = &app.downloads else { return };
            ui.horizontal(|ui| {
                if !songs.is_empty() {
                    if pill(ui, crate::tr!("ui-play"), Some(icon::PLAY), true).clicked() {
                        app.actions.push(play_all(ui.ctx(), &app.find, &app.page, songs));
                    }
                    if pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() {
                        app.actions.push(Action::Shuffle(songs.clone()));
                    }
                }
                if pill(ui, crate::tr!("nav-open-folder"), Some(icon::FOLDER_OPEN), false).clicked() {
                    crate::downloads::open_folder();
                }
                if !songs.is_empty() {
                    select_pill(ui, &mut app.selection, &app.page);
                    find_box_right(ui, &mut app.find, &mut app.selection, &app.page, songs);
                }
            });
            // Side by side, as many to a line as fit at 280 wide or more.
            let mut cancel = None;
            let (gap, full) = (8.0, ui.available_width());
            let cols = (((full + gap) / (280.0 + gap)).floor() as usize).max(1);
            let w = (full - gap * (cols - 1) as f32) / cols as f32;
            for line in app.download_runs.chunks(cols) {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for r in line {
                        if download_run(ui, r, run_thumbs(app, &r.key), w) {
                            cancel = Some(r.key.clone());
                        }
                    }
                });
            }
            if let Some(key) = cancel {
                app.actions.push(Action::CancelDownload(key));
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new(crate::tr!("nav-offline-downloads"))
                    .font(theme::regular(13.0))
                    .color(theme::text_dim()),
            );
            ui.add_space(12.0);
            if songs.is_empty() {
                ui.add_space(20.0);
                ui.label(RichText::new(crate::tr!("nav-no-downloads")).color(theme::text_dim()));
                return;
            }
            list(ui, &rows, &app.liked, songs, true, plain, ListCtx { sel: &mut app.selection, find: &mut app.find, drag: &mut app.row_drag, movable: false, page: &app.page, own: false }, &mut app.actions);
        }
        LibTab::ToSort => super::suggest::page(app, ui, now),
        // Liked Music, and the songs saved to the library: kept like any playlist.
        LibTab::Songs | LibTab::Saved => {
            let id = if tab == LibTab::Songs { super::LIKED_MUSIC } else { super::LIBRARY_SONGS };
            if app.opened(id).is_none() {
                placeholder(app, ui, now, 1, 48.0);
                return;
            }
            let more = app.receiving(id);
            let Some(o) = app.lists.get(id) else { return };
            app.find.hold(&app.page, !o.complete);
            let liked = &o.c.tracks;
            if liked.is_empty() && o.complete {
                ui.add_space(20.0);
                ui.label(RichText::new(crate::tr!("nav-empty")).color(theme::text_dim()));
            }
            if !liked.is_empty() {
                ui.horizontal(|ui| {
                    if pill(ui, crate::tr!("ui-play"), Some(icon::PLAY), true).clicked() {
                        app.actions.push(play_all(ui.ctx(), &app.find, &app.page, liked));
                    }
                    if pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() {
                        app.actions.push(Action::Shuffle(liked.clone()));
                    }
                    select_pill(ui, &mut app.selection, &app.page);
                    find_box_right(ui, &mut app.find, &mut app.selection, &app.page, liked);
                });
                ui.add_space(10.0);
            }
            list(ui, &rows, &app.liked, liked, true, plain, ListCtx { sel: &mut app.selection, find: &mut app.find, drag: &mut app.row_drag, movable: false, page: &app.page, own: false }, &mut app.actions);
            if more {
                widgets::skeleton_rows(ui, now, 3);
            }
        }
        _ => {
            if app.library.is_none() && !local_playlists {
                placeholder(app, ui, now, 2, CARD);
                return;
            }
            // Smart playlists with the others, standing for their copies.
            let lib = app.library.as_ref().filter(|_| app.logged_in);
            let with_smart;
            let cards: &[Card] = match tab {
                LibTab::Playlists => {
                    with_smart = app.smart_ui.library_cards(lib.map_or(&[][..], |lib| &lib.playlists));
                    &with_smart
                }
                LibTab::Albums => lib.map_or(&[], |lib| &lib.albums),
                LibTab::Artists => lib.map_or(&[], |lib| &lib.artists),
                LibTab::Podcasts => lib.map_or(&[], |lib| &lib.podcasts),
                LibTab::Songs | LibTab::Saved | LibTab::ToSort | LibTab::History | LibTab::Uploads | LibTab::Downloads | LibTab::Labels => unreachable!(),
            };
            let page = &app.page;
            let (find, acts) = (&mut app.find, &mut app.actions);
            let mut new_playlist = |ui: &mut Ui| {
                if tab == LibTab::Playlists && pill(ui, crate::tr!("ui-new-playlist"), None, false).clicked() {
                    acts.push(Action::NewPlaylist(Vec::new()));
                }
                // Laid out right to left beside the tabs: the smart one goes last.
                if tab == LibTab::Albums {
                    let (first, second) = if ui.layout().prefer_right_to_left() { (true, false) } else { (false, true) };
                    for smart in [first, second] {
                        let (label, glyph) = if smart { (crate::tr!("album-list-new-smart"), icon::SPARKLES) } else { (crate::tr!("album-list-new"), icon::PLUS) };
                        if pill(ui, label, Some(glyph), false).clicked() {
                            acts.push(Action::NewAlbumList { smart, albums: Vec::new() });
                        }
                    }
                }
            };
            if let Some(row) = beside {
                // Pills are a little taller than the tabs they share the row with.
                let mut tools = ui.new_child(egui::UiBuilder::new().max_rect(row.expand2(vec2(0.0, 4.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
                tools.spacing_mut().item_spacing.x = 10.0;
                new_playlist(&mut tools);
                if !cards.is_empty() {
                    sort_pill(&mut tools, find, page);
                }
                ui.add_space(4.0);
            } else {
                ui.horizontal(|ui| {
                    new_playlist(ui);
                    if !cards.is_empty() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| sort_pill(ui, find, page));
                    }
                });
                ui.add_space(14.0);
            }
            let pinned = (tab == LibTab::Playlists).then_some(app.pinned.as_slice());
            let order = super::collections::pinned_first(pinned.unwrap_or_default(), cards, app.find.cards(page, cards));
            if tab == LibTab::Albums {
                super::album_lists::library_section(&app.album_ui, ui, &mut app.actions);
                if !app.logged_in {
                    widgets::note(ui, crate::tr!("nav-library-sign-in"), egui::TextStyle::Body.resolve(ui.style()), theme::text_dim());
                }
                super::album_lists::album_cards(&app.album_ui, ui, cards, &order, &mut app.actions);
                return;
            }
            library_cards(ui, cards, &order, pinned, &mut app.actions);
        }
    }
}

/// An album's star rating, as five stars the height of a pill: the pointer on one lights
/// it and those before it. Returns the star clicked (1-5).
fn album_stars(ui: &mut Ui, stars: u8) -> Option<u8> {
    const STEP: f32 = 26.0;
    let (rect, _) = ui.allocate_exact_size(vec2(STEP * 5.0 + 8.0, 38.0), Sense::hover());
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    let mut hovered = None;
    let mut clicked = None;
    let mut resps = Vec::new();
    for i in 1..=5u8 {
        let center = pos2(rect.left() + 4.0 + STEP * (f32::from(i) - 0.5), rect.center().y);
        let name = if i == stars { tr!("album-rating-clear").to_owned() } else { tr!("album-rate", stars = i) };
        let resp = widgets::named(ui.interact(Rect::from_center_size(center, Vec2::splat(STEP)), ui.scope_id().with(("album-star", i)), Sense::click()), &name)
            .on_hover_text(&name)
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.hovered() {
            hovered = Some(i);
        }
        if resp.clicked() {
            clicked = Some(i);
        }
        resps.push((center, resp));
    }
    for (i, (center, resp)) in (1..=5u8).zip(resps) {
        let lit = hovered.map_or(i <= stars, |h| i <= h);
        let points = super::ratings::star_points(center, 9.5, 5, 0.45);
        if lit {
            let ink = if hovered.is_some() && i > stars { theme::with_alpha(accent, 0.6) } else { accent };
            ui.painter().add(super::ratings::star_mesh(center, 9.5, 5, 0.45, ink));
        } else {
            ui.painter().add(egui::Shape::closed_line(points, egui::Stroke::new(1.4, theme::text_dim())));
        }
        widgets::focus_ring(ui, &resp, Rect::from_center_size(center, Vec2::splat(STEP - 2.0)), 6.0);
    }
    clicked
}

/// A smart playlist's songs, listed as any playlist's are.
pub(super) fn song_list(app: &mut App, ui: &mut Ui, tracks: &[Track], now: f64) {
    let rows = Rows::new(app, now);
    list(ui, &rows, &app.liked, tracks, true, |_, _| None, ListCtx { sel: &mut app.selection, find: &mut app.find, drag: &mut app.row_drag, movable: false, page: &app.page, own: false }, &mut app.actions);
}

// ------------------------------------------------------------------ settings

/// Settings' categories, listed in groups down the side of its sheet.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum SettingsTab {
    Playback,
    Sound,
    Equalizer,
    Lyrics,
    Videos,
    Content,
    Themes,
    Appearance,
    Mini,
    AppIcon,
    #[default]
    Account,
    Connections,
    Devices,
    Discord,
    General,
    Downloads,
    Shortcuts,
    Advanced,
    About,
}

/// What a category's row shows beside its name: one of the icon font's glyphs, or a Lucide
/// outline the font hasn't got.
enum TabIcon {
    Glyph(char),
    Path(&'static str),
}

/// Lucide 0.460's outlines (ISC, as the icon font), as path data in its 24-unit box.
mod tab_icons {
    pub const SLIDERS: &str = "M4 21v-7M4 10V3M12 21v-9M12 8V3M20 21v-5M20 12V3M2 14h4M10 8h4M18 16h4";
    pub const CLAPPERBOARD: &str = "M20.2 6 3 11l-.9-2.4c-.3-1.1.3-2.2 1.3-2.5l13.5-4c1.1-.3 2.2.3 2.5 1.3ZM6.2 5.3l3.1 3.9M12.4 3.4l3.1 4M3 11h18v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z";
    pub const SHIELD: &str = "M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z";
    pub const PALETTE: &str = "M12 2C6.5 2 2 6.5 2 12s4.5 10 10 10c.926 0 1.648-.746 1.648-1.688 0-.437-.18-.835-.437-1.125-.29-.289-.438-.652-.438-1.125a1.64 1.64 0 0 1 1.668-1.668h1.996c3.051 0 5.555-2.503 5.555-5.554C21.965 6.012 17.461 2 12 2zM13 6.5a.5.5 0 1 0 1 0a.5.5 0 1 0-1 0M17 10.5a.5.5 0 1 0 1 0a.5.5 0 1 0-1 0M8 7.5a.5.5 0 1 0 1 0a.5.5 0 1 0-1 0M6 12.5a.5.5 0 1 0 1 0a.5.5 0 1 0-1 0";
    pub const PAINTBRUSH: &str = "M14.622 17.897l-10.68-2.913M18.376 2.622a1 1 0 1 1 3.002 3.002L17.36 9.643a.5.5 0 0 0 0 .707l.944.944a2.41 2.41 0 0 1 0 3.408l-.944.944a.5.5 0 0 1-.707 0L8.354 7.348a.5.5 0 0 1 0-.707l.944-.944a2.41 2.41 0 0 1 3.408 0l.944.944a.5.5 0 0 0 .707 0zM9 8c-1.804 2.71-3.97 3.46-6.583 3.948a.507.507 0 0 0-.302.819l7.32 8.883a1 1 0 0 0 1.185.204C12.735 20.405 16 16.792 16 15";
    pub const IMAGE: &str = "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM7 9a2 2 0 1 0 4 0a2 2 0 1 0-4 0M21 15l-3.086-3.086a2 2 0 0 0-2.828 0L6 21";
    pub const GAMEPAD: &str = "M6 11h4M8 9v4M15 12h.01M18 10h.01M17.32 5H6.68a4 4 0 0 0-3.978 3.59c-.006.052-.01.101-.017.152C2.604 9.416 2 14.456 2 16a3 3 0 0 0 3 3c1 0 1.5-.5 2-1l1.414-1.414A2 2 0 0 1 9.828 16h4.344a2 2 0 0 1 1.414.586L17 18c.5.5 1 1 2 1a3 3 0 0 0 3-3c0-1.545-.604-6.584-.685-7.258-.007-.05-.011-.1-.017-.151A4 4 0 0 0 17.32 5z";
    pub const KEYBOARD: &str = "M10 8h.01M12 12h.01M14 8h.01M16 12h.01M18 8h.01M6 8h.01M7 16h10M8 12h.01M4 4h16a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2z";
    pub const WRENCH: &str = "M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z";
    pub const INFO: &str = "M2 12a10 10 0 1 0 20 0a10 10 0 1 0-20 0M12 16v-4M12 8h.01";
}

impl SettingsTab {
    /// In the order they're listed.
    pub(super) const ALL: [Self; if cfg!(target_os = "macos") { 19 } else { 18 }] = [
        Self::Playback,
        Self::Sound,
        Self::Equalizer,
        Self::Lyrics,
        Self::Videos,
        Self::Content,
        Self::Themes,
        Self::Appearance,
        Self::Mini,
        Self::AppIcon,
        Self::Account,
        Self::Connections,
        #[cfg(target_os = "macos")]
        Self::Devices,
        Self::Discord,
        Self::General,
        Self::Downloads,
        Self::Shortcuts,
        Self::Advanced,
        Self::About,
    ];

    /// The categories under their group's heading.
    fn groups() -> [(&'static str, &'static [Self]); 4] {
        use SettingsTab::*;
        [
            (tr!("settings-group-listening"), &[Playback, Sound, Equalizer, Lyrics, Videos, Content]),
            (tr!("settings-group-look"), &[Themes, Appearance, Mini, AppIcon]),
            (tr!("settings-group-accounts"), &[Account, Connections, #[cfg(target_os = "macos")] Devices, Discord]),
            (tr!("settings-group-app"), &[General, Downloads, Shortcuts, Advanced, About]),
        ]
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Playback => tr!("settings-playback"),
            Self::Sound => tr!("settings-sound"),
            Self::Equalizer => tr!("settings-equalizer"),
            Self::Lyrics => tr!("settings-lyrics"),
            Self::Videos => tr!("settings-music-videos"),
            Self::Content => tr!("settings-content-and-ratings"),
            Self::Themes => tr!("settings-themes"),
            Self::Appearance => tr!("settings-appearance"),
            Self::Mini => tr!("settings-mini-player"),
            Self::AppIcon => tr!("settings-app-icon"),
            Self::Account => tr!("settings-account"),
            Self::Connections => tr!("settings-connections"),
            Self::Devices => tr!("handoff-devices"),
            // A name, as its own section has it.
            Self::Discord => "Discord",
            Self::General => tr!("settings-general"),
            Self::Downloads => tr!("settings-downloads"),
            Self::Shortcuts => tr!("settings-keyboard-shortcuts"),
            Self::Advanced => tr!("settings-advanced"),
            Self::About => tr!("settings-about"),
        }
    }

    fn icon(self) -> TabIcon {
        use TabIcon::{Glyph, Path};
        match self {
            Self::Playback => Glyph(icon::PLAY),
            Self::Sound => Glyph(icon::VOLUME_2),
            Self::Equalizer => Path(tab_icons::SLIDERS),
            Self::Lyrics => Glyph(icon::MIC_VOCAL),
            Self::Videos => Path(tab_icons::CLAPPERBOARD),
            Self::Content => Path(tab_icons::SHIELD),
            Self::Themes => Path(tab_icons::PALETTE),
            Self::Appearance => Path(tab_icons::PAINTBRUSH),
            Self::Mini => Glyph(icon::PICTURE_IN_PICTURE),
            Self::AppIcon => Path(tab_icons::IMAGE),
            Self::Account => Glyph(icon::CIRCLE_USER),
            Self::Connections => Glyph(icon::LINK),
            Self::Devices => Glyph(icon::MONITOR_SPEAKER),
            Self::Discord => Path(tab_icons::GAMEPAD),
            Self::General => Glyph(icon::SETTINGS),
            Self::Downloads => Glyph(icon::DOWNLOAD),
            Self::Shortcuts => Path(tab_icons::KEYBOARD),
            Self::Advanced => Path(tab_icons::WRENCH),
            Self::About => Path(tab_icons::INFO),
        }
    }

    fn paint_icon(self, ui: &Ui, center: egui::Pos2, size: f32, color: Color32) {
        match self.icon() {
            TabIcon::Glyph(g) => widgets::icon_at(ui, center, g, size, color),
            TabIcon::Path(d) => super::vector::lucide(ui, d, center, size, color),
        }
    }
}

/// What Settings' search box is looking for, for the frame being drawn. Only Settings
/// sets it, so the rows and cards other pages borrow stay as they are.
#[derive(Default)]
struct SettingsFilter {
    words: Vec<String>,
    /// The section and category being drawn, which count as part of each row's text.
    section: String,
    tab: &'static str,
    /// What's shown so far, in this section and on the whole page.
    in_section: usize,
    total: usize,
}

thread_local! {
    static FILTER: RefCell<SettingsFilter> = RefCell::default();
}

/// Every word is in `text` or the name of its section, as it's spelt there or in either
/// spelling. As spelt, so a word half typed ("colou") still finds "colours". `words` are
/// lowercase.
fn words_match(words: &[String], section: &str, text: &str) -> bool {
    words_in(words, section, text, false)
}

/// [`words_match`] for a theme's card. Its description is prose, which has a short word
/// inside a longer one often ("mini" in "Minimal"), so there a short word must be a
/// whole one.
fn theme_match(words: &[String], section: &str, text: &str) -> bool {
    words_in(words, section, text, true)
}

fn words_in(words: &[String], section: &str, text: &str, whole: bool) -> bool {
    let (section, text) = (section.to_lowercase(), text.to_lowercase());
    let (section_one, text_one) = (one_spelling(&section), one_spelling(&text));
    words.iter().enumerate().all(|(i, w)| {
        let (one, last) = (one_spelling(w), i + 1 == words.len());
        let found = |s: &&String, w: &str| if whole { word_in(s, w, last) } else { s.contains(w) };
        [&section, &text].iter().any(|s| found(s, w)) || [&section_one, &text_one].iter().any(|s| found(s, &one))
    })
}

/// Whether `w` is in `s`, a short word as a whole one there, or with an "s", unless it's
/// the `last` word, which may be half typed: then as the start of one.
fn word_in(s: &str, w: &str, last: bool) -> bool {
    if w.len() > 4 || !w.chars().all(|c| c.is_ascii_alphanumeric()) {
        return s.contains(w);
    }
    s.split(|c: char| !c.is_alphanumeric()).any(|t| if last { t.starts_with(w) } else { t == w || t.strip_suffix('s') == Some(w) })
}

/// British and American spellings as one, so "centred" finds "Centered" and "color"
/// finds "Colours".
fn one_spelling(s: &str) -> String {
    s.replace("centred", "centered").replace("centre", "center").replace("colour", "color")
}

pub(super) fn filtering() -> bool {
    FILTER.with_borrow(|f| !f.words.is_empty())
}

/// Whether what's looked for is in `text`, and it isn't counted as shown.
fn filter_hit(text: &str) -> bool {
    FILTER.with_borrow(|f| f.words.is_empty() || words_match(&f.words, &f.section, text))
}

/// Whether something described by `text` is shown. In a search it's counted, and set off
/// from what's above it, as the rows that would have gone between aren't there.
pub(super) fn filter_show(ui: &mut Ui, text: &str) -> bool {
    if !filtering() {
        return true;
    }
    if !filter_hit(text) {
        return false;
    }
    let first = FILTER.with_borrow_mut(|f| {
        f.in_section += 1;
        f.total += 1;
        f.in_section == 1
    });
    if !first {
        divider_line(ui);
    }
    true
}

/// A window narrower than this has Settings fill it, its categories a page of their own.
const SETTINGS_NARROW: f32 = 860.0;
/// The sheet's largest size, for a big monitor.
const SETTINGS_MAX: Vec2 = vec2(1180.0, 860.0);
const SETTINGS_NAV: f32 = 236.0;
const SETTINGS_HEAD: f32 = 56.0;
const SETTINGS_COLUMN: f32 = 760.0;
const SETTINGS_SEARCH_H: f32 = 34.0;

/// Settings, as a sheet over the app: its categories down the side and the one picked
/// beside them. `region`: the window above the player bar, which stays usable under it.
pub(super) fn settings_sheet(app: &mut App, ctx: &egui::Context, region: Rect) {
    // Faded linearly: eased, it would hang on screen most of the way out.
    let e = theme::anim_bool_linear(ctx, "settings-sheet", app.settings_open, 0.16);
    if e <= 0.001 {
        // Opened again, a narrow window starts at the list of categories.
        app.settings_page = false;
        return;
    }
    let words: Vec<String> = app.settings_query.to_lowercase().split_whitespace().map(str::to_owned).collect();
    FILTER.set(SettingsFilter { words, ..Default::default() });
    let narrow = region.width() < SETTINGS_NARROW;
    // Clear of the window's own buttons, which stay over it.
    let top = if super::titlebar::custom() || cfg!(target_os = "macos") { 44.0 } else { 16.0 };
    let sheet = if narrow {
        region.with_min_y(region.top() + top)
    } else {
        let room = Rect::from_min_max(pos2(region.left() + 32.0, region.top() + top), pos2(region.right() - 32.0, region.bottom() - 20.0));
        Rect::from_center_size(room.center(), room.size().min(SETTINGS_MAX))
    };
    let sheet = sheet.translate(vec2(0.0, (1.0 - theme::ease_out(e)) * 14.0));
    // Over the queue, when it floats over the page too.
    ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, egui::Id::unique("settings-sheet")));
    egui::Area::new(egui::Id::unique("settings-sheet")).order(egui::Order::Middle).fixed_pos(region.min).constrain(false).show(ctx, |ui| {
        ui.set_clip_rect(region);
        // The app shows through, dimmed, and a click on it closes Settings.
        let scrim = ui.allocate_rect(region, Sense::click());
        ui.painter().rect_filled(region, 0.0, theme::shade(0.45 * e));
        super::titlebar::drag_area(ui, Rect::from_min_size(region.min, vec2(region.width(), top)), "settings-scrim");
        ui.multiply_opacity(e);
        let frame = super::notes::surface();
        let [r, g, b, _] = frame.fill.to_srgba_unmultiplied();
        let radius = if narrow { egui::CornerRadius { nw: frame.corner_radius.nw, ne: frame.corner_radius.ne, sw: 0, se: 0 } } else { frame.corner_radius };
        let frame = frame.fill(Color32::from_rgb(r, g, b)).corner_radius(radius);
        ui.painter().add(if narrow { frame.shadow(egui::epaint::Shadow::NONE) } else { frame }.paint(sheet));
        // Clicks on the sheet are its own.
        ui.interact(sheet, ui.scope_id().with("sheet"), Sense::click());
        let line = egui::Stroke::new(1.0, theme::glass(0.07));
        if narrow {
            settings_header(app, ui, Rect::from_min_size(sheet.min, vec2(sheet.width(), SETTINGS_HEAD)), true);
            ui.painter().hline(sheet.x_range(), sheet.top() + SETTINGS_HEAD, line);
            let below = sheet.with_min_y(sheet.top() + SETTINGS_HEAD + 1.0);
            if app.settings_page && !filtering() {
                settings_body(app, ui, below);
            } else {
                let mut search = ui.new_child(egui::UiBuilder::new().max_rect(below.shrink2(vec2(16.0, 12.0))).layout(egui::Layout::top_down(egui::Align::Min)));
                settings_search(app, &mut search);
                let rest = below.with_min_y(search.min_rect().bottom() + 6.0);
                if filtering() {
                    settings_body(app, ui, rest);
                } else {
                    settings_nav(app, &mut ui.new_child(egui::UiBuilder::new().max_rect(rest.shrink2(vec2(10.0, 0.0)))), true);
                }
            }
        } else {
            let nav = sheet.with_max_x(sheet.left() + SETTINGS_NAV);
            let rr = egui::CornerRadius { nw: radius.nw, sw: radius.sw, ne: 0, se: 0 };
            ui.painter().rect_filled(nav, rr, theme::glass(0.03));
            ui.painter().vline(nav.right(), nav.y_range(), line);
            let mut side = ui.new_child(egui::UiBuilder::new().max_rect(nav.shrink2(vec2(12.0, 14.0))).layout(egui::Layout::top_down(egui::Align::Min)));
            settings_search(app, &mut side);
            side.add_space(6.0);
            settings_nav(app, &mut side, false);
            let main = sheet.with_min_x(nav.right() + 1.0);
            settings_header(app, ui, Rect::from_min_size(main.min, vec2(main.width(), SETTINGS_HEAD)), false);
            ui.painter().hline(main.x_range(), main.top() + SETTINGS_HEAD, line);
            settings_body(app, ui, main.with_min_y(main.top() + SETTINGS_HEAD + 1.0));
        }
        if scrim.clicked() {
            app.settings_open = false;
        }
    });
    FILTER.take();
}

/// Above what's on show: where it is, and what closes it. A restart that settings changed
/// here are waiting on is a button in it, so nothing on the page moves for it.
fn settings_header(app: &mut App, ui: &mut Ui, rect: Rect, narrow: bool) {
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(if narrow { 10.0 } else { 24.0 }, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let page = if filtering() { tr!("settings-search-results") } else { app.settings_tab.label() };
    if !narrow {
        row.label(RichText::new(tr!("settings-title")).font(theme::regular(14.5)).color(theme::text_dim()));
        widgets::icon_at(&row, pos2(row.cursor().left() + 11.0, rect.center().y), icon::CHEVRON_RIGHT, 14.0, theme::text_faint());
        row.add_space(22.0);
        row.label(RichText::new(page).font(theme::semibold(14.5)).color(theme::text()));
    } else if app.settings_page && !filtering() {
        if widgets::icon_button(&mut row, icon::CHEVRON_LEFT, 18.0, crate::tr!("nav-back"), false).clicked() {
            app.settings_page = false;
        }
        row.label(RichText::new(page).font(theme::bold(17.0)).color(theme::text()));
    } else {
        row.add_space(6.0);
        row.label(RichText::new(tr!("settings-title")).font(theme::bold(19.0)).color(theme::text()));
    }
    row.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if widgets::icon_button(ui, icon::X, 16.0, crate::tr!("ui-close"), false).clicked() {
            app.settings_open = false;
        }
        let why = restart_reasons(app);
        if !why.is_empty() {
            ui.add_space(6.0);
            if pill(ui, tr!("settings-restart-to-apply"), None, true).on_hover_text(why.join("\n\n")).clicked() {
                app.restart(ui.ctx());
            }
        }
    });
}

/// What's been changed that only takes effect from the next start, as each one says it.
fn restart_reasons(app: &App) -> Vec<&'static str> {
    use super::mini;
    use crate::renderer::{self, Renderer};
    let dir = app.backend.data_dir();
    let opengl = renderer::active() == Renderer::OpenGl;
    let mut why = Vec::new();
    if crate::i18n::resolve(app.language.as_deref()) != crate::i18n::current() {
        why.push(tr!("settings-language-restart-desc"));
    }
    // A Wayland window can only be minimized, and can't bring itself back: from the next
    // start the app opens an X11 window instead while this is on.
    if app.close_to_tray && crate::wayland_window() {
        why.push(tr!("settings-close-to-tray-restart-desc"));
    }
    if cfg!(target_os = "linux") && super::titlebar::Choice::load(dir).own_here() != super::titlebar::custom() && std::env::var_os("YTM_NATIVE_TITLEBAR").is_none() {
        why.push(tr!("settings-title-bar-restart-desc"));
    }
    if app.wgpu_renderer != (renderer::active() == Renderer::Wgpu) {
        why.push(tr!("settings-renderer-restart-desc"));
    }
    #[cfg(windows)]
    if app.disable_rtss != crate::rtss::active() {
        why.push(tr!("settings-rtss-restart-desc"));
    }
    // The window type follows from the next start (Close to tray's covers it on).
    if crate::wayland_session() && app.mini_x11 == crate::wayland_window() && !app.close_to_tray {
        why.push(tr!("settings-keep-on-top-wayland-restart-desc"));
    }
    if opengl && mini::pill_saved(dir) != mini::pill_active() {
        why.push(tr!("settings-pill-mini-player-restart-desc"));
    }
    if opengl && crate::backdrop::supported() && crate::backdrop::load(dir) != crate::backdrop::active() {
        why.push(tr!("settings-window-material-restart-desc"));
    }
    if app.proxy_saved != *crate::proxy::active() {
        why.push(tr!("settings-proxy-restart-desc"));
    }
    why
}

/// The settings on show, in a column down the middle of `rect`; in a search, every one
/// that matches.
fn settings_body(app: &mut App, ui: &mut Ui, rect: Rect) {
    let mut area = egui::ScrollArea::vertical().id_salt(("settings", if filtering() { None } else { Some(app.settings_tab.label()) })).auto_shrink(false);
    // Dev hook: YTM_SCROLL=<px> pins the page scroll, for screenshots of lower sections.
    if let Some(y) = super::dev_var("YTM_SCROLL").and_then(|v| v.parse::<f32>().ok()) {
        area = area.vertical_scroll_offset(y);
    }
    let mut column = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Min)));
    column.set_clip_rect(rect.intersect(ui.clip_rect()));
    area.show_viewport(&mut column, |ui, viewport| {
        let w = ui.available_width();
        let col = (w - 48.0).clamp(0.0, SETTINGS_COLUMN);
        let side = ((w - col) / 2.0).min(127.0) as i8;
        egui::Frame::new().inner_margin(egui::Margin { left: side, right: side, top: 0, bottom: 0 }).show(ui, |ui| {
            ui.set_width(col);
            let pairing = super::handoff::pairing_above_settings(app, ui);
            if filtering() {
                for tab in SettingsTab::ALL {
                    FILTER.with_borrow_mut(|f| f.tab = tab.label());
                    settings_tab(app, ui, tab);
                }
                if !pairing && FILTER.with_borrow(|f| f.total == 0) {
                    ui.add_space(40.0);
                    ui.label(RichText::new(tr!("settings-no-match", query = app.settings_query.trim())).font(theme::regular(14.0)).color(theme::text_dim()));
                }
            } else {
                FILTER.with_borrow_mut(|f| f.tab = app.settings_tab.label());
                settings_tab(app, ui, app.settings_tab);
            }
            ui.add_space(32.0);
        });
        // A search's results follow what's typed.
        if !filtering() {
            // The space the room's own spacing takes counts too: a short page doesn't scroll.
            let h = ui.min_rect().height() + ui.spacing().item_spacing.y;
            let room = settle_room(ui.ctx(), viewport.bottom() - h, (viewport.height() - h).max(0.0), h);
            if room > 0.0 {
                ui.add_space(room);
            }
        }
    });
}

/// Empty room under the settings, `h` tall now, when a section folds away (Discord's,
/// switched off) while scrolled down: while the page shrinks, all the room it takes to
/// stay where it's scrolled to (`needed`), so the section folds up under the pointer
/// rather than pull the page down; then less and less, so the page glides to its end.
/// `fill`: what only fills out a page shorter than the window, which moves nothing, so
/// it isn't part of the glide.
fn settle_room(ctx: &egui::Context, needed: f32, fill: f32, h: f32) -> f32 {
    #[derive(Clone, Copy, Default)]
    struct Settle {
        h: f32,
        /// The room that keeps the page where it was, past `fill`.
        scroll: f32,
        since: f64,
    }
    const SECS: f64 = 0.45;
    let id = egui::Id::unique("settings-settle");
    let now = ctx.input(|i| i.time);
    let mut s = ctx.data(|d| d.get_temp::<Settle>(id)).unwrap_or_default();
    let needed = needed.max(0.0);
    if h < s.h - 0.5 {
        s.scroll = (needed - fill).max(0.0);
        s.since = now;
    }
    s.h = h;
    ctx.data_mut(|d| d.insert_temp(id, s));
    let t = ((now - s.since) / theme::secs(SECS)) as f32;
    // Scrolling back up meanwhile gives it back sooner.
    let room = (fill + s.scroll * (1.0 - theme::ease_in_out(t.clamp(0.0, 1.0)))).min(needed);
    if t < 1.0 && s.scroll > 0.0 {
        ctx.request_repaint();
    }
    room
}

/// Picking a category ends a search: it's where you were looking to go.
fn settings_open(app: &mut App, tab: SettingsTab) {
    app.settings_tab = tab;
    app.settings_query.clear();
    app.settings_page = true;
}

fn settings_tab(app: &mut App, ui: &mut Ui, tab: SettingsTab) {
    match tab {
        SettingsTab::Playback => {
            settings_playback(app, ui);
            settings_tempo(app, ui);
        }
        SettingsTab::Sound => settings_sound(app, ui),
        SettingsTab::Equalizer => settings_equalizer(app, ui),
        SettingsTab::Lyrics => settings_lyrics(app, ui),
        SettingsTab::Videos => settings_videos(app, ui),
        SettingsTab::Content => settings_content(app, ui),
        SettingsTab::Themes => settings_themes(app, ui),
        SettingsTab::Appearance => settings_appearance(app, ui),
        SettingsTab::Mini => settings_mini(app, ui),
        SettingsTab::AppIcon => settings_app_icon(app, ui),
        SettingsTab::Account => settings_account(app, ui),
        SettingsTab::Connections => {
            settings_connections(app, ui);
            super::transfer::settings_section(app, ui);
        }
        SettingsTab::Devices => super::handoff::settings(app, ui),
        SettingsTab::Discord => super::presence::settings(app, ui),
        SettingsTab::General => {
            settings_language(app, ui);
            settings_song_info(app, ui);
            settings_window(app, ui);
            settings_welcome(app, ui);
        }
        SettingsTab::Downloads => settings_downloads(app, ui),
        SettingsTab::Shortcuts => {
            super::hotkeys::settings_section(app, ui);
            settings_shortcuts(ui);
        }
        SettingsTab::Advanced => {
            settings_advanced(app, ui);
            super::smart_playlists::settings(app, ui);
            settings_section(ui, tr!("settings-network"), None, None, |ui| network(app, ui));
            // Last, as most apps keep it.
            settings_storage(app, ui);
        }
        SettingsTab::About => {
            settings_updates(app, ui);
            settings_about(app, ui);
            if !filtering() {
                settings_sign_off(app, ui);
            }
        }
    }
}

/// The categories under their groups' headings. `chevrons`: a narrow window's list, where
/// each one opens as a page of its own.
fn settings_nav(app: &mut App, ui: &mut Ui, chevrons: bool) {
    let accent = app.accent_color();
    let mut pick = None;
    egui::ScrollArea::vertical().id_salt("settings-nav").auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        for (i, (group, tabs)) in SettingsTab::groups().into_iter().enumerate() {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), if i == 0 { 24.0 } else { 34.0 }), Sense::hover());
            ui.painter().text(pos2(rect.left() + 10.0, rect.bottom() - 7.0), Align2::LEFT_BOTTOM, group, theme::semibold(12.0), theme::text_faint());
            for &tab in tabs {
                let selected = !chevrons && !filtering() && tab == app.settings_tab;
                if settings_nav_row(ui, tab, selected, chevrons, accent).clicked() {
                    pick = Some(tab);
                }
            }
        }
        ui.add_space(10.0);
    });
    if let Some(t) = pick {
        settings_open(app, t);
    }
}

fn settings_nav_row(ui: &mut Ui, tab: SettingsTab, selected: bool, chevron: bool, accent: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), if chevron { 44.0 } else { 32.0 }), Sense::click());
    let resp = named(resp, tab.label()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    let s = theme::anim_bool(ui.ctx(), resp.id.with("s"), selected, 0.15);
    if h + s > 0.0 {
        ui.painter().rect_filled(rect, 8.0, theme::glass(0.05 * h + 0.09 * s));
    }
    let color = theme::lerp_color(theme::text_dim(), theme::text(), h.max(s));
    tab.paint_icon(ui, pos2(rect.left() + 20.0, rect.center().y), 16.0, theme::lerp_color(color, accent, s));
    let label = ui.painter().with_clip_rect(rect.shrink(2.0).intersect(ui.clip_rect()));
    label.text(pos2(rect.left() + 40.0, rect.center().y), Align2::LEFT_CENTER, tab.label(), theme::semibold(13.5), color);
    if chevron {
        widgets::icon_at(ui, pos2(rect.right() - 16.0, rect.center().y), icon::CHEVRON_RIGHT, 15.0, theme::text_faint());
    }
    resp
}

fn settings_search(app: &mut App, ui: &mut Ui) {
    let (rect, field) = ui.allocate_exact_size(vec2(ui.available_width(), SETTINGS_SEARCH_H), Sense::click());
    let field = field.on_hover_cursor(egui::CursorIcon::Text);
    ui.painter().rect_filled(rect, 9.0, theme::glass(0.07));
    widgets::icon_at(ui, pos2(rect.left() + 16.0, rect.center().y), icon::SEARCH, 14.0, theme::text_dim());
    let clearable = !app.settings_query.is_empty();
    let end = rect.right() - if clearable { 32.0 } else { 34.0 };
    let inner = Rect::from_min_max(pos2(rect.left() + 31.0, rect.top() + 3.0), pos2(end, rect.bottom() - 3.0));
    let hint = tr!("settings-search-box");
    let edit = ui.put(
        inner,
        egui::TextEdit::singleline(&mut app.settings_query)
            .id(egui::Id::unique("settings-search"))
            .hint_text(widgets::ui_text(hint, egui::TextStyle::Body.resolve(ui.style()), theme::text_faint()))
            .font(theme::regular(13.5))
            .frame(egui::Frame::NONE)
            .align(Align2::LEFT_CENTER)
            .desired_width(inner.width()),
    ).accessible_name(hint);
    if clearable {
        let x = Rect::from_center_size(pos2(rect.right() - 17.0, rect.center().y), Vec2::splat(24.0));
        let resp = named(ui.interact(x, ui.scope_id().with("settings-clear"), Sense::click()), tr!("settings-clear")).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
        if h > 0.0 {
            ui.painter().circle_filled(x.center(), 12.0, theme::glass(0.10 * h));
        }
        widgets::icon_at(ui, x.center(), icon::X, 13.0, theme::lerp_color(theme::text_dim(), theme::text(), h));
        if resp.clicked() {
            app.settings_query.clear();
            edit.request_focus();
        }
    } else if !edit.has_focus() {
        // `/` goes to the search box, as on the web.
        let key = Rect::from_center_size(pos2(rect.right() - 17.0, rect.center().y), vec2(18.0, 18.0));
        ui.painter().rect_stroke(key, 4.0, egui::Stroke::new(1.0, theme::glass(0.16)), egui::StrokeKind::Inside);
        ui.painter().text(key.center(), Align2::CENTER_CENTER, "/", theme::semibold(11.0), theme::text_faint());
    }
    if field.clicked() || (!ui.ctx().egui_wants_keyboard_input() && ui.input(|i| i.key_pressed(egui::Key::Slash))) {
        edit.request_focus();
    }
    // Esc takes the focus from a text box: it clears this one too.
    if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.settings_query.clear();
    }
}


/// Settings › Account: signing in and out, and which channel to use.
fn settings_account(app: &mut App, ui: &mut Ui) {
    let busy = app.signing_in.load(Ordering::Relaxed);
    let (mut sign_in, mut sign_out) = (false, false);
    // Asked again now and then while Settings shows: a failed ask, or a channel made since.
    let now = ui.input(|i| i.time);
    if app.logged_in && app.channels_asked.is_none_or(|at| now - at > 60.0) {
        app.channels_asked = Some(now);
        app.backend.request(crate::backend::Req::Channels);
    }
    settings_section(ui, tr!("settings-account"), None, None, |ui| {
        if app.logged_in {
            let name = app.account_name.clone().unwrap_or_else(|| "YouTube Music".to_owned());
            let desc = if cfg!(windows) { tr!("settings-signed-in-desc") } else { tr!("settings-signed-in-desc-system") };
            setting_row(ui, &name, Some(desc), |ui| {
                sign_out = pill(ui, tr!("settings-sign-out"), Some(icon::LOG_OUT), false).clicked();
            });
            // Also with one, when the one in use isn't it (a brand channel since deleted).
            if app.channels.as_ref().is_some_and(|c| c.list.len() > 1 || !c.list.iter().any(|l| l.page_id == c.current)) {
                divider(ui);
                setting_row(ui, tr!("settings-channel"), Some(tr!("settings-channel-desc")), |ui| {
                    channel_picker(app, ui);
                });
            }
        } else {
            setting_row(ui, tr!("settings-not-signed-in"), Some(tr!("settings-not-signed-in-desc")), |ui| {
                if busy {
                    widgets::loader(ui);
                } else {
                    sign_in = pill(ui, tr!("settings-sign-in-with-google"), Some(icon::CIRCLE_USER), true).clicked();
                }
            });
        }
    });
    if busy && !filtering() {
        ui.add_space(6.0);
        widgets::note(ui, tr!("settings-sign-in-finish"), theme::regular(12.5), theme::text_dim());
    }
    // The Uploader's place, now that the sidebar hasn't got it: signed out too, as it
    // stages files until sign-in.
    settings_section(ui, tr!("uploader-title"), None, None, |ui| {
        setting_row(ui, tr!("uploader-nav"), Some(tr!("uploader-subtitle")), |ui| {
            if pill(ui, tr!("nav-open-uploader"), Some(icon::UPLOAD), false).clicked() {
                app.settings_open = false;
                app.actions.push(Action::Go(Page::Uploader));
            }
        });
    });
    if sign_in {
        app.start_sign_in(ui.ctx());
    }
    if sign_out {
        app.settle_now();
        app.backend.request(crate::backend::Req::Logout);
    }
}

fn channel_picker(app: &mut App, ui: &mut Ui) {
    let Some(crate::backend::Channels { list, current, epoch }) = &app.channels else { return };
    // A brand channel often has the account's name: the handle, or "No channel" (as
    // YouTube's switcher says), tells them apart.
    let label = |c: &crate::ytm::Channel| match (&c.handle, c.has_channel) {
        (Some(h), _) => format!("{} ({h})", c.name),
        (None, false) => tr!("settings-no-channel", name = c.name.as_str()),
        (None, true) => c.name.clone(),
    };
    // The button is narrower: a handle alone is enough there.
    let shown = match list.iter().find(|c| c.page_id == *current) {
        Some(c) => c.handle.clone().unwrap_or_else(|| label(c)),
        None => tr!("settings-another-channel").to_owned(),
    };
    // A transfer would go on as the new channel.
    if app.transfer.running() {
        widgets::note(ui, tr!("settings-channel-not-during-transfer"), theme::regular(13.0), theme::text_dim());
        return;
    }
    let switching = app.switching_to.is_some();
    let btn = dropdown_button(ui, if switching { tr!("settings-switching") } else { &shown }, 220.0, tr!("settings-channel"));
    let mut pick = None;
    widgets::menu_popup(&btn).show(|ui| {
        widgets::menu_body(ui, 300.0);
        dropdown_list(ui, 320.0, |ui| {
            for c in list {
                if option_row(ui, &label(c), c.page_id == *current).clicked() {
                    pick = Some(c.clone());
                    ui.close();
                }
            }
        });
    });
    if let Some(c) = pick.filter(|c| c.page_id != *current && !switching) {
        app.switching_to = Some(label(&c));
        let epoch = *epoch;
        app.settle_now();
        app.backend.request(crate::backend::Req::SwitchChannel { page_id: c.page_id, epoch });
    }
}

/// Settings › Playback.
fn settings_playback(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-playback"), None, None, |ui| {
        setting_row(ui, tr!("settings-autoplay"), Some(tr!("settings-autoplay-desc")), |ui| {
            toggle(ui, &mut app.autoplay, tr!("settings-autoplay"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-pick-up-queue"), Some(tr!("settings-pick-up-queue-desc")), |ui| {
            toggle(ui, &mut app.pick_up_queue, tr!("settings-pick-up-queue"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-smart-shuffle"), Some(tr!("settings-smart-shuffle-desc")), |ui| {
            if toggle(ui, &mut app.smart_shuffle, tr!("settings-smart-shuffle")).changed() {
                if app.smart_shuffle {
                    app.smart_mix();
                } else {
                    app.queue.drop_mixed();
                }
            }
        });
        divider(ui);
        // Off (and shown off) while crossfade is on: songs overlap rather than chaining end to end.
        ui.add_enabled_ui(!app.crossfade, |ui| {
            setting_row(ui, tr!("settings-gapless-playback"), Some(tr!("settings-gapless-playback-desc")), |ui| {
                let mut on = !app.crossfade && app.gapless;
                if toggle(ui, &mut on, tr!("settings-gapless-playback")).changed() {
                    app.gapless = on;
                    app.set_gapless();
                }
            });
        });
        divider(ui);
        setting_row(ui, tr!("settings-crossfade-songs"), Some(tr!("settings-crossfade-songs-desc")), |ui| {
            if toggle(ui, &mut app.crossfade, tr!("settings-crossfade-songs")).changed() {
                app.set_crossfade();
            }
        });
        if app.crossfade {
            divider(ui);
            setting_row_wide(ui, tr!("settings-crossfade-length"), None, SLIDER_W, |ui| {
                if seconds_slider(ui, &mut app.crossfade_secs, 1..=super::CROSSFADE_MAX, tr!("settings-crossfade-length")).changed() {
                    app.set_crossfade();
                }
            });
            divider(ui);
            setting_row(ui, tr!("settings-crossfade-when-skipping"), Some(tr!("settings-crossfade-when-skipping-desc")), |ui| {
                toggle(ui, &mut app.crossfade_skips, tr!("settings-crossfade-when-skipping"));
            });
        }
        divider(ui);
        setting_row(ui, tr!("settings-skip-silence"), Some(tr!("settings-skip-silence-desc")), |ui| {
            if toggle(ui, &mut app.skip_silence, tr!("settings-skip-silence")).changed() {
                app.audio.set_skip_silence(app.skip_silence);
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-keep-screen-on"), Some(tr!("settings-keep-screen-on-desc")), |ui| {
            toggle(ui, &mut app.keep_screen_on, tr!("settings-keep-screen-on"));
        });
    });
}

/// Settings › Content & ratings: what's shown, and what a like or dislike does.
fn settings_content(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-content"), None, None, |ui| {
        setting_row(ui, tr!("settings-hide-explicit-songs"), Some(tr!("settings-hide-explicit-songs-desc")), |ui| {
            if toggle(ui, &mut app.hide_explicit, tr!("settings-hide-explicit-songs")).changed() {
                app.set_hide_explicit();
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-show-podcasts"), Some(tr!("settings-show-podcasts-desc")), |ui| {
            if toggle(ui, &mut app.show_podcasts, tr!("settings-show-podcasts")).changed() {
                app.set_show_podcasts();
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-show-comments"), Some(tr!("settings-show-comments-desc")), |ui| {
            if toggle(ui, &mut app.show_comments, tr!("settings-show-comments")).changed() && !app.show_comments && app.np_tab == super::NpTab::Comments {
                app.np_tab = super::NpTab::Art;
            }
        });
        divider(ui);
        // Only with hiding on: it's off (and shown off) until then.
        ui.add_enabled_ui(app.hide_explicit, |ui| {
            setting_row(ui, tr!("settings-use-youtubes-restricted-mode"), Some(tr!("settings-use-youtubes-restricted-mode-desc")), |ui| {
                let mut on = app.hide_explicit && app.restricted_mode;
                if toggle(ui, &mut on, tr!("settings-use-youtubes-restricted-mode")).changed() {
                    app.restricted_mode = on;
                    app.set_hide_explicit();
                }
            });
        });
    });
    settings_section(ui, tr!("settings-song-ratings"), None, None, |ui| {
        let ratings = &mut app.rating_settings;
        for (i, (title, description, value)) in [
            (tr!("settings-ratings-player-button"), tr!("settings-ratings-player-button-desc"), &mut ratings.player_button),
            (tr!("settings-ratings-list-icons"), tr!("settings-ratings-list-icons-desc"), &mut ratings.list_icons),
            (tr!("settings-ratings-dim-disliked"), tr!("settings-ratings-dim-disliked-desc"), &mut ratings.dim_disliked),
            (tr!("settings-ratings-skip-disliked"), tr!("settings-ratings-skip-disliked-desc"), &mut ratings.skip_disliked),
            (tr!("settings-ratings-dislike-notices"), tr!("settings-ratings-dislike-notices-desc"), &mut ratings.dislike_notices),
            (tr!("settings-ratings-unlike-notices"), tr!("settings-ratings-unlike-notices-desc"), &mut ratings.unlike_notices),
            (tr!("settings-ratings-safe-likes"), tr!("settings-ratings-safe-likes-desc"), &mut ratings.confirm_unlike),
        ].into_iter().enumerate() {
            if i != 0 {
                divider(ui);
            }
            setting_row(ui, title, Some(description), |ui| {
                toggle(ui, value, title);
            });
        }
        divider(ui);
        setting_row(ui, tr!("settings-ratings-hold-to-remove"), None, |ui| {
            ui.add_enabled_ui(ratings.confirm_unlike, |ui| {
                use super::ratings::{DEFAULT_UNLIKE_MS, MAX_UNLIKE_MS, MIN_UNLIKE_MS};
                let font = egui::TextStyle::Body.resolve(ui.style());
                let width = ui.painter().layout_no_wrap("8888 ms".to_owned(), font, theme::text()).size().x;
                ui.add_sized(vec2(width, 26.0), egui::Label::new(format!("{:.0} ms", ratings.unlike_hold_ms)).halign(egui::Align::RIGHT));
                slider_track(ui, &mut ratings.unlike_hold_ms, (MIN_UNLIKE_MS, MAX_UNLIKE_MS, 50.0), Some(DEFAULT_UNLIKE_MS), 112.0, tr!("settings-ratings-hold-to-remove"));
            });
        });
    });
}

/// Settings › Sound.
fn settings_sound(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-sound"), None, None, |ui| {
        let desc = normalization_desc(app);
        setting_row(ui, tr!("settings-volume-normalization"), Some(&desc), |ui| {
            use crate::audio::Normalize;
            let btn = dropdown_button(ui, app.normalize.label(), 120.0, tr!("settings-volume-normalization"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 120.0);
                for level in Normalize::ALL {
                    if option_row(ui, level.label(), level == app.normalize).clicked() {
                        app.normalize = level;
                        app.audio.set_normalize(level);
                        ui.close();
                    }
                }
            });
        });
        divider(ui);
        setting_row(ui, tr!("settings-logarithmic-volume"), Some(tr!("settings-logarithmic-volume-desc")), |ui| {
            if toggle(ui, &mut app.log_volume, tr!("settings-logarithmic-volume")).changed() {
                app.audio.set_log_volume(app.log_volume);
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-fade-when-pausing"), Some(tr!("settings-fade-when-pausing-desc")), |ui| {
            if toggle(ui, &mut app.pause_fade, tr!("settings-fade-when-pausing")).changed() {
                app.audio.set_pause_fade(app.pause_fade);
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-high-quality-audio"), Some(tr!("settings-high-quality-audio-desc")), |ui| {
            if toggle(ui, &mut app.high_quality, tr!("settings-high-quality-audio")).changed() {
                app.backend.set_high_quality(app.high_quality);
            }
        });
        divider(ui);
        stereo_settings(app, ui);
        divider(ui);
        let desc = if cfg!(windows) { tr!("settings-output-device-desc") } else { tr!("settings-output-device-desc-system") };
        setting_row(ui, tr!("settings-output-device"), Some(desc), |ui| {
            play_on_picker(app, ui);
        });
        divider(ui);
        let label = tr!("settings-local-network");
        setting_row(ui, label, Some(tr!("settings-local-network-desc")), |ui| {
            if toggle(ui, &mut app.local_network, label).changed() {
                app.set_local_network();
            }
        });
    });
}

/// Settings › Music videos.
fn settings_videos(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-music-videos"), None, None, |ui| {
        setting_row(ui, tr!("settings-songs-not-videos"), Some(tr!("settings-songs-not-videos-desc")), |ui| {
            toggle(ui, &mut app.play_songs, tr!("settings-songs-not-videos"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-show-music-videos"), Some(tr!("settings-show-music-videos-desc")), |ui| {
            let mut on = app.show_video;
            if toggle(ui, &mut on, tr!("settings-show-music-videos")).changed() {
                app.actions.push(Action::ToggleVideo);
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-video-quality"), Some(tr!("settings-video-quality-desc")), |ui| {
            let label = |h: u32| format!("{h}p");
            let btn = dropdown_button(ui, &label(app.video_quality), 120.0, tr!("settings-video-quality"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 120.0);
                for h in super::VIDEO_QUALITIES {
                    if option_row(ui, &label(h), h == app.video_quality).clicked() {
                        super::nowplaying::set_video_quality(app, h);
                        ui.close();
                    }
                }
            });
        });
        divider(ui);
        setting_row(ui, tr!("settings-ambient-light"), Some(tr!("settings-ambient-light-desc")), |ui| {
            toggle(ui, &mut app.ambient_light, tr!("settings-ambient-light"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-animated-covers"), Some(tr!("settings-animated-covers-desc")), |ui| {
            toggle(ui, &mut app.animated_covers, tr!("settings-animated-covers"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-hide-videos-in-search"), Some(tr!("settings-hide-videos-in-search-desc")), |ui| {
            toggle(ui, &mut app.hide_search_videos, tr!("settings-hide-videos-in-search"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-skip-non-music-parts"), Some(tr!("settings-skip-non-music-parts-desc")), |ui| {
            if toggle(ui, &mut app.sponsorblock, tr!("settings-skip-non-music-parts")).changed() {
                app.request_segments();
            }
        });
    });
}

/// Settings › General › Setup: the welcome's steps again.
fn settings_welcome(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-setup"), None, None, |ui| {
        setting_row(ui, tr!("settings-setup-again"), Some(tr!("settings-setup-again-desc")), |ui| {
            if pill(ui, tr!("settings-setup-again-button"), None, false).clicked() {
                app.welcome.restart(app.transfer.saved());
                app.settings_open = false;
            }
        });
    });
}

/// Settings › Downloads.
fn settings_downloads(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-downloads"), None, Some(tr!("settings-downloads-note")), |ui| {
        let folder = crate::downloads::folder().display().to_string();
        setting_row(ui, tr!("settings-download-folder"), Some(&folder), |ui| {
            if pill(ui, tr!("settings-change"), None, false).clicked() {
                crate::downloads::pick_folder(ui.ctx());
            }
            ui.add_space(6.0);
            if pill(ui, tr!("settings-open"), Some(icon::FOLDER_OPEN), false).clicked() {
                crate::downloads::open_folder();
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-download-liked"), Some(tr!("settings-download-liked-desc")), |ui| {
            let mut on = app.download_liked;
            if toggle(ui, &mut on, tr!("settings-download-liked")).changed() {
                app.keep_downloaded(super::lists::LIKED_MUSIC, on);
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-folder-per-list"), Some(tr!("settings-folder-per-list-desc")), |ui| {
            let mut on = crate::downloads::per_list();
            if toggle(ui, &mut on, tr!("settings-folder-per-list")).changed() {
                crate::downloads::set_per_list(on);
            }
        });
        divider(ui);
        use crate::downloads::FileLyrics;
        let label = |m: FileLyrics| match m {
            FileLyrics::Synced => tr!("settings-file-lyrics-synced"),
            FileLyrics::Plain => tr!("settings-file-lyrics-plain"),
            FileLyrics::Off => tr!("settings-file-lyrics-off"),
        };
        let mut pick = None;
        setting_row(ui, tr!("settings-file-lyrics"), Some(tr!("settings-file-lyrics-desc")), |ui| {
            let now = crate::downloads::file_lyrics();
            let btn = dropdown_button(ui, label(now), 160.0, tr!("settings-file-lyrics"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 160.0);
                for m in FileLyrics::ALL {
                    if option_row(ui, label(m), m == now).clicked() {
                        pick = Some(m);
                        ui.close();
                    }
                }
            });
        });
        if let Some(m) = pick {
            crate::downloads::set_file_lyrics(m);
        }
        divider(ui);
        use crate::downloads::FileFormat;
        let label = |f: FileFormat| match f {
            FileFormat::Aac => tr!("settings-file-format-aac"),
            FileFormat::Opus => tr!("settings-file-format-opus"),
        };
        let now = crate::downloads::format();
        setting_row(ui, tr!("settings-file-format"), Some(tr!("settings-file-format-desc")), |ui| {
            let btn = dropdown_button(ui, label(now), 160.0, tr!("settings-file-format"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 160.0);
                for f in FileFormat::ALL {
                    if option_row(ui, label(f), f == now).clicked() {
                        crate::downloads::set_format(f);
                        ui.close();
                    }
                }
            });
        });
        if now == FileFormat::Opus {
            divider(ui);
            let label = |only: bool| if only { tr!("settings-no-opus-skip") } else { tr!("settings-no-opus-aac") };
            let only = crate::downloads::opus_only();
            setting_row(ui, tr!("settings-no-opus"), Some(tr!("settings-no-opus-desc")), |ui| {
                let btn = dropdown_button(ui, label(only), 160.0, tr!("settings-no-opus"));
                widgets::menu_popup(&btn).show(|ui| {
                    widgets::menu_body(ui, 160.0);
                    for o in [false, true] {
                        if option_row(ui, label(o), o == only).clicked() {
                            crate::downloads::set_opus_only(o);
                            ui.close();
                        }
                    }
                });
            });
        }
    });
}

/// Settings › Storage: how much room the cache takes, and clearing it.
fn settings_storage(app: &mut App, ui: &mut Ui) {
    if let Some(freed) = app.storage.take_freed() {
        app.toast(tr!("settings-cache-cleared", size = crate::cache::size_text(freed)));
    }
    let now = ui.input(|i| i.time);
    let size = app.storage.size(ui.ctx(), app.backend.data_dir(), now);
    let clearing = app.storage.clearing();
    settings_section(ui, tr!("settings-storage"), None, None, |ui| {
        let desc = match size {
            _ if clearing => tr!("settings-clearing").to_owned(),
            Some(n) => crate::cache::size_text(n),
            None => tr!("settings-measuring").to_owned(),
        };
        setting_row(ui, tr!("settings-cache"), Some(&desc), |ui| {
            if pill(ui, tr!("settings-clear-cache"), None, false).clicked() && !clearing {
                app.dialog = Some(super::Dialog::ConfirmClearCache);
            }
        });
    });
}

/// Settings › Lyrics: the better-lyrics extension's options.
fn settings_lyrics(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-lyrics"), None, None, |ui| {
        setting_row(ui, tr!("settings-romanization"), Some(tr!("settings-romanization-desc")), |ui| {
            toggle(ui, &mut app.show_roman, tr!("settings-romanization"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-translation"), Some(tr!("settings-translation-desc")), |ui| {
            toggle(ui, &mut app.show_trans, tr!("settings-translation"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-translate-into"), None, |ui| {
            let current = crate::i18n::lyrics_name(&app.lyric_prefs.target);
            if let Some(Some(code)) = language_picker(ui, &current, tr!("settings-translate-into"), Some(&app.lyric_prefs.target), None, |lang| lang.lyrics) {
                app.lyric_prefs.target = code.to_owned();
            }
        });
        divider(ui);
        // Another theme's lyrics (Spicy's, Apple Music's, …) under this theme's pages.
        setting_row(ui, tr!("settings-lyrics-look"), Some(tr!("settings-lyrics-look-desc")), |ui| {
            let theme_default = tr!("settings-theme-default");
            let now = app.lyric_prefs.look.as_deref().map_or(theme_default, |id| crate::preset::get(id).name.as_str());
            let btn = dropdown_button(ui, now, 210.0, tr!("settings-lyrics-look"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 260.0);
                dropdown_list(ui, 320.0, |ui| {
                    let looks = std::iter::once(None).chain(crate::preset::all().iter().map(Some));
                    for p in looks {
                        let id = p.map(|p| p.id.clone());
                        let checked = id == app.lyric_prefs.look;
                        let row = option_row(ui, p.map_or(theme_default, |p| p.name.as_str()), checked);
                        if checked && btn.clicked() {
                            row.scroll_to_me(Some(egui::Align::Center));
                        }
                        if row.clicked() {
                            app.lyric_prefs.look = id;
                            ui.close();
                        }
                    }
                });
            });
        });
        divider(ui);
        setting_row(ui, tr!("settings-text-size"), Some(tr!("settings-text-size-desc")), |ui| {
            percent_stepper(ui, &mut app.lyric_prefs.text_scale, super::lyric_prefs::TEXT_SCALE, tr!("settings-larger"), tr!("settings-smaller"));
        });
        divider(ui);
        use crate::preset::Weight;
        let weight_name = |w: Option<Weight>| match w {
            None => tr!("settings-theme-default"),
            Some(Weight::Light) => tr!("settings-weight-light"),
            Some(Weight::Regular) => tr!("settings-weight-regular"),
            Some(Weight::Medium) => tr!("settings-weight-medium"),
            Some(Weight::Semibold) => tr!("settings-weight-semibold"),
            Some(Weight::Bold) => tr!("settings-weight-bold"),
            Some(Weight::ExtraBold) => tr!("settings-weight-extra-bold"),
        };
        setting_row(ui, tr!("settings-line-weight"), Some(tr!("settings-line-weight-desc")), |ui| {
            let now = app.lyric_prefs.weight;
            let btn = dropdown_button(ui, weight_name(now), 160.0, tr!("settings-line-weight"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 160.0);
                for w in std::iter::once(None).chain(Weight::ALL.map(Some)) {
                    if option_row(ui, weight_name(w), w == now).clicked() {
                        app.lyric_prefs.weight = w;
                        ui.close();
                    }
                }
            });
        });
        divider(ui);
        setting_row(ui, tr!("settings-translation-size"), Some(tr!("settings-translation-size-desc")), |ui| {
            percent_stepper(ui, &mut app.lyric_prefs.deco_scale, super::lyric_prefs::DECO_SCALE, tr!("settings-larger"), tr!("settings-smaller"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-quick-line-changes"), Some(tr!("settings-quick-line-changes-desc")), |ui| {
            toggle(ui, &mut app.quick_lyric_scroll, tr!("settings-quick-line-changes"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-lyrics-full-frame-rate"), Some(tr!("settings-lyrics-full-frame-rate-desc")), |ui| {
            toggle(ui, &mut app.lyrics_full_rate, tr!("settings-lyrics-full-frame-rate"));
        });
    });
    settings_section(ui, tr!("settings-lyrics-timing"), None, None, |ui| {
        // Offsets: seconds taken off the lyrics clock, as the extension's dock sets them.
        for (i, (title, desc, which)) in [
            (tr!("settings-timing-offset"), tr!("settings-timing-offset-desc"), 0),
            (tr!("settings-word-synced-trim"), tr!("settings-word-synced-trim-desc"), 1),
            (tr!("settings-line-synced-trim"), tr!("settings-line-synced-trim-desc"), 2),
        ]
        .into_iter()
        .enumerate()
        {
            if i > 0 {
                divider(ui);
            }
            setting_row(ui, title, Some(desc), |ui| {
                let v = match which {
                    0 => &mut app.lyric_prefs.global_offset,
                    1 => &mut app.lyric_prefs.word_trim,
                    _ => &mut app.lyric_prefs.line_trim,
                };
                if ui.add(egui::Button::new("+").min_size(vec2(28.0, 26.0))).on_hover_text(tr!("settings-later")).clicked() {
                    *v = ((*v + 0.1) * 10.0).round() / 10.0;
                }
                ui.label(egui::RichText::new(format!("{:+.1} s", *v).replace("+0.0", "0.0")).font(theme::semibold(13.0)));
                if ui.add(egui::Button::new("−").min_size(vec2(28.0, 26.0))).on_hover_text(tr!("settings-earlier")).clicked() {
                    *v = ((*v - 0.1) * 10.0).round() / 10.0;
                }
            });
        }
    });
    settings_section(ui, tr!("settings-lyrics-sources"), None, None, |ui| {
        // Source order: the first enabled source with lyrics for a song is shown; the
        // lyrics toolbar can pick another for that song.
        let names = app.lyric_prefs.order.iter().map(|(p, _)| p.name()).collect::<Vec<_>>().join(" ");
        if !filter_show(ui, &format!("{} {names}", tr!("settings-lyrics-sources-note"))) {
            return;
        }
        ui.add_space(12.0);
        widgets::note(ui, tr!("settings-lyrics-sources-note"), theme::regular(12.5), theme::text_dim());
        ui.add_space(8.0);
        let n = app.lyric_prefs.order.len();
        let mut swap: Option<(usize, usize)> = None;
        let mut changed = false;
        let mut netease_enabled = false;
        for (i, entry) in app.lyric_prefs.order.iter_mut().enumerate() {
            let (p, on) = *entry;
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
            let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
            let mut enabled = on;
            let toggle = toggle(&mut row, &mut enabled, p.name());
            let toggle = if p.is_netease() {
                toggle.on_hover_text(tr!("settings-netease-source-desc"))
            } else {
                toggle
            };
            if toggle.changed() {
                entry.1 = enabled;
                changed = true;
                netease_enabled |= p.is_netease() && enabled;
            }
            row.add_space(10.0);
            let kind = match p.sync() {
                crate::lyrics::SyncKind::Syllable => "syllable",
                crate::lyrics::SyncKind::Word => "word",
                crate::lyrics::SyncKind::Line => "line",
                crate::lyrics::SyncKind::Unsynced => "plain",
            };
            row.label(egui::RichText::new(p.name()).font(theme::semibold(13.5)).color(if on { theme::text() } else { theme::text_dim() }));
            row.label(egui::RichText::new(kind).font(theme::regular(12.0)).color(theme::text_dim()));
            row.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(i + 1 < n, egui::Button::new("↓").min_size(vec2(28.0, 24.0))).on_hover_text(tr!("settings-lower")).clicked() {
                    swap = Some((i, i + 1));
                }
                if ui.add_enabled(i > 0, egui::Button::new("↑").min_size(vec2(28.0, 24.0))).on_hover_text(tr!("settings-higher")).clicked() {
                    swap = Some((i, i - 1));
                }
            });
        }
        if let Some((a, b)) = swap {
            app.lyric_prefs.order.swap(a, b);
            changed = true;
        }
        // Downloaded files' lyrics follow the new order the next time each song plays.
        if changed {
            app.lyric_prefs.share();
        }
        if netease_enabled && let Some(track) = app.playing_as().or_else(|| app.current()).cloned() {
            app.backend.request(crate::backend::Req::Lyrics(track));
        }
        ui.add_space(6.0);
    });
}

/// A setting that's a multiple of the theme's own value: + and − by `step` within
/// `min..=max`, shown as a percentage (100%: the theme's).
fn percent_stepper(ui: &mut Ui, v: &mut f32, (min, max, step): (f32, f32, f32), more: &str, less: &str) {
    // In hundredths, so steps land on exact values and 100% is exactly the theme's.
    let snap = |x: f32| (x * 100.0).round() / 100.0;
    if ui.add_enabled(*v < max - 0.001, egui::Button::new("+").min_size(vec2(28.0, 26.0))).on_hover_text(more).clicked() {
        *v = snap(*v + step).min(max);
    }
    ui.label(egui::RichText::new(format!("{:.0}%", *v * 100.0)).font(theme::semibold(13.0)));
    if ui.add_enabled(*v > min + 0.001, egui::Button::new("−").min_size(vec2(28.0, 26.0))).on_hover_text(less).clicked() {
        *v = snap(*v - step).max(min);
    }
}

/// Animation speed: [`percent_stepper`]'s steps, and one more past the fastest, Off (#446).
fn anim_speed_stepper(ui: &mut Ui, v: &mut f32) {
    let (min, max, step) = theme::ANIM_SPEED_RANGE;
    let snap = |x: f32| (x * 100.0).round() / 100.0;
    if ui.add_enabled(*v < theme::ANIM_OFF, egui::Button::new("+").min_size(vec2(28.0, 26.0))).on_hover_text(tr!("settings-faster")).clicked() {
        *v = if *v >= max - 0.001 { theme::ANIM_OFF } else { snap(*v + step).min(max) };
    }
    // After the click: + at 400% shows Off at once.
    let off = *v >= theme::ANIM_OFF;
    let shown = if off { tr!("ui-off").to_owned() } else { format!("{:.0}%", *v * 100.0) };
    ui.label(egui::RichText::new(shown).font(theme::semibold(13.0)));
    if ui.add_enabled(*v > min + 0.001, egui::Button::new("−").min_size(vec2(28.0, 26.0))).on_hover_text(tr!("settings-slower")).clicked() {
        *v = if off { max } else { snap(*v - step).max(min) };
    }
}

/// Settings › Themes: light or dark, the accent colour, and the themes to pick from.
fn settings_themes(app: &mut App, ui: &mut Ui) {
    let was_theme = app.theme_id.clone();
    settings_section(ui, tr!("settings-colours"), None, None, |ui| {
        let desc = if cfg!(windows) {
            tr!("settings-mode-desc-windows")
        } else {
            tr!("settings-mode-desc")
        };
        let mut pick = None;
        setting_row(ui, tr!("settings-mode"), Some(desc), |ui| {
            let btn = dropdown_button(ui, app.appearance.label(), 160.0, tr!("settings-mode"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 160.0);
                for a in theme::Appearance::ALL {
                    if option_row(ui, a.label(), a == app.appearance).clicked() {
                        pick = Some(a);
                        ui.close();
                    }
                }
            });
        });
        if let Some(a) = pick {
            app.appearance = a;
        }
        divider(ui);
        {
            use super::AccentSource;
            // System is offered where there's a system accent to follow (Windows).
            let has_system = theme::system_accent().is_some();
            let desc = if app.accent_source == AccentSource::File {
                tr!("settings-accent-desc-file").to_owned()
            } else if has_system {
                tr!("settings-accent-desc-windows").to_owned()
            } else {
                tr!("settings-accent-desc").to_owned()
            };
            setting_row(ui, tr!("settings-accent-colour"), Some(&desc), |ui| {
                let btn = dropdown_button(ui, app.accent_source.label(), 120.0, tr!("settings-accent-colour"));
                let mut pick = None;
                widgets::menu_popup(&btn).show(|ui| {
                    widgets::menu_body(ui, 120.0);
                    let current = app.accent_source;
                    // Custom starts from the colour showing now (before light pages deepen
                    // it, or it would be deepened twice).
                    let options = [AccentSource::Theme, AccentSource::System, AccentSource::File, AccentSource::Custom(app.base_accent())];
                    for o in options.into_iter().filter(|o| has_system || *o != AccentSource::System) {
                        let selected = std::mem::discriminant(&o) == std::mem::discriminant(&current);
                        if option_row(ui, o.label(), selected).clicked() {
                            pick = (!selected).then_some(o);
                            ui.close();
                        }
                    }
                });
                // Picking the file opens it, with a starter one written if there's none yet.
                let mut edit = pick == Some(AccentSource::File);
                if let Some(p) = pick {
                    if p == AccentSource::File
                        && let Err(e) = theme::ensure_theme_file(&app.theme_file(), app.base_accent())
                    {
                        log::warn!("theme file: couldn't write {}: {e}", app.theme_file().display());
                    }
                    app.accent_source = p;
                }
                if app.accent_source == AccentSource::File {
                    ui.add_space(8.0);
                    edit |= pill(ui, tr!("settings-edit-file"), None, false).clicked();
                }
                if edit {
                    let file = app.theme_file();
                    if let Err(e) = theme::ensure_theme_file(&file, app.base_accent()) {
                        log::warn!("theme file: couldn't write {}: {e}", file.display());
                    }
                    theme::open_in_editor(&file);
                }
                if let AccentSource::Custom(c) = &mut app.accent_source {
                    ui.add_space(8.0);
                    super::colorpick::button(ui, c, tr!("settings-custom-accent-colour"));
                }
            });
        }
        divider(ui);
        setting_row(ui, tr!("settings-accent-coloured-controls"), Some(tr!("settings-accent-coloured-controls-desc")), |ui| {
            toggle(ui, &mut app.accent_controls, tr!("settings-accent-coloured-controls"));
        });
    });

    let current = crate::preset::get(&app.theme_id).name.clone();
    // Not a card of rows, so it's narrowed here: to the themes that match.
    let shown: Vec<&crate::preset::Preset> = FILTER.with_borrow_mut(|f| {
        f.section = tr!("settings-themes").to_owned();
        crate::preset::all().iter().filter(|p| f.words.is_empty() || theme_match(&f.words, &f.section, &format!("{} {} {}", p.name, p.creators.join(" "), p.blurb))).collect()
    });
    if !shown.is_empty() {
        FILTER.with_borrow_mut(|f| f.total += shown.len());
        section_label(ui, tr!("settings-themes"), settings_value(Some(&current)).as_deref());
        if !filtering() {
            widgets::note(ui, tr!("settings-themes-note"), theme::regular(13.0), theme::text_dim());
            ui.add_space(12.0);
        }
        themes(app, ui, &shown);
    }
    if was_theme != app.theme_id {
        // The blur is baked into the art when it arrives: the same song needs it again.
        app.art_key = None;
        app.request_art();
    }
}

/// Settings › Appearance: the background, the window and the type.
fn settings_appearance(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-appearance"), None, None, |ui| {
        setting_row(ui, tr!("settings-always-show-seek-knob"), Some(tr!("settings-always-show-seek-knob-desc")), |ui| {
            toggle(ui, &mut app.seek_knob_always, tr!("settings-always-show-seek-knob"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-centered-search-bar"), Some(tr!("settings-centered-search-bar-desc")), |ui| {
            toggle(ui, &mut app.centered_search_bar, tr!("settings-centered-search-bar"));
        });
        if crate::backdrop::supported() {
            divider(ui);
            settings_backdrop(app, ui);
        }
        divider(ui);
        setting_row(ui, tr!("comet-look"), None, |ui| super::comet::choice(app, ui));
        divider(ui);
        #[cfg(target_os = "macos")]
        {
            setting_row(ui, tr!("comet-startup"), None, |ui| {
                toggle(ui, &mut app.startup_sound, tr!("comet-startup"));
                super::comet::preview(app, ui);
            });
            divider(ui);
        }
        setting_row(ui, tr!("settings-animated-background"), Some(tr!("settings-animated-background-desc")), |ui| {
            toggle(ui, &mut app.anim_bg, tr!("settings-animated-background"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-background-speed"), Some(tr!("settings-background-speed-desc")), |ui| {
            percent_stepper(ui, &mut app.bg_speed, super::shell::BG_SPEED, tr!("settings-faster"), tr!("settings-slower"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-background-brightness"), Some(tr!("settings-background-brightness-desc")), |ui| {
            percent_stepper(ui, &mut app.bg_brightness, super::shell::BG_BRIGHTNESS, tr!("settings-brighter"), tr!("settings-darker"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-flat-background"), Some(tr!("settings-flat-background-desc")), |ui| {
            toggle(ui, &mut app.flat_bg, tr!("settings-flat-background"));
            // Next to the toggle. Only a pick is kept, so the theme's colour follows light and dark.
            if app.flat_bg {
                ui.add_space(8.0);
                let was = super::shell::base_color(app);
                let mut c = was;
                super::colorpick::button(ui, &mut c, tr!("settings-flat-background-colour"));
                if c != was {
                    app.flat_color = Some(c);
                }
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-frosted-glass"), Some(tr!("settings-frosted-glass-desc")), |ui| {
            toggle(ui, &mut app.glass_on, tr!("settings-frosted-glass"));
        });
        // Where the app draws the title bar itself: Windows, and Linux where it's asked to.
        if super::titlebar::custom() {
            divider(ui);
            setting_row(ui, tr!("settings-classic-title-bar"), Some(tr!("settings-classic-title-bar-desc")), |ui| {
                toggle(ui, &mut app.classic_titlebar, tr!("settings-classic-title-bar"));
            });
        }
        divider(ui);
        setting_row(ui, tr!("settings-pulse-with-the-music"), Some(tr!("settings-pulse-with-the-music-desc")), |ui| {
            toggle(ui, &mut app.reactive_bg, tr!("settings-pulse-with-the-music"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-visualizer"), Some(tr!("settings-visualizer-desc")), |ui| {
            if toggle(ui, &mut app.visualizer, tr!("settings-visualizer")).changed() {
                app.audio.set_spectrum(app.visualizer);
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-dim-bright-covers"), Some(tr!("settings-dim-bright-covers-desc")), |ui| {
            toggle(ui, &mut app.dim_bright, tr!("settings-dim-bright-covers"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-font"), Some(tr!("settings-font-desc")), |ui| {
            if let Some(name) = font_picker(ui) {
                theme::set_font_choice(&name);
                // Applied again next frame. Not None: that's the first frame, which adds a texture loader.
                app.chrome_applied = Some(String::new());
            }
        });
        divider(ui);
        settings_zoom(ui);
        divider(ui);
        setting_row(ui, tr!("settings-animation-speed"), Some(tr!("settings-animation-speed-desc")), |ui| {
            anim_speed_stepper(ui, &mut app.anim_speed);
        });
        divider(ui);
        setting_row(ui, tr!("settings-smooth-scrolling"), Some(tr!("settings-smooth-scrolling-desc")), |ui| {
            toggle(ui, &mut app.smooth_scroll, tr!("settings-smooth-scrolling"));
        });
    });
}

/// Settings › Appearance › Zoom: the size of everything, as Ctrl + plus / minus sets it.
fn settings_zoom(ui: &mut Ui) {
    const STEPS: [f32; 9] = [0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];
    let pct = |z: f32| format!("{}%", (z * 100.0).round() as i32);
    let zoom = ui.ctx().zoom_factor();
    let mut pick = None;
    setting_row(ui, tr!("settings-zoom"), Some(tr!("settings-zoom-desc")), |ui| {
        let btn = dropdown_button(ui, &pct(zoom), 120.0, tr!("settings-zoom"));
        widgets::menu_popup(&btn).show(|ui| {
            widgets::menu_body(ui, 120.0);
            for z in STEPS {
                if option_row(ui, &pct(z), (z - zoom).abs() < 0.005).clicked() {
                    pick = Some(z);
                    ui.close();
                }
            }
        });
    });
    if let Some(z) = pick {
        ui.ctx().set_zoom_factor(z);
    }
}

/// Settings › General › Language: the app's own text. It changes from the next start.
fn settings_language(app: &mut App, ui: &mut Ui) {
    use crate::i18n;
    let system = tr!("settings-language-system", language = i18n::name(i18n::resolve(None)));
    settings_section(ui, tr!("settings-language"), None, None, |ui| {
        setting_row(ui, tr!("settings-language"), Some(tr!("settings-language-desc")), |ui| {
            let current = app.language.as_deref().map_or_else(|| system.clone(), i18n::name);
            if let Some(pick) = language_picker(ui, &current, tr!("settings-language"), app.language.as_deref(), Some(&system), |lang| lang.locale) {
                app.language = pick.map(str::to_owned);
            }
        });
    });
}

/// Both settings use identical language rows. Interface language also offers the system default.
fn language_picker(
    ui: &mut Ui,
    current: &str,
    label: &str,
    selected: Option<&str>,
    system: Option<&str>,
    code: impl Fn(&crate::i18n::Language) -> &'static str,
) -> Option<Option<&'static str>> {
    let button = dropdown_button(ui, current, 210.0, label);
    let mut pick = None;
    widgets::menu_popup(&button).show(|ui| {
        widgets::menu_body(ui, 260.0);
        dropdown_list(ui, 320.0, |ui| {
            if let Some(system) = system
                && option_row(ui, system, selected.is_none()).clicked()
            {
                pick = Some(None);
                ui.close();
            }
            for language in crate::i18n::LANGUAGES {
                let code = code(language);
                let checked = selected == Some(code);
                let row = option_row(ui, &crate::i18n::name(language.locale), checked);
                if checked && button.clicked() {
                    row.scroll_to_me(Some(egui::Align::Center));
                }
                if row.clicked() {
                    pick = Some(Some(code));
                    ui.close();
                }
            }
        });
    });
    pick
}

/// Settings › General › Song info: the language and country YouTube Music answers in,
/// for titles, names and shelves. Applies at once.
fn settings_song_info(app: &mut App, ui: &mut Ui) {
    use crate::locale::{self, COUNTRIES, LANGUAGES};
    let mut pick = app.locale;
    settings_section(ui, tr!("settings-song-info"), None, None, |ui| {
        setting_row(ui, tr!("settings-song-info-language"), Some(tr!("settings-song-info-language-desc")), |ui| {
            let current = locale::language(pick.hl).map_or_else(|| pick.hl.to_owned(), locale::language_label);
            let btn = dropdown_button(ui, &current, 210.0, tr!("settings-song-info-language"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 260.0);
                dropdown_list(ui, 320.0, |ui| {
                    for l in LANGUAGES {
                        if option_row(ui, &locale::language_label(l), l.0 == pick.hl).clicked() {
                            pick.hl = l.0;
                            ui.close();
                        }
                    }
                });
            });
        });
        divider(ui);
        setting_row(ui, tr!("settings-song-info-country"), Some(tr!("settings-song-info-country-desc")), |ui| {
            let current = crate::i18n::country_name(pick.gl);
            let btn = dropdown_button(ui, &current, 210.0, tr!("settings-song-info-country"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 260.0);
                dropdown_list(ui, 320.0, |ui| {
                    for c in COUNTRIES {
                        if option_row(ui, &crate::i18n::country_name(c.0), c.0 == pick.gl).clicked() {
                            pick.gl = c.0;
                            ui.close();
                        }
                    }
                });
            });
        });
    });
    if pick != app.locale {
        app.locale = pick;
        app.set_locale();
    }
}

/// Settings › Window.
fn settings_window(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-window"), None, None, |ui| {
        setting_row(ui, tr!("settings-open-on"), Some(tr!("settings-open-on-desc")), |ui| {
            let current = super::start_page_label(&app.start_page);
            let btn = dropdown_button(ui, &current, 200.0, tr!("settings-open-on"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 200.0);
                for (_, page) in super::START_PAGES {
                    // Podcasts is a Library tab only with Settings › Playback › Show podcasts on.
                    if page == Page::Library(LibTab::Podcasts) && !app.show_podcasts && app.start_page != page {
                        continue;
                    }
                    if option_row(ui, &super::start_page_label(&page), page == app.start_page).clicked() {
                        app.start_page = page;
                        ui.close();
                    }
                }
            });
        });
        if cfg!(target_os = "macos") {
            divider(ui);
            setting_row(ui, tr!("settings-menu-bar-icon"), Some(tr!("settings-menu-bar-icon-desc")), |ui| {
                toggle(ui, &mut app.menu_bar_icon, tr!("settings-menu-bar-icon"));
            });
        }
        divider(ui);
        // Linux tray icons only open their menu on click.
        let how = if cfg!(target_os = "linux") {
            tr!("settings-close-to-tray-desc-linux")
        } else {
            tr!("settings-close-to-tray-desc")
        };
        setting_row(ui, tr!("settings-close-to-tray"), Some(how), |ui| {
            toggle(ui, &mut app.close_to_tray, tr!("settings-close-to-tray"));
        });
        if let Some(e) = &app.tray_error {
            ui.label(RichText::new(e).font(theme::regular(12.5)).color(theme::RED));
            ui.add_space(8.0);
        }
        // Linux tray icons can't tell a click from a menu request.
        if app.close_to_tray && !cfg!(target_os = "linux") {
            divider(ui);
            setting_row(ui, tr!("settings-tray-click-plays"), Some(tr!("settings-tray-click-plays-desc")), |ui| {
                toggle(ui, &mut app.tray_click_plays, tr!("settings-tray-click-plays"));
            });
        }
        if crate::autostart::supported() {
            use crate::autostart::Start;
            divider(ui);
            let label = |s: Start| match s {
                Start::Off => tr!("settings-autostart-off"),
                Start::Window => tr!("settings-autostart-window"),
                Start::Minimized => tr!("settings-autostart-minimized"),
                Start::Tray => tr!("settings-autostart-tray"),
            };
            setting_row(ui, tr!("settings-autostart"), Some(tr!("settings-autostart-desc")), |ui| {
                let btn = dropdown_button(ui, label(app.autostart), 200.0, tr!("settings-autostart"));
                widgets::menu_popup(&btn).show(|ui| {
                    widgets::menu_body(ui, 200.0);
                    for s in Start::ALL {
                        if option_row(ui, label(s), s == app.autostart).clicked() {
                            app.set_autostart(s);
                            ui.close();
                        }
                    }
                });
            });
            if let Some(e) = &app.autostart_error {
                ui.label(RichText::new(e).font(theme::regular(12.5)).color(theme::RED));
                ui.add_space(8.0);
            }
        }
        if crate::notify::SUPPORTED {
            divider(ui);
            let ok = crate::notify::available();
            let desc = if ok {
                tr!("settings-song-notifications-desc")
            } else {
                tr!("settings-song-notifications-unavailable")
            };
            ui.add_enabled_ui(ok, |ui| {
                setting_row(ui, tr!("settings-song-notifications"), Some(desc), |ui| {
                    toggle(ui, &mut app.song_notifications, tr!("settings-song-notifications"));
                });
            });
        }
        divider(ui);
        setting_row(ui, tr!("settings-collapse-sidebar"), Some(tr!("settings-collapse-sidebar-desc")), |ui| {
            // What shows: a theme that starts as a rail turns the setting around.
            let mut collapsed = super::shell::is_rail(app);
            if toggle(ui, &mut collapsed, tr!("settings-collapse-sidebar")).changed() {
                app.sidebar_collapsed = !app.sidebar_collapsed;
            }
        });
    });
}

/// Settings › Advanced: how the window's drawn, which takes a restart.
fn settings_advanced(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-advanced"), None, None, |ui| {
        if cfg!(target_os = "linux") {
            use super::titlebar::Choice;
            let dir = app.backend.data_dir().to_owned();
            let saved = Choice::load(&dir);
            setting_row(ui, tr!("settings-title-bar"), Some(tr!("settings-title-bar-desc")), |ui| {
                let btn = dropdown_button(ui, saved.label(), 120.0, tr!("settings-title-bar"));
                widgets::menu_popup(&btn).show(|ui| {
                    widgets::menu_body(ui, 120.0);
                    for c in Choice::ALL {
                        if option_row(ui, c.label(), c == saved).clicked() {
                            if let Err(e) = c.save(&dir) {
                                log::warn!("title bar: couldn't save the setting: {e}");
                            }
                            ui.close();
                        }
                    }
                });
            });
            divider(ui);
        }
        let api = crate::renderer::api_name();
        let title = tr!("settings-draw-with", api = api);
        let desc = tr!("extra-renderer-desc", api = api);
        setting_row(ui, &title, Some(&desc), |ui| {
            if toggle(ui, &mut app.wgpu_renderer, &title).changed() {
                use crate::renderer::Renderer;
                let r = if app.wgpu_renderer { Renderer::Wgpu } else { Renderer::OpenGl };
                if let Err(e) = crate::renderer::save(app.backend.data_dir(), r) {
                    log::warn!("renderer: couldn't save the setting: {e}");
                }
            }
        });
        if cfg!(windows) {
            divider(ui);
            let title = tr!("settings-disable-rtss");
            let desc = tr!("settings-disable-rtss-desc");
            setting_row(ui, title, Some(desc), |ui| {
                if toggle(ui, &mut app.disable_rtss, title).changed()
                    && let Err(e) = crate::rtss::save(app.backend.data_dir(), app.disable_rtss)
                {
                    log::warn!("rtss: couldn't save the setting: {e}");
                }
            });
        }
    });
}

/// Settings › Mini player.
fn settings_mini(app: &mut App, ui: &mut Ui) {
    use super::mini;
    let dir = app.backend.data_dir().to_owned();
    let opengl = crate::renderer::active() == crate::renderer::Renderer::OpenGl;
    let desc = if opengl {
        tr!("settings-pill-mini-player-desc")
    } else {
        tr!("settings-pill-mini-player-desc-needs-opengl")
    };
    settings_section(ui, tr!("settings-mini-player"), None, None, |ui| {
        ui.add_enabled_ui(opengl, |ui| {
            setting_row(ui, tr!("settings-pill-mini-player"), Some(desc), |ui| {
                let mut on = opengl && mini::pill_saved(&dir);
                if toggle(ui, &mut on, tr!("settings-pill-mini-player")).changed()
                    && let Err(e) = mini::save_pill(&dir, on)
                {
                    log::warn!("mini player: couldn't save the style: {e}");
                }
            });
            divider(ui);
            setting_row(ui, tr!("settings-mini-autohide"), Some(tr!("settings-mini-autohide-desc")), |ui| {
                toggle(ui, &mut app.mini.lyrics_autohide, tr!("settings-mini-autohide"));
            });
            divider(ui);
            setting_row(ui, tr!("settings-mini-pill-extended"), Some(tr!("settings-mini-pill-extended-desc")), |ui| {
                toggle(ui, &mut app.mini.pill_extended, tr!("settings-mini-pill-extended"));
            });
            divider(ui);
            setting_row(ui, tr!("settings-mini-cover-bg"), Some(tr!("settings-mini-cover-bg-desc")), |ui| {
                toggle(ui, &mut app.mini.cover_bg, tr!("settings-mini-cover-bg"));
            });
            if app.mini.cover_bg {
                divider(ui);
                setting_row_wide(ui, tr!("settings-mini-cover-blur"), None, SLIDER_W, |ui| {
                    step_slider(ui, &mut app.mini.cover_blur, (0.0, 10.0, 1.0), Some(0.0), |v| format!("{}", v.round() as u32), tr!("settings-mini-cover-blur"));
                });
                divider(ui);
                setting_row_wide(ui, tr!("settings-mini-cover-opacity"), None, SLIDER_W, |ui| {
                    // Fills from the left like a level; a double-click still goes to 100%.
                    step_slider_home(ui, &mut app.mini.cover_opacity, (0.0, 100.0, 1.0), Some(0.0), Some(100.0), |v| format!("{}%", v.round() as u32), tr!("settings-mini-cover-opacity"));
                });
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-keep-on-top"), Some(tr!("settings-keep-on-top-desc")), |ui| {
            let mut on = app.mini.pinned;
            if toggle(ui, &mut on, tr!("settings-keep-on-top")).changed() {
                app.mini.set_pinned(ui.ctx(), on);
            }
        });
        // winit can't keep a Wayland window above others; an X11 one (XWayland) can.
        if crate::wayland_session() {
            divider(ui);
            setting_row(ui, tr!("settings-keep-on-top-wayland"), Some(tr!("settings-keep-on-top-wayland-desc")), |ui| {
                toggle(ui, &mut app.mini_x11, tr!("settings-keep-on-top-wayland"));
            });
        }
    });
}

/// Settings › Appearance › Window material: Windows 11's Mica, Mica Alt or Acrylic.
fn settings_backdrop(app: &mut App, ui: &mut Ui) {
    use crate::backdrop::{self, Backdrop};
    let saved = backdrop::load(app.backend.data_dir());
    let opengl = crate::renderer::active() == crate::renderer::Renderer::OpenGl;
    let desc = if opengl { tr!("settings-window-material-desc") } else { tr!("settings-window-material-desc-needs-opengl") };
    let mut pick = None;
    ui.add_enabled_ui(opengl, |ui| {
        setting_row(ui, tr!("settings-window-material"), Some(desc), |ui| {
            let btn = dropdown_button(ui, saved.label(), 160.0, tr!("settings-window-material"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 160.0);
                for b in Backdrop::ALL {
                    if option_row(ui, b.label(), b == saved).clicked() {
                        pick = Some(b);
                        ui.close();
                    }
                }
            });
        });
    });
    if let Some(b) = pick
        && let Err(e) = backdrop::save(app.backend.data_dir(), b)
    {
        log::warn!("backdrop: couldn't save the setting: {e}");
    }
}

/// Settings › App icon.
fn settings_app_icon(app: &mut App, ui: &mut Ui) {
    // Linux desktops take the icon from the app's menu entry.
    let (what, more) = if cfg!(target_os = "linux") {
        (tr!("settings-app-icon-note-linux"), "")
    } else {
        (tr!("settings-app-icon-note"), " A pinned taskbar icon can take a moment to catch up.")
    };
    settings_section(ui, tr!("settings-app-icon"), Some(crate::appicon::get(app.app_icon).name()), Some(&format!("{what}.{more}")), |ui| {
        if filter_show(ui, what) {
            ui.add_space(14.0);
            app_icons(app, ui);
            ui.add_space(14.0);
        }
        divider(ui);
        setting_row(ui, tr!("settings-preview"), Some(tr!("settings-preview-desc")), |ui| {
            icon_preview(ui, crate::appicon::get(app.app_icon));
        });
    });
}

/// Settings › Connections, above Discord's sections (`presence::settings`).
fn settings_connections(app: &mut App, ui: &mut Ui) {
    let mut remote_enabled = app.remote_enabled;
    settings_section(ui, tr!("settings-connections"), None, None, |ui| {
        setting_row(ui, tr!("settings-stream-deck"), Some(tr!("settings-stream-deck-desc")), |ui| {
            toggle(ui, &mut remote_enabled, tr!("settings-stream-deck"));
        });
        divider(ui);
        let busy = app.lastfm_busy.load(Ordering::Relaxed);
        let available = crate::lastfm::available();
        let desc = match &app.lastfm_user {
            Some(name) => tr!("settings-lastfm-connected", name = name.as_str()),
            None if !available => tr!("settings-lastfm-unavailable").to_owned(),
            None if busy => tr!("settings-lastfm-allow").to_owned(),
            None => tr!("settings-lastfm-desc").to_owned(),
        };
        let (mut connect, mut disconnect) = (false, false);
        setting_row(ui, "Last.fm", Some(&desc), |ui| {
            if app.lastfm_user.is_some() {
                disconnect = pill(ui, tr!("settings-disconnect"), None, false).clicked();
            } else if busy {
                widgets::loader(ui);
            } else if available {
                connect = pill(ui, tr!("settings-connect"), None, false).clicked();
            }
        });
        if connect {
            app.lastfm_sign_in();
        }
        if disconnect {
            app.lastfm_sign_out();
        }
        divider(ui);
        let busy = app.listenbrainz_busy.load(Ordering::Relaxed);
        let desc = match &app.listenbrainz_user {
            Some(name) => tr!("settings-listenbrainz-connected", name = name.as_str()),
            None => tr!("settings-listenbrainz-desc").to_owned(),
        };
        let (mut connect, mut disconnect) = (false, false);
        let typed = !app.listenbrainz_token.trim().is_empty();
        setting_row(ui, "ListenBrainz", Some(&desc), |ui| {
            if app.listenbrainz_user.is_some() {
                disconnect = pill(ui, tr!("settings-disconnect"), None, false).clicked();
            } else if busy {
                widgets::loader(ui);
            } else {
                connect = pill(ui, tr!("settings-connect"), None, typed).clicked() && typed;
            }
        });
        // Shown with its row in a search.
        if app.listenbrainz_user.is_none() && filter_hit(&format!("ListenBrainz {desc}")) {
            let resp = super::text_field(ui, tr!("settings-user-token"), &mut app.listenbrainz_token, false, tr!("settings-listenbrainz-token-hint"));
            connect |= typed && !busy && resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.horizontal(|ui| {
                ui.hyperlink_to(widgets::ui_text(tr!("settings-listenbrainz-token-link"), theme::regular(12.5), if theme::light() { Color32::from_rgb(0, 102, 204) } else { Color32::from_rgb(62, 166, 255) }), "https://listenbrainz.org/settings/");
            });
            ui.add_space(12.0);
        }
        if connect {
            app.listenbrainz_connect();
        }
        if disconnect {
            app.listenbrainz_sign_out();
        }
    });
    app.remote_enabled = remote_enabled;
}

/// Settings › Updates.
fn settings_updates(app: &mut App, ui: &mut Ui) {
    let state = app.updater.as_ref().map(|u| u.state());
    let installed = super::updatable();
    let (mut check, mut restart, mut channel) = (false, false, None);
    settings_section(ui, tr!("settings-updates"), None, None, |ui| {
        use crate::update::State;
        let status = if !installed {
            tr!("settings-updates-dev-build").to_owned()
        } else {
            match &state {
                Some(State::Checking) => tr!("settings-checking-for-updates").to_owned(),
                Some(State::UpToDate) => tr!("settings-up-to-date", version = crate::update::current_version()),
                Some(State::Downloading { version, percent }) => tr!("settings-update-downloading", version = version.as_str(), percent = *percent),
                Some(State::Ready { version, .. }) => tr!("settings-update-ready", version = version.as_str()),
                Some(State::Available { version, .. }) => tr!("settings-update-available", version = version.as_str(), step = crate::update::package_step()),
                Some(State::RateLimited { until }) => {
                    let secs = until.saturating_duration_since(std::time::Instant::now()).as_secs();
                    tr!("settings-update-rate-limited", minutes = secs.div_ceil(60).max(1))
                }
                Some(State::Failed(e)) => tr!("settings-update-failed", error = e.to_string()),
                _ => tr!("settings-version", version = crate::update::current_version()),
            }
        };
        let auto_desc = if crate::update::packaged() {
            tr!("settings-automatic-updates-desc-packaged")
        } else {
            tr!("settings-automatic-updates-desc")
        };
        setting_row(ui, tr!("settings-automatic-updates"), Some(auto_desc), |ui| {
            ui.add_enabled_ui(installed, |ui| toggle(ui, &mut app.auto_update, tr!("settings-automatic-updates")));
        });
        divider(ui);
        // A Flatpak gets whichever version Flatpak gives it: there's no channel to pick.
        if !crate::update::flatpak() {
            let desc = tr!("extra-channel-release-desc");
            setting_row(ui, tr!("settings-update-channel"), Some(desc), |ui| {
                ui.add_enabled_ui(installed, |ui| {
                    let btn = dropdown_button(ui, if app.update_nightly { tr!("settings-nightly") } else { tr!("settings-stable") }, 140.0, tr!("settings-update-channel"));
                    widgets::menu_popup(&btn).show(|ui| {
                        widgets::menu_body(ui, 140.0);
                        for (label, nightly) in [(tr!("settings-stable"), false), (tr!("settings-nightly"), true)] {
                            if option_row(ui, label, nightly == app.update_nightly).clicked() {
                                channel = Some(nightly);
                                ui.close();
                            }
                        }
                    });
                });
            });
            divider(ui);
        }
        setting_row(ui, tr!("settings-status"), Some(&status), |ui| {
            if !installed {
                return;
            }
            match &state {
                Some(State::Ready { .. }) => restart = pill(ui, tr!("settings-restart-to-update"), Some(icon::SPARKLES), true).clicked(),
                // A Flatpak has nothing to download: Flatpak updates it.
                Some(State::Available { url, .. }) if !crate::update::flatpak() => {
                    if pill(ui, tr!("settings-download"), Some(icon::SPARKLES), true).clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                    }
                }
                Some(State::Checking | State::Downloading { .. }) => {
                    widgets::loader(ui);
                }
                _ => check = pill(ui, tr!("settings-check-now"), None, false).clicked(),
            }
        });
        // The other kind of Linux install, still there beside this one.
        if let Some((kind, cmd)) = crate::update::other_copy() {
            divider(ui);
            setting_row(ui, tr!("settings-another-copy"), Some(&tr!("settings-another-copy-desc", kind = kind.to_string(), cmd = cmd.to_string())), |_| {});
        }
        // Release notes for the version that's ready, else the one running.
        let (notes_v, ready) = match &state {
            Some(State::Ready { version, .. } | State::Available { version, .. }) => (version.clone(), true),
            _ => (crate::update::current_version(), false),
        };
        if let Some(md) = app.updater.as_ref().and_then(|u| u.notes(&notes_v)).filter(|_| !filtering()) {
            divider(ui);
            let id = egui::Id::unique(("whats-new-open", &notes_v));
            let mut open = ui.data(|d| d.get_temp(id)).unwrap_or(ready);
            ui.add_space(12.0);
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
            let resp = widgets::named(resp, tr!("settings-whats-new")).on_hover_cursor(egui::CursorIcon::PointingHand);
            widgets::icon_at(ui, pos2(rect.left() + 8.0, rect.center().y), if open { icon::CHEVRON_DOWN } else { icon::CHEVRON_RIGHT }, 16.0, theme::text());
            ui.painter().text(pos2(rect.left() + 24.0, rect.center().y), Align2::LEFT_CENTER, tr!("settings-whats-new-in", version = notes_v.to_string()), theme::semibold(14.0), theme::text());
            if resp.clicked() {
                open = !open;
                ui.data_mut(|d| d.insert_temp(id, open));
            }
            if open {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.vertical(|ui| {
                        crate::ui::notes::show(ui, &crate::ui::notes::parse(&md), 13.5);
                        ui.add_space(6.0);
                        crate::ui::notes::github_link(ui);
                    });
                });
            }
            ui.add_space(12.0);
        }
    });
    if let Some(nightly) = channel {
        app.set_update_nightly(nightly);
    }
    if check && let Some(u) = &app.updater {
        u.check();
    }
    if restart {
        app.restart_to_update(ui.ctx());
    }
}

/// Settings › Keyboard shortcuts.
fn settings_shortcuts(ui: &mut Ui) {
    settings_section(ui, tr!("settings-keyboard-shortcuts"), None, None, |ui| {
        let keys: &[(&str, &[&str])] = &[
            (tr!("settings-play-pause"), &[tr!("settings-space")]),
            (tr!("settings-next-previous-song"), &[tr!("settings-ctrl"), "→ / ←"]),
            (tr!("settings-volume-up-down"), &[tr!("settings-ctrl"), "↑ / ↓"]),
            (tr!("settings-shortcut-seek"), &["← / →"]),
            (tr!("settings-shortcut-command-palette"), &[tr!("settings-ctrl"), "K"]),
            (tr!("settings-search"), &[tr!("settings-ctrl"), "F"]),
            (tr!("settings-shortcut-find-in-list"), &[tr!("settings-ctrl"), tr!("settings-shift"), "F"]),
            (tr!("settings-lyrics-and-now-playing"), &["L"]),
            (tr!("settings-shortcut-queue"), &["Q"]),
            (tr!("settings-shortcut-full-screen"), &["F / F11"]),
            (tr!("settings-shortcut-video-fill"), &["Z"]),
            (tr!("settings-mini-player-on-off"), &[tr!("settings-ctrl"), "M"]),
            (tr!("settings-back-forward"), &[tr!("settings-alt"), "← / →"]),
            (tr!("settings-shortcut-back-forward-mouse"), &[tr!("settings-side-buttons")]),
            (tr!("settings-refresh-the-page"), &[tr!("settings-f5-ctrl-r")]),
            (tr!("settings-zoom-in-out"), &[tr!("settings-ctrl"), "+ / −"]),
            (tr!("settings-shortcut-zoom-reset"), &[tr!("settings-ctrl"), "0"]),
            (tr!("settings-shortcut-leave"), &[tr!("settings-esc")]),
            (tr!("settings-shortcut-click-queue"), &[tr!("settings-ctrl"), tr!("settings-click")]),
            (tr!("settings-shortcut-click-select"), &[tr!("settings-shift"), tr!("settings-click")]),
        ];
        for (i, (what, combo)) in keys.iter().enumerate() {
            if !filter_show(ui, &format!("{what} {}", combo.join(" "))) {
                continue;
            }
            if i > 0 {
                divider(ui);
            }
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
            ui.painter().text(pos2(rect.left(), rect.center().y), Align2::LEFT_CENTER, *what, theme::regular(14.0), theme::text());
            let mut x = rect.right();
            for (j, k) in combo.iter().enumerate().rev() {
                x = keycap(ui, pos2(x, rect.center().y), k) - 6.0;
                if j > 0 {
                    let plus = ui.painter().text(pos2(x, rect.center().y), Align2::RIGHT_CENTER, "+", theme::regular(13.0), theme::text_dim());
                    x = plus.left() - 6.0;
                }
            }
        }
    });
}

/// Settings › About.
fn settings_about(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-about"), None, None, |ui| {
        // Text can't be selected in the app: the version for a bug report is copied
        // with the button, or a double-click on the row.
        // The bare version, as the bug report's "ytm-rs version" field wants it.
        let version = crate::update::build_version();
        // The row only senses hover, so it's no extra Tab stop: the pill is the one for
        // the keyboard and screen readers.
        let (mut copy, mut on_pill) = (false, false);
        let row = setting_row_response(ui, &tr!("window-app-version", name = crate::APP_NAME, version = version.as_str()), Some(tr!("settings-about-tagline")), 210.0, |ui| {
            let p = pill(ui, tr!("settings-copy"), Some(icon::COPY), false);
            (copy, on_pill) = (p.clicked(), p.contains_pointer());
        });
        let twice = row.filter(|r| r.contains_pointer() && !on_pill).is_some_and(|r| {
            r.on_hover_text(tr!("settings-copy-version-tip"));
            let (click, double, now) = ui.input(|i| {
                let p = &i.pointer;
                (p.primary_clicked(), p.button_double_clicked(egui::PointerButton::Primary), i.time)
            });
            let delay = ui.ctx().options(|o| o.input_options.max_double_click_delay);
            // Both clicks have to land on the row: a first click that closed a popup over it doesn't count.
            let id = egui::Id::unique("about-version-click");
            let last = ui.data_mut(|d| {
                let last = d.get_temp::<f64>(id);
                if click {
                    d.insert_temp(id, now);
                }
                last
            });
            click && double && last.is_some_and(|t| now - t <= delay)
        });
        if copy || twice {
            ui.ctx().copy_text(version);
            app.toast(tr!("settings-version-copied"));
        }
        divider(ui);
        setting_row(ui, tr!("settings-log-files"), Some(tr!("settings-log-files-desc")), |ui| {
            if pill(ui, tr!("settings-open"), Some(icon::FOLDER_OPEN), false).clicked() {
                crate::downloads::open_dir(&crate::data_dir());
            }
        });
        for (title, desc) in [
            (tr!("settings-lyrics"), tr!("settings-about-lyrics-sources")),
            (tr!("settings-themes"), tr!("settings-about-themes-credit")),
            (tr!("settings-background"), tr!("settings-about-background-credit")),
            (tr!("settings-fonts-and-icons"), tr!("settings-about-fonts-credit")),
        ] {
            divider(ui);
            setting_row(ui, title, Some(desc), |_| {});
        }
    });
}

/// The last thing on the page: the app icon, its name and its download count.
fn settings_sign_off(app: &mut App, ui: &mut Ui) {
    let downloads = app.updater.as_ref().and_then(|u| u.downloads());
    let text = match downloads {
        // The number for the language to pick its plural by; shown with its separators.
        Some(n) => tr!("settings-downloads-and-counting", count = n, shown = thousands(n)),
        None => tr!("settings-counting-downloads").to_owned(),
    };
    ui.add_space(40.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 96.0), Sense::hover());
    crate::appicon::get(app.app_icon).paint_at(ui, Rect::from_center_size(pos2(rect.center().x, rect.top() + 22.0), vec2(44.0, 44.0)));
    ui.painter().text(pos2(rect.center().x, rect.top() + 58.0), Align2::CENTER_CENTER, crate::APP_NAME, theme::bold(17.0), theme::text());
    ui.painter().text(pos2(rect.center().x, rect.top() + 82.0), Align2::CENTER_CENTER, text, theme::regular(13.0), theme::text_dim());
}

/// Settings › Network: the stream fallback, proxy, and connection test.
fn network(app: &mut App, ui: &mut Ui) {
    use crate::proxy::{self, Setting};
    const HIGHLIGHT_SECS: f64 = 3.0;
    let label = tr!("settings-backup-stream");
    setting_row(ui, label, Some(tr!("settings-backup-stream-desc")), |ui| {
        let response = toggle(ui, &mut app.backup_stream, label);
        let now = ui.input(|input| input.time);
        if std::mem::take(&mut app.reveal_backup_setting) {
            response.scroll_to_me(Some(egui::Align::Center));
            response.request_focus();
            app.backup_setting_highlight_until = now + HIGHLIGHT_SECS;
        }
        let remaining = app.backup_setting_highlight_until - now;
        if remaining > 0.0 {
            let elapsed = (HIGHLIGHT_SECS - remaining) as f32;
            let pulse = 0.5 + 0.5 * (elapsed * std::f32::consts::TAU).cos();
            let fade = (remaining / theme::secs(0.25)).min(1.0) as f32;
            let color = theme::with_alpha(app.accent_color(), (0.2 + 0.8 * pulse) * fade);
            let stroke = egui::Stroke::new(2.0, color);
            ui.painter().rect_stroke(response.rect.expand(4.0), response.rect.height() / 2.0 + 4.0, stroke, egui::StrokeKind::Outside);
            ui.ctx().request_repaint();
        }
        if response.changed() {
            app.backend.set_backup_stream(app.backup_stream);
        }
    });
    divider(ui);
    let same = |a: &Setting, b: &Setting| std::mem::discriminant(a) == std::mem::discriminant(b);
    let mut pick = None;
    setting_row(ui, tr!("settings-proxy"), Some(tr!("settings-proxy-desc")), |ui| {
        let btn = dropdown_button(ui, app.proxy_mode.label(), 220.0, tr!("settings-proxy"));
        widgets::menu_popup(&btn).show(|ui| {
            widgets::menu_body(ui, 220.0);
            for s in [Setting::System, Setting::Off, Setting::Custom(String::new())] {
                if option_row(ui, s.label(), same(&s, &app.proxy_mode)).clicked() {
                    pick = Some(s);
                    ui.close();
                }
            }
        });
    });
    if let Some(s) = pick {
        app.proxy_error = None;
        *app.proxy_test.lock().unwrap() = None;
        app.proxy_mode = s.clone();
        // System and Off take effect as picked; a custom address once it's saved.
        if !matches!(s, Setting::Custom(_)) {
            match proxy::save(app.backend.data_dir(), &s) {
                Ok(()) => app.proxy_saved = s,
                Err(e) => app.proxy_error = Some(format!("{e:#}")),
            }
        }
    }
    match &app.proxy_mode {
        Setting::System => {
            divider(ui);
            // Read from the registry: every couple of seconds, not every frame.
            let now = ui.input(|i| i.time);
            let id = egui::Id::unique("windows-proxy-desc");
            let cached = ui.data(|d| d.get_temp::<(f64, String)>(id)).filter(|(at, _)| now - at < 2.0);
            let desc = match cached {
                Some((_, desc)) => desc,
                None => {
                    let desc = match (proxy::system(), cfg!(windows)) {
                        (Some(p), true) => tr!("settings-proxy-windows-uses", proxy = proxy::redact(&p)),
                        (None, true) => tr!("settings-proxy-windows-none").to_owned(),
                        (Some(p), false) => tr!("settings-proxy-environment-sets", proxy = proxy::redact(&p)),
                        (None, false) => tr!("settings-proxy-environment-none").to_owned(),
                    };
                    ui.data_mut(|d| d.insert_temp(id, (now, desc.clone())));
                    desc
                }
            };
            setting_row(ui, if cfg!(windows) { tr!("settings-windows-proxy") } else { tr!("settings-system-proxy") }, Some(&desc), |_| {});
        }
        Setting::Custom(_) if !filter_hit(tr!("settings-proxy-address")) => {}
        Setting::Custom(_) => {
            divider(ui);
            ui.add_space(12.0);
            super::text_field(ui, tr!("settings-address"), &mut app.proxy_url, false, "http://127.0.0.1:8080 or socks5://user:pass@host:1080");
            ui.add_space(10.0);
            let custom = Setting::Custom(app.proxy_url.trim().to_owned());
            let saved = app.proxy_saved == custom;
            let mut save = false;
            ui.horizontal(|ui| {
                save = pill(ui, if saved { tr!("settings-saved") } else { tr!("settings-save") }, None, !saved).clicked() && !saved;
                ui.add_space(8.0);
                let note = if cfg!(windows) { tr!("settings-proxy-password-note") } else { tr!("settings-proxy-password-note-system") };
                widgets::note(ui, note, theme::regular(12.5), theme::text_dim());
            });
            if save {
                match proxy::save(app.backend.data_dir(), &custom) {
                    Ok(()) => {
                        app.proxy_saved = custom;
                        app.proxy_error = None;
                    }
                    Err(e) => app.proxy_error = Some(format!("{e:#}")),
                }
            }
            ui.add_space(12.0);
        }
        Setting::Off => {}
    }
    if let Some(e) = &app.proxy_error {
        ui.label(RichText::new(e).font(theme::regular(12.5)).color(theme::RED));
        ui.add_space(8.0);
    }
    divider(ui);
    let result = app.proxy_test.lock().unwrap().clone();
    let desc = match &result {
        Some(Some((_, msg))) => msg.clone(),
        Some(None) => tr!("settings-checking").to_owned(),
        None => tr!("settings-proxy-test-desc").to_owned(),
    };
    setting_row(ui, tr!("settings-test-connection"), Some(&desc), |ui| {
        if matches!(result, Some(None)) {
            widgets::loader(ui);
        } else if pill(ui, tr!("settings-test"), None, false).clicked() {
            let s = match &app.proxy_mode {
                Setting::Custom(_) => Setting::Custom(app.proxy_url.trim().to_owned()),
                other => other.clone(),
            };
            let (slot, b) = (app.proxy_test.clone(), app.backend.clone());
            *slot.lock().unwrap() = Some(None);
            app.backend.spawn(async move {
                let out = match proxy::test(&s).await {
                    Ok(t) => (true, tr!("settings-test-working", ms = t.as_millis() as u64)),
                    Err(e) => (false, tr!("settings-test-failed", error = format!("{e:#}"))),
                };
                *slot.lock().unwrap() = Some(Some(out));
                b.wake();
            });
        }
    });
}

/// The icon picker: a tile per icon in even rows, five across (two when that's too tight).
fn app_icons(app: &mut App, ui: &mut Ui) {
    let gap = 12.0;
    let avail = ui.available_width();
    let cols = if avail + gap >= 5.0 * (92.0 + gap) { 5.0 } else { 2.0 };
    let w = ((avail + gap) / cols - gap).floor();
    let mut picked = None;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = vec2(gap, gap);
        ui.horizontal_wrapped(|ui| {
            for v in crate::appicon::ALL {
                if app_icon_tile(ui, v, w, app.app_icon == v.id, app.accent_color()).clicked() {
                    picked = Some(v.id);
                }
            }
        });
    });
    if let Some(id) = picked {
        app.set_app_icon(ui.ctx(), id);
    }
}

fn app_icon_tile(ui: &mut Ui, v: &crate::appicon::Variant, w: f32, selected: bool, accent: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 112.0), Sense::click());
    let resp = named(resp, &tr!("settings-app-icon-named", name = v.name())).on_hover_cursor(egui::CursorIcon::PointingHand);
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let s = theme::anim_bool(ui.ctx(), resp.id.with("s"), selected, 0.2);
    let painter = ui.painter();
    painter.rect_filled(rect, 12.0, theme::glass(0.03 + 0.04 * h).lerp_to_gamma(theme::with_alpha(accent, 0.14), s));
    let ring = theme::glass(0.06).lerp_to_gamma(accent, s);
    painter.rect_stroke(rect, 12.0, egui::Stroke::new(2.0, ring), egui::StrokeKind::Inside);
    v.paint_at(ui, Rect::from_center_size(pos2(rect.center().x, rect.top() + 46.0), Vec2::splat(56.0)));
    // Narrow tiles get a smaller label so "YouTube Music" still fits.
    let font = theme::semibold(if w >= 108.0 { 13.0 } else { 12.0 });
    let label = widgets::galley(ui, v.name(), font.clone(), theme::text(), w - 8.0);
    widgets::text_at(ui, pos2(rect.center().x - label.size().x / 2.0, rect.top() + 84.0), v.name(), font, theme::text(), w - 8.0);
    resp
}

/// The chosen icon on a dark taskbar, as a running app (24 px) and in the tray (16 px).
fn icon_preview(ui: &mut Ui, v: &crate::appicon::Variant) {
    let (rect, _) = ui.allocate_exact_size(vec2(236.0, 48.0), Sense::hover());
    let rect = Rect::from_min_size(pos2(ui.max_rect().right() - 236.0, rect.top()), rect.size());
    let painter = ui.painter();
    painter.rect(rect, 10.0, Color32::from_rgb(28, 28, 28), egui::Stroke::new(1.0, Color32::from_white_alpha(18)), egui::StrokeKind::Inside);
    let mut x = rect.left() + 12.0;
    for c in [Color32::from_rgb(58, 123, 213), Color32::from_rgb(242, 179, 61)] {
        painter.rect_filled(Rect::from_center_size(pos2(x + 18.0, rect.center().y), Vec2::splat(20.0)), 4.0, c);
        x += 42.0;
    }
    let app = Rect::from_center_size(pos2(x + 20.0, rect.center().y), Vec2::splat(40.0));
    painter.rect_filled(app, 6.0, Color32::from_white_alpha(18));
    v.paint_at(ui, Rect::from_center_size(app.center() - vec2(0.0, 3.0), Vec2::splat(24.0)));
    painter.rect_filled(Rect::from_center_size(pos2(app.center().x, app.bottom() - 5.0), vec2(14.0, 3.0)), 2.0, Color32::from_rgb(108, 180, 255));
    x = app.right() + 10.0;
    painter.vline(x, Rect::from_center_size(rect.center(), vec2(1.0, 24.0)).y_range(), egui::Stroke::new(1.0, Color32::from_white_alpha(30)));
    v.paint_at(ui, Rect::from_center_size(pos2(x + 20.0, rect.center().y), Vec2::splat(16.0)));
    painter.text(pos2(x + 38.0, rect.center().y), Align2::LEFT_CENTER, "9:41 PM", theme::regular(12.0), Color32::from_gray(230));
}

/// Paint `v` into `rect`, from the ICO entry that fits its size in physical pixels.
/// The font setting: the theme's own, a bundled face, or one installed on this PC.
/// Returns the new choice ("" for the theme's).
fn font_picker(ui: &mut Ui) -> Option<String> {
    let current = theme::font_choice();
    let btn = dropdown_button(ui, if current.is_empty() { tr!("settings-themes-font") } else { &current }, 220.0, tr!("settings-font"));
    let just_opened = btn.clicked();
    let mut picked = None;
    widgets::menu_popup(&btn).show(|ui| {
        widgets::menu_body(ui, 220.0);
        dropdown_list(ui, 360.0, |ui| {
            let mut row = |ui: &mut Ui, label: &str, value: &str| {
                let on = current.eq_ignore_ascii_case(value);
                let r = option_row(ui, label, on);
                if on && just_opened {
                    r.scroll_to_me(Some(egui::Align::Center));
                }
                if r.clicked() {
                    picked = Some(value.to_owned());
                    ui.close();
                }
            };
            row(ui, tr!("settings-themes-font"), "");
            for name in theme::BUNDLED_FONTS {
                row(ui, name, name);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                widgets::note(ui, tr!("settings-installed-on-this-pc"), theme::semibold(12.0), theme::text_faint());
            });
            ui.add_space(4.0);
            let ctx = ui.ctx().clone();
            match theme::installed_fonts(move || ctx.request_repaint()) {
                Some(fonts) => {
                    for f in fonts {
                        row(ui, &f.name, &f.name);
                    }
                }
                None => {
                    ui.horizontal(|ui| {
                        ui.add_space(12.0);
                        widgets::note(ui, tr!("settings-looking-for-fonts"), theme::regular(13.0), theme::text_dim());
                    });
                }
            }
        });
    });
    picked.filter(|p| *p != current)
}

/// The output device that follows the system's choice. On Linux that's ALSA's default,
/// which plays through PipeWire or PulseAudio where they run.
fn system_default() -> &'static str {
    if cfg!(windows) { tr!("settings-windows-default") } else { tr!("settings-system-default") }
}

/// Where the music plays, by name: the sound card's or the speakers', saying so if
/// they're not there. Speakers are found in the background, so this is read afresh.
pub(super) fn destination_label(app: &App) -> String {
    use crate::destination::{self, Destination};
    let missing = || if app.destination_name.is_empty() { tr!("settings-not-connected", name = "?") } else { tr!("settings-not-connected", name = app.destination_name.as_str()) };
    match &app.destination {
        Destination::Local(None) => system_default().to_owned(),
        Destination::Local(Some(id)) => match app.output_devices.iter().find(|d| &d.id == id) {
            Some(d) => d.name.clone(),
            None if app.output_devices.is_empty() => app.destination_name.clone(),
            None => missing(),
        },
        Destination::Remote { members, .. } => match destination::find_all(members) {
            Some(found) => found.iter().map(|r| r.name.as_str()).collect::<Vec<_>>().join(", "),
            None => missing(),
        },
    }
}

fn play_on_picker(app: &mut App, ui: &mut Ui) {
    let btn = dropdown_button(ui, &destination_label(app), 210.0, tr!("settings-output-device"));
    let popup = widgets::menu_popup(&btn);
    play_on_menu(app, btn.clicked(), popup, 340.0);
}

/// "Play on", in `popup` (`opened` this frame): this computer's sound cards, then speakers
/// on the network. For Settings › Playback and the player bar's button.
pub(super) fn play_on_menu(app: &mut App, opened: bool, popup: egui::Popup, width: f32) {
    use crate::destination::{self, Destination};
    // Listed when opened, so a device that just connected shows up. Only then: the player
    // bar draws this every frame, and listing asks the system each time.
    // When speakers began to be looked for, to say so for a while: they answer in seconds.
    let since = egui::Id::unique("play-on-looking");
    if opened {
        let card = match &app.destination {
            Destination::Local(id) => id.as_deref(),
            Destination::Remote { .. } => None,
        };
        app.output_devices = crate::audio::output_devices(card);
        destination::discover();
        // The time first: reading it inside `data_mut` would wait on the lock it holds.
        let now = popup.ctx().input(|i| i.time);
        popup.ctx().data_mut(|d| d.insert_temp(since, now));
    }
    let mut pick: Option<(Destination, String)> = None;
    // It stays open on a pick, to watch the speaker connect or pick again.
    popup.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        // Speakers turn up as they answer, and connect a while after they're picked.
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        widgets::menu_body(ui, width);
        // As tall as what's in it: it scrolls only past what the window has room for.
        let room = ui.ctx().content_rect().height() - 140.0;
        dropdown_list(ui, room.max(200.0), |ui| {
            super::nowplaying::menu_caption(ui, tr!("settings-this-computer"));
            let speaker = Some(theme::icon::MONITOR_SPEAKER);
            // A sound card plays at once: nothing to watch, so the menu closes as it did.
            if option_row_marked(ui, system_default(), speaker, app.destination == Destination::Local(None)).clicked() {
                pick = Some((Destination::Local(None), String::new()));
                ui.close();
            }
            for d in &app.output_devices {
                if option_row_marked(ui, &d.name, speaker, app.destination == Destination::Local(Some(d.id.clone()))).clicked() {
                    pick = Some((Destination::Local(Some(d.id.clone())), d.name.clone()));
                    ui.close();
                }
            }
            widgets::menu_divider(ui);
            super::nowplaying::menu_caption(ui, tr!("settings-on-your-network"));
            // Speakers need the network looked over, which Windows' firewall asks about:
            // only once it's asked for. The menu stays open for them to turn up. It's the
            // setting in Settings › Playback, so it stays on: its switch turns it off here too.
            let hint = (!app.local_network).then(|| tr!("settings-local-network-hint"));
            if switch_row(ui, theme::icon::AIRPLAY, &mut app.local_network, tr!("settings-local-network"), hint).changed() {
                app.set_local_network();
                if app.local_network {
                    let now = ui.input(|i| i.time);
                    ui.data_mut(|d| d.insert_temp(since, now));
                }
            }
            if !app.local_network {
                return;
            }
            let found = destination::receivers();
            let state = app.audio.remote_state();
            for r in &found {
                if speaker_row(ui, r, app.destination.has(&r.id), &state).clicked() {
                    pick = Some((Destination::speaker(r), r.name.clone()));
                }
            }
            // Looking, for `LOOKING` after it's opened; then nothing, or that there's none.
            const LOOKING: f64 = 8.0;
            let now = ui.input(|i| i.time);
            let looking = ui.data(|d| d.get_temp::<f64>(since)).is_some_and(|t| now - t < LOOKING);
            let note = match (looking, found.is_empty()) {
                (true, true) => Some(tr!("settings-airplay-searching")),
                (true, false) => Some(tr!("settings-speakers-searching-more")),
                (false, true) => Some(tr!("settings-speakers-none")),
                (false, false) => None,
            };
            if let Some(note) = note {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
                if looking {
                    spinner(ui, pos2(r.left() + 20.0, r.center().y), 5.0, theme::text_faint());
                }
                widgets::text_at(ui, pos2(r.left() + 38.0, r.center().y - 8.0), note, theme::regular(13.0), theme::text_faint(), r.width() - 50.0);
            }
        });
    });
    if let Some((to, name)) = pick {
        app.audio.send(crate::audio::AudioCmd::SetDestination(to.clone()));
        app.destination = to;
        app.destination_name = name;
    }
}

/// A small circle going round, for something on its way.
fn spinner(ui: &Ui, center: egui::Pos2, radius: f32, color: egui::Color32) {
    let a = ui.input(|i| i.time) as f32 * 6.0;
    let points = (0..16).map(|i| {
        let t = a + i as f32 * 0.28;
        center + vec2(t.cos(), t.sin()) * radius
    });
    ui.painter().add(egui::Shape::line(points.collect(), egui::Stroke::new(1.5, color)));
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
}

/// A speaker on the network in "Play on": its kind's icon, its name and kind, and on the
/// one picked a check, a spinner while it connects, or why it isn't playing under it.
fn speaker_row(ui: &mut Ui, r: &crate::destination::Receiver, selected: bool, state: &crate::audio::RemoteState) -> egui::Response {
    use crate::audio::RemoteState;
    let why = match state {
        RemoteState::Failed(why) if selected => Some(why.as_str()),
        _ => None,
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), if why.is_some() { 52.0 } else { 34.0 }), Sense::click());
    let resp = widgets::named(resp, &r.name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    if h > 0.0 || selected {
        ui.painter().rect_filled(rect, theme::menu_item_radius(), theme::glass(0.05 * selected as u8 as f32 + 0.08 * h));
    }
    let kind = r.best();
    let y = rect.top() + 17.0;
    let x = rect.left() + 38.0;
    widgets::icon_at(ui, pos2(rect.left() + 20.0, y), kind.icon(), 15.0, theme::text_dim());
    let label = ui.painter().layout_no_wrap(kind.label().to_owned(), theme::regular(12.0), theme::text_faint());
    // At the edge, leaving room for the check only on the row that has it.
    let label_x = rect.right() - if selected { 36.0 } else { 12.0 } - label.size().x;
    ui.painter().galley(pos2(label_x, y - label.size().y / 2.0), label, theme::text_faint());
    let font = if selected { theme::semibold(14.0) } else { theme::regular(14.0) };
    widgets::text_at_elided(ui, pos2(x, y - 9.0), &r.name, font, theme::text(), label_x - 10.0 - x);
    if selected {
        let mark = pos2(rect.right() - 16.0, y);
        if *state == RemoteState::Connecting {
            spinner(ui, mark, 6.0, theme::text());
        } else {
            widgets::icon_at(ui, mark, theme::icon::CHECK, 15.0, theme::text());
        }
    }
    if let Some(why) = why {
        widgets::text_at_elided(ui, pos2(x, y + 10.0), why, theme::regular(12.0), theme::text_dim(), rect.right() - 16.0 - x);
    }
    resp
}

/// A menu row with a switch at its end, and `hint` under its label: a click anywhere on it
/// turns `on` over. One control; the switch is only drawn, as in the lyrics menu's.
fn switch_row(ui: &mut Ui, mark: char, on: &mut bool, label: &str, hint: Option<&str>) -> egui::Response {
    // The label and hint wrap: in some languages they don't fit on one line beside the switch.
    let w = ui.available_width();
    let label_g = ui.painter().layout(label.to_owned(), theme::regular(14.0), theme::text(), w - 89.0);
    let hint_g = hint.map(|h| ui.painter().layout(h.to_owned(), theme::regular(12.0), theme::text_faint(), w - 50.0));
    let height = 16.0 + label_g.size().y + hint_g.as_ref().map_or(0.0, |g| 1.0 + g.size().y);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, height.max(34.0)), Sense::click());
    let mut resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let value = *on;
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), value, label));
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    if h > 0.0 {
        ui.painter().rect_filled(rect, theme::menu_item_radius(), theme::glass(0.08 * h));
    }
    let t = theme::anim_bool(ui.ctx(), resp.id.with("t"), value, 0.16);
    let track = Rect::from_center_size(pos2(rect.right() - 27.0, rect.top() + 17.0), vec2(32.0, 18.0));
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    ui.painter().rect_filled(track, 9.0, theme::lerp_color(theme::glass(0.16 + 0.06 * h), accent, t));
    ui.painter().circle_filled(pos2(egui::lerp(track.left() + 9.0..=track.right() - 9.0, t), track.center().y), 7.0, Color32::WHITE);
    let x = rect.left() + 38.0;
    widgets::icon_at(ui, pos2(rect.left() + 20.0, rect.top() + 17.0), mark, 15.0, theme::text_dim());
    let label_h = label_g.size().y;
    ui.painter().galley(pos2(x, rect.top() + 8.0), label_g, theme::text());
    if let Some(g) = hint_g {
        ui.painter().galley(pos2(x, rect.top() + 9.0 + label_h), g, theme::text_faint());
    }
    resp
}

/// An equalizer preset's name (`eq::PRESETS`'), in the app's language.
fn eq_preset_label(name: &'static str) -> &'static str {
    eq_preset_message(name).unwrap_or(name)
}

fn eq_preset_message(name: &str) -> Option<&'static str> {
    Some(match name {
        "Flat" => tr!("settings-eq-flat"),
        "Bass boost" => tr!("settings-eq-bass-boost"),
        "Treble boost" => tr!("settings-eq-treble-boost"),
        "Vocal" => tr!("settings-eq-vocal"),
        "Rock" => tr!("settings-eq-rock"),
        "Pop" => tr!("settings-eq-pop"),
        "Electronic" => tr!("settings-eq-electronic"),
        "Acoustic" => tr!("settings-eq-acoustic"),
        "Classical" => tr!("settings-eq-classical"),
        "Late night" => tr!("settings-eq-late-night"),
        _ => return None,
    })
}

/// Settings › Playback › Equalizer.
fn settings_equalizer(app: &mut App, ui: &mut Ui) {
    use crate::audio::eq;
    settings_section(ui, tr!("settings-equalizer"), None, None, |ui| {
        setting_row(ui, tr!("settings-equalizer"), Some(tr!("settings-equalizer-desc")), |ui| {
            if toggle(ui, &mut app.eq_on, tr!("settings-equalizer")).changed() {
                app.set_eq();
            }
        });
        ui.add_enabled_ui(app.eq_on, |ui| {
            divider(ui);
            setting_row(ui, tr!("settings-preset"), None, |ui| {
                let btn = dropdown_button(ui, eq::preset_name(&app.eq_gains).map_or(tr!("settings-custom"), eq_preset_label), 180.0, tr!("settings-equalizer-preset"));
                let mut pick = None;
                widgets::menu_popup(&btn).show(|ui| {
                    widgets::menu_body(ui, 200.0);
                    dropdown_list(ui, 380.0, |ui| {
                        for (name, gains) in &eq::PRESETS {
                            if option_row(ui, eq_preset_label(name), app.eq_gains == *gains).clicked() {
                                pick = Some(*gains);
                                ui.close();
                            }
                        }
                    });
                });
                if let Some(g) = pick {
                    app.eq_gains = g;
                    app.set_eq();
                }
            });
            if filter_show(ui, tr!("settings-equalizer-search-words")) {
                divider(ui);
                if eq_bands(ui, &mut app.eq_gains) {
                    app.set_eq();
                }
            }
            divider(ui);
            setting_row(ui, tr!("settings-prevent-clipping"), Some(tr!("settings-prevent-clipping-desc")), |ui| {
                if toggle(ui, &mut app.eq_no_clip, tr!("settings-prevent-clipping")).changed() {
                    app.set_eq();
                }
            });
        });
    });
}

fn settings_tempo(app: &mut App, ui: &mut Ui) {
    let jam = app.jam.active();
    settings_section(ui, tr!("settings-playback-speed"), None, jam.then(tempo_in_jam), |ui| {
        setting_row(ui, tr!("settings-playback-speed"), Some(tr!("settings-playback-speed-desc")), |ui| {
            toggle(ui, &mut app.tempo_on, tr!("settings-playback-speed"));
        });
        ui.add_enabled_ui(app.tempo_on && !jam, |ui| {
            use crate::audio::tempo::{MAX_SPEED, MIN_SPEED};
            divider(ui);
            setting_row_wide(ui, tr!("settings-speed"), None, SLIDER_W, |ui| {
                step_slider(ui, &mut app.speed, (MIN_SPEED, MAX_SPEED, 0.05), Some(1.0), times, tr!("settings-speed"));
            });
            divider(ui);
            setting_row(ui, tr!("settings-keep-pitch"), Some(tr!("settings-keep-pitch-desc")), |ui| {
                toggle(ui, &mut app.keep_pitch, tr!("settings-keep-pitch"));
            });
            divider(ui);
            setting_row_wide(ui, tr!("settings-transpose"), Some(tr!("settings-transpose-desc")), SLIDER_W, |ui| {
                let mut v = app.transpose as f32;
                let max = crate::audio::tempo::MAX_SEMITONES as f32;
                step_slider(ui, &mut v, (-max, max, 1.0), Some(0.0), |v| semitones(v.round() as i32), tr!("settings-transpose"));
                app.transpose = v.round() as i32;
            });
            divider(ui);
            setting_row_wide(ui, tr!("settings-reverb"), Some(tr!("settings-reverb-desc")), SLIDER_W, |ui| {
                let mut v = app.reverb as f32;
                step_slider(ui, &mut v, (0.0, 100.0, 5.0), Some(0.0), |v| reverb_amount(v.round() as u8), tr!("settings-reverb"));
                app.reverb = v.round() as u8;
            });
            divider(ui);
            setting_row(ui, tr!("settings-reverb-room-size"), None, |ui| {
                let btn = dropdown_button(ui, app.reverb_room.label(), 120.0, tr!("settings-reverb-room-size"));
                widgets::menu_popup(&btn).show(|ui| {
                    widgets::menu_body(ui, 120.0);
                    for room in crate::audio::reverb::RoomSize::ALL {
                        if option_row(ui, room.label(), room == app.reverb_room).clicked() {
                            app.reverb_room = room;
                            ui.close();
                        }
                    }
                });
            });
        });
    });
}

pub(super) fn tempo_in_jam() -> &'static str {
    tr!("settings-playback-speed-jam-note")
}

/// A speed as it's shown: 1×, 1.5×, 1.25×.
pub(super) fn times(v: f32) -> String {
    format!("{}×", (v * 100.0).round() / 100.0)
}

/// A reverb amount as it's shown: Off, 40%.
pub(super) fn reverb_amount(n: u8) -> String {
    if n == 0 { tr!("ui-off").to_owned() } else { format!("{n}%") }
}

/// A transpose as it's shown: 0, +2, −3.
pub(super) fn semitones(n: i32) -> String {
    match n {
        0 => "0".to_owned(),
        n if n > 0 => format!("+{n}"),
        n => format!("\u{2212}{}", -n),
    }
}

/// The equalizer's bands as vertical sliders, over the curve they make together.
/// Drag or click to set one, or double-click for 0 dB.
/// True if one changed.
fn eq_bands(ui: &mut Ui, gains: &mut crate::audio::eq::Gains) -> bool {
    use crate::audio::eq::{BANDS, MAX_DB, response};
    const LABELS: [&str; 10] = ["31", "62", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"];
    const NAMES: [&str; 10] = ["31 Hz", "62 Hz", "125 Hz", "250 Hz", "500 Hz", "1 kHz", "2 kHz", "4 kHz", "8 kHz", "16 kHz"];
    const GUTTER: f32 = 34.0;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 210.0), Sense::hover());
    let fade = if ui.is_enabled() { 1.0 } else { 0.45 };
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    let p = ui.painter();
    let top = rect.top() + 26.0;
    let bottom = rect.bottom() - 30.0;
    let mid = (top + bottom) / 2.0;
    let y_of = |db: f32| mid - db / MAX_DB * (bottom - top) / 2.0;
    let col_w = (rect.width() - GUTTER) / BANDS.len() as f32;
    let x_of = |i: f32| rect.left() + GUTTER + col_w * (i + 0.5);
    for (db, text) in [(MAX_DB, "+12"), (0.0, "0"), (-MAX_DB, "−12")] {
        p.text(pos2(rect.left(), y_of(db)), Align2::LEFT_CENTER, text, theme::regular(11.5), theme::with_alpha(theme::text_dim(), fade));
    }
    p.line_segment([pos2(x_of(-0.5), mid), pos2(x_of(9.5), mid)], egui::Stroke::new(1.0, theme::glass(0.10 * fade)));
    // Bands are an octave apart, so evenly spaced columns sit on a log frequency axis.
    // The curve can go a little past ±12 between bands; it runs off the top rather than
    // flattening there and hiding it. It's drawn from the first band to the last: past
    // them it only shows the filters' tails, which the sliders don't set.
    let db_at = response(gains);
    let curve: Vec<egui::Pos2> = (0..=180)
        .map(|k| {
            let i = 9.0 * k as f32 / 180.0;
            pos2(x_of(i), y_of(db_at(BANDS[0] * 2f32.powf(i))))
        })
        .collect();
    ui.painter_at(rect).add(egui::Shape::line(curve, egui::Stroke::new(2.0, theme::with_alpha(accent, 0.55 * fade))));
    let mut changed = false;
    for (i, g) in gains.iter_mut().enumerate() {
        let x = x_of(i as f32);
        // Just the track and a knob's reach past its ends, so clicking a label doesn't
        // send the band to the bottom.
        let col = Rect::from_min_max(pos2(x - col_w / 2.0, top - 8.0), pos2(x + col_w / 2.0, bottom + 8.0));
        let mut resp = ui.interact(col, ui.scope_id().with(("eq-band", i)), Sense::click_and_drag());
        let name = NAMES[i];
        let old = *g;
        if resp.double_clicked() {
            *g = 0.0;
        } else if let Some(pos) = resp.interact_pointer_pos()
            && (resp.dragged() || resp.clicked())
        {
            *g = (((mid - pos.y) / ((bottom - top) / 2.0) * MAX_DB * 2.0).round() / 2.0).clamp(-MAX_DB, MAX_DB);
        }
        if *g != old {
            changed = true;
            resp.mark_changed();
        }
        let value = *g;
        resp.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), value as f64, name));
        let resp = resp.on_hover_cursor(egui::CursorIcon::ResizeVertical);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || resp.dragged() || resp.has_focus(), 0.12);
        let track = Rect::from_center_size(pos2(x, mid), vec2(4.0, bottom - top));
        p.rect_filled(track, 2.0, theme::glass(0.15 * fade));
        let knob = pos2(x, y_of(value));
        p.rect_filled(Rect::from_two_pos(pos2(x - 2.0, mid), pos2(x + 2.0, knob.y)), 2.0, theme::with_alpha(accent, fade));
        p.circle_filled(knob + vec2(0.0, 1.0), 7.0 + h, theme::shade(0.25 * fade));
        p.circle_filled(knob, 7.0 + h, theme::with_alpha(Color32::WHITE, fade));
        if h > 0.0 {
            let text = match value {
                0.0 => tr!("settings-0-db").to_owned(),
                v if v > 0.0 => format!("+{v} dB"),
                v => format!("−{} dB", -v),
            };
            p.text(pos2(x, rect.top() + 9.0), Align2::CENTER_CENTER, text, theme::semibold(12.0), theme::with_alpha(theme::text(), h * fade));
        }
        p.text(pos2(x, rect.bottom() - 12.0), Align2::CENTER_CENTER, LABELS[i], theme::regular(12.0), theme::with_alpha(theme::text_dim(), fade));
    }
    changed
}

/// Volume normalization's description: what the levels do, and what it does to the song playing.
fn normalization_desc(app: &App) -> String {
    use crate::audio::Normalize;
    let what = match app.normalize {
        Normalize::Off => return tr!("settings-normalization-off-desc").to_owned(),
        Normalize::Normal => tr!("settings-normalization-normal-desc"),
        Normalize::Quiet => tr!("settings-normalization-quiet-desc"),
    };
    match (app.current().is_some(), super::shell::normalization_note(app)) {
        (true, Some(note)) => format!("{what} {note}"),
        _ => what.to_owned(),
    }
}

/// Settings › Sound: crossfeed, mono and balance.
fn stereo_settings(app: &mut App, ui: &mut Ui) {
    use crate::audio::stereo::Crossfeed;
    let before = app.stereo;
    // Nothing for it to do on mono: it's off (and shown off) until then.
    ui.add_enabled_ui(!app.stereo.mono, |ui| {
        setting_row(ui, tr!("settings-headphone-crossfeed"), Some(tr!("settings-headphone-crossfeed-desc")), |ui| {
            let shown = if app.stereo.mono { Crossfeed::Off } else { app.stereo.crossfeed };
            let btn = dropdown_button(ui, shown.label(), 120.0, tr!("settings-headphone-crossfeed"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 120.0);
                for c in Crossfeed::ALL {
                    if option_row(ui, c.label(), c == app.stereo.crossfeed).clicked() {
                        app.stereo.crossfeed = c;
                        ui.close();
                    }
                }
            });
        });
    });
    divider(ui);
    setting_row(ui, tr!("settings-mono-audio"), Some(tr!("settings-mono-audio-desc")), |ui| {
        toggle(ui, &mut app.stereo.mono, tr!("settings-mono-audio"));
    });
    divider(ui);
    setting_row_wide(ui, tr!("settings-balance"), Some(tr!("settings-balance-desc")), SLIDER_W, |ui| {
        let mut b = app.stereo.balance as f32;
        let side = |v: f32| match v {
            0.0 => tr!("settings-centre").to_owned(),
            v if v < 0.0 => format!("L {}", -v),
            v => format!("R {v}"),
        };
        if step_slider(ui, &mut b, (-100.0, 100.0, 5.0), Some(0.0), side, tr!("settings-balance")).changed() {
            app.stereo.balance = b as i8;
        }
    });
    if app.stereo != before {
        app.audio.set_stereo(app.stereo);
    }
}

/// A dropdown's closed state: the chosen value and a chevron on a glass pill.
pub(super) fn dropdown_button(ui: &mut Ui, value: &str, width: f32, name: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 36.0), Sense::click());
    let resp = widgets::named(resp, name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || open, 0.12);
    ui.painter().rect_filled(rect, 10.0, theme::glass(0.08 + 0.05 * h));
    widgets::text_at(ui, pos2(rect.left() + 14.0, rect.center().y - 9.0), value, theme::regular(14.0), theme::text(), rect.width() - 44.0);
    let glyph = if open { theme::icon::CHEVRON_UP } else { theme::icon::CHEVRON_DOWN };
    widgets::icon_at(ui, pos2(rect.right() - 18.0, rect.center().y), glyph, 15.0, theme::lerp_color(theme::text_dim(), theme::text(), h));
    resp
}

/// A dropdown list that scrolls past `max_height`. While it does, rows stop short of a
/// thin scrollbar instead of running under it.
fn dropdown_list(ui: &mut Ui, max_height: f32, add: impl FnOnce(&mut Ui)) {
    let key = ui.scope_id().with("overflows");
    let overflows = ui.data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
    let scroll = &mut ui.spacing_mut().scroll;
    scroll.bar_width = 6.0;
    let gutter = scroll.bar_width + scroll.bar_outer_margin + 2.0;
    let out = egui::ScrollArea::vertical().max_height(max_height).auto_shrink([false, true]).show(ui, |ui| {
        if overflows {
            ui.set_max_width(ui.available_width() - gutter);
        }
        add(ui);
    });
    ui.data_mut(|d| d.insert_temp(key, out.content_size.y > out.inner_rect.height() + 0.5));
}

/// A dropdown option: hover glass, and a check on the chosen one.
pub(super) fn option_row(ui: &mut Ui, label: &str, selected: bool) -> egui::Response {
    option_row_marked(ui, label, None, selected)
}

/// An option with an icon before it.
fn option_row_marked(ui: &mut Ui, label: &str, mark: Option<char>, selected: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    let resp = widgets::named(resp, label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    if h > 0.0 || selected {
        ui.painter().rect_filled(rect, theme::menu_item_radius(), theme::glass(0.05 * selected as u8 as f32 + 0.08 * h));
    }
    let font = if selected { theme::semibold(14.0) } else { theme::regular(14.0) };
    let mut x = rect.left() + 12.0;
    if let Some(m) = mark {
        widgets::icon_at(ui, pos2(x + 8.0, rect.center().y), m, 15.0, theme::text_dim());
        x += 26.0;
    }
    widgets::text_at(ui, pos2(x, rect.center().y - 9.0), label, font, theme::text(), rect.right() - 32.0 - x);
    if selected {
        widgets::icon_at(ui, pos2(rect.right() - 16.0, rect.center().y), theme::icon::CHECK, 15.0, theme::text());
    }
    resp
}

/// 12345 -> "12,345".
pub(super) fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Small heading above a settings card, with an optional value on the right.
pub(super) fn section_label(ui: &mut Ui, title: &str, value: Option<&str>) {
    ui.add_space(30.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
    section_heading(ui, rect, title, value);
    ui.add_space(10.0);
}

fn section_heading(ui: &Ui, rect: Rect, title: &str, value: Option<&str>) {
    ui.painter().text(pos2(rect.left() + 2.0, rect.center().y), Align2::LEFT_CENTER, title, theme::bold(17.0), theme::text());
    if let Some(v) = value {
        ui.painter().text(pos2(rect.right() - 2.0, rect.center().y), Align2::RIGHT_CENTER, v, theme::semibold(13.0), theme::text_dim());
    }
}

/// The value beside a section's heading: in a search, the category it's in.
fn settings_value(value: Option<&str>) -> Option<String> {
    FILTER.with_borrow(|f| if f.words.is_empty() { value.map(str::to_owned) } else { Some(f.tab.to_owned()) })
}

fn settings_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(theme::glass_panel(0.06))
        .stroke(egui::Stroke::new(1.0, theme::glass_panel(0.05)))
        .corner_radius(theme::panel_radius())
        .inner_margin(egui::Margin::symmetric(20, 6))
}

pub(super) fn settings_card(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    settings_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        body(ui);
    });
}

/// A section of Settings: its heading, a line about it, and a card of rows. In a search
/// it shows only the rows that match, and nothing at all if none do.
pub(super) fn settings_section(ui: &mut Ui, title: &str, value: Option<&str>, note: Option<&str>, body: impl FnOnce(&mut Ui)) {
    if !filtering() {
        // The page's own name, above its first card, is already in the header.
        if FILTER.with_borrow(|f| f.tab == title) {
            ui.add_space(24.0);
        } else {
            section_label(ui, title, value);
        }
        if let Some(n) = note {
            widgets::note(ui, n, theme::regular(13.0), theme::text_dim());
            ui.add_space(12.0);
        }
        settings_card(ui, body);
        return;
    }
    FILTER.with_borrow_mut(|f| {
        f.section = title.to_owned();
        f.in_section = 0;
    });
    // In a child, for whether it had anything to show to decide if it takes up room.
    const HEADING: f32 = 60.0;
    let area = ui.available_rect_before_wrap();
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("settings-section", title)).max_rect(area).layout(egui::Layout::top_down(egui::Align::Min)));
    child.add_space(HEADING);
    let mut card = settings_frame().begin(&mut child);
    let w = card.content_ui.available_width();
    card.content_ui.set_width(w);
    body(&mut card.content_ui);
    if FILTER.with_borrow(|f| f.in_section > 0) {
        card.end(&mut child);
        let heading = Rect::from_min_size(pos2(area.left(), area.top() + 30.0), vec2(area.width(), 20.0));
        section_heading(ui, heading, title, settings_value(value).as_deref().filter(|v| *v != title));
        ui.advance_cursor_after_rect(child.min_rect());
    }
}

/// A settings row: title and description on the left, the control on the right. A search
/// that doesn't find it leaves it out.
pub(super) fn setting_row(ui: &mut Ui, title: &str, desc: Option<&str>, control: impl FnOnce(&mut Ui)) {
    setting_row_wide(ui, title, desc, 210.0, control);
}

/// A settings row whose controls take `control_w` rather than one control's 210.
pub(super) fn setting_row_wide(ui: &mut Ui, title: &str, desc: Option<&str>, control_w: f32, control: impl FnOnce(&mut Ui)) {
    setting_row_response(ui, title, desc, control_w, control);
}

/// A settings row, and its hover response; `None` when a search leaves it out.
fn setting_row_response(ui: &mut Ui, title: &str, desc: Option<&str>, control_w: f32, control: impl FnOnce(&mut Ui)) -> Option<egui::Response> {
    if !filter_show(ui, &format!("{title} {}", desc.unwrap_or_default())) {
        return None;
    }
    let w = ui.available_width();
    // A control wider than its room (a long button label, in some languages) takes
    // more, as wide as it was last frame, so the text never runs under it.
    let drawn = ui.scope_id().with(("setting-control", title));
    let control_w = control_w.max(ui.data(|d| d.get_temp::<f32>(drawn)).unwrap_or(0.0));
    let text_w = (w - control_w - 20.0).max(200.0);
    let base = widgets::ui_base();
    let title_g = widgets::galley_based(ui, title, theme::semibold(14.5), theme::text(), text_w, base);
    // Up to three lines, and as many again for each line the description starts itself.
    let desc_g = desc.map(|d| widgets::galley_wrapped_based(ui, d, theme::regular(12.5), theme::text_dim(), text_w, 3 * (1 + d.matches('\n').count()), base));
    let text_h = title_g.size().y + desc_g.as_ref().map_or(0.0, |g| g.size().y + 3.0);
    let h = (text_h + 26.0).max(58.0);
    let (rect, row) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let fade = if ui.is_enabled() { 1.0 } else { 0.45 };
    let top = rect.center().y - text_h / 2.0;
    // In a right-to-left language, the text starts at the right of its column.
    let x = |g: &egui::Galley| if base.is_some() { rect.left() + text_w - g.size().x } else { rect.left() };
    let title_pos = pos2(x(&title_g), top);
    widgets::galley_tipped(ui, title_pos, title_g.clone(), theme::with_alpha(theme::text(), fade), title);
    if let (Some(d), Some(g)) = (desc, desc_g) {
        let desc_pos = pos2(x(&g), top + title_g.size().y + 3.0);
        widgets::galley_tipped(ui, desc_pos, g, theme::with_alpha(theme::text_dim(), fade), d);
    }
    let ctl = Rect::from_min_max(pos2(rect.left() + text_w + 20.0, rect.top()), rect.max);
    let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(ctl).layout(egui::Layout::right_to_left(egui::Align::Center)));
    control(&mut cui);
    let used = cui.min_rect().width();
    if used > control_w + 0.5 {
        ui.data_mut(|d| d.insert_temp(drawn, used));
        ui.ctx().request_repaint();
    }
    Some(row)
}

pub(super) fn divider(ui: &mut Ui) {
    // A search has rows left out: each one it shows draws its own.
    if !filtering() {
        divider_line(ui);
    }
}

fn divider_line(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme::glass_panel(0.07));
}

/// On/off switch tinted with the accent.
pub(super) fn toggle(ui: &mut Ui, on: &mut bool, name: &str) -> egui::Response {
    let tl = crate::preset::active().app.toggle_look;
    let [tw, th] = tl.size.unwrap_or([44.0, 26.0]);
    let (rect, mut resp) = ui.allocate_exact_size(vec2(tw, th), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let value = *on;
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), value, name));
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let t = theme::anim_bool(ui.ctx(), resp.id.with("t"), value, 0.16);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    let fade = if ui.is_enabled() { 1.0 } else { 0.4 };
    let off = theme::glass(0.16 + 0.06 * h);
    let off = if tl.outline { Color32::TRANSPARENT } else { off };
    ui.painter().rect_filled(rect, th / 2.0, theme::with_alpha(theme::lerp_color(off, accent, t), fade));
    if tl.outline && t < 1.0 {
        let line = match tl.off_outline {
            Some([px, a]) => egui::Stroke::new(px, theme::with_alpha(if theme::light() { Color32::BLACK } else { Color32::WHITE }, a * (1.0 - t) * fade)),
            None => egui::Stroke::new(1.5, theme::with_alpha(theme::text_dim(), (1.0 - t) * fade)),
        };
        ui.painter().rect_stroke(rect, th / 2.0, line, egui::StrokeKind::Inside);
    }
    if tl.on_outline && t > 0.0 {
        ui.painter().rect_filled(rect, th / 2.0, theme::with_alpha(theme::shade(1.0), t * fade));
        ui.painter().rect_stroke(rect, th / 2.0, egui::Stroke::new(2.0, theme::with_alpha(Color32::WHITE, t * fade)), egui::StrokeKind::Inside);
    }
    let knob_r = tl.knob.unwrap_or(20.0) / 2.0;
    let knob = pos2(egui::lerp(rect.left() + th / 2.0..=rect.right() - th / 2.0, t), rect.center().y);
    ui.painter().circle_filled(knob + vec2(0.0, 1.0), knob_r, theme::shade(0.25 * fade));
    // On a pale accent a white knob would vanish into its track.
    let pale = accent.r() as u32 + accent.g() as u32 + accent.b() as u32 > 620 && !tl.on_outline;
    let on_knob = if pale { Color32::from_gray(24) } else { Color32::WHITE };
    ui.painter().circle_filled(knob, knob_r, theme::with_alpha(if tl.outline && t < 0.5 { theme::text_dim() } else if t < 0.5 { Color32::WHITE } else { on_knob }, fade));
    resp
}

/// Whole seconds on a track like the volume slider's, with the ends labelled and the
/// value beside it: click or drag to set (scrolling over it scrolls the page).
fn seconds_slider(ui: &mut Ui, v: &mut u32, range: std::ops::RangeInclusive<u32>, name: &str) -> egui::Response {
    let mut f = *v as f32;
    let resp = step_slider(ui, &mut f, (*range.start() as f32, *range.end() as f32, 1.0), None, |v| format!("{v} s"), name);
    *v = f as u32;
    resp
}

/// A slider over `lo..=hi` in steps of `step`, for a settings row: the value, then the
/// track between its ends. It fills from `from` (`lo` when none) to the knob.
fn step_slider(ui: &mut Ui, v: &mut f32, range: (f32, f32, f32), from: Option<f32>, text: impl Fn(f32) -> String, name: &str) -> egui::Response {
    step_slider_home(ui, v, range, from, from, text, name)
}

/// [`step_slider`] with the fill's start and the double-click's home apart.
fn step_slider_home(ui: &mut Ui, v: &mut f32, (lo, hi, step): (f32, f32, f32), fill_from: Option<f32>, home: Option<f32>, text: impl Fn(f32) -> String, name: &str) -> egui::Response {
    let label = |ui: &mut Ui, g: std::sync::Arc<egui::Galley>, w: Option<f32>, color: Color32| {
        let (rect, _) = ui.allocate_exact_size(vec2(w.unwrap_or(g.size().x), 26.0), Sense::hover());
        ui.painter().galley(pos2(rect.right() - g.size().x, rect.center().y - g.size().y / 2.0), g, color);
    };
    let end = |ui: &Ui, v: f32| widgets::galley(ui, &text(v), theme::regular(12.0), theme::text_dim(), 60.0);
    let (hi_g, lo_g) = (end(ui, hi), end(ui, lo));
    label(ui, widgets::galley(ui, &text(*v), theme::semibold(13.0), theme::text(), 60.0), Some(40.0), theme::text());
    ui.add_space(6.0);
    label(ui, hi_g, None, theme::text_dim());
    // Shorter where the row hasn't the room (a narrow window), not over its description.
    let width = (ui.available_width() - lo_g.size().x - 2.0 * ui.spacing().item_spacing.x).clamp(60.0, 170.0);
    let resp = slider_track_home(ui, v, (lo, hi, step), fill_from, home, width, name);
    label(ui, lo_g, None, theme::text_dim());
    resp
}

/// Room for a step slider in a settings row: its value, its ends and the track.
const SLIDER_W: f32 = 310.0;

/// Just the track and knob of a step slider, `width` wide.
pub(super) fn slider_track(ui: &mut Ui, v: &mut f32, range: (f32, f32, f32), from: Option<f32>, width: f32, name: &str) -> egui::Response {
    slider_track_home(ui, v, range, from, from, width, name)
}

/// [`slider_track`] with the fill's start and the double-click's home apart.
pub(super) fn slider_track_home(ui: &mut Ui, v: &mut f32, (lo, hi, step): (f32, f32, f32), fill_from: Option<f32>, home: Option<f32>, width: f32, name: &str) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click_and_drag());
    let track = Rect::from_center_size(rect.center(), vec2(rect.width() - 16.0, 4.0));
    let old = *v;
    // Back home on a double-click, as the equalizer's bands go back to 0.
    if let Some(home) = home.filter(|_| resp.double_clicked()) {
        *v = home;
    } else if let Some(p) = resp.interact_pointer_pos()
        && (resp.dragged() || resp.clicked())
    {
        let t = ((p.x - track.left()) / track.width()).clamp(0.0, 1.0);
        *v = (((lo + t * (hi - lo)) / step).round() * step).clamp(lo, hi);
    }
    if *v != old {
        resp.mark_changed();
    }
    let value = *v;
    resp.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), value as f64, name));
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || resp.dragged(), 0.12);
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    let x = |v: f32| egui::lerp(track.left()..=track.right(), (v - lo) / (hi - lo));
    let knob = pos2(x(value), track.center().y);
    let from = x(fill_from.unwrap_or(lo));
    ui.painter().rect_filled(track, 2.0, theme::glass(0.15));
    ui.painter().rect_filled(Rect::from_min_max(pos2(from.min(knob.x), track.min.y), pos2(from.max(knob.x), track.max.y)), 2.0, accent);
    ui.painter().circle_filled(knob + vec2(0.0, 1.0), 7.0 + h, theme::shade(0.25));
    ui.painter().circle_filled(knob, 7.0 + h, Color32::WHITE);
    resp
}

/// Draw a key cap whose right edge is at `right`; returns its left edge.
pub(super) fn keycap(ui: &Ui, right: egui::Pos2, key: &str) -> f32 {
    let g = widgets::galley(ui, key, theme::semibold(12.5), theme::text(), 200.0);
    let size = vec2((g.size().x + 18.0).max(30.0), 26.0);
    let rect = Rect::from_min_size(pos2(right.x - size.x, right.y - size.y / 2.0), size);
    ui.painter().rect_filled(rect, 7.0, theme::glass(0.08));
    ui.painter().rect_stroke(rect, 7.0, egui::Stroke::new(1.0, theme::glass(0.12)), egui::StrokeKind::Inside);
    ui.painter().rect_filled(Rect::from_min_max(pos2(rect.left() + 2.0, rect.bottom() - 2.0), pos2(rect.right() - 2.0, rect.bottom())), 2.0, theme::shade(0.25));
    ui.painter().galley(rect.center() - g.size() / 2.0, g, theme::text());
    rect.left()
}

/// Theme preset gallery: one card per preset with its cover, name and creators.
fn themes(app: &mut App, ui: &mut Ui, shown: &[&crate::preset::Preset]) {
    let avail = ui.available_width();
    let gap = 16.0;
    let cols = ((avail + gap) / (200.0 + gap)).floor().max(1.0);
    let w = ((avail + gap) / cols - gap).floor();
    let mut picked = None;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = vec2(gap, gap + 4.0);
        ui.horizontal_wrapped(|ui| {
            for p in shown {
                let selected = app.theme_id == p.id;
                if theme_card(ui, p, w, selected, app.accent_color()).clicked() {
                    picked = Some(p.id.clone());
                }
            }
        });
    });
    if let Some(id) = picked {
        app.theme_id = id;
    }
}

fn theme_card(ui: &mut Ui, p: &crate::preset::Preset, w: f32, selected: bool, accent: Color32) -> egui::Response {
    let img_h = (w * 0.625).round();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, img_h + 52.0), Sense::click());
    let resp = named(resp, &tr!("extra-theme-accessible-name", name = p.name.as_str())).on_hover_cursor(egui::CursorIcon::PointingHand);
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let s = theme::anim_bool(ui.ctx(), resp.id.with("s"), selected, 0.2);
    let img = Rect::from_min_size(rect.min, vec2(w, img_h));
    let painter = ui.painter();
    painter.rect_filled(rect.expand(6.0), 16.0, theme::glass(0.04 * h + 0.06 * s));
    match crate::preset::cover(&p.id) {
        Some(bytes) => {
            egui::Image::from_bytes(format!("bytes://theme-cover/{}.jpg", p.id), bytes)
                .corner_radius(egui::CornerRadius::same(10))
                .paint_at(ui, img);
        }
        None => {
            // The built-in look has no screenshot: a small abstract of it instead.
            painter.rect_filled(img, 10.0, Color32::from_rgb(22, 18, 28));
            let c = img.center();
            painter.circle_filled(c - vec2(w * 0.18, 0.0), img_h * 0.42, theme::with_alpha(accent, 0.35));
            painter.circle_filled(c + vec2(w * 0.2, img_h * 0.1), img_h * 0.36, theme::with_alpha(Color32::from_rgb(110, 80, 200), 0.3));
            painter.rect_filled(Rect::from_center_size(c - vec2(w * 0.22, 0.0), Vec2::splat(img_h * 0.42)), 6.0, theme::glass_panel(0.25));
            for (i, len) in [0.34f32, 0.42, 0.28].iter().enumerate() {
                let y = c.y - img_h * 0.12 + i as f32 * img_h * 0.13;
                let a = if i == 1 { 0.9 } else { 0.35 };
                painter.rect_filled(Rect::from_min_size(pos2(c.x - w * 0.02, y), vec2(w * len, img_h * 0.07)), 4.0, theme::with_alpha(Color32::WHITE, a));
            }
        }
    }
    if h > 0.0 {
        painter.rect_filled(img, 10.0, theme::glass(0.06 * h));
    }
    if s > 0.0 {
        painter.rect_stroke(img.expand(2.0), 12.0, egui::Stroke::new(2.5, theme::with_alpha(Color32::WHITE, s)), egui::StrokeKind::Outside);
        let badge = pos2(img.right() - 18.0, img.top() + 18.0);
        painter.circle_filled(badge, 12.0 * s, Color32::WHITE);
        widgets::icon_at(ui, badge, icon::CHECK, 14.0 * s, Color32::from_gray(15));
    }
    let name_y = img.bottom() + 10.0;
    widgets::text_at(ui, pos2(rect.left() + 2.0, name_y), &p.name, theme::semibold(14.5), theme::text(), w - 4.0);
    let by = if p.creators.is_empty() { tr!("extra-built-in").to_owned() } else { tr!("extra-theme-author", name = p.creators.join(", ")) };
    widgets::text_at(ui, pos2(rect.left() + 2.0, name_y + 20.0), &by, theme::regular(12.0), theme::text_faint(), w - 4.0);
    // Just where it comes from, on one small line: the card already has its name and maker.
    resp.on_hover_ui(|ui| {
        ui.add(egui::Label::new(egui::RichText::new(tr!("extra-theme-source", source = p.source.as_str())).font(theme::regular(12.0)).color(theme::text_dim())).extend());
    })
}

#[cfg(test)]
mod library_grid_tests {
    use super::*;

    #[test]
    fn songs_views_are_named_for_what_they_show() {
        assert_eq!(song_view_label(LibTab::Saved), tr!("nav-songs-saved"));
        assert_eq!(song_view_label(LibTab::Songs), tr!("nav-songs-liked"));
        assert_eq!(song_view_label(LibTab::ToSort), tr!("suggest-to-sort"));
    }

    #[test]
    fn only_visible_cards_are_built_without_changing_wrapping_or_end_position() {
        for width in [150.0, 379.5, 380.0, 610.0] {
            for len in [0, 1, 30] {
                let measure = |virtualized: bool| {
                    let ctx = egui::Context::default();
                    let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 9000.0));
                    let mut rects = Vec::new();
                    let mut bottom = 0.0;
                    let raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
                    ctx.run_ui(raw, |ui| {
                        ui.set_clip_rect(Rect::from_min_max(pos2(0.0, 490.0), pos2(width, 800.0)));
                        let mut item = |ui: &mut Ui, i| {
                            let (rect, _) = ui.allocate_exact_size(vec2(CARD, widgets::card_height(CARD)), Sense::click());
                            rects.push((i, rect));
                        };
                        if virtualized {
                            library_grid(ui, len, item);
                        } else {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(20.0, 22.0);
                                for i in 0..len {
                                    item(ui, i);
                                }
                            });
                        }
                        bottom = ui.cursor().top();
                    }).textures_delta.clear();
                    (rects, bottom)
                };
                let (old, old_bottom) = measure(false);
                let (new, new_bottom) = measure(true);
                assert_eq!(old_bottom, new_bottom, "width {width}, len {len}");
                assert!(new.iter().all(|&(i, rect)| old[i] == (i, rect)), "width {width}, len {len}");
                assert!(old.iter().filter(|(_, r)| r.top() < 800.0 && r.bottom() > 490.0).all(|item| new.contains(item)));
                if len == 30 {
                    assert!(new.len() < len / 2);
                }
            }
        }
    }
}

#[cfg(test)]
mod list_header_tests {
    use super::count_said_below as below;

    #[test]
    fn a_lists_count_is_said_once_unless_it_says_more() {
        // Not yet timed, the count stays beside whose list it is.
        assert!(!below(Some(12), 12, false));
        assert!(!below(None, 12, false));
        // The line below says "12 songs": not twice.
        assert!(below(Some(12), 12, true));
        assert!(below(None, 12, true));
        // More arriving, or songs that can't play: YouTube Music's count stays.
        assert!(!below(Some(300), 100, true));
        assert!(!below(Some(3), 2, true));
    }
}

#[cfg(test)]
mod settings_search_tests {
    use super::*;

    fn words(q: &str) -> Vec<String> {
        q.to_lowercase().split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn either_spelling_finds_the_search_bar_and_no_theme() {
        for q in ["centered", "centred", "centred search bar"] {
            assert!(words_match(&words(q), "Appearance", "Centered search bar"), "{q}");
            assert!(!crate::preset::all().iter().any(|p| words_match(&words(q), "Themes", &format!("{} {} {}", p.name, p.creators.join(" "), p.blurb))), "{q}");
        }
        assert!(words_match(&words("color"), "Appearance", "Accent colour"));
        // Half typed, as it's spelt there.
        assert!(words_match(&words("colou"), "Themes", "Album-art colours"));
    }

    /// "mini" isn't found inside "Minimal" in a theme's description, unless it's the word
    /// still being typed. A setting's name still has words inside others.
    #[test]
    fn a_short_word_is_a_whole_word_in_a_theme() {
        let q = words("pill mini player");
        assert!(words_match(&q, "Window", "Pill mini player"));
        assert!(!crate::preset::all().iter().any(|p| theme_match(&q, "Themes", &format!("{} {} {}", p.name, p.creators.join(" "), p.blurb))));
        assert!(theme_match(&words("pill mini"), "Themes", "Minimal dark skin with a pill player bar"));
        assert!(theme_match(&words("tab bar"), "Themes", "Tabs in the top bar"));
        assert!(!theme_match(&words("tab bar"), "Themes", "Table in the top bar"));
        assert!(words_match(&words("auto play"), "Playback", "Autoplay"));
        assert!(words_match(&words("fade length"), "Playback", "Crossfade length"));
        assert!(words_match(&words("速度"), "再生", "再生速度"));
    }

    #[test]
    fn every_word_has_to_be_there_in_any_case() {
        assert!(words_match(&words("Close TRAY"), "Window", "Close to tray"));
        assert!(!words_match(&words("close discord"), "Window", "Close to tray"));
    }

    #[test]
    fn a_section_s_name_counts_for_its_rows() {
        assert!(words_match(&words("network"), "Network", "Test connection"));
        assert!(words_match(&words("network test"), "Network", "Test connection"));
    }

    /// Whether `control` ran for a row, and how much room the section took, while
    /// searching for `q`.
    fn section_with_a_row(q: &str) -> (bool, f32) {
        let ctx = egui::Context::default();
        let (mut ran, mut height) = (false, 0.0);
        let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0))), ..Default::default() };
        let mut output = ctx.run_ui(raw, |ui| {
            FILTER.set(SettingsFilter { words: words(q), ..Default::default() });
            let top = ui.cursor().top();
            settings_section(ui, "Window", None, None, |ui| {
                setting_row(ui, "Close to tray", Some("Keeps the music playing."), |_| ran = true);
            });
            height = ui.cursor().top() - top;
            FILTER.take();
        });
        output.textures_delta.clear();
        (ran, height)
    }

    #[test]
    fn a_section_with_nothing_found_takes_no_room() {
        let (ran, height) = section_with_a_row("discord");
        assert!(!ran);
        assert_eq!(height, 0.0);
    }

    #[test]
    fn a_section_with_a_match_shows_it() {
        let (ran, height) = section_with_a_row("music");
        assert!(ran);
        assert!(height > 60.0, "the heading and the row need room, got {height}");
    }

    #[test]
    fn rows_elsewhere_are_never_filtered() {
        // Jam and transfer use the same rows, with no search on their pages.
        assert!(!filtering());
        assert!(filter_hit("anything at all"));
    }
}

#[cfg(test)]
mod eq_preset_tests {
    #[test]
    fn every_equalizer_preset_has_a_message() {
        for (name, _) in &crate::audio::eq::PRESETS {
            assert!(super::eq_preset_message(name).is_some(), "{name}");
        }
    }
}

#[cfg(test)]
mod featured_release_tests {
    use super::*;
    use crate::backend::ArtistReleaseShelf;

    fn shelf(title: &str, cards: &[(&str, &str)]) -> ArtistReleaseShelf {
        let cards = cards.iter().map(|(id, subtitle)| Card {
            title: (*id).to_owned(),
            subtitle: (*subtitle).to_owned(),
            thumbs: Vec::new(),
            cover_kind: Default::default(),
            target: Target::Album((*id).to_owned()),
            round: false,
            links: Vec::new(),
            album: None,
        }).collect();
        ArtistReleaseShelf { title: title.to_owned(), cards, load: ArtistReleaseLoad::Exhausted }
    }

    fn featured(shelves: &[ArtistReleaseShelf]) -> Option<(&str, bool)> {
        featured_release(shelves).map(|(c, single, _)| (c.title.as_str(), single))
    }

    /// The newest album, whatever its place on the shelf; the first listed of a year.
    #[test]
    fn the_featured_release_is_the_newest_album() {
        let shelves = [
            shelf("Albums", &[("old", "Album • A • 2019"), ("new", "Album • A • 2025"), ("also-new", "Album • A • 2025")]),
            shelf("Singles & EPs", &[("single", "Single • A • 2026")]),
        ];
        assert_eq!(featured(&shelves), Some(("new", false)));
    }

    /// Without albums, the newest single; without a year, the first listed; without any, none.
    #[test]
    fn without_an_album_the_newest_single_is_featured() {
        assert_eq!(featured(&[shelf("Singles & EPs", &[("a", "Single • A • 2020"), ("b", "EP • A • 2024")])]), Some(("b", true)));
        assert_eq!(featured(&[shelf("Albums", &[("first", "Album • A"), ("second", "Album • A")])]), Some(("first", false)));
        assert_eq!(featured(&[]), None);
    }
}

#[cfg(test)]
mod listen_later_home_tests {
    use super::listen_later_single_subtitle;
    use ytm_core::listen_later::{ListenLaterItem, ListenLaterKind};

    fn item(kind: ListenLaterKind) -> ListenLaterItem {
        ListenLaterItem {
            id: "id".to_owned(),
            kind,
            item_id: "item".to_owned(),
            title: "Echo".to_owned(),
            artist: "Ecco2k".to_owned(),
            artist_id: None,
            album_name: Some("E".to_owned()),
            album_id: None,
            duration_secs: Some(225),
            art_url: None,
            explicit: false,
            is_upload: false,
            added_at: 0,
            listened_at: None,
            track_count: 12,
            tracks: Vec::new(),
        }
    }

    #[test]
    fn single_album_subtitle_includes_artist_kind_and_tracks() {
        let sub = listen_later_single_subtitle(&item(ListenLaterKind::Album));
        assert!(sub.contains("Ecco2k"), "{sub}");
        assert!(sub.contains("Album"), "{sub}");
        assert!(sub.contains("12"), "{sub}");
    }

    #[test]
    fn single_song_subtitle_includes_artist_album_and_duration() {
        let sub = listen_later_single_subtitle(&item(ListenLaterKind::Song));
        assert_eq!(sub, "Ecco2k · E · 3:45");
    }
}
