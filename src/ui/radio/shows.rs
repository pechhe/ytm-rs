//! What's on, from the station's schedule: the show being heard and the next under the
//! station on, today's line-up beside the songs heard, the shows along the tape, and
//! the show on now under each station's name. Stations without a schedule show what they
//! did before.

use egui::{Rect, Sense, Ui, pos2, vec2};

use super::*;
use crate::radio::Show;

/// Reads the line-ups of these stations when they're due.
pub(super) fn want<'a>(app: &App, urls: impl IntoIterator<Item = &'a str>) {
    app.radio.shows.want(&app.backend, urls);
}

/// The moment being heard: where playback is, or live.
fn heard_at(snap: &Snapshot) -> i64 {
    snap.position_ms.or(snap.span.map(|(_, live)| live)).unwrap_or_else(now_ms)
}

/// The show being heard.
pub(super) fn heard(snap: &Snapshot) -> Option<&Show> {
    snap.shows.as_ref()?.on_at(heard_at(snap))
}

/// The show after the one being heard.
fn next(snap: &Snapshot) -> Option<&Show> {
    snap.shows.as_ref()?.next_after(heard_at(snap))
}

/// "Show with Hosts", or the show.
pub(super) fn title(show: &Show) -> String {
    match &show.hosts {
        Some(hosts) => crate::tr!("radio-show-with", show = show.title.as_str(), hosts = hosts.as_str()),
        None => show.title.clone(),
    }
}

/// What's on now on the station streaming from `url`, for its row.
pub(super) fn on_now(app: &App, url: &str) -> Option<String> {
    app.radio.shows.lineup(url)?.on_at(now_ms()).map(title)
}

/// A show's hours, "22:00–00:00": the clock alone, its day said elsewhere.
fn hours(show: &Show) -> String {
    crate::tr!("radio-show-hours", from = hhmm(show.start_ms), to = hhmm(show.end_ms))
}

/// The line under the show's name: who presents it and its hours, and, while it's still
/// on, until when: within the day, so the clock alone, as the iPhone has it.
fn when(show: &Show) -> String {
    let mut parts = Vec::new();
    if let Some(hosts) = &show.hosts {
        parts.push(crate::tr!("radio-show-hosts", hosts = hosts.as_str()));
    }
    parts.push(hours(show));
    if show.end_ms > now_ms() {
        parts.push(crate::tr!("radio-show-until", time = hhmm(show.end_ms)));
    }
    parts.join("  ·  ")
}

/// Under the hero's title, for `show`: who and when (at `top`), and the next show.
pub(super) fn hero_lines(ui: &Ui, x: f32, top: f32, width: f32, snap: &Snapshot, show: &Show) {
    widgets::text_at(ui, pos2(x, top), &when(show), theme::regular(14.5), theme::text_dim(), width);
    if let Some(n) = next(snap) {
        let line = crate::tr!("radio-show-next", show = title(n).as_str(), time = clock(n.start_ms));
        widgets::text_at(ui, pos2(x, top + 21.0), &line, theme::regular(13.5), theme::text_dim(), width);
    }
}

/// Where "Start of this show" goes from `pos`: the start of the show being heard, if the
/// tape holds it and playback has got a little way into it.
pub(super) fn start_of_show(snap: &Snapshot, pos: i64) -> Option<(i64, &Show)> {
    let (from, _) = snap.span?;
    let show = snap.shows.as_ref()?.on_at(pos)?;
    (show.start_ms >= from && pos - show.start_ms > 15_000).then_some((show.start_ms, show))
}

/// "Start of this show", while there's one to go back to.
pub(super) fn start_pill(app: &mut App, ui: &mut Ui, snap: &Snapshot, pos: i64) {
    let Some((at, show)) = start_of_show(snap, pos) else { return };
    let tip = crate::tr!("radio-show-start-tip", show = show.title.as_str());
    if pill(ui, crate::tr!("radio-show-start"), Some(icon::SKIP_BACK), false).on_hover_text(tip).clicked() {
        seek(app, at);
    }
}

/// Whether the tape from `start` to `live` has any shows to put under it.
pub(super) fn on_tape(snap: &Snapshot, start: i64, live: i64) -> bool {
    snap.shows.as_ref().is_some_and(|l| l.between(start, live).next().is_some())
}

/// The shows under the tape, each a block from where it began (marked through the `band`
/// too) to where it ended, the one heard lit. A press goes to its start, or as far back as
/// the tape holds.
pub(super) fn tape_lane(ui: &Ui, lane: Rect, band: Rect, snap: &Snapshot, (start, live, from, pos): (i64, i64, i64, i64), x_of: impl Fn(i64) -> f32) -> Option<i64> {
    let lineup = snap.shows.as_ref()?;
    let p = ui.painter();
    let mut go = None;
    for s in lineup.between(start, live) {
        let (x0, x1) = (x_of(s.start_ms.max(start)), x_of(s.end_ms.min(live)));
        if s.start_ms > start {
            p.line_segment([pos2(x0, band.top() + 4.0), pos2(x0, band.bottom() - 4.0)], egui::Stroke::new(1.0, theme::glass(0.28)));
        }
        let block = Rect::from_min_max(pos2(x0 + 1.5, lane.top()), pos2(x1 - 1.5, lane.bottom()));
        if block.width() < 6.0 {
            continue;
        }
        let heard = s.on_at(pos);
        let resp = ui.interact(block, ui.scope_id().with(("radio-show", s.start_ms)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
        p.rect_filled(block, 8.0, theme::glass(if heard { 0.13 } else { 0.06 } + 0.06 * h));
        let label = format!("{}  {}", clock(s.start_ms), s.title);
        let ink = if heard { theme::text() } else { theme::text_dim() };
        let g = widgets::galley(ui, &label, theme::semibold(12.0), ink, block.width() - 16.0);
        if block.width() > 28.0 {
            p.galley(pos2(block.left() + 8.0, block.center().y - g.size().y / 2.0), g, ink);
        }
        let tip = if s.start_ms >= from { crate::tr!("radio-show-start-tip", show = title(s).as_str()) } else { crate::tr!("radio-show-held-tip", show = title(s).as_str()) };
        if resp.on_hover_text(format!("{}  ·  {}\n{tip}", title(s), hours(s))).clicked() {
            go = Some(s.start_ms.max(from));
        }
    }
    go
}

/// The most of today's line-up shown, so the stations under it stay near.
const SCHEDULE_ROWS: usize = 6;
/// The fewest shown: late at night, the first of tomorrow's make them up.
const SCHEDULE_LEAST: usize = 3;

/// Today's line-up on the station on, from the show on now, with each show's picture (the
/// station's own where a show has none, so every row has one, even when none has); late at
/// night, the first few of tomorrow's under it, said to be tomorrow's. Days are the
/// device's own, ending at its local midnight. Each show can be followed where the station
/// has a schedule.
pub(super) fn schedule(app: &mut App, ui: &mut Ui, snap: &Snapshot, accent: Color32) {
    let (Some(lineup), Some(station)) = (&snap.shows, &snap.station) else { return };
    let now = now_ms();
    let (today, tomorrow) = lineup.rest_of_day(&chrono::Local, now, SCHEDULE_ROWS, SCHEDULE_LEAST);
    if today.is_empty() && tomorrow.is_empty() {
        return;
    }
    let name = station.name.as_str();
    if today.is_empty() {
        heading(ui, &crate::tr!("radio-schedule-tomorrow", station = name));
    } else {
        heading(ui, &crate::tr!("radio-schedule", station = name));
    }
    ui.add_space(8.0);
    let followable = ytm_core::radio::shows::source(&station.url).is_some();
    for s in today.iter().copied() {
        schedule_row(app, ui, snap, s, followable, now, accent);
    }
    if !today.is_empty() && !tomorrow.is_empty() {
        ui.add_space(6.0);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
        widgets::text_at(ui, pos2(rect.left() + 10.0, rect.top() + 2.0), crate::tr!("radio-tomorrow"), theme::semibold(12.5), theme::text_dim(), rect.width());
    }
    for s in tomorrow {
        schedule_row(app, ui, snap, s, followable, now, accent);
    }
    ui.add_space(18.0);
}

/// Whether [`schedule`] has anything to show for the station on.
pub(super) fn has_schedule(snap: &Snapshot) -> bool {
    snap.station.is_some() && snap.shows.as_ref().is_some_and(|lineup| {
        let (today, tomorrow) = lineup.rest_of_day(&chrono::Local, now_ms(), SCHEDULE_ROWS, SCHEDULE_LEAST);
        !today.is_empty() || !tomorrow.is_empty()
    })
}

/// One show in the schedule: its start, its picture (the station's own where it has none),
/// its name and a line about it; and its Follow button if `followable`.
fn schedule_row(app: &mut App, ui: &mut Ui, snap: &Snapshot, s: &Show, followable: bool, now: i64, accent: Color32) {
    let Some(station) = &snap.station else { return };
    let on = s.on_at(now);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 50.0), Sense::hover());
    if on {
        ui.painter().rect_filled(rect, 10.0, theme::glass(0.06));
    }
    let x = rect.left() + 10.0;
    let start = hhmm(s.start_ms);
    if on {
        live_dot(ui, pos2(x + 4.0, rect.top() + 17.0), accent, false);
        widgets::text_at(ui, pos2(x + 14.0, rect.top() + 8.0), &start, theme::semibold(13.0), accent, 48.0);
    } else {
        widgets::text_at(ui, pos2(x, rect.top() + 8.0), &start, theme::semibold(13.0), theme::text_dim(), 60.0);
    }
    let thumb = Rect::from_min_size(pos2(x + 62.0, rect.center().y - 19.0), vec2(38.0, 38.0));
    // The station's own under it, while it loads and where there's none.
    station_art(ui, thumb, &station.name, Art::of(station, false));
    if let Some(url) = &s.image {
        show_picture(ui, thumb, url);
    }
    let tx = thumb.right() + 12.0;
    let tw = rect.right() - tx - if followable { 46.0 } else { 10.0 };
    widgets::text_at(ui, pos2(tx, rect.top() + 7.0), &title(s), theme::semibold(14.0), theme::text(), tw);
    let line = s.about.clone().unwrap_or_else(|| hours(s));
    widgets::text_at(ui, pos2(tx, rect.top() + 27.0), &line, theme::regular(12.5), theme::text_dim(), tw);
    if followable {
        super::follow::button_for(app, ui, Rect::from_min_max(pos2(rect.right() - 40.0, rect.top()), rect.right_bottom()), snap, s);
    }
}

/// A time on the device's clock, without its day: the schedule says which day, and a show
/// on now ends within one.
fn hhmm(ms: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(ms).single().map_or_else(String::new, |t| t.format("%H:%M").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::radio::Lineup;

    fn snap_at(pos: i64, from: i64) -> Snapshot {
        let h = 3_600_000;
        let lineup = Lineup::new([
            Show { title: "Early".into(), start_ms: 0, end_ms: h, ..Default::default() },
            Show { title: "Breakfast".into(), hosts: Some("Eros".into()), start_ms: h, end_ms: 3 * h, ..Default::default() },
            Show { title: "Lunch".into(), start_ms: 3 * h, end_ms: 4 * h, ..Default::default() },
        ]);
        Snapshot { span: Some((from, 3 * h)), position_ms: Some(pos), shows: Some(Arc::new(lineup)), ..Default::default() }
    }

    #[test]
    fn the_show_heard_follows_playback() {
        let h = 3_600_000;
        let snap = snap_at(h / 2, 0);
        assert_eq!(heard(&snap).unwrap().title, "Early");
        assert_eq!(next(&snap).unwrap().title, "Breakfast");
        let snap = snap_at(2 * h, 0);
        assert_eq!(title(heard(&snap).unwrap()), crate::tr!("radio-show-with", show = "Breakfast", hosts = "Eros"));
        assert_eq!(next(&snap).unwrap().title, "Lunch");
    }

    #[test]
    fn start_of_show_only_while_the_tape_holds_it() {
        let h = 3_600_000;
        assert_eq!(start_of_show(&snap_at(2 * h, 0), 2 * h).map(|(at, _)| at), Some(h));
        // Its start has gone from the tape.
        assert!(start_of_show(&snap_at(2 * h, h + 1), 2 * h).is_none());
        // Already at its start.
        assert!(start_of_show(&snap_at(h + 5_000, 0), h + 5_000).is_none());
        assert!(on_tape(&snap_at(0, 0), 2 * h, 3 * h));
        assert!(!on_tape(&Snapshot::default(), 0, h));
    }

    #[test]
    fn hours_across_midnight_are_the_clock_alone() {
        use chrono::{Local, TimeZone};
        let today = Local::now().date_naive();
        let local = |d: chrono::NaiveDate, h: u32| Local.from_local_datetime(&d.and_hms_opt(h, 0, 0).unwrap()).earliest().unwrap().timestamp_millis();
        let tomorrow = today.succ_opt().unwrap();
        let late = Show { title: "Late".into(), start_ms: local(today, 22), end_ms: local(tomorrow, 0), ..Default::default() };
        assert_eq!(hours(&late), crate::tr!("radio-show-hours", from = "22:00", to = "00:00"));
        let after = Show { title: "After".into(), start_ms: local(tomorrow, 2), end_ms: local(tomorrow, 4), ..Default::default() };
        assert_eq!(hours(&after), crate::tr!("radio-show-hours", from = "02:00", to = "04:00"));
    }
}
