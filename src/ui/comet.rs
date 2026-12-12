//! English wordmarks. The translated title stays available to assistive technology.
use std::time::Duration;

use super::{App, pace, widgets};
use crate::theme;
use egui::{Rect, Sense, Ui, vec2};

macro_rules! art {
    ($name:literal) => {{
        if theme::light() {
            egui::include_image!(concat!("../../assets/comet/", $name, "-light.png"))
        } else {
            egui::include_image!(concat!("../../assets/comet/", $name, ".png"))
        }
    }};
}

#[derive(Clone, Copy)]
pub(super) enum Mark {
    Home,
    Radio,
    Library,
    Search,
    Later,
    Brand,
}

impl Mark {
    pub(super) fn ratio(self) -> f32 {
        match self {
            Self::Home => 709. / 192.,
            Self::Radio => 662. / 192.,
            Self::Library => 765. / 192.,
            Self::Search => 826. / 192.,
            Self::Later => 1107. / 192.,
            Self::Brand => 716. / 192.,
        }
    }
}

pub(super) fn mark(ui: &mut Ui, mark: Mark, label: &str, height: f32) -> Rect {
    macro_rules! section {
        ($name:literal) => {
            (
                art!($name),
                Some(egui::include_image!(concat!(
                    "../../assets/comet/",
                    $name,
                    "-entrance.webp"
                ))),
            )
        };
    }
    let (image, symbol) = match mark {
        Mark::Home => section!("Home"),
        Mark::Radio => section!("Radio"),
        Mark::Library => section!("Library"),
        Mark::Search => section!("Search"),
        Mark::Later => section!("ListenLater"),
        Mark::Brand => (art!("Peach-Music"), None),
    };
    let ratio = mark.ratio();
    let h = height.min(ui.available_width() / ratio);
    let (r, response) = ui.allocate_exact_size(vec2(h * ratio, h), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
    let mut word = r;
    if let Some(symbol) = symbol {
        word.min.x += h;
        let slot = Rect::from_min_size(r.min, vec2(h, h));
        if ui.is_rect_visible(slot) {
            entrance(ui, egui::Image::new(symbol), slot);
        }
    }
    egui::Image::new(image).paint_at(ui, word);
    r
}

#[derive(Clone, Default)]
struct Visit {
    section: Option<std::mem::Discriminant<super::Page>>,
    started: Option<f64>,
}

fn visit_id() -> egui::Id {
    egui::Id::unique("section-entry")
}

/// Changing a Library filter or updating a search isn't entering another section.
pub(super) fn visit(ctx: &egui::Context, page: &super::Page) {
    let section = Some(std::mem::discriminant(page));
    ctx.data_mut(|data| {
        let visit = data.get_temp_mut_or_default::<Visit>(visit_id());
        if visit.section != section {
            *visit = Visit {
                section,
                started: None,
            };
        }
    });
}

fn entrance_wait(elapsed: f64, frame: usize) -> Duration {
    Duration::from_secs_f64(((frame + 1) as f64 / 60.0 - elapsed).max(0.0))
}

/// Shared with iOS: 48 frames in an 8 × 6 sheet. The last cell is the still icon.
fn entrance(ui: &Ui, sheet: egui::Image<'_>, slot: Rect) {
    let ctx = ui.ctx();
    // The first decode is asynchronous. Don't spend the entrance on a loading spinner.
    let Ok(egui::load::TexturePoll::Ready { texture }) = sheet.load_for_size(ctx, slot.size())
    else {
        return;
    };
    let now = ctx.input(|i| i.time);
    let start = ctx.data_mut(|data| {
        let visit = data.get_temp_mut_or_default::<Visit>(visit_id());
        *visit.started.get_or_insert(now)
    });
    let elapsed = now - start;
    let frame = if super::welcome::reduce_motion() {
        47
    } else {
        ((elapsed * 60.0) as usize).min(47)
    };
    if frame < 47 {
        pace::repaint_after(ctx, entrance_wait(elapsed, frame));
    }
    let cell = vec2(1. / 8., 1. / 6.);
    let origin = egui::pos2((frame % 8) as f32 / 8., (frame / 8) as f32 / 6.);
    egui::Image::from_texture(texture)
        .uv(Rect::from_min_size(origin, cell))
        .paint_at(ui, slot);
}

pub(super) fn titles(app: &App) -> bool {
    app.retro && crate::i18n::current().starts_with("en")
}

pub(super) fn choice(app: &mut App, ui: &mut Ui) {
    for (label, retro) in [
        (crate::tr!("comet-retro"), true),
        (crate::tr!("comet-plain"), false),
    ] {
        if widgets::chip(ui, label, app.retro == retro).clicked() {
            app.retro = retro;
        }
    }
}

pub(super) fn preview(app: &mut App, ui: &mut Ui) {
    #[cfg(target_os = "macos")]
    if widgets::pill(
        ui,
        crate::tr!("comet-preview"),
        Some(theme::icon::PLAY),
        false,
    )
    .clicked()
    {
        app.welcome.preview_sound();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, ui);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entrance_waits_for_the_next_60fps_cell() {
        assert!((entrance_wait(0.0, 0).as_secs_f64() - 1.0 / 60.0).abs() < 1e-6);
        assert!((entrance_wait(0.01, 0).as_secs_f64() - (1.0 / 60.0 - 0.01)).abs() < 1e-6);
        assert_eq!(entrance_wait(0.5, 0), Duration::ZERO);
    }
}
