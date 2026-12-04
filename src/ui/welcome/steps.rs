//! The welcome's screens: full window over the calmed peach field, the step's dots at the
//! top, Back and Next (or Skip, or Later) at the bottom, and Skip setup at the top right.
//! Each step uses what the app has for it already: the Google and Spotify sign-in windows,
//! the stations' tiles and logos, and following shows (with its notifications).

use egui::{Align, Color32, Layout, Rect, Sense, Ui, UiBuilder, pos2, vec2};

use super::super::radio::{self, Art};
use super::super::widgets::{self, pill};
use super::super::{Action, App, Page, shell, titlebar};
use super::{Step, splash};
use crate::radio::{Show, Station};
use crate::splash::{Gpu, Look};
use crate::theme::{self, icon};
use crate::transfer::Account;

/// The column the steps are laid out in, at most.
const COLUMN: f32 = 600.0;
/// The Stations step's grid, a little wider.
const GRID: f32 = 720.0;
/// How long to wait for the schedules before saying they can't be read.
const SCHEDULE_WAIT: f64 = 12.0;

/// The peach of the dots and ticks: the mark's middle.
fn peach() -> Color32 {
    if theme::light() { Color32::from_rgb(232, 96, 52) } else { Color32::from_rgb(255, 150, 98) }
}

/// What the footer's buttons do.
enum Go {
    Back,
    Next,
    Finish,
    /// Done, and on to copying playlists from Spotify.
    Import,
}

pub(super) fn show(app: &mut App, ui: &mut Ui, gpu: Option<Gpu>, now: f64) {
    let Some(step) = app.welcome.step() else {
        return;
    };
    let ctx = ui.ctx().clone();
    let screen = ctx.content_rect();
    let still = super::reduce_motion();
    let dark = !theme::light();
    let time = if still { 0.0 } else { now as f32 };
    splash::field(ui, gpu, screen, Look { time: 6.0 + time, dark, calm: if dark { 0.3 } else { 0.42 }, alpha: 1.0 });
    titlebar::drag_area(ui, Rect::from_min_size(screen.min, vec2(screen.width(), titlebar::HEIGHT)), "welcome");
    let facts = super::facts(app);
    let mut go = None;

    // Top: where it is, and leaving it all.
    dots(ui, pos2(screen.center().x, screen.top() + 28.0), step, facts);
    if step != Step::Done {
        let label = crate::tr!("welcome-skip-setup");
        let g = widgets::galley(ui, label, theme::semibold(13.5), theme::text_dim(), f32::INFINITY);
        let r = Rect::from_min_size(pos2(screen.right() - 28.0 - g.size().x, screen.top() + 28.0 - g.size().y / 2.0), g.size()).expand(6.0);
        let resp = ui.interact(r, egui::Id::unique("welcome-skip-setup"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let resp = widgets::named(resp, label);
        let color = if resp.hovered() { theme::text() } else { theme::text_dim() };
        ui.painter().galley(r.min + vec2(6.0, 6.0), g, color);
        if resp.clicked() {
            go = Some(Go::Finish);
        }
    }

    if app.welcome.read != Some(step) {
        opening(app, step);
        app.welcome.read = Some(step);
    }

    // The step, sliding in from the side it came from.
    let (opened, from) = app.welcome.opened.unwrap_or((now - 1.0, 1.0));
    let k = if still { 1.0 } else { theme::ease_out((((now - opened) / 0.3) as f32).clamp(0.0, 1.0)) };
    let width = if step == Step::Stations { GRID } else { COLUMN }.min(screen.width() - 64.0);
    let area = Rect::from_min_max(pos2(screen.center().x - width / 2.0, screen.top() + 64.0), pos2(screen.center().x + width / 2.0, screen.bottom() - 92.0));
    let top_aligned = matches!(step, Step::Stations | Step::Shows);
    let h = app.welcome_height(step);
    let top = if top_aligned { area.top() + 24.0 } else { area.top() + ((area.height() - h) / 2.0).max(0.0) };
    let rect = Rect::from_min_max(pos2(area.left(), top), area.max).translate(vec2(from * 28.0 * (1.0 - k), 0.0));
    let mut col = ui.new_child(UiBuilder::new().max_rect(rect).layout(Layout::top_down(Align::Center)));
    col.set_clip_rect(screen);
    col.multiply_opacity(k);
    match step {
        Step::Welcome => welcome(&mut col, gpu, now, opened, still, dark),
        Step::YouTube => youtube(app, &mut col),
        Step::Spotify => spotify(app, &mut col),
        Step::Stations => stations(app, &mut col),
        Step::Shows => shows(app, &mut col, now),
        Step::Done => {
            if done(app, &mut col, gpu, now, still, dark, facts) {
                go = Some(Go::Import);
            }
        }
    }
    let used = col.min_rect().height();
    app.welcome.last_height = Some((step, used));
    if k < 1.0 {
        ctx.request_repaint();
    }

    // Bottom: back, and on.
    let y = screen.bottom() - 48.0;
    let half = COLUMN.min(screen.width() - 64.0) / 2.0;
    let row = Rect::from_min_max(pos2(screen.center().x - half, y - 19.0), pos2(screen.center().x + half, y + 19.0));
    if step.back().is_some() {
        let mut left = ui.new_child(UiBuilder::new().max_rect(row).layout(Layout::left_to_right(Align::Center)));
        if pill(&mut left, crate::tr!("welcome-back"), Some(icon::CHEVRON_LEFT), false).clicked() {
            go = Some(Go::Back);
        }
    }
    let (label, primary) = match step {
        Step::Welcome => (crate::tr!("welcome-get-started"), true),
        Step::Done => (crate::tr!("welcome-start"), true),
        Step::Spotify if !step.done(facts) => (crate::tr!("welcome-later"), false),
        s if s.done(facts) => (crate::tr!("welcome-next"), true),
        _ => (crate::tr!("welcome-skip"), false),
    };
    let mut right = ui.new_child(UiBuilder::new().max_rect(row).layout(Layout::right_to_left(Align::Center)));
    if pill(&mut right, label, None, primary).clicked() || enter_is_next(&ctx) {
        go = Some(if step == Step::Done { Go::Finish } else { Go::Next });
    }

    match go {
        Some(Go::Back) => {
            if let Some(s) = step.back() {
                app.welcome.go(s, now);
            }
        }
        Some(Go::Next) => match step.next() {
            Some(s) => app.welcome.go(s, now),
            None => app.welcome.finish(),
        },
        Some(Go::Finish) => app.welcome.finish(),
        Some(Go::Import) => {
            app.welcome.finish();
            app.actions.push(Action::Go(Page::Transfer));
        }
        None => {}
    }

    titlebar::window_buttons(&ctx);
    titlebar::resize_edges(&ctx);
    shell::toast(app, &ctx, now);
    super::super::dev_screenshot(&ctx, now);
    // The field drifts slowly: a few frames a second reads as smooth. The mark turns on
    // the first and last steps.
    if !still {
        let ms = if matches!(step, Step::Welcome | Step::Done) { 33 } else { 66 };
        ctx.request_repaint_after(std::time::Duration::from_millis(ms));
    }
}

/// Enter is Next (or Start listening) unless a control has the keyboard: then it's that
/// control's (Back, say, pressed from the keyboard).
fn enter_is_next(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.key_pressed(egui::Key::Enter)) && ctx.memory(|m| m.focused().is_none())
}

/// As a step opens, what it shows read afresh: the stations from the library (Radio may
/// not have been opened yet this run), and whether a Spotify sign-in is saved.
fn opening(app: &mut App, step: Step) {
    match step {
        Step::Stations | Step::Shows | Step::Done => radio::read_stations(app),
        Step::Spotify => app.welcome.spotify_saved = Some(app.transfer.saved()),
        Step::Welcome | Step::YouTube => {}
    }
}

/// Whether Spotify is connected, as far as is known without reading the account (which
/// would drop a sign-in Spotify turns down): its account already read, or a sign-in saved.
pub(super) fn spotify_connected(app: &App) -> bool {
    matches!(*app.transfer.account.lock().unwrap(), Account::SignedIn { .. }) || app.welcome.spotify_saved == Some(true)
}

impl App {
    /// The step's height as last drawn, to centre it (a guess before it's drawn).
    fn welcome_height(&self, step: Step) -> f32 {
        match self.welcome.last_height {
            Some((s, h)) if s == step => h,
            _ => 320.0,
        }
    }
}

/// One dot a step, the current one long; a step already done is filled.
fn dots(ui: &Ui, center: egui::Pos2, at: Step, facts: super::Facts) {
    let n = Step::ALL.len() as f32;
    let gap = 16.0;
    let wide = 22.0;
    let total = (n - 1.0) * gap + wide;
    let mut x = center.x - total / 2.0;
    for s in Step::ALL {
        let w = if s == at { wide } else { 8.0 };
        let r = Rect::from_min_size(pos2(x, center.y - 4.0), vec2(w, 8.0));
        let fill = if s == at {
            peach()
        } else if s.done(facts) || s.index() < at.index() {
            theme::with_alpha(peach(), 0.55)
        } else {
            theme::with_alpha(theme::text(), 0.18)
        };
        ui.painter().rect_filled(r, 4.0, fill);
        x += w + gap - 8.0;
    }
}

fn title(ui: &mut Ui, text: &str) {
    ui.label(egui::RichText::new(text).font(theme::bold(30.0)).color(theme::text()));
    ui.add_space(10.0);
}

fn line(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(egui::RichText::new(text).font(theme::regular(15.5)).color(theme::text_dim())).wrap());
}

/// A step's glyph, on a soft disc.
fn badge(ui: &mut Ui, glyph: char) {
    let (r, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 32.0, theme::with_alpha(peach(), 0.14));
    widgets::icon_at(ui, r.center(), glyph, 28.0, peach());
    ui.add_space(18.0);
}

/// A finished thing's line: a tick, and what it is.
fn ticked(ui: &mut Ui, text: &str, on: bool) {
    ui.horizontal(|ui| {
        let w = 24.0 + widgets::galley(ui, text, theme::semibold(15.0), theme::text(), f32::INFINITY).size().x;
        ui.add_space(((ui.available_width() - w) / 2.0).max(0.0));
        let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
        if on {
            ui.painter().circle_filled(r.center(), 9.0, peach());
            widgets::icon_at(ui, r.center(), icon::CHECK, 12.0, Color32::WHITE);
        } else {
            ui.painter().circle_stroke(r.center(), 8.0, egui::Stroke::new(1.5, theme::text_faint()));
        }
        ui.add_space(6.0);
        let color = if on { theme::text() } else { theme::text_dim() };
        ui.label(egui::RichText::new(text).font(theme::semibold(15.0)).color(color));
    });
}

fn mark_spin(now: f64, opened: f64, still: bool) -> [f32; 2] {
    if still { [0.0, 0.0] } else { splash::spin((now - opened + 1.2) as f32) }
}

fn welcome(ui: &mut Ui, gpu: Option<Gpu>, now: f64, opened: f64, still: bool, dark: bool) {
    let (r, _) = ui.allocate_exact_size(vec2(176.0, 176.0), Sense::hover());
    splash::mark(ui, gpu, r, mark_spin(now, opened, still), Look { time: now as f32, dark, calm: 0.0, alpha: ui.opacity() });
    ui.add_space(26.0);
    title(ui, &crate::tr!("welcome-title", app = crate::APP_NAME));
    line(ui, crate::tr!("welcome-line"));
}

fn youtube(app: &mut App, ui: &mut Ui) {
    badge(ui, icon::CIRCLE_USER);
    title(ui, crate::tr!("welcome-youtube-title"));
    line(ui, crate::tr!("welcome-youtube-line"));
    ui.add_space(26.0);
    if app.logged_in {
        let who = match &app.account_name {
            Some(name) => crate::tr!("transfer-signed-in-as", name = name.as_str()),
            None => crate::tr!("welcome-signed-in").to_owned(),
        };
        ticked(ui, &who, true);
    } else if app.signing_in.load(std::sync::atomic::Ordering::Relaxed) {
        widgets::loader(ui);
        ui.add_space(8.0);
        line(ui, crate::tr!("settings-sign-in-finish"));
    } else if pill(ui, crate::tr!("settings-sign-in-with-google"), Some(icon::CIRCLE_USER), true).clicked() {
        app.start_sign_in(ui.ctx());
    }
}

fn spotify(app: &mut App, ui: &mut Ui) {
    badge(ui, icon::LIST_MUSIC);
    title(ui, crate::tr!("welcome-spotify-title"));
    line(ui, crate::tr!("welcome-spotify-line"));
    ui.add_space(26.0);
    if app.transfer.signing_in.load(std::sync::atomic::Ordering::Relaxed) {
        // Read again once the sign-in window closes.
        app.welcome.read = None;
        widgets::loader(ui);
        ui.add_space(8.0);
        line(ui, crate::tr!("settings-sign-in-finish"));
        return;
    }
    match spotify_status(&app.transfer.account.lock().unwrap(), app.welcome.spotify_saved == Some(true)) {
        Connection::As(name) => ticked(ui, &crate::tr!("transfer-signed-in-as", name = name.as_str()), true),
        Connection::Saved => ticked(ui, crate::tr!("welcome-done-spotify"), true),
        Connection::Not => {
            if pill(ui, crate::tr!("transfer-sign-in-spotify"), Some(icon::LIST_MUSIC), true).clicked() {
                app.start_spotify_sign_in(ui.ctx());
            }
            return;
        }
    }
    ui.add_space(10.0);
    line(ui, crate::tr!("welcome-spotify-after"));
}

/// What the Spotify step says.
#[derive(Debug, PartialEq)]
enum Connection {
    /// Signed in, the account read (by Copy playlists, say): as whom.
    As(String),
    /// A sign-in saved, the account not read: the step doesn't read it, as that drops a
    /// sign-in Spotify turns down; only Connect here (or signing out on Transfer) changes it.
    Saved,
    Not,
}

fn spotify_status(account: &Account, saved: bool) -> Connection {
    match account {
        Account::SignedIn { name, .. } => Connection::As(name.clone()),
        _ if saved => Connection::Saved,
        _ => Connection::Not,
    }
}

fn stations(app: &mut App, ui: &mut Ui) {
    title(ui, crate::tr!("welcome-stations-title"));
    line(ui, crate::tr!("welcome-stations-line"));
    ui.add_space(26.0);
    // As listed, not with the picks first: a tile doesn't move when it's picked.
    let all = radio::listed_stations(app);
    // Their schedules start reading now, for the next step.
    let urls: Vec<String> = super::show_stations(&all, &app.radio_ui.picked).into_iter().map(|s| s.url).collect();
    app.radio.shows.want(&app.backend, urls.iter().map(String::as_str));
    let gap = 18.0;
    let w = ui.available_width();
    let cols = ((w + gap) / (128.0 + gap)).floor().clamp(1.0, 5.0) as usize;
    let tw = ((w - gap * (cols as f32 - 1.0)) / cols as f32).min(150.0);
    let mut toggled = None;
    for row in all.chunks(cols) {
        let row_w = row.len() as f32 * tw + (row.len() as f32 - 1.0) * gap;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.add_space(((ui.available_width() - row_w) / 2.0).max(0.0) - gap);
            for s in row {
                if tile(app, ui, s, tw) {
                    toggled = Some(s.url.clone());
                }
            }
        });
        ui.add_space(16.0);
    }
    if let Some(url) = toggled {
        super::toggle_pick(&mut app.radio_ui.picked, &url);
    }
}

/// A station's tile: its logo and name, ringed and ticked once picked. True when clicked.
fn tile(app: &App, ui: &mut Ui, s: &Station, tw: f32) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(tw, tw + 30.0), Sense::click());
    let resp = widgets::named(resp.on_hover_cursor(egui::CursorIcon::PointingHand), &s.name);
    let order = app.radio_ui.picked.iter().position(|p| *p == s.url);
    let on = theme::anim_bool(ui.ctx(), resp.id.with("on"), order.is_some(), 0.15);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    let art = Rect::from_min_size(rect.min, vec2(tw, tw)).shrink(4.0 * h * (1.0 - on));
    radio::station_art(ui, art, &s.name, Art::of(s, false));
    if on > 0.0 {
        ui.painter().rect_stroke(art.expand(3.0), theme::thumb_radius() + 3.0, egui::Stroke::new(3.0, theme::with_alpha(peach(), on)), egui::StrokeKind::Outside);
        let c = art.right_top() + vec2(-16.0, 16.0);
        ui.painter().circle_filled(c, 12.0 * on, peach());
        widgets::icon_at(ui, c, icon::CHECK, 13.0 * on, Color32::WHITE);
    }
    widgets::text_at(ui, pos2(rect.left() + 2.0, art.bottom() + 9.0), &s.name, theme::semibold(14.0), theme::text(), tw - 4.0);
    resp.clicked()
}

/// A station's shows from `now_ms` on, each once (its next airing), at most `most`.
pub(super) fn upcoming(shows: &[Show], now_ms: i64, most: usize) -> Vec<&Show> {
    let mut seen = std::collections::HashSet::new();
    shows.iter().filter(|s| s.end_ms > now_ms).filter(|s| seen.insert(ytm_core::radio::follow::title_key(&s.title))).take(most).collect()
}

fn shows(app: &mut App, ui: &mut Ui, now: f64) {
    title(ui, crate::tr!("welcome-shows-title"));
    line(ui, crate::tr!("welcome-shows-line"));
    ui.add_space(18.0);
    if !crate::radio::alerts::available() {
        line(ui, crate::tr!("radio-following-unavailable"));
        ui.add_space(10.0);
    }
    let since = *app.welcome.shows_since.get_or_insert(now);
    let stations = super::show_stations(&radio::all_stations(app), &app.radio_ui.picked);
    if stations.is_empty() {
        line(ui, crate::tr!("welcome-shows-none"));
        return;
    }
    app.radio.shows.want(&app.backend, stations.iter().map(|s| s.url.as_str()));
    let now_ms = crate::unix_ms() as i64;
    let lineups: Vec<(Station, Option<std::sync::Arc<ytm_core::radio::shows::Lineup>>)> = stations
        .into_iter()
        .map(|s| {
            let l = app.radio.shows.lineup(&s.url);
            (s, l)
        })
        .collect();
    let any = lineups.iter().any(|(_, l)| l.as_ref().is_some_and(|l| !upcoming(&l.shows, now_ms, 1).is_empty()));
    let waiting = lineups.iter().any(|(_, l)| l.is_none()) && now - since < SCHEDULE_WAIT;
    if !any {
        if waiting {
            widgets::loader(ui);
            ui.add_space(8.0);
            line(ui, crate::tr!("welcome-shows-reading"));
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        } else {
            line(ui, crate::tr!("welcome-shows-unread"));
        }
        return;
    }
    let mut toggle: Toggle = None;
    egui::ScrollArea::vertical().auto_shrink([false, true]).max_height(ui.available_height()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.with_layout(Layout::top_down(Align::Min), |ui| show_rows(app, ui, &lineups, now_ms, &mut toggle));
    });
    if let Some((url, name, show, id)) = toggle {
        // Following the first asks for permission to notify (see `Alerts::follow`).
        match id {
            Some(id) => app.radio.alerts.unfollow(&id),
            None => app.radio.alerts.follow(&url, &name, &show),
        }
    }
}

type Toggle = Option<(String, String, Show, Option<String>)>;

/// Each station's next shows, with Follow on each.
fn show_rows(app: &App, ui: &mut Ui, lineups: &[(Station, Option<std::sync::Arc<ytm_core::radio::shows::Lineup>>)], now_ms: i64, toggle: &mut Toggle) {
    for (station, lineup) in lineups {
        let Some(lineup) = lineup else { continue };
        let list = upcoming(&lineup.shows, now_ms, 6);
        if list.is_empty() {
            continue;
        }
        ui.add_space(10.0);
        ui.label(egui::RichText::new(&station.name).font(theme::semibold(13.0)).color(theme::text_dim()));
        ui.add_space(4.0);
        for show in list {
            let id = app.radio.alerts.followed(&station.url, show);
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 54.0), Sense::hover());
            ui.painter().line_segment([rect.left_top(), rect.right_top()], egui::Stroke::new(1.0, theme::with_alpha(theme::text(), 0.07)));
            let label = if id.is_some() { crate::tr!("radio-following") } else { crate::tr!("radio-follow") };
            let glyph = if id.is_some() { icon::CHECK } else { icon::PLUS };
            let pw = widgets::pill_width(ui, label, Some(glyph));
            let tw = rect.width() - pw - 16.0;
            widgets::text_at(ui, pos2(rect.left(), rect.top() + 9.0), &show.title, theme::semibold(14.5), theme::text(), tw);
            let when = if show.on_at(now_ms) {
                crate::tr!("radio-following-now", station = station.name.as_str())
            } else {
                crate::tr!("radio-following-next", when = radio::show_when(show.start_ms).as_str(), station = station.name.as_str())
            };
            widgets::text_at(ui, pos2(rect.left(), rect.top() + 30.0), &when, theme::regular(12.5), theme::text_dim(), tw);
            let at = Rect::from_min_max(pos2(rect.right() - pw, rect.top()), rect.right_bottom());
            let mut cell = ui.new_child(UiBuilder::new().max_rect(at).layout(Layout::right_to_left(Align::Center)));
            if pill(&mut cell, label, Some(glyph), id.is_some()).clicked() {
                *toggle = Some((station.url.clone(), station.name.clone(), show.clone(), id));
            }
        }
    }
}

/// True when Copy playlists from Spotify is clicked.
fn done(app: &mut App, ui: &mut Ui, gpu: Option<Gpu>, now: f64, still: bool, dark: bool, facts: super::Facts) -> bool {
    let opened = app.welcome.opened.map_or(now, |o| o.0);
    let (r, _) = ui.allocate_exact_size(vec2(132.0, 132.0), Sense::hover());
    splash::mark(ui, gpu, r, mark_spin(now, opened, still), Look { time: now as f32, dark, calm: 0.0, alpha: ui.opacity() });
    ui.add_space(22.0);
    title(ui, crate::tr!("welcome-done-title"));
    line(ui, crate::tr!("welcome-done-line"));
    ui.add_space(22.0);
    if facts.signed_in {
        let who = match &app.account_name {
            Some(name) => crate::tr!("transfer-signed-in-as", name = name.as_str()),
            None => crate::tr!("welcome-signed-in").to_owned(),
        };
        ticked(ui, &who, true);
    } else {
        ticked(ui, crate::tr!("welcome-done-not-signed-in"), false);
    }
    if facts.spotify {
        ui.add_space(6.0);
        ticked(ui, crate::tr!("welcome-done-spotify"), true);
    }
    if facts.picked {
        ui.add_space(6.0);
        let picked = super::valid_picks(&radio::listed_stations(app), &app.radio_ui.picked).len();
        ticked(ui, &crate::tr!("welcome-done-stations", count = picked), true);
    }
    if facts.followed {
        ui.add_space(6.0);
        ticked(ui, &crate::tr!("welcome-done-shows", count = app.radio.alerts.follows().len()), true);
    }
    if facts.spotify {
        ui.add_space(22.0);
        return pill(ui, crate::tr!("welcome-done-import"), Some(icon::LIST_MUSIC), false).clicked();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(title: &str, start: i64, end: i64) -> Show {
        Show { title: title.into(), start_ms: start, end_ms: end, ..Default::default() }
    }

    #[test]
    fn showing_the_spotify_step_leaves_a_stale_sign_in_alone() {
        let dir = std::env::temp_dir().join(format!("ytm-welcome-spotify-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // A sign-in Spotify would turn down (it expired, or was signed out elsewhere).
        crate::vault::set(crate::transfer::VAULT, &dir, b"stale-sp_dc").unwrap();
        let db = crate::library_db::LibraryDb::open(&std::env::temp_dir().join(format!("ytm-welcome-{}", uuid::Uuid::new_v4()))).unwrap();
        let xfer = crate::transfer::Transfer::new(&dir, std::sync::Arc::new(|| {}), db);
        // What the step reads, as it opens and each frame after.
        let saved = xfer.saved();
        for _ in 0..3 {
            assert_eq!(spotify_status(&xfer.account.lock().unwrap(), saved), Connection::Saved);
        }
        // Nothing asked of Spotify, and the sign-in kept.
        assert!(matches!(*xfer.account.lock().unwrap(), Account::Unknown));
        assert_eq!(crate::vault::get(crate::transfer::VAULT, &dir).as_deref(), Some(&b"stale-sp_dc"[..]));
        crate::vault::delete(crate::transfer::VAULT, &dir);
        // None saved: Connect.
        assert!(!xfer.saved());
        assert_eq!(spotify_status(&Account::Unknown, false), Connection::Not);
        assert_eq!(spotify_status(&Account::SignedIn { name: "Henry".into(), library: Default::default(), folders: Default::default() }, false), Connection::As("Henry".into()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One frame with Enter pressed or not, `focus` on a button there (Back) or not:
    /// whether Enter was taken as Next.
    fn frame(ctx: &egui::Context, enter: bool, focus: bool) -> bool {
        let mut input = egui::RawInput::default();
        if enter {
            input.events.push(egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
        }
        let mut next = false;
        let mut out = ctx.run_ui(input, |ui| {
            let back = ui.button("Back");
            if focus {
                back.request_focus();
            }
            next = enter_is_next(ui.ctx());
        });
        out.textures_delta.clear();
        next
    }

    #[test]
    fn enter_is_next_only_when_no_control_has_the_keyboard() {
        let ctx = egui::Context::default();
        frame(&ctx, false, false);
        assert!(frame(&ctx, true, false));
        // Back focused (tabbed to): Enter presses Back, not Next.
        frame(&ctx, false, true);
        assert!(!frame(&ctx, true, true));
    }

    #[test]
    fn each_show_is_listed_once_from_now_on() {
        let shows = [show("Early", 0, 10), show("Morning Show", 10, 20), show("Late", 20, 30), show("Morning Show (R)", 30, 40), show("Night", 40, 50)];
        let titles = |v: Vec<&Show>| v.into_iter().map(|s| s.title.clone()).collect::<Vec<_>>();
        // Ended shows are left out; the show on now is in; a rerun is the same show.
        assert_eq!(titles(upcoming(&shows, 15, 10)), ["Morning Show", "Late", "Night"]);
        assert_eq!(titles(upcoming(&shows, 15, 2)), ["Morning Show", "Late"]);
        assert!(upcoming(&shows, 60, 10).is_empty());
    }
}
