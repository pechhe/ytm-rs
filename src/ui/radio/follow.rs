//! Following shows: Follow on the show on air and on each show in today's line-up, and
//! the shows followed under it, each with when it's next on. The notifications
//! themselves are `crate::radio::alerts`'.

use egui::{Rect, Sense, Ui, pos2, vec2};

use super::*;
use crate::radio::Show;

/// Every frame: keeps the notifications in step.
pub(super) fn logic(app: &mut App) {
    app.radio.alerts.tick(&app.backend, app.radio_ui.heads_up);
}

/// The stations of notifications pressed: the last tuned in to, live.
pub(super) fn opened(app: &mut App) -> bool {
    let Some((url, name)) = crate::radio::alerts::take_opened().pop() else { return false };
    let station = all_stations(app).into_iter().find(|s| s.url == url).unwrap_or_else(|| Station { about: host_of(&url), name, url, added: true, logo: None });
    if playing_healthily(&snapshot(app), &station.url) {
        go_live(app);
    } else {
        tune(app, station);
    }
    app.radio_ui.view = View::OnAir;
    true
}

/// Whether the station streaming from `url` is the one on, and its stream is coming in:
/// then a notification's press goes live on it. Otherwise (another station, or this one
/// connecting, reconnecting or given up) it's tuned in afresh, not played from what's
/// held of a dead stream.
fn playing_healthily(snap: &Snapshot, url: &str) -> bool {
    snap.station.as_ref().is_some_and(|s| s.url == url) && snap.live.health == crate::radio::Health::Live
}

/// Who `show` on the station on is, for following: (address, name).
fn station(snap: &Snapshot) -> Option<(&str, &str)> {
    snap.station.as_ref().map(|s| (s.url.as_str(), s.name.as_str()))
}

/// Follow / Following for `show` on the station on, in the hero's row of buttons.
pub(super) fn pill_for(app: &mut App, ui: &mut Ui, snap: &Snapshot, show: &Show) {
    let Some((url, name)) = station(snap) else { return };
    if ytm_core::radio::shows::source(url).is_none() {
        return;
    }
    let id = app.radio.alerts.followed(url, show);
    let title = show.title.as_str();
    let (label, glyph, tip) = match id {
        Some(_) => (crate::tr!("radio-following"), icon::CHECK, crate::tr!("radio-unfollow-tip", show = title)),
        None => (crate::tr!("radio-follow"), icon::PLUS, crate::tr!("radio-follow-tip", show = title)),
    };
    if pill(ui, label, Some(glyph), id.is_some()).on_hover_text(tip).clicked() {
        toggle(app, url, name, show, id);
    }
}

/// The same as a small button, for a show's row in the line-up.
pub(super) fn button_for(app: &mut App, ui: &mut Ui, at: Rect, snap: &Snapshot, show: &Show) {
    let Some((url, name)) = station(snap) else { return };
    let id = app.radio.alerts.followed(url, show);
    let title = show.title.as_str();
    let (glyph, tip) = match id {
        Some(_) => (icon::CHECK, crate::tr!("radio-unfollow-tip", show = title)),
        None => (icon::PLUS, crate::tr!("radio-follow-tip", show = title)),
    };
    let mut cell = ui.new_child(egui::UiBuilder::new().max_rect(at).layout(egui::Layout::left_to_right(egui::Align::Center)));
    if widgets::icon_button(&mut cell, glyph, 15.0, &tip, id.is_some()).clicked() {
        toggle(app, url, name, show, id);
    }
}

fn toggle(app: &mut App, url: &str, name: &str, show: &Show, id: Option<String>) {
    match id {
        Some(id) => app.radio.alerts.unfollow(&id),
        None => app.radio.alerts.follow(url, name, show),
    }
}

/// When a followed show is next on, with its day even if that's today, in the app's
/// language (`radio-following-when`).
pub(in crate::ui) fn when(start_ms: i64) -> String {
    use chrono::{Datelike, TimeZone};
    let Some(t) = chrono::Local.timestamp_millis_opt(start_ms).single() else { return String::new() };
    const WEEKDAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
    let weekday = crate::tr!("radio-weekday-short", weekday = WEEKDAYS[t.weekday().num_days_from_monday() as usize]);
    crate::tr!("radio-following-when", weekday = weekday, day = t.day(), month = month_short(t.month0()), time = t.format("%H:%M").to_string())
}

/// A month (`month0`, from 0 for January), short, in the app's language (`radio-month-short`).
pub(in crate::ui) fn month_short(month0: u32) -> String {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    crate::tr!("radio-month-short", month = MONTHS[month0 as usize % 12])
}

const ROW_H: f32 = 56.0;

/// Whether any show is followed.
pub(super) fn any(app: &App) -> bool {
    !app.radio.alerts.follows().is_empty()
}

/// The shows followed, each with when it's next on, and the heads-up setting: nothing
/// until one is.
pub(super) fn list(app: &mut App, ui: &mut Ui) {
    let follows = app.radio.alerts.follows();
    if follows.is_empty() {
        return;
    }
    heading(ui, crate::tr!("radio-following-title"));
    ui.add_space(8.0);
    if !crate::radio::alerts::available() {
        dim(ui, crate::tr!("radio-following-unavailable"), 13.0);
        ui.add_space(6.0);
    } else if crate::radio::alerts::denied() {
        dim(ui, &crate::tr!("radio-following-denied", app = crate::APP_NAME), 13.0);
        ui.add_space(6.0);
    }
    let mut unfollow = None;
    for f in &follows {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width().min(720.0), ROW_H), Sense::hover());
        let x = rect.left() + 2.0;
        let tw = rect.width() - 60.0;
        widgets::text_at(ui, pos2(x, rect.top() + 9.0), &f.title, theme::semibold(14.5), theme::text(), tw);
        let line = match app.radio.alerts.next(&f.id) {
            Some((start, _, station)) if start <= now_ms() => crate::tr!("radio-following-now", station = station.as_str()),
            Some((start, _, station)) => crate::tr!("radio-following-next", station = station.as_str(), when = when(start).as_str()),
            None if crate::radio::alerts::available() && app.radio.alerts.reading() => crate::tr!("radio-following-looking").to_owned(),
            None if crate::radio::alerts::available() => crate::tr!("radio-following-not-soon").to_owned(),
            None => f.station_name.clone(),
        };
        widgets::text_at(ui, pos2(x, rect.top() + 30.0), &line, theme::regular(12.5), theme::text_dim(), tw);
        let at = Rect::from_min_max(pos2(rect.right() - 40.0, rect.top()), rect.right_bottom());
        let mut cell = ui.new_child(egui::UiBuilder::new().max_rect(at).layout(egui::Layout::left_to_right(egui::Align::Center)));
        let tip = crate::tr!("radio-unfollow-tip", show = f.title.as_str());
        if widgets::icon_button(&mut cell, icon::X, 14.0, &tip, false).clicked() {
            unfollow = Some(f.id.clone());
        }
    }
    if let Some(id) = unfollow {
        app.radio.alerts.unfollow(&id);
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let label = crate::tr!("radio-following-heads-up");
        super::super::pages::toggle(ui, &mut app.radio_ui.heads_up, label);
        ui.label(egui::RichText::new(label).font(theme::regular(13.5)).color(theme::text()));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::radio::Health;

    #[test]
    fn a_notification_goes_live_only_on_a_healthy_stream() {
        let url = "https://stream-relay-geo.ntslive.net/stream";
        let on = |health: Health| Snapshot {
            station: Some(Station { name: "NTS 1".into(), url: url.into(), about: String::new(), added: false, logo: None }),
            live: crate::radio::Live { health, ..Default::default() },
            ..Default::default()
        };
        assert!(playing_healthily(&on(Health::Live), url));
        // Given up, with what it held still there: tuned in again, not played from that.
        let failed = Snapshot { span: Some((0, 60_000)), ..on(Health::Failed("gone".into())) };
        assert!(!playing_healthily(&failed, url));
        assert!(!playing_healthily(&on(Health::Reconnecting), url));
        assert!(!playing_healthily(&on(Health::Connecting), url));
        // Another station on, or none.
        assert!(!playing_healthily(&on(Health::Live), "https://stream-relay-geo.ntslive.net/stream2"));
        assert!(!playing_healthily(&Snapshot::default(), url));
    }

    #[test]
    fn says_when_a_followed_show_is_next_on() {
        use chrono::TimeZone;
        // Each day of a week, and each month: in English, as it was.
        for (y, m, d) in [(2026, 12, 7), (2026, 12, 8), (2026, 12, 9), (2026, 12, 10), (2026, 12, 11), (2026, 12, 12), (2026, 12, 13), (2026, 1, 31), (2026, 5, 4)] {
            let t = chrono::Local.with_ymd_and_hms(y, m, d, 18, 30, 0).single().unwrap();
            assert_eq!(when(t.timestamp_millis()), t.format("%a %-d %b, %H:%M").to_string());
        }
    }
}
