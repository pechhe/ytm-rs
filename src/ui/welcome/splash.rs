//! The splash: the peach field and the mark turning in it, over the window from the first
//! frame until the app is ready (a second at least, three at most), then fading as the
//! mark grows into the app. A click skips it. With Reduce Motion the mark stays still and
//! it's over sooner.

use std::f32::consts::TAU;

use egui::{Color32, Rect, Sense, pos2, vec2};

use super::super::App;
use crate::splash::{Gpu, Look};
use crate::theme;

/// Seconds: shown at least this long, even with the app ready...
const SHORTEST: f64 = 1.0;
/// ... and gone after this long, ready or not.
const LONGEST: f64 = 3.0;
/// The fade into the app.
const LEAVING: f64 = 0.45;
/// The same with Reduce Motion.
const SHORTEST_STILL: f64 = 0.35;
const LONGEST_STILL: f64 = 1.0;
const LEAVING_STILL: f64 = 0.15;

/// The splash's time: from its first frame, to when it began to leave, to gone.
#[derive(Default)]
pub(super) struct Clock {
    start: Option<f64>,
    leave: Option<f64>,
    gone: bool,
    /// Clicked: it leaves at the next frame.
    skip: bool,
}

/// Where the splash is: shown for `t` seconds, `leaving` 0 to 1 once it goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Phase {
    pub t: f64,
    pub leaving: f32,
}

impl Clock {
    /// The phase at `now`, with the app `ready` or not; `None` once it's gone.
    pub(super) fn phase(&mut self, now: f64, ready: bool, still: bool) -> Option<Phase> {
        if self.gone {
            return None;
        }
        let (shortest, longest, leaving) = if still { (SHORTEST_STILL, LONGEST_STILL, LEAVING_STILL) } else { (SHORTEST, LONGEST, LEAVING) };
        let start = *self.start.get_or_insert(now);
        let t = now - start;
        if self.leave.is_none() && (self.skip || t >= longest || (ready && t >= shortest)) {
            self.leave = Some(now);
        }
        let k = self.leave.map_or(0.0, |l| ((now - l) / leaving) as f32);
        if k >= 1.0 {
            self.gone = true;
            return None;
        }
        Some(Phase { t, leaving: k })
    }

    /// Gone at once, as for a notification pressed: nothing over its station.
    pub(super) fn end(&mut self) {
        self.gone = true;
    }
}

/// How the mark turns at `t` seconds: one turn that slows into facing front, tipping
/// back upright, then a slow sway. `[about its upright, toward the viewer]`.
pub(super) fn spin(t: f32) -> [f32; 2] {
    let p = (t / 1.7).min(1.0);
    let settled = 1.0 - (1.0 - p).powi(3);
    let sway = 0.12 * (t * 1.1).sin();
    [-TAU * (1.0 - settled) + sway, 0.4 * (1.0 - settled) + 0.05 * (t * 1.4).sin()]
}

/// The splash over everything drawn this frame, while it's up.
pub(super) fn show(app: &mut App, ctx: &egui::Context, gpu: Option<Gpu>, now: f64, ready: bool) {
    let still = super::reduce_motion();
    let Some(phase) = app.welcome.splash.phase(now, ready, still) else {
        return;
    };
    let screen = ctx.content_rect();
    let dark = !theme::light();
    let out = theme::ease_in_out(phase.leaving);
    let alpha = 1.0 - out;
    let mut skip = false;
    egui::Area::new(egui::Id::unique("splash")).order(egui::Order::Tooltip).fixed_pos(screen.min).interactable(true).show(ctx, |ui| {
        let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
        skip = resp.clicked();
        let time = if still { 0.0 } else { phase.t as f32 };
        field(ui, gpu, rect, Look { time: 6.0 + time, dark, calm: 0.0, alpha, ..Default::default() });
        // The mark comes in quickly and grows a little as the splash goes.
        let arrive = if still { 1.0 } else { theme::ease_out(((phase.t / 0.4) as f32).min(1.0)) };
        let size = (rect.width().min(rect.height()) * 0.34).clamp(110.0, 280.0) * (0.94 + 0.06 * arrive) * (1.0 + 0.14 * out);
        let center = rect.center() - vec2(0.0, 22.0);
        let mark_rect = Rect::from_center_size(center, vec2(size, size));
        let turn = if still { [0.0, 0.0] } else { spin(phase.t as f32) };
        mark(ui, gpu, mark_rect, turn, Look { time, dark, calm: 0.0, alpha: alpha * arrive, ..Default::default() });
        let name = egui::RichText::new(crate::APP_NAME).font(theme::semibold(22.0)).color(theme::with_alpha(theme::text(), alpha * arrive));
        let g = ui.painter().layout_no_wrap(name.text().to_owned(), theme::semibold(22.0), theme::with_alpha(theme::text(), alpha * arrive));
        ui.painter().galley(pos2(center.x - g.size().x / 2.0, mark_rect.bottom() + 14.0 - 14.0 * out), g, Color32::WHITE);
    });
    if skip {
        app.welcome.splash.skip = true;
    }
    ctx.request_repaint();
}

/// The peach field over `rect`: the shader's, or a still gradient where there's none.
pub(super) fn field(ui: &egui::Ui, gpu: Option<Gpu>, rect: Rect, look: Look) {
    match gpu {
        Some(gpu) => crate::splash::field(ui.painter(), gpu, rect, look),
        None => {
            let (top, bottom) =
                if look.dark { (Color32::from_rgb(28, 13, 25), Color32::from_rgb(84, 26, 46)) } else { (Color32::from_rgb(252, 244, 234), Color32::from_rgb(255, 205, 175)) };
            let a = look.alpha.clamp(0.0, 1.0);
            let mut mesh = egui::Mesh::default();
            mesh.colored_vertex(rect.left_top(), top.gamma_multiply(a));
            mesh.colored_vertex(rect.right_top(), top.gamma_multiply(a));
            mesh.colored_vertex(rect.left_bottom(), bottom.gamma_multiply(a));
            mesh.colored_vertex(rect.right_bottom(), bottom.gamma_multiply(a));
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(1, 3, 2);
            ui.painter().add(mesh);
        }
    }
}

/// The app's icon, for where there's no shader.
const ICON: &[u8] = include_bytes!("../../../assets/icon/icon.png");

/// The mark in 3D, turned `turn`; the icon itself where there's no shader.
pub(super) fn mark(ui: &egui::Ui, gpu: Option<Gpu>, rect: Rect, turn: [f32; 2], look: Look) {
    match gpu {
        Some(gpu) => crate::splash::mark(ui.painter(), gpu, rect, turn, look),
        None => {
            // The icon has its own tile around the mark: a little bigger, for the mark to match.
            let r = rect.expand(rect.width() * 0.25);
            egui::Image::from_bytes("bytes://peach-music-icon.png", ICON).tint(Color32::WHITE.gamma_multiply(look.alpha.clamp(0.0, 1.0))).paint_at(ui, r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_at_least_a_second_even_when_ready() {
        let mut c = Clock::default();
        assert_eq!(c.phase(10.0, true, false).map(|p| p.leaving), Some(0.0));
        assert_eq!(c.phase(10.9, true, false).map(|p| p.leaving), Some(0.0));
        // Ready and past its shortest: it starts to go, and is gone once faded.
        assert_eq!(c.phase(11.0, true, false).map(|p| p.leaving), Some(0.0));
        assert!(c.phase(11.2, true, false).is_some_and(|p| p.leaving > 0.0));
        assert_eq!(c.phase(11.0 + LEAVING, true, false), None);
        assert_eq!(c.phase(20.0, true, false), None);
    }

    #[test]
    fn waits_for_the_app_but_no_longer_than_three_seconds() {
        let mut c = Clock::default();
        c.phase(0.0, false, false);
        assert_eq!(c.phase(2.9, false, false).map(|p| p.leaving), Some(0.0));
        // Not ready at three seconds: it goes anyway.
        assert_eq!(c.phase(3.0, false, false).map(|p| p.leaving), Some(0.0));
        assert!(c.phase(3.0 + LEAVING / 2.0, false, false).is_some_and(|p| p.leaving > 0.0));
        assert_eq!(c.phase(3.0 + LEAVING, false, false), None);
    }

    #[test]
    fn a_click_skips_it() {
        let mut c = Clock::default();
        c.phase(0.0, false, false);
        c.skip = true;
        c.phase(0.2, false, false);
        assert_eq!(c.phase(0.2 + LEAVING, false, false), None);
    }

    #[test]
    fn with_reduce_motion_it_is_short() {
        let mut c = Clock::default();
        c.phase(0.0, true, true);
        assert!(c.phase(SHORTEST_STILL, true, true).is_some());
        assert_eq!(c.phase(SHORTEST_STILL + LEAVING_STILL, true, true), None);
        let mut c = Clock::default();
        c.phase(0.0, false, true);
        assert!(c.phase(LONGEST_STILL, false, true).is_some());
        assert_eq!(c.phase(LONGEST_STILL + LEAVING_STILL, false, true), None);
    }

    #[test]
    fn the_mark_settles_facing_front() {
        let [y, x] = spin(0.0);
        assert!((y + TAU).abs() < 0.01 && (x - 0.4).abs() < 0.01);
        // Past its turn only the sway is left.
        let [y, x] = spin(1.7);
        assert!(y.abs() <= 0.12 && x.abs() <= 0.05);
    }
}
