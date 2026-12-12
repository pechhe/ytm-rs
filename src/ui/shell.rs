//! App chrome: background, sidebar, top bar, player bar, queue drawer, toasts.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use egui::{Align2, Color32, Pos2, Rect, Sense, Ui, Vec2, pos2, vec2};

use super::widgets::{self, icon_at, icon_button, named, paint_cover, text_at};
use super::{Action, App, LibTab, NpTab, Page, Repeat, fmt_time, row_drag};
use crate::link::{self, Link};
use crate::model::{Card, Target};
use crate::shader::Params;
use crate::theme::{self, icon};

// ------------------------------------------------------------------ background

/// Vertical gradient (top colour → bottom colour) over `rect`.
use egui::lerp;

pub fn vgradient(painter: &egui::Painter, rect: Rect, top: Color32, bottom: Color32) {
    gradient(painter, rect, [top, top, bottom, bottom]);
}

/// A darkening over a picture drawn by `widgets::paint_remote`: black at alpha `top` down to
/// where `ys` starts, fading to `bottom` where it ends, and `bottom` on down. It's drawn in
/// one piece the way the picture was (corners rounded by `cr`, or a squircle of `radius`), so
/// it covers it edge to edge and can't begin or end partway down in a line.
pub fn picture_wash(painter: &egui::Painter, rect: Rect, cr: egui::CornerRadius, radius: f32, ys: egui::Rangef, top: f32, bottom: f32) {
    let (low, high) = (top.min(bottom).clamp(0.0, 1.0), top.max(bottom).clamp(0.0, 1.0));
    if high <= 0.0 {
        return;
    }
    let squircle = crate::preset::active().app.squircle && radius >= 6.0 && cr == egui::CornerRadius::same(cr.nw);
    // Where the picture really is: a filled rect goes on whole pixels.
    let shape = if squircle { rect } else { egui::emath::GuiRounding::round_to_pixels(rect, painter.ctx().pixels_per_point()) };
    let v = |y: f32| {
        let s = (y - ys.min) / ys.span().max(1.0);
        0.25 + 0.5 * if top > bottom { s } else { 1.0 - s }
    };
    // `high` times a ramp the GPU stretches over `ys` and holds past its ends, so it's exact
    // on any mesh: down the ramp's right column it goes from white to clear, down its left it
    // stays white, and across it the fade's low end comes out at `low / high`.
    let u = 0.75 - 0.5 * low / high;
    let ramp = ramp_texture(painter.ctx());
    let uv = Rect::from_x_y_ranges(u..=u, v(shape.top())..=v(shape.bottom()));
    if squircle {
        widgets::paint_squircle_image(painter, ramp.id(), rect, radius, uv, theme::shade(high));
    } else {
        painter.add(egui::epaint::RectShape::filled(rect, cr, theme::shade(high)).with_texture(ramp.id(), uv));
    }
}

/// White, except its bottom right texel clear, for `picture_wash`.
fn ramp_texture(ctx: &egui::Context) -> egui::TextureHandle {
    let id = egui::Id::unique("picture-wash-ramp");
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return t;
    }
    let t = ctx.load_texture("picture-wash-ramp", egui::ColorImage::new([2, 2], vec![Color32::WHITE, Color32::WHITE, Color32::WHITE, Color32::TRANSPARENT]), egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, t.clone()));
    t
}

/// Horizontal gradient (left colour → right colour) over `rect`.
pub fn hgradient(painter: &egui::Painter, rect: Rect, left: Color32, right: Color32) {
    gradient(painter, rect, [left, right, left, right]);
}

/// Corner colours: left top, right top, left bottom, right bottom.
fn gradient(painter: &egui::Painter, rect: Rect, c: [Color32; 4]) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), c[0]);
    mesh.colored_vertex(rect.right_top(), c[1]);
    mesh.colored_vertex(rect.left_bottom(), c[2]);
    mesh.colored_vertex(rect.right_bottom(), c[3]);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    painter.add(egui::Shape::mesh(mesh));
}

/// The background mode browse pages use: the theme's own choice, else whatever now
/// playing uses.
fn page_mode(look: &crate::preset::Preset) -> crate::preset::BgMode {
    use crate::preset::{BgMode, PageBg};
    // A theme file's background is the page. A flat colour returns before this.
    if theme::file_background().is_some() {
        return BgMode::Solid;
    }
    match look.app.page_bg {
        PageBg::Same => look.background.mode,
        PageBg::Static => BgMode::CoverStatic,
        PageBg::Accent => BgMode::AccentGradient,
        PageBg::Solid => BgMode::Solid,
    }
}

/// Whether the pages' background moves while music plays (static themes need no frames).
pub fn pages_bg_moves(look: &crate::preset::Preset) -> bool {
    use crate::preset::BgMode;
    let b = &look.background;
    matches!(page_mode(look), BgMode::Kawarp | BgMode::CoverFullbleed) && b.speed > 0.0 && b.intensity > 0.0
}

/// Range and step of Settings › Appearance › Background speed and brightness, as
/// multiples of the theme's own (1: the theme's).
pub const BG_SPEED: (f32, f32, f32) = (0.25, 3.0, 0.25);
pub const BG_BRIGHTNESS: (f32, f32, f32) = (0.5, 2.0, 0.1);

/// A saved factor: the theme's own (1) unless one in range was saved, on its steps so
/// stepping can come back to exactly 100%.
pub fn load_factor(saved: Option<String>, (min, max, step): (f32, f32, f32)) -> f32 {
    let v = saved.and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite()).unwrap_or(1.0);
    (((v / step).round() * step * 100.0).round() / 100.0).clamp(min, max)
}

/// Settings › Appearance › Animation speed as saved: a factor in its range, or "off" for
/// [`crate::theme::ANIM_OFF`].
pub fn load_anim_speed(saved: Option<String>) -> f32 {
    match saved.as_deref() {
        Some("off") => crate::theme::ANIM_OFF,
        _ => load_factor(saved, crate::theme::ANIM_SPEED_RANGE),
    }
}

/// The animation speed as it's saved ([`load_anim_speed`] reads it back).
pub fn save_anim_speed(v: f32) -> String {
    if v >= crate::theme::ANIM_OFF { "off".to_owned() } else { format!("{v:.2}") }
}

/// Moves the animated background's clock on by a frame. Now playing's backdrop runs on
/// it too, also where the pages' background isn't drawn (full screen).
pub fn background_clock(app: &mut App, now: f64) {
    use crate::preset::BgMode;
    let elapsed = (now - app.last_frame).max(0.0);
    let dt = elapsed.min(0.1);
    app.last_frame = now;
    // A theme's turning or pulsing cover keeps the wall clock's pace (paused too), times Background speed.
    app.layer_time += elapsed * app.bg_speed as f64;
    let b = &app.look().background;
    let animated = matches!(b.mode, BgMode::Kawarp | BgMode::CoverFullbleed) && b.speed > 0.0;
    if app.anim_bg && animated && app.playing() {
        // `audioSpeedMultiplier`: louder music moves it faster.
        let boost = if app.reactive_bg { 1.0 + app.audio.status.level().min(1.0) * b.audio_speed } else { 1.0 };
        app.bg_time += dt * (b.speed * app.bg_speed) as f64 * boost as f64;
    }
}

/// The background's flat colour, under its art and gradients.
pub fn base_color(app: &App) -> Color32 {
    // The listener's colour, else a theme file's background, else the theme's own.
    if app.flat_bg {
        app.flat_color.unwrap_or_else(|| app.look().solid())
    } else if theme::file_background().is_some() {
        theme::bg()
    } else {
        app.look().solid()
    }
}

/// The docked or floating player bar's fill at `alpha`.
pub fn bar_fill(look: &crate::preset::Preset, alpha: f32) -> Color32 {
    match crate::preset::hex(&look.chrome.bar_color).filter(|_| !theme::light()) {
        Some(c) => theme::with_alpha(c, alpha),
        None => theme::panel(alpha),
    }
}

pub fn background(app: &mut App, ui: &mut Ui, screen: Rect, now: f64) {
    use crate::preset::BgMode;
    background_clock(app, now);
    let look = app.look();
    let b = &look.background;
    let painter = ui.painter().clone();
    // One colour, even where Windows' material would otherwise show through.
    if app.flat_bg || !app.retro {
        painter.rect_filled(screen, 0.0, base_color(app));
        return;
    }
    let mode = page_mode(look);
    // Light pages are the art at full strength under a white wash, a pale tint of the cover.
    let light = theme::light();
    let dim = if light { 1.0 } else { (look.app.page_dim.unwrap_or(b.page_dim) * app.bg_brightness).clamp(0.02, 1.0) };
    // Darker still where bright art would show through too bright for white text (the
    // shade drawn over it below takes about a third off).
    let dim = if light || !app.dim_bright { dim } else { dim * crate::art::readable_dim(app.art_brightness * dim * (1.0 - 0.335)) };
    // Windows' material shows through instead of the theme's colour, lightly tinted.
    if crate::backdrop::shows() {
        painter.rect_filled(screen, 0.0, if light { Color32::from_white_alpha(40) } else { Color32::from_black_alpha(40) });
        return;
    }
    painter.rect_filled(screen, 0.0, base_color(app));
    let art = matches!(mode, BgMode::Kawarp | BgMode::CoverStatic | BgMode::CoverFullbleed);
    if let Some(bg) = app.bg.as_ref().filter(|_| art) {
        let blend = theme::ease_in_out(((now - app.art_changed - b.crossfade_delay as f64) / b.crossfade_secs.max(0.05) as f64) as f32);
        if blend < 1.0 {
            // The crossfade to new art finishes even while paused.
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
        }
        let level = if app.reactive_bg && app.playing() { (app.audio.status.level() - b.beat_threshold).max(0.0) * b.reactive } else { 0.0 };
        let still = mode == BgMode::CoverStatic;
        bg.paint(
            &painter,
            screen,
            Params {
                time: app.bg_time as f32,
                blend,
                intensity: if still { 0.0 } else { b.intensity * 0.9 },
                saturation: look.app.page_saturation.unwrap_or(b.saturation * 0.9),
                dim,
                scale: look.app.page_scale.unwrap_or((b.scale - 0.08).max(1.0)) + if still { 0.0 } else { level.min(0.5) * 0.08 },
                contrast: look.app.page_contrast,
                dither: b.dither,
                rotate: 0.0,
                alpha: 1.0,
            },
        );
    } else if mode == BgMode::Solid {
        // Plain colour: nothing over it.
    } else {
        vgradient(&painter, screen, theme::with_alpha(app.accent_color(), 0.18 * dim / 0.5), look.solid());
    }
    if light {
        // A solid theme's light colour needs no wash.
        if mode != BgMode::Solid {
            // Background brightness thins or thickens it (212 at 100%).
            let wash = 1.0 - (1.0 - 212.0 / 255.0) / app.bg_brightness;
            painter.rect_filled(screen, 0.0, Color32::from_white_alpha((wash * 255.0).round() as u8));
        }
    } else if mode != BgMode::Solid {
        // Keep text readable: darken toward the bottom and under the sidebar.
        vgradient(&painter, screen, theme::shade(0.12), theme::shade(0.55));
    }
    // A theme's own gradients over the pages.
    // A wash meant for dark pages would only dirty light ones.
    if let Some([a, px]) = look.app.page_wash.filter(|_| !light) {
        let c = crate::preset::paint(&look.app.page_wash_color, app.accent_color());
        vgradient(&painter, Rect::from_min_size(screen.min, vec2(screen.width(), px)), theme::with_alpha(c, a), Color32::TRANSPARENT);
    }
}

/// Whether the pages sit on a card over the chrome (`app.page_card`): not in full screen,
/// which is now playing's.
pub fn card_on(app: &App) -> bool {
    app.look().app.page_card && !app.fullscreen
}

/// The page card's corners and its gap from the window's edges, the sidebar and the bar.
pub const CARD_RADIUS: f32 = 13.0;
pub const CARD_GAP: f32 = 8.0;

/// Ambient-tinted base chrome gradient endpoints (smoothly animated as songs change).
fn chrome_stops(app: &App, ctx: &egui::Context) -> [Color32; 2] {
    let [top, bottom] = theme::chrome();
    if !app.retro || app.flat_bg {
        return [top, bottom];
    }
    let accent = app.animated_accent(ctx);
    let tinted_top = theme::lerp_color(top, accent, if theme::light() { 0.12 } else { 0.22 });
    let tinted_bottom = theme::lerp_color(bottom, accent, if theme::light() { 0.04 } else { 0.07 });
    [tinted_top, tinted_bottom]
}

/// The window's quiet base-level chrome, under the sidebar and raised content card.
pub fn chrome(app: &mut App, ui: &mut Ui, screen: Rect, now: f64) {
    // Now playing's backdrop still runs on the background's clock.
    background_clock(app, now);
    let [tinted_top, tinted_bottom] = chrome_stops(app, ui.ctx());
    vgradient(ui.painter(), screen, tinted_top, tinted_bottom);
}

/// A stationary pool of color just above the title. Only the hue changes with the art.
pub(super) fn album_light(painter: &egui::Painter, area: Rect, accent: Color32) {
    let strength = if theme::light() { 0.40 } else { 0.82 };
    let band = Rect::from_min_size(area.min, vec2(area.width(), area.height() * 0.64));
    vgradient(painter, band, theme::with_alpha(accent, 0.11 * strength), Color32::TRANSPARENT);
    let glow = crate::preset::Overlay {
        color: "accent".into(),
        alpha: 0.60 * strength,
        x: 0.20,
        y: -0.13,
        rx: 0.76,
        ry: 0.66,
    };
    overlay_light(painter, area, &glow, accent);
}

/// Rounds off the page card's corners over whatever the page drew into them (egui clips
/// only to rectangles), then draws its hairline rim cleanly around all four corners.
pub fn card_corners(app: &App, ui: &Ui, card: Rect) {
    let ctx = ui.ctx();
    let screen = ctx.content_rect();
    let [top, bottom] = chrome_stops(app, ctx);
    let h = screen.height().max(1.0);
    let chrome_at = |y: f32| theme::lerp_color(top, bottom, ((y - screen.top()) / h).clamp(0.0, 1.0));
    let painter = ui.painter().with_clip_rect(card.expand(1.0));
    let r = CARD_RADIUS;
    const STEPS: usize = 12;
    let mut mesh = egui::Mesh::default();
    mesh.vertices.reserve(4 * (STEPS + 2));
    mesh.indices.reserve(4 * STEPS * 3);
    // Each corner: its square, less the quarter circle inside it, painted in the exact chrome colour at that Y.
    for (corner, sx, sy) in [(card.left_top(), 1.0, 1.0), (card.right_top(), -1.0, 1.0), (card.left_bottom(), 1.0, -1.0), (card.right_bottom(), -1.0, -1.0)] {
        let base = mesh.vertices.len() as u32;
        let centre = corner + vec2(sx * r, sy * r);
        mesh.colored_vertex(corner, chrome_at(corner.y));
        for i in 0..=STEPS {
            let a = i as f32 / STEPS as f32 * std::f32::consts::FRAC_PI_2;
            let p = centre - vec2(sx * r * a.cos(), sy * r * a.sin());
            mesh.colored_vertex(p, chrome_at(p.y));
        }
        for i in 1..=STEPS as u32 {
            mesh.add_triangle(base, base + i, base + i + 1);
        }
    }
    painter.add(mesh);
    painter.rect_stroke(card, r, egui::Stroke::new(1.0, theme::card_edge()), egui::StrokeKind::Inside);
}

/// A theme's soft light: an ellipse of colour fading out. Six triangles' worth of rings,
/// so it costs next to nothing to draw.
pub fn overlay_light(painter: &egui::Painter, area: Rect, o: &crate::preset::Overlay, accent: Color32) {
    const STEPS: usize = 40;
    const RINGS: [(f32, f32); 4] = [(0.0, 1.0), (0.4, 0.55), (0.72, 0.18), (1.0, 0.0)];
    let color = theme::with_alpha(crate::preset::paint(&o.color, accent), o.alpha);
    let c = area.min + vec2(area.width() * o.x, area.height() * o.y);
    let (rx, ry) = (area.width() * o.rx, area.height() * o.ry);
    let mut m = egui::Mesh::default();
    m.vertices.reserve(RINGS.len() * STEPS);
    m.indices.reserve((RINGS.len() - 1) * STEPS * 6);
    for &(t, a) in &RINGS {
        for i in 0..STEPS {
            let (sin, cos) = (i as f32 / STEPS as f32 * std::f32::consts::TAU).sin_cos();
            m.colored_vertex(c + vec2(cos * rx, sin * ry) * t, color.gamma_multiply(a));
        }
    }
    let at = |ring: usize, i: usize| (ring * STEPS + i % STEPS) as u32;
    for ring in 0..RINGS.len() - 1 {
        for i in 0..STEPS {
            m.add_triangle(at(ring, i), at(ring, i + 1), at(ring + 1, i));
            m.add_triangle(at(ring, i + 1), at(ring + 1, i + 1), at(ring + 1, i));
        }
    }
    painter.add(m);
}

// ------------------------------------------------------------------ sidebar

/// The ☰ button at the top of the sidebar: collapses it to an icon rail and back.
fn menu_button(app: &mut App, ui: &mut Ui) {
    let (r, resp) = ui.allocate_exact_size(vec2(40.0, 32.0), Sense::click());
    let label = if is_rail(app) { crate::tr!("nav-expand-sidebar") } else { crate::tr!("settings-collapse-sidebar") };
    let resp = named(resp, label).on_hover_text(label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    ui.painter().circle_filled(r.center(), 18.0, theme::glass(0.08 * h));
    let color = theme::lerp_color(theme::text_dim(), theme::text(), h);
    for dy in [-5.5, 0.0, 5.5] {
        let y = r.center().y + dy;
        ui.painter().line_segment([pos2(r.center().x - 8.0, y), pos2(r.center().x + 8.0, y)], egui::Stroke::new(1.8, color));
    }
    if resp.clicked() {
        app.sidebar_collapsed = !app.sidebar_collapsed;
    }
}

/// On the chrome (`page_card`), the button that collapses the sidebar to an icon rail and back: a panel with its left
/// side marked off (Lucide's panel-left), drawn as the icon font hasn't got it.
fn collapse_button(app: &mut App, ui: &mut Ui, r: Rect) {
    let resp = ui.interact(r, ui.scope_id().with("collapse-sidebar"), Sense::click());
    let label = if is_rail(app) { crate::tr!("nav-expand-sidebar") } else { crate::tr!("settings-collapse-sidebar") };
    let resp = named(resp, label).on_hover_text(label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    ui.painter().rect_filled(r, 8.0, theme::glass(0.07 * h));
    widgets::focus_ring(ui, &resp, r, 8.0);
    let color = theme::lerp_color(theme::text_dim(), theme::text(), h);
    let stroke = egui::Stroke::new(1.6, color);
    let panel = Rect::from_center_size(r.center(), vec2(17.0, 15.0));
    ui.painter().rect_stroke(panel, 3.0, stroke, egui::StrokeKind::Middle);
    let x = panel.left() + 6.0;
    ui.painter().line_segment([pos2(x, panel.top()), pos2(x, panel.bottom())], stroke);
    if resp.clicked() {
        app.sidebar_collapsed = !app.sidebar_collapsed;
    }
}

/// The four areas as one tray of icon buttons, the one you're in raised: in a row across
/// the open sidebar, in a column down the rail, moving between the two as it collapses.
/// Each says its name on hover. The page to go to, when one is clicked.
fn areas(app: &App, ui: &mut Ui, t: f32) -> Option<Page> {
    const PAD: f32 = 3.0;
    const GAP: f32 = 2.0;
    const BUTTON: Vec2 = vec2(44.0, 34.0);
    let p = &app.page;
    let items = [
        (icon::HOUSE, crate::tr!("settings-home"), Page::Home, matches!(p, Page::Home | Page::Explore | Page::Mood(_))),
        (icon::LIBRARY, crate::tr!("nav-library"), Page::Library(LibTab::Playlists), matches!(p, Page::Library(_))),
        (icon::RADIO, crate::tr!("radio-title"), Page::Radio, *p == Page::Radio),
    ];
    let n = items.len() as f32;
    let w = ui.available_width();
    let row = vec2(w, BUTTON.y + 2.0 * PAD);
    let column = vec2(BUTTON.x + 2.0 * PAD, n * BUTTON.y + (n - 1.0) * GAP + 2.0 * PAD);
    let (outer, _) = ui.allocate_exact_size(vec2(w, lerp(row.y..=column.y, t)), Sense::hover());
    let row_tray = Rect::from_min_size(outer.min, row);
    let column_tray = Rect::from_min_size(pos2(outer.center().x - column.x / 2.0, outer.top()), column);
    let tray = row_tray.lerp_towards(&column_tray, t);
    let across = (row.x - 2.0 * PAD - (n - 1.0) * GAP) / n;
    let button = |i: usize| {
        let i = i as f32;
        let in_row = Rect::from_min_size(row_tray.min + vec2(PAD + i * (across + GAP), PAD), vec2(across, BUTTON.y));
        let in_column = Rect::from_min_size(column_tray.min + vec2(PAD, PAD + i * (BUTTON.y + GAP)), BUTTON);
        in_row.lerp_towards(&in_column, t)
    };
    let radius = 10.0;
    ui.painter().rect_filled(tray, radius, theme::glass(0.055));
    ui.painter().rect_stroke(tray, radius, egui::Stroke::new(1.0, theme::glass(0.04)), egui::StrokeKind::Inside);
    // The raised one slides to the area picked, and fades out on a page in none of them.
    let selected = items.iter().position(|it| it.3);
    let last = egui::Id::unique("areas-selected");
    let at = selected.or_else(|| ui.data(|d| d.get_temp::<usize>(last))).unwrap_or(0);
    ui.data_mut(|d| d.insert_temp(last, at));
    let slid = ui.ctx().animate_value_with_time(last.with("at"), at as f32, 0.22 * theme::speed());
    let shown = theme::anim_bool(ui.ctx(), last.with("shown"), selected.is_some(), 0.15);
    if shown > 0.0 {
        let (lo, hi) = (slid.floor() as usize, (slid.ceil() as usize).min(items.len() - 1));
        let raised = button(lo).lerp_towards(&button(hi), slid.fract());
        let shadow = egui::epaint::Shadow { offset: [0, 1], blur: 4, spread: 0, color: Color32::from_black_alpha(if theme::light() { 30 } else { 90 }) };
        ui.painter().add(shadow.as_shape(raised, radius - PAD));
        ui.painter().rect_filled(raised, radius - PAD, theme::with_alpha(theme::raised(), shown));
        ui.painter().rect_stroke(raised, radius - PAD, egui::Stroke::new(1.0, theme::with_alpha(theme::card_edge(), shown)), egui::StrokeKind::Inside);
    }
    let mut go_to = None;
    for (i, (glyph, label, page, on)) in items.into_iter().enumerate() {
        let rect = button(i);
        let resp = ui.interact(rect, ui.scope_id().with(("area", i)), Sense::click());
        // Clicking the page you're on reloads it; say so where that loads anything.
        let reloads = on && (matches!(page, Page::Home | Page::Explore) || (app.logged_in && matches!(page, Page::Library(_))));
        let tip = if reloads { format!("{label}\n{}", crate::tr!("nav-refresh-shortcut")) } else { label.to_owned() };
        let resp = named(resp, label).on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
        if !on && h > 0.0 {
            ui.painter().rect_filled(rect, radius - PAD, theme::glass(0.05 * h));
        }
        widgets::focus_ring(ui, &resp, rect, radius - PAD);
        let s = theme::anim_bool(ui.ctx(), resp.id.with("s"), on, 0.2);
        let fg = theme::lerp_color(theme::text_dim(), theme::text(), h.max(s));
        icon_at(ui, rect.center(), glyph, 18.0, fg);
        if resp.clicked() {
            go_to = Some(page);
        }
    }
    go_to
}

/// How the theme draws nav items.
#[derive(Clone, Copy)]
struct NavLook {
    style: crate::preset::NavStyle,
    radius: f32,
    accent: Color32,
    hover: f32,
    selected: f32,
    outline: f32,
    selected_fill: Option<Color32>,
    bar_px: f32,
}

impl NavLook {
    fn of(app: &App) -> Self {
        let i = &app.look().app.nav_item;
        Self { style: app.look().app.nav, radius: i.radius.unwrap_or((app.look().chrome.radius * 0.6).clamp(4.0, 16.0)), accent: app.accent_color(), hover: i.hover, selected: if theme::light() && !i.selected_fill.is_empty() { 0.12 } else { i.selected }, outline: app.look().app.controls.ghost_outline, selected_fill: crate::preset::hex(&i.selected_fill).filter(|_| !theme::light()), bar_px: i.bar_px }
    }
}

/// A nav item's background in the theme's nav style; returns its icon colour.
/// `h` and `s` are the hover and selected animations (0..1).
fn nav_bg(ui: &Ui, look: NavLook, rect: Rect, h: f32, s: f32) -> Color32 {
    use crate::preset::NavStyle;
    let (nav_r, accent) = (look.radius, look.accent);
    let icon_fg = theme::lerp_color(theme::text_dim(), theme::text(), (h + s).min(1.0));
    if look.outline > 0.0 && h + s > 0.0 {
        ui.painter().rect_stroke(rect, nav_r, egui::Stroke::new(1.0, theme::glass(look.outline * (h + s).min(1.0))), egui::StrokeKind::Inside);
    }
    match look.style {
        NavStyle::Text => {
            ui.painter().rect_filled(rect, nav_r, theme::glass(look.hover * h));
            theme::lerp_color(icon_fg, accent, s)
        }
        NavStyle::Inverse => {
            ui.painter().rect_filled(rect, nav_r, theme::glass(look.hover * h));
            ui.painter().rect_filled(rect, nav_r, theme::with_alpha(theme::text(), s));
            theme::lerp_color(icon_fg, theme::on_text(), s)
        }
        NavStyle::Pill => {
            match look.selected_fill {
                Some(c) => {
                    ui.painter().rect_filled(rect, nav_r, theme::glass(look.hover * h));
                    ui.painter().rect_filled(rect, nav_r, theme::with_alpha(c, look.selected * s));
                }
                None => {
                    ui.painter().rect_filled(rect, nav_r, theme::glass(look.hover * h + look.selected * s));
                }
            }
            icon_fg
        }
        NavStyle::Accent => {
            ui.painter().rect_filled(rect, nav_r, theme::glass(look.hover * h));
            ui.painter().rect_filled(rect, nav_r, theme::with_alpha(accent, 0.22 * s));
            theme::lerp_color(icon_fg, accent, s)
        }
        NavStyle::Bar => {
            ui.painter().rect_filled(rect, nav_r, theme::glass(look.hover * h));
            if let Some(c) = look.selected_fill {
                ui.painter().rect_filled(rect, nav_r, theme::with_alpha(c, look.selected * s));
            }
            let bar = Rect::from_center_size(pos2(rect.left() + 2.0, rect.center().y), vec2(3.0, look.bar_px * s));
            ui.painter().rect_filled(bar, 2.0, accent);
            icon_fg
        }
    }
}

/// A pinned playlist's pin leans over, like one stuck in a board.
const PIN_TILT: f32 = 45.0;

/// The expanded sidebar's width where the theme sets none and it was never dragged (points).
pub const SIDEBAR_W: f32 = 236.0;

/// The least the player bar's title gets before the thumbs-down makes way for it.
const MIN_TITLE_W: f32 = 80.0;
/// The least of an album name the player bar's byline shows after the artists.
const ALBUM_MIN_W: f32 = 48.0;

/// The least and most the sidebar widens to, the same bounds a theme's own width keeps.
const SIDEBAR_RANGE: (f32, f32) = (200.0, 300.0);

/// Where the width dragged to waits for the next launch: one line in the data folder, as
/// `backdrop` and `renderer` keep theirs, because a theme's width only says where it starts.
const SIDEBAR_W_FILE: &str = "sidebar_width";

/// The width the edge was dragged to, in bits (`0`: never), so the panel and everything
/// drawn from its width see the drag in the same frame.
static DRAGGED_W: AtomicU32 = AtomicU32::new(0);

/// Whether the saved width was looked for yet: the file is read once, not every frame.
static WIDTH_READ: AtomicBool = AtomicBool::new(false);

/// A saved width, within [`SIDEBAR_RANGE`]; a missing or unreadable file leaves the theme's.
fn parse_sidebar_w(saved: &str) -> Option<f32> {
    saved.trim().parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| v.clamp(SIDEBAR_RANGE.0, SIDEBAR_RANGE.1))
}

/// The width last dragged to, if ever; read from the data folder on the first frame.
fn dragged_w(app: &App) -> Option<f32> {
    if !WIDTH_READ.swap(true, Ordering::Relaxed) {
        let saved = std::fs::read_to_string(app.backend.data_dir().join(SIDEBAR_W_FILE)).ok();
        if let Some(w) = saved.as_deref().and_then(parse_sidebar_w) {
            DRAGGED_W.store(w.to_bits(), Ordering::Relaxed);
        }
    }
    match DRAGGED_W.load(Ordering::Relaxed) {
        0 => None,
        bits => Some(f32::from_bits(bits)),
    }
}

/// The expanded sidebar's width: as dragged, else the theme's, always in range.
pub fn sidebar_w(app: &App, ctx: &egui::Context) -> f32 {
    // A dragged width leaves the page its room in this window, beside Up next's least
    // width while that's docked (the same room a dragged Up next leaves it).
    let window = ctx.content_rect().width();
    // As far as it's slid out, so the sidebar gives back its room as Up next goes.
    let q = theme::anim_bool(ctx, "queue-drawer", app.queue_open && !app.np_open, 0.25).min(1.0);
    let queue = if window >= 1000.0 { QUEUE_W.0 * q } else { 0.0 };
    let theme = app.look().app.nav_item.width.unwrap_or(SIDEBAR_W);
    fitted_sidebar_w(dragged_w(app), theme, window - QUEUE_PAGE_MIN - queue)
}

/// The width `dragged` to, no wider than `max`, though never narrower for it than the
/// theme's; else the `theme`'s.
fn fitted_sidebar_w(dragged: Option<f32>, theme: f32, max: f32) -> f32 {
    dragged.map_or(theme, |w| w.min(max).max(w.min(theme))).clamp(SIDEBAR_RANGE.0, SIDEBAR_RANGE.1)
}

/// The width while the edge is held; the panel reads it in the frame it's drawn.
fn set_sidebar_w(w: f32) {
    DRAGGED_W.store(w.clamp(SIDEBAR_RANGE.0, SIDEBAR_RANGE.1).to_bits(), Ordering::Relaxed);
    WIDTH_READ.store(true, Ordering::Relaxed);
}

/// Keeps the width for the next launch: once the edge is let go, not every frame of a drag.
fn save_sidebar_w(app: &App) {
    let bits = DRAGGED_W.load(Ordering::Relaxed);
    if bits == 0 {
        return;
    }
    let file = app.backend.data_dir().join(SIDEBAR_W_FILE);
    if let Err(e) = std::fs::write(&file, format!("{:.0}", f32::from_bits(bits))) {
        log::warn!("sidebar: couldn't save its width to {}: {e}", file.display());
    }
}

/// Back to the theme's width, now and next launch.
fn forget_sidebar_w(app: &App) {
    DRAGGED_W.store(0, Ordering::Relaxed);
    WIDTH_READ.store(true, Ordering::Relaxed);
    let _ = std::fs::remove_file(app.backend.data_dir().join(SIDEBAR_W_FILE));
}

/// The rail's width in this theme.
pub fn rail_w(app: &App) -> f32 {
    app.look().app.nav_item.rail_px.max(60.0).max(super::titlebar::rail_min())
}

/// Whether the sidebar shows as a rail: the listener's choice, turned around in a theme
/// that starts as one, so the same button opens and closes it either way.
pub fn is_rail(app: &App) -> bool {
    app.sidebar_collapsed != app.look().app.nav_item.rail
}

/// How collapsed the sidebar is, 0 (full) to 1 (icon rail), eased over the toggle.
pub fn sidebar_collapse(app: &App, ctx: &egui::Context) -> f32 {
    let t = ctx.animate_bool_with_time(egui::Id::unique("sidebar-collapse"), is_rail(app), 0.28 * theme::speed());
    // Ease in-out: starts and lands gently in both directions.
    t * t * (3.0 - 2.0 * t)
}

/// Whether the top bar starts with the theme's name for the app. Only beside the rail: the
/// open sidebar has the name at its top already, right next to it (#414). And not in a
/// narrow row, which needs the room for the search box and the account button.
fn logo_in_bar(tb: &crate::preset::TopBarLook, rail: bool, row_w: f32) -> bool {
    tb.logo_in_bar && !tb.logo_text.is_empty() && rail && row_w >= 620.0
}

/// The theme's name for the app, its last word perhaps in a second colour.
fn logo_name(ui: &mut Ui, logo: &crate::preset::TopBarLook, accent: Color32) -> Rect {
    let c = if logo.logo_color.is_empty() { theme::text() } else { crate::preset::paint(&logo.logo_color, accent) };
    ui.spacing_mut().item_spacing.x = 0.0;
    match logo.logo_text.rsplit_once(' ').filter(|_| !logo.logo_color2.is_empty()) {
        Some((first, last)) => {
            let r1 = ui.label(egui::RichText::new(format!("{first} ")).font(theme::bold(17.0)).color(c)).rect;
            // The second colour is for dark pages.
            let last_color = if theme::light() { theme::text() } else { crate::preset::paint(&logo.logo_color2, accent) };
            let r2 = ui.label(egui::RichText::new(last).font(theme::bold(17.0)).color(last_color)).rect;
            r1.union(r2)
        }
        None => ui.label(egui::RichText::new(&logo.logo_text).font(theme::bold(17.0)).color(c)).rect,
    }
}

/// One layout for both states, so collapsing animates: the panel narrows while icons
/// and covers keep their column (24 pt from the left) and the labels fade and clip.
pub fn sidebar(app: &mut App, ui: &mut Ui) {
    const ICON_X: f32 = 24.0;
    let t = sidebar_collapse(app, ui.ctx());
    let collapsed = is_rail(app);
    let rail_w = rail_w(app);
    let item = app.look().app.nav_item.clone();
    let idle = app.look().app.controls.idle_alpha.clamp(0.5, 1.0);
    let accent = app.accent_color();
    // Labels fade out over the first two thirds of collapsing (and back in late).
    let a = ((1.0 - t) * 1.5 - 0.5).clamp(0.0, 1.0);
    // Content width when expanded: text keeps its truncation while the panel narrows.
    let full_w = ui.available_width() + (sidebar_w(app, ui.ctx()) - rail_w) * t;
    // The icons sit `ICON_X` in, which centres them on the theme's rail; a rail made wider
    // (to clear macOS's window buttons) moves them over by half what it added, as it
    // collapses. Only that: elsewhere, and in a theme's own wide rail, they stay put.
    let shift = (rail_w - item.rail_px.max(60.0)).max(0.0) / 2.0 * t;
    let icon_x = ICON_X + shift;

    // On the chrome, no logo: the collapse button, then the areas as a tray (see `areas`).
    // Elsewhere the theme's header, the menu button and the app's name.
    let tray = app.look().app.page_card;
    if tray {
        // The collapse button: on macOS in the window buttons' row, at the open sidebar's end; on
        // the rail, which has no room beside them, in a row of its own under them.
        let lights = super::titlebar::lights_rect(ui.ctx());
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), if lights.is_some() { 36.0 * t } else { 36.0 }), Sense::hover());
        let open_at = match lights {
            Some(l) => pos2(ui.max_rect().right() - 18.0, l.center().y),
            None => pos2(row.left() + icon_x, row.top() + 18.0),
        };
        let at = pos2(lerp(open_at.x..=row.center().x, t), lerp(open_at.y..=row.top() + 18.0, t));
        let btn_rect = Rect::from_center_size(at, vec2(32.0, 28.0));
        let mut btn_ui = ui.new_child(egui::UiBuilder::new().max_rect(btn_rect));
        btn_ui.set_clip_rect(ui.ctx().content_rect());
        collapse_button(app, &mut btn_ui, btn_rect);
        ui.add_space(if lights.is_some() { 6.0 * t } else { 6.0 });
    } else {
        // Menu button, logo. Laid out on its own, with only its height taken here: on the rail
        // it's wider than the rail, and would widen every row under it past what's seen, their
        // highlights cut off at the rail's edge.
        let row_w = ui.available_width();
        let head_rect = Rect::from_min_size(ui.cursor().min, vec2(row_w, ui.spacing().interact_size.y));
        let mut head = ui.new_child(egui::UiBuilder::new().max_rect(head_rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
        {
            let ui = &mut head;
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(4.0 + shift);
            menu_button(app, ui);
            ui.add_space(8.0);
            ui.multiply_opacity(a);
            let r = if app.retro {
                super::comet::mark(ui, super::comet::Mark::Brand, crate::APP_NAME, 38.)
            } else {
                let (r, _) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::hover());
                crate::appicon::get(crate::appicon::CLASSIC).paint_at(ui, r);
                ui.add_space(8.0);
                let logo = app.look().app.top_bar.clone();
                let text_r = if logo.logo_text.is_empty() {
                    ui.label(egui::RichText::new(crate::APP_NAME).font(theme::bold(17.0)).color(theme::text())).rect
                } else {
                    logo_name(ui, &logo, app.accent_color())
                };
                r.union(text_r)
            };
            let resp = ui.interact(r, ui.scope_id().with("logo-home"), if collapsed { Sense::hover() } else { Sense::click() });
            let resp = named(resp, crate::tr!("settings-home"));
            let resp = if collapsed { resp } else { resp.on_hover_cursor(egui::CursorIcon::PointingHand) };
            if resp.clicked() && !collapsed {
                app.actions.push(Action::Go(Page::Home));
            }
        }
        ui.allocate_space(vec2(row_w, head.min_rect().height()));
        ui.add_space(22.0);
    }

    let mut go_to: Option<Page> = None;
    let look = NavLook::of(app);
    let nav_h = if item.rail_labels { lerp(item.height..=item.rail_height.unwrap_or(item.height.max(62.0)), t) } else { lerp(item.height..=item.rail_height.unwrap_or(item.height), t) };
    let p = app.page.clone();
    let logged_in = app.logged_in;
    let nav = |ui: &mut Ui, glyph: char, label: &str, page: Page, selected: bool, go_to: &mut Option<Page>| {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), nav_h), Sense::click());
        let mut resp = named(resp, label).on_hover_cursor(egui::CursorIcon::PointingHand);
        // A label too long for a narrowed sidebar ends in "…", in full on hover while it's
        // open all the way.
        let x0 = rect.left();
        let room = rect.right() - item.side_margin - 8.0 - (x0 + 48.0 + item.slide);
        let font = if selected { theme::semibold(15.0) } else { theme::regular(15.0) };
        // Cut at its logical end in a right-to-left language too.
        let text = widgets::galley_based(ui, label, font, Color32::PLACEHOLDER, room, widgets::ui_base());
        // On the rail with labels: a small one-line label under the icon, ending in "…"
        // when it doesn't fit, in full on hover.
        let under = (item.rail_labels && t > 0.5).then(|| widgets::galley_based(ui, label, theme::regular(10.5), Color32::PLACEHOLDER, rect.width() - 2.0 * item.side_margin - 4.0, widgets::ui_base()));
        let under_cut = under.as_ref().is_some_and(|g| widgets::is_elided(g, label));
        let full = ((collapsed && !item.rail_labels) || under_cut || (t < 0.01 && widgets::is_elided(&text, label))).then_some(label);
        // Clicking the page you're on reloads it; say so where that loads anything.
        let refresh = (page == p && (matches!(page, Page::Home | Page::Explore) || (logged_in && matches!(page, Page::Library(_))))).then(|| crate::tr!("nav-refresh-shortcut"));
        match (full, refresh) {
            (Some(l), Some(r)) => resp = resp.on_hover_text(format!("{l}\n{r}")),
            (Some(s), None) | (None, Some(s)) => resp = resp.on_hover_text(s),
            (None, None) => {}
        }
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
        let s = theme::anim_bool(ui.ctx(), resp.id.with("s"), selected, 0.2);
        // The icon and label go by the row, not by its highlight, which a theme's
        // `side_margin` insets: so the icons line up with the menu button and the covers
        // (on the rail too, centred in their highlight there) (#440).
        let rect = rect.shrink2(vec2(item.side_margin, 0.0));
        let fill_rect = if item.hover_zoom != 1.0 { Rect::from_center_size(rect.center(), rect.size() * (1.0 + (item.hover_zoom - 1.0) * h)) } else { rect };
        let icon_fg = nav_bg(ui, look, fill_rect, h, s);
        if item.press > 0.0 && resp.is_pointer_button_down_on() {
            ui.painter().rect_filled(rect, look.radius, theme::glass(item.press));
        }
        widgets::focus_ring(ui, &resp, rect, look.radius);
        let icon_fg = theme::with_alpha(icon_fg, lerp(idle..=1.0, (h + s).min(1.0)));
        let slid = item.slide * h;
        let icon_y = if under.is_some() { rect.center().y - 9.0 } else { rect.center().y };
        icon_at(ui, pos2(if under.is_some() { rect.center().x } else { x0 + icon_x + slid }, icon_y), glyph, 19.0, icon_fg);
        if let Some(g) = under {
            ui.painter().galley(pos2(rect.center().x, rect.center().y + 14.0) - g.size() / 2.0, g, icon_fg);
        }
        if a > 0.0 {
            let fg = theme::lerp_color(theme::text_dim(), theme::text(), (h + s).min(1.0));
            let fg = match look.style {
                crate::preset::NavStyle::Text => theme::lerp_color(fg, look.accent, s),
                crate::preset::NavStyle::Inverse => theme::lerp_color(fg, theme::on_text(), s),
                _ => fg,
            };
            let at = pos2(x0 + 48.0 + slid, rect.center().y - text.size().y / 2.0);
            ui.painter().galley(at, text, theme::with_alpha(fg, a * lerp(idle..=1.0, (h + s).min(1.0))));
        }
        if resp.clicked() {
            *go_to = Some(page);
        }
        rect
    };
    if tray {
        if let Some(page) = areas(app, ui, t) {
            go_to = Some(page);
        }
    } else {
        nav(ui, icon::HOUSE, crate::tr!("settings-home"), Page::Home, matches!(p, Page::Home | Page::Explore | Page::Mood(_)), &mut go_to);
        nav(ui, icon::LIBRARY, crate::tr!("nav-library"), Page::Library(LibTab::Playlists), matches!(p, Page::Library(tab) if tab != LibTab::Songs), &mut go_to);
        nav(ui, icon::RADIO, crate::tr!("radio-title"), Page::Radio, p == Page::Radio, &mut go_to);
        nav(ui, icon::UPLOAD, crate::tr!("uploader-nav"), Page::Uploader, p == Page::Uploader, &mut go_to);
        nav(ui, icon::USERS, &jam_label(app), Page::Jam, p == Page::Jam, &mut go_to);
    }
    ui.add_space(10.0);
    let later = super::listen_later::sidebar_label(app);
    for (glyph, label, page) in [
        (icon::HEART, crate::tr!("comet-liked"), Page::Library(LibTab::Songs)),
        (icon::HISTORY, later.as_str(), Page::ListenLater),
    ] {
        let liked = page != Page::ListenLater;
        if liked && !logged_in {
            continue;
        }
        let selected = page == p;
        let r = nav(ui, glyph, label, page, selected, &mut go_to);
        if let Some(over) = row_drag::target(ui, &mut app.row_drag, r) {
            match over {
                row_drag::Over::Held => {
                    ui.painter().rect_filled(r, look.radius, theme::with_alpha(look.accent, 0.18));
                    ui.painter().rect_stroke(r, look.radius, egui::Stroke::new(1.5, look.accent), egui::StrokeKind::Inside);
                }
                row_drag::Over::Dropped(track) if liked => {
                    app.actions.push(Action::Like((*track).clone(), true, app.account_epoch));
                    app.toast(crate::tr!("status-added-liked"));
                }
                row_drag::Over::Dropped(track) => app.actions.push(Action::SaveListenLaterSong((*track).clone())),
            }
        }
    }

    ui.add_space(14.0);
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    if !item.hide_divider {
        ui.painter().rect_filled(line, 0.0, theme::glass(0.08));
    }
    ui.add_space(14.0 - 4.0 * t);

    let transferring = super::transfer::sidebar_visible(app, ui.input(|i| i.time));
    // A downloaded update (Restart), or for a packaged copy a new one that's out (its notes).
    let (ready, available) = match app.updater.as_ref().map(|u| u.state()) {
        Some(crate::update::State::Ready { version, .. }) => (Some(version), false),
        Some(crate::update::State::Available { version, .. }) => (Some(version), true),
        _ => (None, false),
    };
    // Settings' row, however tall the theme makes it, the transfer card and the update's:
    // the list ends above them rather than run under them.
    // Each card is 6 pt and the gap egui leaves below its row, then the card: the transfer's
    // 58 pt, the update's 52.
    let card_h = |h: f32| 6.0 + ui.spacing().item_spacing.y + h;
    let bottom_h = 8.0 + if transferring { card_h(58.0) } else { 0.0 } + if ready.is_some() { card_h(52.0) } else { 0.0 };
    let list_h = (ui.available_height() - bottom_h).max(0.0);
    let bars = if t > 0.0 { egui::scroll_area::ScrollBarVisibility::AlwaysHidden } else { egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded };
    ui.allocate_ui(vec2(ui.available_width(), list_h), |ui| {
        if !app.logged_in && app.smart_ui.playlists.is_empty() && app.album_ui.lists.is_empty() {
            // In a low window it scrolls, as the playlists do, rather than run under Settings: no
            // taller than the room left (a scroll area is 64 pt at least, unless told otherwise).
            // The note and the rail's icon scroll apart: the note's offset would clip the icon.
            egui::ScrollArea::vertical().id_salt(("sidebar-sign-in", t < 0.5)).auto_shrink(false).min_scrolled_height(0.0).scroll_bar_visibility(bars).show(ui, |ui| {
                // Too wide to squeeze: cross-fade the message and the rail's icon.
                if t < 0.5 {
                    ui.multiply_opacity(1.0 - 2.0 * t);
                    widgets::note(ui, crate::tr!("nav-sign-in-playlists"), egui::TextStyle::Body.resolve(ui.style()), theme::text_dim());
                    ui.add_space(8.0);
                    if widgets::pill(ui, crate::tr!("nav-sign-in"), Some(icon::CIRCLE_USER), false).clicked() {
                        app.start_sign_in(ui.ctx());
                    }
                } else {
                    ui.multiply_opacity(2.0 * t - 1.0);
                    nav(ui, icon::CIRCLE_USER, crate::tr!("nav-sign-in"), Page::Settings, false, &mut go_to);
                    if go_to.is_some() {
                        app.settings_tab = super::pages::SettingsTab::Account;
                        app.settings_page = true;
                    }
                }
            });
            return;
        }
        // No room for the heading either: nothing, rather than a heading under Settings.
        if list_h < 20.0 * (1.0 - t) + ui.spacing().item_spacing.y {
            return;
        }
        // The heading folds away with the labels.
        let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0 * (1.0 - t)), Sense::hover());
        if a > 0.0 {
            let label = match item.playlists_label.as_str() {
                "" | "PLAYLISTS" => crate::tr!("nav-playlists").to_uppercase(),
                "Playlists" => crate::tr!("nav-playlists").to_owned(),
                custom => custom.to_owned(),
            };
            ui.painter().text(head.left_top(), Align2::LEFT_TOP, label, theme::semibold(11.5), theme::with_alpha(theme::text_faint(), a));
            if item.playlists_plus {
                let plus = Rect::from_center_size(pos2(head.right() - 10.0, head.top() + 7.0), Vec2::splat(22.0));
                let resp = named(ui.interact(plus, ui.scope_id().with("new-playlist"), Sense::click()), crate::tr!("ui-new-playlist")).on_hover_text(crate::tr!("ui-new-playlist")).on_hover_cursor(egui::CursorIcon::PointingHand);
                let color = if resp.hovered() { theme::text() } else { theme::text_faint() };
                let stroke = egui::Stroke::new(1.6, theme::with_alpha(color, a));
                ui.painter().line_segment([plus.center() - vec2(6.0, 0.0), plus.center() + vec2(6.0, 0.0)], stroke);
                ui.painter().line_segment([plus.center() - vec2(0.0, 6.0), plus.center() + vec2(0.0, 6.0)], stroke);
                if resp.clicked() {
                    app.actions.push(Action::NewPlaylist(Vec::new()));
                }
                if app.logged_in {
                    let fld = Rect::from_center_size(pos2(head.right() - 34.0, head.top() + 7.0), Vec2::splat(22.0));
                    let fresp = named(ui.interact(fld, ui.scope_id().with("new-folder"), Sense::click()), crate::tr!("folder-new"))
                        .on_hover_text(crate::tr!("folder-new"))
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    let fcol = if fresp.hovered() { theme::text() } else { theme::text_faint() };
                    icon_at(ui, fld.center(), icon::FOLDER_OPEN, 14.0, theme::with_alpha(fcol, a));
                    if fresp.clicked() {
                        app.new_folder_open = !app.new_folder_open;
                        app.new_divider_open = false;
                    }
                    let div_r = Rect::from_center_size(pos2(head.right() - 56.0, head.top() + 7.0), Vec2::splat(22.0));
                    let dresp = named(ui.interact(div_r, ui.scope_id().with("new-divider"), Sense::click()), "New divider")
                        .on_hover_text("New divider / group")
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    let dcol = if dresp.hovered() { theme::text() } else { theme::text_faint() };
                    let ds = egui::Stroke::new(1.6, theme::with_alpha(dcol, a));
                    ui.painter().line_segment([div_r.center() - vec2(6.0, 0.0), div_r.center() + vec2(6.0, 0.0)], ds);
                    if dresp.clicked() {
                        app.new_divider_open = !app.new_divider_open;
                        app.new_folder_open = false;
                    }
                }
            }
        }
        if app.logged_in && app.new_folder_open && a > 0.2 {
            ui.horizontal(|ui| {
                let resp = ui.add(egui::TextEdit::singleline(&mut app.new_folder_name).desired_width((ui.available_width() - 48.0).max(80.0)).hint_text(crate::tr!("folder-name-hint")));
                let submit = (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) || widgets::pill(ui, "+", None, true).clicked();
                if submit && !app.new_folder_name.trim().is_empty() {
                    let name = app.new_folder_name.trim().to_owned();
                    let id = format!("folder-{}", uuid::Uuid::new_v4());
                    let _ = app.library_db.upsert_folder(&id, &name, None, None);
                    let key = format!("folder:{id}");
                    if !app.library_layout.order.contains(&key) {
                        app.library_layout.order.push(key);
                        let _ = app.library_db.save_library_layout(&mut app.library_layout);
                    }
                    app.folders_cache = app.library_db.list_folders().unwrap_or_default();
                    super::handoff::push_library_delta(app);
                    app.new_folder_name.clear();
                    app.new_folder_open = false;
                }
            });
        }
        if app.logged_in && app.new_divider_open && a > 0.2 {
            ui.horizontal(|ui| {
                let resp = ui.add(egui::TextEdit::singleline(&mut app.new_divider_name).desired_width((ui.available_width() - 48.0).max(80.0)).hint_text("Group label (optional)"));
                let submit = (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) || widgets::pill(ui, "+", None, true).clicked();
                if submit {
                    let label = app.new_divider_name.trim().to_owned();
                    if let Ok((_, layout)) = app.library_db.upsert_divider(None, &label) {
                        app.library_layout = layout;
                        super::handoff::push_library_delta(app);
                    }
                    app.new_divider_name.clear();
                    app.new_divider_open = false;
                }
            });
        }
        if let Some(ren_id) = app.rename_divider_id.clone() && a > 0.2 {
            ui.horizontal(|ui| {
                let resp = ui.add(egui::TextEdit::singleline(&mut app.rename_divider_name).desired_width((ui.available_width() - 56.0).max(70.0)).hint_text("Group label (blank = line)"));
                let save = (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) || widgets::pill(ui, "OK", None, true).clicked();
                if save {
                    let label = app.rename_divider_name.trim().to_owned();
                    if let Ok((_, layout)) = app.library_db.upsert_divider(Some(&ren_id), &label) {
                        app.library_layout = layout;
                        super::handoff::push_library_delta(app);
                    }
                    app.rename_divider_id = None;
                    app.rename_divider_name.clear();
                }
            });
        }
        // No taller than the room left, however low the window.
        egui::ScrollArea::vertical().id_salt("sidebar-pl").auto_shrink(false).min_scrolled_height(0.0).scroll_bar_visibility(bars).show(ui, |ui| {
            let remote_cards = app.logged_in.then(|| app.library.as_ref().map(|l| l.playlists.as_slice()).or(app.sidebar_cache.as_deref())).flatten();
            if remote_cards.is_none() && app.smart_ui.playlists.is_empty() && app.album_ui.lists.is_empty() {
                if app.library_requested.elapsed() < std::time::Duration::from_secs(20) {
                    ui.horizontal(|ui| {
                        ui.add_space(icon_x - 8.0);
                        widgets::loader(ui);
                    });
                } else if t < 0.5 {
                    ui.multiply_opacity(1.0 - 2.0 * t);
                    ui.label(egui::RichText::new(crate::tr!("nav-playlists-failed")).color(theme::text_dim()));
                    ui.add_space(8.0);
                    if widgets::pill(ui, crate::tr!("ui-try-again"), None, false).clicked() {
                        app.request_library();
                    }
                }
                return;
            }
            let mut merged = app.smart_ui.with_smart(remote_cards.unwrap_or_default());
            // Hide any remote YTM mirror playlist whose title duplicates an active local smart playlist.
            let smart_titles: std::collections::HashSet<String> = merged
                .iter()
                .filter_map(|c| match &c.target {
                    Target::Playlist(id) if crate::smart_playlist::is_smart_id(id) => Some(c.title.to_lowercase()),
                    _ => None,
                })
                .collect();
            merged.retain(|c| match &c.target {
                Target::Playlist(id) if id == super::lists::LIKED_MUSIC => false,
                Target::Playlist(id) if !crate::smart_playlist::is_smart_id(id) => {
                    !smart_titles.contains(&c.title.to_lowercase())
                }
                _ => true,
            });
            let first_album_list = merged.len();
            merged.extend(app.album_ui.cards().iter().cloned());
            let playlists = &merged;
            let folders = if app.logged_in { app.folders_cache.clone() } else { Vec::new() };
            let dividers = app.library_layout.dividers.clone();

            let mut assigned_ids: std::collections::HashSet<&str> = std::collections::HashSet::new();
            for f in &folders {
                for pid in &f.playlist_ids {
                    assigned_ids.insert(pid.as_str());
                }
            }

            #[derive(Clone)]
            enum SidebarRow {
                Playlist { idx: usize, key: String, indent: f32, pinned: bool, draggable: bool },
                Folder { fi: usize, key: String },
                Divider { di: usize, key: String },
                Series { sid: String, name: String },
                AlbumListsHead,
            }

            let mut rows: Vec<SidebarRow> = Vec::new();
            let mut top_level_keys: Vec<String> = Vec::new();
            let mut seen_keys: std::collections::HashSet<String> = std::collections::HashSet::new();

            // 1. Pinned playlists always appear cleanly at the very top (in synced pin order).
            for pin_id in &app.pinned {
                if let Some(pi) = (0..first_album_list).find(|&i| matches!(&playlists[i].target, Target::Playlist(id) if id == pin_id))
                    && seen_keys.insert(pin_id.clone())
                {
                    rows.push(SidebarRow::Playlist { idx: pi, key: pin_id.clone(), indent: 0.0, pinned: true, draggable: false });
                }
            }

            // 2. Unpinned top-level entries (playlists, folders, dividers) sorted by synced `library_layout.order`.
            enum TopItem {
                Playlist(usize, String),
                Folder(usize, String),
                Divider(usize, String),
            }
            let mut pool: std::collections::HashMap<String, TopItem> = std::collections::HashMap::new();
            let mut default_keys: Vec<String> = Vec::new();

            for (fi, f) in folders.iter().enumerate() {
                let k = format!("folder:{}", f.id);
                default_keys.push(k.clone());
                pool.insert(k.clone(), TopItem::Folder(fi, k));
            }
            for (di, d) in dividers.iter().enumerate() {
                let k = format!("divider:{}", d.id);
                default_keys.push(k.clone());
                pool.insert(k.clone(), TopItem::Divider(di, k));
            }
            let mut series_rows: Vec<(String, String, Vec<usize>)> = Vec::new();
            for (pi, item) in playlists.iter().enumerate().take(first_album_list) {
                let Target::Playlist(id) = &item.target else { continue };
                if seen_keys.contains(id) || assigned_ids.contains(id.as_str()) {
                    continue;
                }
                if crate::smart_playlist::is_smart_id(id)
                    && let Some(sid) = ytm_core::series::series_of(id)
                {
                    if let Some(entry) = series_rows.iter_mut().find(|(s, ..)| s == sid) {
                        entry.2.push(pi);
                    } else {
                        let name = app.smart_ui.series_name(sid).unwrap_or(sid).to_owned();
                        series_rows.push((sid.to_owned(), name, vec![pi]));
                    }
                    continue;
                }
                default_keys.push(id.clone());
                pool.insert(id.clone(), TopItem::Playlist(pi, id.clone()));
            }

            let mut ordered_top: Vec<TopItem> = Vec::new();
            for k in &app.library_layout.order {
                if let Some(item) = pool.remove(k) {
                    ordered_top.push(item);
                }
            }
            for k in default_keys {
                if let Some(item) = pool.remove(&k) {
                    ordered_top.push(item);
                }
            }

            for item in ordered_top {
                match item {
                    TopItem::Folder(fi, key) => {
                        top_level_keys.push(key.clone());
                        rows.push(SidebarRow::Folder { fi, key });
                        let f = &folders[fi];
                        if !f.collapsed {
                            for (pi, pitem) in playlists.iter().enumerate().take(first_album_list) {
                                if let Target::Playlist(id) = &pitem.target
                                    && !seen_keys.contains(id)
                                    && f.playlist_ids.iter().any(|p| p == id.as_str())
                                {
                                    rows.push(SidebarRow::Playlist { idx: pi, key: id.clone(), indent: 14.0, pinned: false, draggable: false });
                                }
                            }
                        }
                    }
                    TopItem::Divider(di, key) => {
                        top_level_keys.push(key.clone());
                        rows.push(SidebarRow::Divider { di, key });
                    }
                    TopItem::Playlist(pi, key) => {
                        top_level_keys.push(key.clone());
                        rows.push(SidebarRow::Playlist { idx: pi, key, indent: 0.0, pinned: false, draggable: true });
                    }
                }
            }

            for (sid, name, members) in series_rows {
                rows.push(SidebarRow::Series { sid: sid.clone(), name });
                if app.smart_ui.open_series.contains(&sid) {
                    for pi in members {
                        if let Target::Playlist(id) = &playlists[pi].target {
                            rows.push(SidebarRow::Playlist { idx: pi, key: id.clone(), indent: 14.0, pinned: false, draggable: false });
                        }
                    }
                }
            }

            if first_album_list < playlists.len() {
                rows.push(SidebarRow::AlbumListsHead);
                for pi in first_album_list..playlists.len() {
                    rows.push(SidebarRow::Playlist { idx: pi, key: format!("al-{pi}"), indent: 0.0, pinned: false, draggable: false });
                }
            }

            row_drag::scroll_targets(ui, &app.row_drag);

            let drag_id = egui::Id::unique("sidebar-reorder-key");
            let mut dragging_key: Option<String> = ui.ctx().data(|d| d.get_temp(drag_id));
            let pointer_pos = ui.ctx().input(|i| i.pointer.interact_pos());
            let pointer_released = ui.ctx().input(|i| i.pointer.any_released());
            let mut drop_before_key: Option<String> = None;
            let mut drop_into_folder: Option<(String, String)> = None;

            let mut toggle_folder: Option<String> = None;
            let mut delete_folder: Option<String> = None;
            let mut convert_folder_to_divider: Option<(String, String)> = None;
            let mut delete_divider: Option<String> = None;
            let mut assign_folder: Option<(Option<String>, String)> = None;
            let mut toggle_series: Option<String> = None;
            let mut dropped: Option<(String, crate::model::Track)> = None;
            let green = Color32::from_rgb(30, 215, 96);

            for row in rows {
                match row {
                    SidebarRow::AlbumListsHead => {
                        ui.add_space(10.0 * (1.0 - t));
                        let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0 * (1.0 - t)), Sense::hover());
                        if a > 0.0 {
                            ui.painter().text(pos2(head.left() + 6.0, head.top()), Align2::LEFT_TOP, crate::tr!("album-lists-heading").to_uppercase(), theme::semibold(11.0), theme::with_alpha(theme::text_faint(), a));
                        }
                    }
                    SidebarRow::Series { sid, name } => {
                        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
                        if !ui.is_rect_visible(rect) { continue; }
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
                        ui.painter().rect_filled(rect, 6.0, theme::glass(0.05 * h));
                        if a > 0.0 {
                            crate::emoji::paint_line_centered(ui, rect.left() + 8.0, rect.center().y, &name, theme::regular(13.5), theme::with_alpha(theme::text(), a), (full_w - 34.0).max(20.0));
                            let chev = if app.smart_ui.open_series.contains(&sid) { icon::CHEVRON_DOWN } else { icon::CHEVRON_RIGHT };
                            icon_at(ui, pos2(rect.right() - 12.0, rect.center().y), chev, 13.0, theme::with_alpha(theme::text_dim(), a));
                        }
                        if resp.clicked() {
                            toggle_series = Some(sid);
                        }
                    }
                    SidebarRow::Divider { di, key } => {
                        let d = &dividers[di];
                        let row_h = if d.label.is_empty() { 18.0 } else { 26.0 };
                        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click_and_drag());
                        if !ui.is_rect_visible(rect) { continue; }
                        let resp = resp.on_hover_cursor(egui::CursorIcon::Grab);
                        if resp.drag_started() {
                            dragging_key = Some(key.clone());
                            ui.ctx().data_mut(|dt| dt.insert_temp(drag_id, key.clone()));
                        }
                        if let (Some(dk), Some(p)) = (&dragging_key, pointer_pos)
                            && dk != &key
                            && rect.contains(p)
                        {
                            drop_before_key = Some(key.clone());
                            ui.painter().hline(rect.x_range().shrink(4.0), rect.top() + 1.0, egui::Stroke::new(2.0, accent));
                        }
                        let is_self_drag = dragging_key.as_deref() == Some(key.as_str());
                        if resp.hovered() || is_self_drag {
                            ui.painter().rect_filled(rect, 4.0, theme::glass(0.05));
                        }
                        if a > 0.0 {
                            if d.label.is_empty() {
                                ui.painter().hline(rect.x_range().shrink(8.0), rect.center().y, egui::Stroke::new(1.0, theme::with_alpha(theme::glass(0.16), a)));
                            } else {
                                let label_col = theme::with_alpha(theme::text_faint(), a);
                                crate::emoji::paint_line_centered(ui, rect.left() + 8.0, rect.center().y, &d.label, theme::semibold(11.5), label_col, (full_w - 24.0).max(20.0));
                                ui.painter().hline(rect.x_range().shrink(8.0), rect.bottom() - 2.0, egui::Stroke::new(1.0, theme::with_alpha(theme::glass(0.10), a)));
                            }
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Rename group / divider").clicked() {
                                app.rename_divider_id = Some(d.id.clone());
                                app.rename_divider_name = d.label.clone();
                                ui.close();
                            }
                            if ui.button("Delete divider").clicked() {
                                delete_divider = Some(d.id.clone());
                                ui.close();
                            }
                        });
                    }
                    SidebarRow::Folder { fi, key } => {
                        let f = &folders[fi];
                        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click_and_drag());
                        if !ui.is_rect_visible(rect) { continue; }
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        if resp.drag_started() {
                            dragging_key = Some(key.clone());
                            ui.ctx().data_mut(|dt| dt.insert_temp(drag_id, key.clone()));
                        }
                        if let (Some(dk), Some(p)) = (&dragging_key, pointer_pos)
                            && dk != &key
                            && rect.contains(p)
                        {
                            let is_playlist_drag = !dk.starts_with("folder:") && !dk.starts_with("divider:");
                            if is_playlist_drag && p.y > rect.top() + rect.height() * 0.3 {
                                drop_into_folder = Some((f.id.clone(), dk.clone()));
                                ui.painter().rect_stroke(rect, 6.0, egui::Stroke::new(1.5, accent), egui::StrokeKind::Inside);
                            } else {
                                drop_before_key = Some(key.clone());
                                ui.painter().hline(rect.x_range().shrink(4.0), rect.top() + 1.0, egui::Stroke::new(2.0, accent));
                            }
                        }
                        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
                        ui.painter().rect_filled(rect, 6.0, theme::glass(0.06 * h));
                        if a > 0.0 {
                            crate::emoji::paint_line_centered(ui, rect.left() + 8.0, rect.center().y, &f.name, theme::regular(13.5), theme::with_alpha(theme::text(), a), (full_w - 34.0).max(20.0));
                            let chev = if !f.collapsed { icon::CHEVRON_DOWN } else { icon::CHEVRON_RIGHT };
                            icon_at(ui, pos2(rect.right() - 12.0, rect.center().y), chev, 13.0, theme::with_alpha(theme::text_dim(), a));
                        }
                        if resp.clicked() {
                            toggle_folder = Some(f.id.clone());
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Convert to Divider").clicked() {
                                let clean_label = if f.name.chars().all(|ch| ch == '~' || ch == '-' || ch == '─' || ch.is_whitespace()) {
                                    String::new()
                                } else {
                                    f.name.clone()
                                };
                                convert_folder_to_divider = Some((f.id.clone(), clean_label));
                                ui.close();
                            }
                            if ui.button(crate::tr!("folder-delete")).clicked() {
                                delete_folder = Some(f.id.clone());
                                ui.close();
                            }
                        });
                    }
                    SidebarRow::Playlist { idx, key, indent, pinned, draggable } => {
                        let c = &playlists[idx];
                        let compact = a > 0.25;
                        let row_h = if compact { 30.0 } else { 42.0 };
                        let sense = if draggable && compact { Sense::click_and_drag() } else { Sense::click() };
                        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), sense);
                        if !ui.is_rect_visible(rect) { continue; }
                        let rect = if indent > 0.0 && a > 0.2 { Rect::from_min_max(pos2(rect.left() + indent * a, rect.top()), rect.max) } else { rect };

                        if draggable && compact && resp.drag_started() {
                            dragging_key = Some(key.clone());
                            ui.ctx().data_mut(|dt| dt.insert_temp(drag_id, key.clone()));
                        }
                        if draggable
                            && let (Some(dk), Some(p)) = (&dragging_key, pointer_pos)
                            && dk != &key
                            && rect.contains(p)
                        {
                            drop_before_key = Some(key.clone());
                            ui.painter().hline(rect.x_range().shrink(4.0), rect.top() + 1.0, egui::Stroke::new(2.0, accent));
                        }

                        let takes = matches!(&c.target, Target::Playlist(id) if id.starts_with("PL") || id == "LM");
                        let over = if takes { row_drag::target(ui, &mut app.row_drag, rect) } else { None };
                        if let (Some(row_drag::Over::Dropped(t)), Target::Playlist(id)) = (&over, &c.target) {
                            dropped = Some((id.clone(), (**t).clone()));
                        }
                        let mut resp = named(resp, &c.title).on_hover_cursor(egui::CursorIcon::PointingHand);
                        if collapsed {
                            resp = resp.on_hover_text(&c.title);
                        }
                        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
                        let selected = match &c.target {
                            Target::Playlist(id) => app.page == Page::Playlist(id.clone()) || app.page == Page::Smart(id.clone()),
                            Target::AlbumList(id) => app.page == Page::AlbumList(id.clone()),
                            _ => false,
                        };
                        ui.painter().rect_filled(rect, 6.0, theme::glass(0.06 * h + if selected { 0.09 } else { 0.0 }));
                        if matches!(over, Some(row_drag::Over::Held)) {
                            ui.painter().rect_filled(rect, 6.0, theme::with_alpha(accent, 0.18));
                            ui.painter().rect_stroke(rect, 6.0, egui::Stroke::new(1.5, accent), egui::StrokeKind::Inside);
                        }

                        resp.context_menu(|ui| {
                            widgets::card_menu_contents(ui, c, false, Some(pinned), &mut app.actions);
                            if let Target::Playlist(pid) = &c.target
                                && !folders.is_empty()
                            {
                                ui.separator();
                                ui.menu_button(crate::tr!("folder-move-to"), |ui| {
                                    for f in &folders {
                                        if ui.button(&f.name).clicked() {
                                            assign_folder = Some((Some(f.id.clone()), pid.clone()));
                                            ui.close();
                                        }
                                    }
                                    if assigned_ids.contains(pid.as_str()) {
                                        ui.separator();
                                        if ui.button(crate::tr!("folder-remove-from")).clicked() {
                                            assign_folder = Some((None, pid.clone()));
                                            ui.close();
                                        }
                                    }
                                });
                            }
                        });

                        if compact {
                            let is_smart = matches!(&c.target, Target::Playlist(id) if crate::smart_playlist::is_smart_id(id));
                            let is_dl = widgets::kept_downloaded(ui, &c.target);
                            let mut left_x = rect.left() + 8.0;
                            if pinned {
                                widgets::icon_turned(ui, pos2(left_x + 5.0, rect.center().y), icon::PIN, 12.0, theme::with_alpha(green, a), PIN_TILT);
                                left_x += 18.0;
                            }
                            let mut right_x = rect.right() - 8.0;
                            if is_dl {
                                widgets::download_mark(ui, right_x - 10.0, rect.center().y, a);
                                right_x -= 18.0;
                            }
                            if is_smart {
                                icon_at(ui, pos2(right_x - 5.0, rect.center().y), icon::SPARKLES, 11.5, theme::with_alpha(accent, 0.85 * a));
                                right_x -= 16.0;
                            }
                            let title_col = if widgets::active_state(ui, &c.target).is_some() {
                                accent
                            } else if selected {
                                theme::text()
                            } else {
                                theme::with_alpha(theme::text(), 0.90)
                            };
                            let font = if selected || pinned { theme::semibold(13.5) } else { theme::regular(13.5) };
                            crate::emoji::paint_line_centered(ui, left_x, rect.center().y, &c.title, font, theme::with_alpha(title_col, a), (right_x - left_x).max(20.0));
                        } else {
                            let img_x = if item.rail_labels && t > 0.5 { rect.shrink2(vec2(item.side_margin, 0.0)).center().x } else { rect.left() + icon_x };
                            let img = Rect::from_center_size(pos2(img_x, rect.center().y), Vec2::splat(34.0));
                            widgets::paint_card_cover(ui, img, c, theme::thumb_radius(), 1.0);
                            if pinned {
                                let at = img.right_bottom() - vec2(1.0, 1.0);
                                ui.painter().circle_filled(at, 7.0, theme::shade(0.8));
                                widgets::icon_turned(ui, at, icon::PIN, 9.0, green, PIN_TILT);
                            }
                        }

                        let first = egui::Id::unique("sidebar-first-click");
                        if resp.double_clicked() && ui.data(|d| d.get_temp::<Target>(first)).as_ref() == Some(&c.target) {
                            match widgets::active_state(ui, &c.target) {
                                Some(true) => {}
                                Some(false) => app.actions.push(Action::TogglePlay),
                                None => app.actions.push(Action::PlayCollection(c.target.clone(), false)),
                            }
                        } else if resp.clicked() {
                            ui.data_mut(|d| d.insert_temp(first, c.target.clone()));
                            app.actions.push(Action::Open(c.target.clone()));
                        }
                    }
                }
            }

            if app.look().chrome.player_bar == crate::preset::PlayerBar::Floating {
                ui.add_space(app.bar_height() + 16.0);
            }

            if pointer_released && let Some(dk) = dragging_key.take() {
                ui.ctx().data_mut(|dt| dt.remove::<String>(drag_id));
                if let Some((fid, pid)) = drop_into_folder {
                    let _ = app.library_db.assign_playlist_to_folder(&fid, &pid);
                    app.folders_cache = app.library_db.list_folders().unwrap_or_default();
                    super::handoff::push_library_delta(app);
                } else if let Some(target_key) = drop_before_key {
                    let mut new_order = top_level_keys;
                    if let Some(from) = new_order.iter().position(|k| k == &dk) {
                        let moved = new_order.remove(from);
                        if let Some(to) = new_order.iter().position(|k| k == &target_key) {
                            new_order.insert(to, moved);
                        } else {
                            new_order.push(moved);
                        }
                        app.library_layout.order = new_order;
                        let _ = app.library_db.save_library_layout(&mut app.library_layout);
                        super::handoff::push_library_delta(app);
                    }
                }
            }

            if let Some(sid) = toggle_series
                && !app.smart_ui.open_series.remove(&sid)
            {
                app.smart_ui.open_series.insert(sid);
            }
            if let Some(fid) = toggle_folder {
                let _ = app.library_db.toggle_folder_collapsed(&fid);
                app.folders_cache = app.library_db.list_folders().unwrap_or_default();
            }
            if let Some(fid) = delete_folder {
                let _ = app.library_db.delete_folder(&fid);
                app.folders_cache = app.library_db.list_folders().unwrap_or_default();
                let key = format!("folder:{fid}");
                app.library_layout.order.retain(|k| k != &key);
                let _ = app.library_db.save_library_layout(&mut app.library_layout);
                super::handoff::push_library_delta(app);
            }
            if let Some((fid, label)) = convert_folder_to_divider {
                let old_key = format!("folder:{fid}");
                let _ = app.library_db.delete_folder(&fid);
                app.folders_cache = app.library_db.list_folders().unwrap_or_default();
                if let Ok((div, mut layout)) = app.library_db.upsert_divider(None, &label) {
                    let new_key = format!("divider:{}", div.id);
                    if let Some(pos) = layout.order.iter().position(|k| k == &old_key) {
                        layout.order.retain(|k| k != &new_key);
                        layout.order[pos] = new_key;
                        let _ = app.library_db.save_library_layout(&mut layout);
                    }
                    app.library_layout = layout;
                    super::handoff::push_library_delta(app);
                }
            }
            if let Some(did) = delete_divider
                && let Ok(layout) = app.library_db.delete_divider(&did)
            {
                app.library_layout = layout;
                super::handoff::push_library_delta(app);
            }
            if let Some((fid, pid)) = assign_folder {
                match fid {
                    Some(fid) => { let _ = app.library_db.assign_playlist_to_folder(&fid, &pid); }
                    None => { let _ = app.library_db.remove_playlist_from_folders(&pid); }
                }
                app.folders_cache = app.library_db.list_folders().unwrap_or_default();
                super::handoff::push_library_delta(app);
            }
            match dropped {
                Some((id, t)) if id == "LM" => {
                    app.actions.push(Action::Like(t, true, app.account_epoch));
                    app.toast(crate::tr!("status-added-liked"));
                }
                Some((playlist_id, t)) => app.add_to_playlist(playlist_id, &[t], crate::ytm::Duplicates::Ask),
                None => {}
            }
        });
    });
    let mut restart = false;
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
        if transferring {
            super::transfer::sidebar_card(app, ui, collapsed, a, icon_x);
        }
        if let Some(v) = &ready {
            ui.add_space(6.0);
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::click());
            let title = if available { crate::tr!("window-update-available") } else { crate::tr!("settings-restart-to-update") };
            let mut resp = named(resp, title).on_hover_cursor(egui::CursorIcon::PointingHand);
            if collapsed {
                resp = resp.on_hover_text(if available { crate::tr!("window-release-available", version = v.as_str()) } else { crate::tr!("window-update-to", version = v.as_str()) });
            }
            let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
            ui.painter().rect_filled(rect, 12.0, theme::with_alpha(look.accent, 0.22 + 0.12 * h));
            icon_at(ui, pos2(rect.left() + icon_x, rect.center().y), icon::SPARKLES, 18.0, theme::text());
            if a > 0.0 {
                ui.painter().text(pos2(rect.left() + 46.0, rect.top() + 17.0), Align2::LEFT_CENTER, title, theme::semibold(13.5), theme::with_alpha(theme::text(), a));
                ui.painter().text(pos2(rect.left() + 46.0, rect.top() + 35.0), Align2::LEFT_CENTER, crate::tr!("window-app-version", name = crate::APP_NAME, version = v.to_string()), theme::regular(12.0), theme::with_alpha(theme::text(), 0.75 * a));
            }
            if resp.clicked() && available {
                app.notes_dialog = Some(super::notes::NotesDialog { version: v.clone(), ready: true });
            } else {
                restart = resp.clicked();
            }
        }
    });
    if restart {
        app.restart_to_update(ui.ctx());
    }
    if let Some(page) = go_to {
        app.actions.push(Action::Go(page));
    }
}

/// The sidebar's edge, held.
#[derive(Clone, Copy, Default)]
struct Grab {
    /// How far right of the edge it was grabbed.
    off: f32,
    /// Where it was pressed.
    from: f32,
    /// The pointer's moved since: only then does the width follow it.
    moved: bool,
    /// Where the width last followed it: a pointer held still doesn't widen it into room
    /// that opens meanwhile (Up next going).
    last: f32,
    /// The width changed for it, so it's kept once let go.
    changed: bool,
}

fn sidebar_grab_id() -> egui::Id {
    egui::Id::unique("sidebar-resize-grab")
}

/// Its edge is held, so it stays draggable till let go, under Now Playing too.
pub fn sidebar_resizing(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<Grab>(sidebar_grab_id()).is_some())
}

/// Let go of a drag while the edge isn't drawn (Now Playing over it, full screen): the
/// width it had is kept.
pub fn sidebar_resize_settle(app: &App, ctx: &egui::Context) {
    if !ctx.input(|i| i.pointer.any_down()) && ctx.data_mut(|d| d.remove_temp::<Grab>(sidebar_grab_id())).is_some_and(|g| g.changed) {
        set_sidebar_w(sidebar_w(app, ctx));
        save_sidebar_w(app);
    }
}

/// The open sidebar's right edge drags to any width in [`SIDEBAR_RANGE`]; a double click
/// puts back the theme's. `drawn` is the sidebar as painted, inside the panel's outer
/// margin (a floating sidebar's gap), and the sidebar is on the left in every language.
pub fn sidebar_resize_handle(app: &mut App, ctx: &egui::Context, drawn: Rect) {
    let x = drawn.right();
    // Inside the sidebar, so it takes nothing from the page, and clear of the title bar's
    // row, which moves the window.
    let edge = Rect::from_min_max(pos2(x - 6.0, drawn.top() + super::titlebar::HEIGHT), pos2(x, drawn.bottom()));
    egui::Area::new(egui::Id::unique("sidebar-resize")).order(egui::Order::Middle).fixed_pos(edge.min).show(ctx, |ui| {
        let resp = ui.allocate_rect(edge, Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        let resp = named(resp, crate::tr!("nav-resize-sidebar"));
        // How far right of the edge it was grabbed (within the strip, should the window have
        // changed since), so the edge stays under the pointer, past either end and back too;
        // and whether it's moved. From the press: what it moved before it counted as a drag
        // counts too.
        let grab = sidebar_grab_id();
        if resp.drag_started()
            && let Some(p) = ctx.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos())
        {
            ctx.data_mut(|d| d.insert_temp(grab, Grab { off: (p.x - x).clamp(-6.0, 0.0), from: p.x, last: p.x, ..Grab::default() }));
        }
        // The release frame's move counts too, up to where it was let go.
        let released = resp.drag_stopped().then(|| ctx.input(|i| i.events.iter().rev().find_map(|e| match e {
            egui::Event::PointerButton { pos, pressed: false, .. } => Some(*pos),
            _ => None,
        })));
        if (resp.dragged() || resp.drag_stopped())
            && let (Some(p), Some(mut g)) = (released.flatten().or(resp.interact_pointer_pos()), ctx.data(|d| d.get_temp::<Grab>(grab)))
        {
            // Only once the pointer moves: an edge held still, while the window or Up next
            // changes the room, doesn't pin the width it has then.
            g.moved |= (p.x - g.from).abs() > 0.5;
            let step = g.moved && p.x != g.last;
            g.last = p.x;
            let now = sidebar_w(app, ctx);
            let w = now + (p.x - g.off - x);
            if step && g.changed {
                // Its width now, capped or not: where the pointer is once the room opens.
                set_sidebar_w(w);
            } else if step && (w.clamp(SIDEBAR_RANGE.0, SIDEBAR_RANGE.1) - now).abs() > 0.1 {
                // Pulled past what the window has room for, it stays as wide as it was
                // dragged before (a width kept for when Up next closes).
                let was = DRAGGED_W.load(Ordering::Relaxed);
                set_sidebar_w(w);
                if (sidebar_w(app, ctx) - now).abs() > 0.1 {
                    g.changed = true;
                } else {
                    DRAGGED_W.store(was, Ordering::Relaxed);
                }
            }
            ctx.data_mut(|d| d.insert_temp(grab, g));
        }
        if !resp.dragged() && ctx.data_mut(|d| d.remove_temp::<Grab>(grab)).is_some_and(|g| g.changed) {
            // As wide as it ended up, not as far as the pointer went past the window's room.
            set_sidebar_w(sidebar_w(app, ctx));
            save_sidebar_w(app);
        }
        if resp.double_clicked() {
            forget_sidebar_w(app);
        }
        // A line where the edge will go, under the pointer, as Up next's edge shows.
        let shown = theme::anim_bool(ctx, "sidebar-resize-hover", resp.hovered() || resp.dragged(), 0.12);
        if shown > 0.0 {
            ui.painter().line_segment([pos2(x, edge.top()), pos2(x, edge.bottom())], egui::Stroke::new(2.0, theme::with_alpha(theme::text(), 0.3 * shown)));
        }
    });
}

// ------------------------------------------------------------------ top bar

/// Round button with a clockwise arrow, drawn like the icon font's (Lucide's rotate-cw),
/// which the bundled subset doesn't have.
fn refresh_button(ui: &mut Ui) -> egui::Response {
    const SIZE: f32 = 18.0;
    let d = SIZE + 18.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(d), Sense::click());
    let resp = named(resp, crate::tr!("nav-refresh")).on_hover_text(crate::tr!("nav-refresh-shortcut")).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    if h > 0.0 {
        ui.painter().circle_filled(rect.center(), d / 2.0, theme::glass(0.10 * h));
    }
    let color = theme::lerp_color(theme::text_dim(), theme::text(), h);
    let press = if resp.is_pointer_button_down_on() { 0.9 } else { 1.0 };
    // On Lucide's 24-unit grid, centred on (12, 12).
    let unit = SIZE * press / 24.0;
    let at = |x: f32, y: f32| rect.center() + vec2(x - 12.0, y - 12.0) * unit;
    let stroke = egui::Stroke::new(2.0 * unit, color);
    // A circle of radius 9 from three o'clock round to the top right, then on to the arrow.
    let mut arc: Vec<Pos2> = (0..=40)
        .map(|i| {
            let a = (i as f32 / 40.0) * 315.0_f32.to_radians();
            at(12.0 + 9.0 * a.cos(), 12.0 + 9.0 * a.sin())
        })
        .collect();
    arc.push(at(21.0, 8.0));
    let painter = ui.painter();
    painter.add(egui::Shape::line(arc, stroke));
    painter.add(egui::Shape::line(vec![at(21.0, 3.0), at(21.0, 8.0), at(16.0, 8.0)], stroke));
    resp
}

/// Which section mark belongs in the Mac global top toolbar on `page`, if any.
fn toolbar_section_mark(page: &Page) -> Option<(super::comet::Mark, &'static str)> {
    match page {
        Page::Home | Page::Explore => Some((super::comet::Mark::Home, crate::tr!("settings-home"))),
        Page::Radio => Some((super::comet::Mark::Radio, crate::tr!("radio-title"))),
        _ => None,
    }
}

/// Room available for a toolbar section mark before the search box, leaving at least
/// `narrowest_search` between the mark and the right-side controls (or capsule edge).
fn toolbar_mark_budget(
    row: egui::Rangef,
    cursor_left: f32,
    reserve: f32,
    narrowest_search: f32,
    capsule_px: Option<f32>,
    pad: f32,
) -> f32 {
    let right_limit = capsule_px.map_or(row.max - reserve, |max| (row.max - reserve).min(row.min + max - 16.0));
    right_limit - cursor_left - narrowest_search - pad
}

/// Fitted height for a Comet toolbar mark (30px ideal, down to 24px when tight, hidden when narrower).
fn toolbar_mark_height(budget: f32, ratio: f32) -> Option<f32> {
    let h = (budget / ratio).min(30.0);
    (h >= 24.0).then_some(h)
}

/// Leading space before the search box and its width: `(lead, width)`.
///
/// Off, the box sits beside the navigation controls. On, it centers in `row` (or within the
/// capsule when `capsule_px` is set), clamped between `left_edge` and the right-side controls
/// so nothing overlaps on narrow windows.
fn search_box_layout(
    row: egui::Rangef,
    left_edge: f32,
    reserve: f32,
    width_range: (f32, f32),
    capsule_px: Option<f32>,
    centered: bool,
) -> (f32, f32) {
    let (narrowest, max_px) = width_range;
    let widest = max_px.max(narrowest);
    if !centered {
        let avail = (row.max - left_edge).max(0.0);
        return (0.0, (avail - reserve).clamp(narrowest, widest));
    }
    let span_max = capsule_px.map_or(row.max, |max| (row.min + max).min(row.max));
    let right_limit = capsule_px.map_or(row.max - reserve, |max| (row.max - reserve).min(row.min + max - 16.0));
    let width = (right_limit - left_edge).clamp(narrowest, widest);
    let ideal_left = (row.min + span_max) * 0.5 - width * 0.5;
    let max_left = (right_limit - width).max(left_edge);
    let box_left = ideal_left.clamp(left_edge, max_left);
    (box_left - left_edge, width)
}

pub fn top_bar(app: &mut App, ui: &mut Ui) {
    // With the app's own title bar the account button sits in the window buttons' notch,
    // before the row works out its room. While now playing is up, or on its way, the notch
    // is now playing's: the button doesn't come back to the row meanwhile.
    let in_notch = super::titlebar::notch_shown(ui.ctx());
    if in_notch
        && !app.np_open
        && let Some(mut n) = super::titlebar::notch_ui(ui, super::titlebar::Side::End, super::titlebar::NOTCH_BUTTON.x)
    {
        let (r, resp) = n.allocate_exact_size(super::titlebar::NOTCH_BUTTON, Sense::click());
        let h = theme::anim_bool(n.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
        super::titlebar::notch_highlight(&n, r, h, resp.is_pointer_button_down_on());
        account_button(app, &mut n, Rect::from_center_size(r.center(), Vec2::splat(22.0)), resp, 11.0);
    }
    let tb = &app.look().app.top_bar;
    let search_h = app.look().app.search_look.height;
    // What the theme puts behind the row, under its widgets.
    let glass = app.look().app.glass.top_bar.filter(|_| !theme::light());
    if tb.capsule_px.is_none() && (tb.band.is_some() || glass.is_some()) && !theme::light() {
        let r = ui.max_rect();
        let screen = ui.ctx().content_rect();
        let [a, px] = tb.band.unwrap_or([0.0, search_h + 34.0]);
        let band = Rect::from_min_max(pos2(r.left() - 28.0, screen.top()), pos2(r.right(), r.top() + px));
        let on = if tb.band_on_scroll { (app.page_scrolled / 40.0).clamp(0.0, 1.0) } else { 1.0 };
        // The band takes the pointer from what's scrolled under it.
        if let Some(g) = glass {
            let back = Rect::from_min_size(band.min, vec2(band.width(), r.top() + search_h + 6.0 - screen.top()));
            ui.interact(back, ui.scope_id().with("band-back"), Sense::click());
            // It runs up over the window's top, so it moves the window as the title bar would.
            super::titlebar::drag_area(ui, back, "band-back");
            // Down to where the page starts, so nothing at rest sits in the blur.
            let frosted = band.with_max_y(r.top() + search_h.max(42.0) + 6.0);
            crate::shader::frost(ui.painter(), frosted, crate::shader::Frost { look: g, radius: 0.0, opacity: on, fade: 12.0 });
        }
        if a > 0.0 {
            let top = crate::preset::hex(&tb.band_color).map_or(theme::shade(a * on), |c| theme::with_alpha(c, a * on));
            vgradient(ui.painter(), band, top, Color32::TRANSPARENT);
        }
    }
    if let Some(max) = tb.capsule_px {
        let r = ui.max_rect();
        // Ends just past the search box (where it was last frame), not across the empty row.
        let box_right = ui.ctx().data(|d| d.get_temp::<f32>(egui::Id::unique("search-box-right")));
        let w = box_right.map_or(r.width().min(max), |x| (x + 16.0 - r.left()).min(r.width()).min(max));
        let pill = Rect::from_min_size(r.min - vec2(10.0, 6.0), vec2(w + 4.0, search_h + 12.0));
        // Dark glass on dark pages, light on light ones, so the box in it stays readable.
        let fill = if theme::light() { theme::with_alpha(Color32::WHITE, tb.capsule[0]) } else { theme::shade(tb.capsule[0]) };
        if let Some(g) = glass {
            ui.interact(pill, ui.scope_id().with("capsule-back"), Sense::click());
            super::titlebar::drag_area(ui, pill, "capsule-back");
            crate::shader::frost(ui.painter(), pill, crate::shader::Frost { look: g, radius: tb.capsule[1].min(127.0), opacity: 1.0, fade: 0.0 });
        }
        ui.painter().rect_filled(pill, tb.capsule[1].min(127.0), fill);
        ui.painter().rect_stroke(pill, tb.capsule[1].min(127.0), egui::Stroke::new(1.0, theme::glass(0.08)), egui::StrokeKind::Inside);
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        // Clear of macOS's traffic lights, should the row start under them.
        let gap = super::titlebar::left_gap(ui.ctx(), ui.max_rect(), 0.0);
        if gap > 0.0 {
            ui.add_space(gap);
        }
        if logo_in_bar(tb, is_rail(app), ui.available_width()) {
            ui.add_space(6.0);
            let accent = app.accent_color();
            let text_r = ui.allocate_ui_with_layout(vec2(136.0, app.look().app.search_look.height.max(30.0)), egui::Layout::left_to_right(egui::Align::Center), |ui| logo_name(ui, tb, accent)).inner;
            let resp = named(ui.interact(text_r, ui.scope_id().with("bar-logo-home"), Sense::click()), crate::tr!("settings-home")).on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.clicked() {
                app.actions.push(Action::Go(Page::Home));
            }
            ui.add_space(10.0);
        }
        if icon_button(ui, icon::CHEVRON_LEFT, 20.0, crate::tr!("nav-back"), false).clicked() {
            app.nav_back(ui.ctx());
        }
        if icon_button(ui, icon::CHEVRON_RIGHT, 20.0, crate::tr!("nav-forward"), false).clicked() {
            app.nav_forward();
        }
        if refresh_button(ui).clicked() {
            app.refresh();
        }

        // Room for the account button, and the window buttons when they're over this row;
        // in a narrow window the box gives way rather than run under them.
        let reserve = if in_notch { 0.0 } else { 50.0 } + super::titlebar::right_gap(ui.ctx(), ui.max_rect(), 20.0);
        let narrowest = if super::titlebar::custom() || cfg!(target_os = "macos") { 120.0 } else { 240.0 };
        let sl = &app.look().app.search_look;
        if cfg!(target_os = "macos")
            && let Some((mark, label)) = toolbar_section_mark(&app.page)
        {
            let row = ui.max_rect().x_range();
            let after_nav = ui.cursor().left();
            let pad = 18.0 + ui.spacing().item_spacing.x * 2.0;
            // Hide the section mark before squeezing the search box below 240px.
            let budget = toolbar_mark_budget(row, after_nav, reserve, 240.0, tb.capsule_px, pad);
            if super::comet::titles(app) {
                if let Some(h) = toolbar_mark_height(budget, mark.ratio()) {
                    super::comet::visit(ui.ctx(), &app.page);
                    ui.add_space(6.0);
                    super::comet::mark(ui, mark, label, h);
                }
            } else {
                let font = theme::semibold(15.5);
                let galley = ui.painter().layout_no_wrap(label.to_owned(), font, theme::text());
                if budget >= galley.size().x {
                    ui.add_space(6.0);
                    let (r, resp) = ui.allocate_exact_size(galley.size(), Sense::hover());
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
                    ui.painter().galley(r.min, galley, theme::text());
                }
            }
        }
        ui.add_space(12.0);

        let (lead, width) = search_box_layout(
            ui.max_rect().x_range(),
            ui.cursor().left(),
            reserve,
            (narrowest, sl.max_px),
            tb.capsule_px,
            app.centered_search_bar,
        );
        if lead > 0.0 {
            ui.add_space(lead);
        }
        // Anywhere on the pill focuses the box, not just on the text area inside it.
        let (rect, field) = ui.allocate_exact_size(vec2(width, sl.height.max(30.0)), Sense::click());
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("search-box-right"), rect.right()));
        let box_look = &app.look().app;
        // At most a pill, whatever the box's height.
        let box_r = box_look.search_radius.min(rect.height() / 2.0);
        if let Some(g) = box_look.glass.search.filter(|_| !theme::light()) {
            crate::shader::frost(ui.painter(), rect, crate::shader::Frost { look: g, radius: box_r, opacity: 1.0, fade: 0.0 });
        }
        let field = field.on_hover_cursor(egui::CursorIcon::Text);
        let focus = theme::anim_bool(ui.ctx(), "search-focus", app.search_focused, 0.2);
        let rest = egui::lerp(box_look.controls.idle_alpha.clamp(0.5, 1.0)..=1.0, focus);
        let suggesting = app.search_focused && suggesting_any(app) && !app.np_open;
        let open = theme::anim_bool(ui.ctx(), "search-open", suggesting, 0.15);
        let fill = match crate::preset::hex(&sl.color).filter(|_| !theme::light()) {
            Some(c) => theme::with_alpha(c, box_look.search_alpha * rest + 0.05 * focus),
            // A theme's own box colour is for dark pages: on light ones, the usual faint fill.
            None if !sl.color.is_empty() => theme::glass(0.09 * rest + 0.05 * focus),
            None => theme::glass(box_look.search_alpha * rest + 0.05 * focus),
        };
        let fill = match crate::preset::hex(&sl.open_color).filter(|_| !theme::light() && open > 0.0) {
            Some(c) => theme::lerp_color(fill, c, open),
            None => fill,
        };
        // Attached to its open list: square at the bottom.
        let corners = if sl.attached && suggesting { egui::CornerRadius { nw: box_r as u8, ne: box_r as u8, sw: 0, se: 0 } } else { egui::CornerRadius::same(box_r as u8) };
        if sl.attached && suggesting {
            ui.painter().rect_filled(rect, corners, fill);
        } else {
            widgets::fill_rounded(ui, rect, box_r, fill);
        }
        let edge = box_look.search_border.max(0.25 * focus);
        if edge > 0.0 {
            ui.painter().rect_stroke(rect, corners, egui::Stroke::new(1.0, theme::glass(edge)), egui::StrokeKind::Inside);
        }
        let focus_color = if sl.focus_color == "accent" { Some(app.accent_color()) } else { crate::preset::hex(&sl.focus_color) };
        if let Some(c) = focus_color.filter(|_| focus > 0.0) {
            if sl.underline {
                ui.painter().hline(rect.shrink2(vec2(box_r, 0.0)).x_range(), rect.bottom() - 1.0, egui::Stroke::new(2.0, theme::with_alpha(c, focus)));
            } else {
                ui.painter().rect_stroke(rect, corners, egui::Stroke::new(1.0, theme::with_alpha(c, focus)), egui::StrokeKind::Inside);
            }
            if sl.focus_ring > 0.0 {
                ui.painter().rect_stroke(rect.expand(sl.focus_ring), box_r + sl.focus_ring, egui::Stroke::new(sl.focus_ring, theme::with_alpha(c, 0.3 * focus)), egui::StrokeKind::Inside);
            }
        }
        let search_icon = if sl.accent_icon { app.accent_color() } else { theme::text_dim() };
        icon_at(ui, pos2(rect.left() + 22.0, rect.center().y), icon::SEARCH, 17.0, search_icon);
        let clearable = !app.search_text.is_empty();
        let inner = Rect::from_min_max(pos2(rect.left() + 42.0, rect.top() + 4.0), pos2(rect.right() - if clearable { 78.0 } else { 46.0 }, rect.bottom() - 4.0));
        // Up and Down walk the suggestions (past either end back to what was typed). Taken
        // before the box sees them, where they'd move the caret. Only bare arrows (Shift
        // selects text), and only suggestions for what's typed now, not ones still being replaced.
        let fresh = app.suggestions.0 == app.search_text.trim();
        let n = if fresh { app.suggestions.1.len() + app.suggestions.2.len() } else { 0 };
        if app.search_focused && n > 0 && ui.input(|i| i.modifiers.is_none()) {
            ui.input_mut(|i| {
                if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                    app.suggest_sel = match app.suggest_sel {
                        None => Some(0),
                        Some(s) if s + 1 < n => Some(s + 1),
                        Some(_) => None,
                    };
                }
                if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                    app.suggest_sel = match app.suggest_sel {
                        None => Some(n - 1),
                        Some(0) => None,
                        Some(s) => Some(s - 1),
                    };
                }
            });
        }
        // A link pasted in takes the box, rather than join what's in it.
        if app.search_focused && ui.input(|i| link::pasted(&i.events).is_some()) {
            app.search_text.clear();
        }
        let hint = if app.show_podcasts { crate::tr!("nav-search-podcasts") } else { crate::tr!("nav-search-music") };
        let edit = ui.put(
            inner,
            egui::TextEdit::singleline(&mut app.search_text)
                .hint_text(egui::RichText::new(hint).color(theme::text_faint()))
                .font(theme::regular(15.0))
                .frame(egui::Frame::NONE)
                .align(egui::Align2::LEFT_CENTER)
                .desired_width(inner.width()),
        ).accessible_name(hint);
        app.search_rect = Some(rect);
        if std::mem::take(&mut app.search_refocus) {
            edit.request_focus();
        }
        app.search_focused = edit.has_focus();
        if edit.gained_focus() && app.search_text.trim().is_empty() && app.logged_in {
            app.suggest_due = Some(ui.input(|i| i.time));
        }
        // Recognize song, at the box's end: in the accent while it listens, and a click stops it.
        let busy = app.recognize.busy();
        let b = Rect::from_center_size(pos2(rect.right() - 25.0, rect.center().y), Vec2::splat(30.0));
        let name = if busy { crate::tr!("recognize-cancel") } else { crate::tr!("recognize-overline") };
        let resp = named(ui.interact(b, ui.scope_id().with("search-recognize"), Sense::click()), name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
        if h > 0.0 {
            ui.painter().circle_filled(b.center(), 15.0, theme::glass(0.10 * h));
        }
        let fg = if busy { app.accent_color() } else { theme::lerp_color(theme::text_dim(), theme::text(), h) };
        icon_at(ui, b.center(), icon::HEADPHONES, 16.0, fg);
        if resp.clicked() {
            super::recognize::toggle(app);
        }
        if clearable {
            let x = Rect::from_center_size(pos2(rect.right() - 57.0, rect.center().y), Vec2::splat(30.0));
            let resp = named(ui.interact(x, ui.scope_id().with("search-clear"), Sense::click()), crate::tr!("nav-clear-search")).on_hover_cursor(egui::CursorIcon::PointingHand);
            let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
            if h > 0.0 {
                ui.painter().circle_filled(x.center(), 15.0, theme::glass(0.10 * h));
            }
            icon_at(ui, x.center(), icon::X, 16.0, theme::lerp_color(theme::text_dim(), theme::text(), h));
            if resp.clicked() {
                app.search_text.clear();
                app.suggestions = Default::default();
                app.suggest_sel = None;
                app.suggest_due = Some(ui.input(|i| i.time));
                edit.request_focus();
            }
        }
        if field.clicked() || ui.input(|i| i.modifiers.command && !i.modifiers.shift && i.key_pressed(egui::Key::F)) {
            edit.request_focus();
        }
        if edit.changed() {
            app.suggest_sel = None;
            let now = ui.input(|i| i.time);
            app.suggest_due = Some(now + 0.22);
            if app.search_text.trim().is_empty() {
                app.suggestions = Default::default();
            }
        }
        if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            let sel = app.suggest_sel.filter(|_| fresh);
            let hit = sel.and_then(|s| s.checked_sub(app.suggestions.1.len())).and_then(|h| app.suggestions.2.get(h)).map(|c| c.target.clone());
            let picked = sel.and_then(|s| app.suggestions.1.get(s)).map(|s| s.text.clone());
            let q = picked.unwrap_or_else(|| app.search_text.trim().to_owned());
            if let Some(target) = hit {
                app.suggestions = Default::default();
                app.actions.push(Action::Open(target));
            } else if let Some(link) = link::parse(&q) {
                // As it was with Enter, not since.
                let shift = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::Enter, pressed: true, modifiers, .. } if modifiers.shift)));
                app.actions.push(Action::OpenLink(link, shift));
            } else if !q.is_empty() {
                app.suggestions = Default::default();
                app.actions.push(Action::Go(Page::Search(q)));
            }
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(super::titlebar::right_gap(ui.ctx(), ui.max_rect(), 20.0));
            if !in_notch {
                let (r, resp) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::click());
                account_button(app, ui, r, resp, 18.0);
            }
            if app.loading {
                ui.add_space(10.0);
                widgets::loader(ui);
            }
        });
    });
}

/// The account button: the picture, or the name's first letter, or a person when signed
/// out, `radius` round in `r`; to the account's settings when clicked.
fn account_button(app: &mut App, ui: &mut Ui, r: Rect, resp: egui::Response, radius: f32) {
    let resp = named(resp, crate::tr!("settings-account")).on_hover_cursor(egui::CursorIcon::PointingHand);
    let initial = app.account_name.as_deref().and_then(|n| n.chars().next()).unwrap_or('?');
    let scale = radius / 18.0;
    if app.logged_in {
        ui.painter().circle_filled(r.center(), radius, theme::lerp_color(app.accent_color(), Color32::BLACK, 0.35));
        if let Some(avatar) = &app.account_avatar {
            widgets::paint_remote(ui, avatar, r, radius, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        } else {
            ui.painter().text(r.center(), Align2::CENTER_CENTER, initial, theme::bold(16.0 * scale), Color32::WHITE);
        }
    } else {
        ui.painter().circle_filled(r.center(), radius, theme::glass(0.12));
        icon_at(ui, r.center(), icon::USER, 18.0 * scale.max(0.75), theme::text_dim());
    }
    if resp.clicked() {
        app.settings_tab = super::pages::SettingsTab::Account;
        app.settings_page = true;
        app.actions.push(Action::Go(Page::Settings));
    }
}

/// Search suggestions dropdown under the search box.
pub fn suggestions(app: &mut App, ctx: &egui::Context) {
    let Some(rect) = app.search_rect else { return };
    // Through a press on a remove button too: its release briefly takes the box's focus.
    let show = (app.search_focused || app.forget_held || app.search_menu) && suggesting_any(app) && !app.np_open;
    let t = theme::anim_bool(ctx, "suggest-open", show, 0.15);
    if t <= 0.0 {
        app.search_menu = false;
        return;
    }
    let sl = &app.look().app.search_look;
    // Attached, or sliding in from a little above.
    let gap = if sl.attached { 0.0 } else { 6.0 - 6.0 * (1.0 - t) };
    if sl.drop_grow && t < 1.0 {
        // Grows down from the box, about its top edge.
        let top = rect.left_bottom().to_vec2() + vec2(0.0, gap);
        ctx.set_transform_layer(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("suggestions")), egui::emath::TSTransform::from_translation(top) * egui::emath::TSTransform::from_scaling(0.85 + 0.15 * t) * egui::emath::TSTransform::from_translation(-top));
    }
    egui::Area::new(egui::Id::unique("suggestions"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.left_bottom() + vec2(0.0, gap))
        // Never pushed up over the box to stay in the window: its height is capped below.
        .constrain(false)
        .show(ctx, |ui| {
            ui.set_opacity(t);
            let drop_r = app.look().app.search_look.drop_radius.unwrap_or(14.0).clamp(0.0, 40.0);
            if let (Some(g), Some(last)) = (app.look().app.glass.search_drop, ctx.memory(|m| m.area_rect(egui::Id::unique("suggestions"))))
                && !theme::light()
            {
                crate::shader::frost(ui.painter(), last, crate::shader::Frost { look: g, radius: drop_r, opacity: t, fade: 0.0 });
            }
            egui::Frame::new()
                .fill(if app.look().app.glass.search_drop.is_some() && crate::shader::glass_ready() && !theme::light() { theme::with_alpha(crate::preset::hex(&app.look().app.menu_color).unwrap_or(Color32::from_rgb(38, 34, 42)), sl.drop_alpha.unwrap_or(app.look().app.menu_look.alpha)) } else { theme::menu_fill() })
                .corner_radius(if sl.attached { egui::CornerRadius { nw: 0, ne: 0, sw: drop_r as u8, se: drop_r as u8 } } else { egui::CornerRadius::same(drop_r as u8) })
                .stroke(egui::Stroke::new(if sl.drop_ring > 0.0 { 1.0 } else { 0.0 }, theme::glass(sl.drop_ring)))
                .inner_margin(6)
                .shadow(egui::epaint::Shadow { offset: [0, 10], blur: 30, spread: 0, color: theme::shade(0.5) })
                .show(ui, |ui| {
                    ui.set_width(rect.width() - 12.0);
                    if !ui.input(|i| i.pointer.any_down() || i.pointer.any_released()) {
                        app.forget_held = false;
                    }
                    // Releasing that press is a click outside the box, which takes its focus
                    // (and this list) away: give it back until the press is over.
                    if app.forget_held {
                        app.search_refocus = true;
                    }
                    // No taller than the room under the box: kept inside the window, a taller
                    // list would be pushed up over the box, hiding what's typed. The rest scrolls.
                    let room = (ctx.content_rect().bottom() - rect.bottom() - gap - 20.0).max(80.0);
                    // The area is only as tall as last frame (at first egui's default 400): let it grow.
                    ui.set_max_height(room);
                    // The row picked with the arrow keys scrolls into view, once each time it
                    // moves or the room for the list changes.
                    let shown = egui::Id::unique("suggest-sel-shown");
                    let sel = app.suggest_sel.map(|s| (s, room.round() as i32));
                    let follow = sel.filter(|&s| ctx.data(|d| d.get_temp::<(usize, i32)>(shown)) != Some(s)).map(|(s, _)| s);
                    ctx.data_mut(|d| match sel {
                        Some(s) => _ = d.insert_temp(shown, s),
                        None => _ = d.remove_temp::<(usize, i32)>(shown),
                    });
                    // Until a suggested row's menu shows it's open.
                    app.search_menu = false;
                    // Each query's list starts at its top.
                    egui::ScrollArea::vertical().id_salt(("suggestions", app.search_text.trim())).max_height(room).auto_shrink([false, true]).show(ui, |ui| {
                        if let Some(link) = link::parse(&app.search_text) {
                            link_row(ui, app, link);
                            return;
                        }
                        let now = ui.input(|i| i.time);
                        let picked = suggested_hits(ui, app, follow);
                        if !picked {
                        for (i, s) in app.suggestions.1.clone().into_iter().enumerate() {
                            let term = s.text;
                            // The removed one folds away, and the rows below slide up into its place.
                            if let Some((_, at)) = app.forgetting.as_ref().filter(|(t, _)| s.forget.as_deref() == Some(t.as_str())) {
                                let p = ((now - at) / theme::secs(0.18)).clamp(0.0, 1.0) as f32;
                                let e = 1.0 - (1.0 - p).powi(3);
                                let gap = ui.spacing().item_spacing.y;
                                // Its spacing folds away with it, so nothing jumps at the end.
                                ui.spacing_mut().item_spacing.y = 0.0;
                                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), (40.0 + gap) * (1.0 - e)), Sense::hover());
                                ui.spacing_mut().item_spacing.y = gap;
                                ui.scope(|ui| {
                                    ui.set_clip_rect(r.intersect(ui.clip_rect()));
                                    ui.set_opacity(1.0 - e);
                                    let cy = r.top() + 20.0;
                                    icon_at(ui, pos2(r.left() + 20.0, cy), icon::HISTORY, 15.0, theme::text_dim());
                                    suggestion_text(ui, pos2(r.left() + 42.0, cy - 9.0), &term, &app.suggestions.0, r.width() - 88.0);
                                });
                                ui.ctx().request_repaint();
                                continue;
                            }
                            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
                            let resp = named(resp, &term).on_hover_cursor(egui::CursorIcon::PointingHand);
                            let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.contains_pointer() || app.suggest_sel == Some(i), 0.1);
                            if follow == Some(i) {
                                resp.scroll_to_me(None);
                            }
                            ui.painter().rect_filled(r, sl.item_radius, theme::glass(0.08 * h));
                            let glyph = if s.forget.is_some() { icon::HISTORY } else { icon::SEARCH };
                            icon_at(ui, pos2(r.left() + 20.0, r.center().y), glyph, 15.0, theme::text_dim());
                            let room = if s.forget.is_some() { 88.0 } else { 52.0 };
                            suggestion_text(ui, pos2(r.left() + 42.0, r.center().y - 9.0), &term, &app.suggestions.0, r.width() - room);
                            // A past search can be removed from the account's history.
                            if let Some(token) = s.forget {
                                let x = Rect::from_center_size(pos2(r.right() - 22.0, r.center().y), Vec2::splat(30.0));
                                let xr = named(ui.interact(x, resp.id.with("forget"), Sense::click()), crate::tr!("nav-remove-recent-search"))
                                    .on_hover_text(crate::tr!("ui-remove"))
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                                let xh = theme::anim_bool(ui.ctx(), xr.id.with("h"), xr.hovered(), 0.1);
                                if xh > 0.0 {
                                    ui.painter().circle_filled(x.center(), 15.0, theme::glass(0.12 * xh));
                                }
                                icon_at(ui, x.center(), icon::TRASH_2, 15.0, theme::lerp_color(theme::text_dim(), theme::text(), xh));
                                // On the press, and one per press: the next row's button slides
                                // under the held pointer.
                                if pick(&xr) && !app.forget_held {
                                    app.forget_held = true;
                                    // One still folding away is done.
                                    if let Some((t, _)) = app.forgetting.take() {
                                        app.suggestions.1.retain(|s| s.forget.as_deref() != Some(t.as_str()));
                                    }
                                    app.forgetting = Some((token.clone(), now));
                                    app.suggest_sel = None;
                                    app.suggest_round += 1;
                                    app.forgets_pending += 1;
                                    app.search_refocus = true;
                                    app.backend.request(crate::backend::Req::ForgetSearch(token));
                                }
                            }
                            if pick(&resp) {
                                app.suggestions = Default::default();
                                app.search_focused = false;
                                app.actions.push(Action::Go(Page::Search(term)));
                                break;
                            }
                        }
                        }
                        if let Some((t, _)) = app.forgetting.take_if(|(_, at)| now - *at >= theme::secs(0.18)) {
                            app.suggestions.1.retain(|s| s.forget.as_deref() != Some(t.as_str()));
                            // The rows below moved up: a pick made while it folded away would
                            // now be another one, maybe a song where it was a search.
                            app.suggest_sel = None;
                        }
                    });
                    // A press on the list that picked nothing (its scroll bar, say) isn't one
                    // outside the box either.
                    let last = ctx.memory(|m| m.area_rect(egui::Id::unique("suggestions")));
                    if app.search_focused && ui.input(|i| i.pointer.any_pressed() && i.pointer.press_origin().zip(last).is_some_and(|(p, r)| r.contains(p))) {
                        app.forget_held = true;
                        app.search_refocus = true;
                    }
                });
        });
}

/// Whether the dropdown has anything to show.
fn suggesting_any(app: &App) -> bool {
    !app.suggestions.1.is_empty() || !app.suggestions.2.is_empty() || link::parse(&app.search_text).is_some()
}

/// In place of suggestions, what Enter does with a link in the search box.
fn link_row(ui: &mut Ui, app: &mut App, link: Link) {
    let hint = crate::tr!("link-queue-hint");
    let item_radius = app.look().app.search_look.item_radius;
    let resp = match app.link_preview.as_ref().filter(|(l, _)| *l == link).map(|(_, song)| song.as_ref()) {
        Some(Ok(t)) if !(app.hide_explicit && t.explicit) => {
            let c = Card { title: t.title.clone(), subtitle: String::new(), thumbs: t.thumbs.clone(), cover_kind: Default::default(), target: Target::Song(t.clone()), round: false, links: Vec::new(), album: None };
            hit_row(ui, item_radius, &c, &format!("{} • {hint}", t.artist_line()), true)
        }
        // Not looked up yet, or nothing to show for it.
        preview => {
            let (glyph, label) = match &link {
                Link::Song { .. } | Link::Page(Target::Song(_)) => (icon::MUSIC, crate::tr!("link-play-song")),
                Link::Page(Target::Album(_)) => (icon::DISC_3, crate::tr!("link-open-album")),
                Link::Page(Target::Playlist(_) | Target::SmartSeries(_) | Target::AlbumList(_)) => (icon::LIST_MUSIC, crate::tr!("link-open-playlist")),
                Link::Page(Target::Artist(_)) => (icon::USER, crate::tr!("link-open-artist")),
                Link::Resolve(_) => (icon::LINK, crate::tr!("link-open")),
                Link::Jam(_) => (icon::USERS, crate::tr!("nav-listen-together")),
            };
            let line = matches!(link, Link::Song { .. }).then(|| preview.and_then(Result::err).map_or(hint, String::as_str));
            // With a line under it, as tall as with its song.
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), if line.is_some() { 56.0 } else { 40.0 }), Sense::click());
            ui.painter().rect_filled(r, item_radius, theme::glass(0.08));
            icon_at(ui, pos2(r.left() + 20.0, r.center().y), glyph, 15.0, theme::text_dim());
            let (x, width) = (r.left() + 42.0, r.width() - 52.0);
            text_at(ui, pos2(x, r.center().y - if line.is_some() { 19.0 } else { 9.0 }), label, theme::semibold(15.0), theme::text(), width);
            if let Some(line) = line {
                text_at(ui, pos2(x, r.center().y + 3.0), line, theme::regular(13.0), theme::text_dim(), width);
            }
            named(resp, label).on_hover_cursor(egui::CursorIcon::PointingHand)
        }
    };
    if pick(&resp) {
        app.search_focused = false;
        app.actions.push(Action::OpenLink(link, ui.input(|i| i.modifiers.shift)));
    }
}

/// Whether a row of the dropdown is picked: on the main button's press, not its click, as the
/// text box loses its focus (hiding this) on the release first. A right-click picks nothing.
fn pick(resp: &egui::Response) -> bool {
    resp.clicked() || (resp.is_pointer_button_down_on() && resp.ctx.input(|i| i.pointer.primary_down()))
}

/// A row of the dropdown: a card's art and title, with `line` under it.
fn hit_row(ui: &mut Ui, item_radius: f32, c: &Card, line: &str, lit: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::click());
    let resp = named(resp, &c.title).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.contains_pointer() || lit, 0.1);
    ui.painter().rect_filled(r, item_radius, theme::glass(0.08 * h));
    let art = Rect::from_center_size(pos2(r.left() + 30.0, r.center().y), Vec2::splat(40.0));
    let radius = if c.round { 20.0 } else { theme::thumb_radius().min(6.0) };
    paint_cover(ui, art, &c.thumbs, radius, 1.0);
    let x = art.right() + 12.0;
    let width = r.right() - x - 12.0;
    let explicit = matches!(&c.target, Target::Song(t) if t.explicit);
    widgets::title_at(ui, pos2(x, r.center().y - 19.0), &c.title, explicit, theme::semibold(14.5), theme::text(), width);
    text_at(ui, pos2(x, r.center().y + 2.0), line, theme::regular(13.0), theme::text_dim(), width);
    resp
}

/// Under the search terms, the songs, videos, artists and albums the typed words most
/// likely mean, with their art: a song or video plays, an artist or album opens. A right-click
/// opens the menu its card has.
fn suggested_hits(ui: &mut Ui, app: &mut App, follow: Option<usize>) -> bool {
    let hits = app.suggestions.2.clone();
    if hits.is_empty() {
        return false;
    }
    let sl = &app.look().app.search_look;
    let item_radius = sl.item_radius;
    let first = app.suggestions.1.len();
    let mut acted = None;
    let mut closed = false;
    for (j, c) in hits.into_iter().enumerate() {
        let is_song = matches!(&c.target, Target::Song(_));
        let (r, row_resp) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::hover());
        let quick_w = if is_song { 104.0 } else { 0.0 };
        let main_rect = Rect::from_min_max(r.min, pos2(r.right() - quick_w, r.bottom()));
        let resp = named(ui.interact(main_rect, ui.scope_id().with(("hit-main", j)), Sense::click()), &c.title)
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let lit = app.suggest_sel == Some(first + j) || row_resp.contains_pointer() || resp.contains_pointer();
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), lit, 0.1);
        ui.painter().rect_filled(r, item_radius, theme::glass(0.08 * h));
        let art = Rect::from_center_size(pos2(r.left() + 30.0, r.center().y), Vec2::splat(40.0));
        let radius = if c.round { 20.0 } else { theme::thumb_radius().min(6.0) };
        paint_cover(ui, art, &c.thumbs, radius, 1.0);
        let x = art.right() + 12.0;
        let width = (main_rect.right() - x - 10.0).max(40.0);
        let (disp_title, disp_sub) = match &c.target {
            Target::Song(t) => {
                let d = crate::display_meta::display_track(t);
                (d.title.clone(), d.artist_line())
            }
            _ => (c.title.clone(), hit_line(&c)),
        };
        let explicit = matches!(&c.target, Target::Song(t) if t.explicit);
        widgets::title_at(ui, pos2(x, r.center().y - 19.0), &disp_title, explicit, theme::semibold(14.5), theme::text(), width);
        text_at(ui, pos2(x, r.center().y + 2.0), &disp_sub, theme::regular(13.0), theme::text_dim(), width);

        // Quick inline buttons for direct song hits: Play, Play next, Add to queue!
        let mut quick_clicked = false;
        if let Target::Song(t) = &c.target {
            let cy = r.center().y;
            let bx = r.right() - 98.0;
            for (k, (glyph, tip, kind)) in [
                (icon::PLAY, crate::tr!("ui-play"), 0u8),
                (icon::SKIP_FORWARD, crate::tr!("player-play-next"), 1u8),
                (icon::LIST_MUSIC, crate::tr!("ui-add-queue"), 2u8),
            ]
            .into_iter()
            .enumerate()
            {
                let br = Rect::from_center_size(pos2(bx + k as f32 * 32.0 + 14.0, cy), Vec2::splat(28.0));
                let bresp = named(ui.interact(br, ui.scope_id().with(("hit-act", j, k)), Sense::click()), tip)
                    .on_hover_text(tip)
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if bresp.hovered() {
                    ui.painter().circle_filled(br.center(), 14.0, theme::glass(0.16));
                }
                icon_at(ui, br.center(), glyph, 14.5, if bresp.hovered() { theme::text() } else { theme::text_dim() });
                if pick(&bresp) {
                    quick_clicked = true;
                    match kind {
                        0 => {
                            app.suggestions = Default::default();
                            app.search_focused = false;
                            app.actions.push(Action::Play(vec![t.clone()], 0));
                            closed = true;
                        }
                        1 => {
                            app.actions.push(Action::PlayNext(t.clone()));
                            app.search_refocus = true;
                        }
                        _ => {
                            app.actions.push(Action::Enqueue(t.clone()));
                            app.search_refocus = true;
                        }
                    }
                    break;
                }
            }
        }
        if closed {
            break;
        }
        if follow == Some(first + j) {
            resp.scroll_to_me(None);
        }
        if !quick_clicked && pick(&resp) {
            app.suggestions = Default::default();
            app.search_focused = false;
            app.actions.push(Action::Open(c.target));
            closed = true;
            break;
        }
        let liked = matches!(&c.target, Target::Song(t) if app.liked.contains(&t.id));
        let behavior = if matches!(c.target, Target::Song(_)) { egui::PopupCloseBehavior::CloseOnClickOutside } else { egui::PopupCloseBehavior::CloseOnClick };
        let before = app.actions.len();
        app.search_menu |= widgets::right_click_menu(&resp).close_behavior(behavior).show(|ui| widgets::card_menu_contents(ui, &c, liked, None, &mut app.actions)).is_some();
        if app.actions.len() > before {
            acted = Some(app.actions[before..].iter().any(|a| matches!(a, Action::Open(_) | Action::Go(_) | Action::AddToPlaylist(_))));
        }
    }
    if !closed && first > 0 {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 9.0), Sense::hover());
        ui.painter().hline(r.x_range().shrink(12.0), r.center().y, egui::Stroke::new(1.0, theme::glass(0.08)));
    }
    match acted {
        Some(true) => {
            app.suggestions = Default::default();
            app.search_focused = false;
            app.search_menu = false;
            closed = true;
        }
        Some(false) => app.search_refocus = true,
        None => {}
    }
    closed
}

/// The line under a suggested row's title. Songs, videos and albums come with theirs
/// ("Song • Daft Punk • 401M plays"); an artist's gives only its audience.
fn hit_line(c: &crate::model::Card) -> String {
    match &c.target {
        Target::Artist(_) if c.subtitle.is_empty() || c.subtitle == "Artist" => crate::tr!("ui-artist").to_string(),
        Target::Artist(_) => format!("{} • {}", crate::tr!("ui-artist"), c.subtitle),
        _ => c.subtitle.clone(),
    }
}

/// A suggestion with what's typed in bold and the rest dimmed, as on music.youtube.com.
fn suggestion_text(ui: &Ui, pos: Pos2, text: &str, typed: &str, width: f32) {
    let n = text.chars().zip(typed.chars()).take_while(|(a, b)| a.to_lowercase().eq(b.to_lowercase())).count();
    let split = if n == typed.chars().count() { text.char_indices().nth(n).map_or(text.len(), |(i, _)| i) } else { 0 };
    let (bold, rest) = text.split_at(split);
    let mut job = egui::text::LayoutJob::default();
    job.append(bold, 0.0, egui::TextFormat { font_id: theme::semibold(15.0), color: theme::text(), ..Default::default() });
    job.append(rest, 0.0, egui::TextFormat { font_id: theme::regular(15.0), color: theme::text_dim(), ..Default::default() });
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(10.0));
    let g = ui.fonts_mut(|f| f.layout_job(job));
    widgets::galley_tipped(ui, pos, g, theme::text(), text);
}

// ------------------------------------------------------------------ player bar

/// Where the floating bar is in its panel, `slot`: narrower than it in some themes.
pub fn floating_rect(look: &crate::preset::Preset, slot: Rect) -> Rect {
    match look.chrome.bar_max_px {
        Some(w) if slot.width() > w => Rect::from_center_size(slot.center(), vec2(w, slot.height())),
        _ => slot,
    }
}

/// The floating bar, over the page. `slot`: its panel.
pub fn floating_bar(app: &mut App, ui: &mut Ui, slot: Rect, now: f64) {
    let look = app.look();
    let r = floating_rect(look, slot);
    let radius = look.chrome.bar_radius.min(r.height() / 2.0);
    // Takes the pointer from the page under it, also between the buttons.
    ui.interact(r, ui.scope_id().with("bar-back"), Sense::click());
    let [sy, sb, sa] = look.chrome.bar_shadow.unwrap_or([0.0, 24.0, 0.45]);
    widgets::soft_shadow(ui, r.translate(vec2(0.0, sy)), radius, sb, sa);
    let bar_alpha = look.app.bar_alpha.clamp(0.0, 1.0);
    let glass = look.app.glass.bar.filter(|_| crate::shader::glass_ready() && !theme::light());
    if let Some(g) = glass {
        crate::shader::frost(ui.painter(), r, crate::shader::Frost { look: g, radius, opacity: 1.0, fade: 0.0 });
    }
    // With no real blur: the art's colour through it, what a blur of the page would show.
    let fill = if glass.is_some() { bar_fill(look, bar_alpha) } else { bar_fill(look, (bar_alpha + 0.07).min(1.0)) };
    let fill = match look.chrome.bar_np_alpha.filter(|_| app.np_open) {
        Some(a) => theme::shade(a),
        None => fill,
    };
    ui.painter().rect_filled(r, radius, fill);
    let edge = look.chrome.bar_border_alpha.unwrap_or(if look.app.bar_border { 0.14 } else { 0.08 });
    if !(look.chrome.bar_np_no_edge && app.np_open) {
        let c = crate::preset::hex(&look.chrome.bar_edge_color).map_or(theme::glass(edge), |c| theme::with_alpha(c, edge));
        ui.painter().rect_stroke(r, radius, egui::Stroke::new(1.0, c), egui::StrokeKind::Inside);
    }
    let mut bar = ui.new_child(egui::UiBuilder::new().max_rect(r));
    bar.set_clip_rect(r);
    player_bar(app, &mut bar, now);
}

/// What's off normal, as the tooltip lists it: "1.25×", "+2 semitones", "Reverb 40%".
fn tempo_parts(speed: f32, transpose: i32, reverb: u8) -> impl Iterator<Item = String> {
    use super::pages as p;
    [
        ((speed - 1.0).abs() > 0.001).then(|| p::times(speed)),
        (transpose != 0).then(|| crate::tr!("player-pitch-semitones", pitch = p::semitones(transpose), count = transpose.abs())),
        (reverb > 0).then(|| crate::tr!("player-reverb-amount", percent = reverb)),
    ].into_iter().flatten()
}

/// The player bar's speed button: an icon, lit (with the dot under it) when the speed,
/// pitch or reverb isn't normal, and its tooltip says what's set. Opens sliders for them.
fn tempo_button(app: &mut App, ui: &mut Ui, r: Rect, size: f32, rest: f32, accent: Color32, dot_floor: f32) {
    let jam = app.jam.active();
    let changed = !jam && app.tempo_changed();
    let name = crate::tr!("settings-playback-speed");
    let resp = named(ui.interact(r, ui.scope_id().with("tempo"), Sense::click()), name)
        .on_hover_ui(|ui| {
            if changed {
                let details = tempo_parts(app.speed, app.transpose, app.reverb).collect::<Vec<_>>().join(" · ");
                ui.label(crate::tr!("player-speed-pitch-details", name = name, details = details));
            } else {
                ui.label(name);
            }
        })
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    if h > 0.0 {
        ui.painter().rect_filled(r, r.height() / 2.0, theme::glass(0.10 * h));
    }
    widgets::focus_ring(ui, &resp, r, r.height() / 2.0);
    let color = theme::with_alpha(if changed { theme::text() } else { theme::lerp_color(theme::text_dim(), theme::text(), h) }, rest);
    super::vector::lucide(ui, super::vector::SLIDERS_HORIZONTAL, r.center(), size, color);
    if changed {
        ui.painter().circle_filled(pos2(r.center().x, (r.bottom() + 3.0).min(dot_floor)), 2.0, accent);
    }
    // A small card over the button: the speed, the transpose and the reverb, each a slider.
    let popup = widgets::menu_popup(&resp).align(egui::RectAlign::TOP_END).align_alternatives(&[egui::RectAlign::BOTTOM_END]);
    popup.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        use super::pages as p;
        use crate::audio::tempo::{MAX_SEMITONES, MAX_SPEED, MIN_SPEED};
        widgets::menu_body(ui, 248.0);
        let pad = 10.0;
        ui.add_space(6.0);
        if jam {
            ui.horizontal(|ui| {
                ui.add_space(pad);
                ui.add(egui::Label::new(egui::RichText::new(p::tempo_in_jam()).font(theme::regular(12.5)).color(theme::text_dim())).wrap());
            });
            ui.add_space(6.0);
        }
        ui.add_enabled_ui(!jam, |ui| {
            tempo_slider(ui, crate::tr!("settings-speed"), &p::times(if jam { 1.0 } else { app.speed }), &mut app.speed, (MIN_SPEED, MAX_SPEED, 0.05), 1.0);
            ui.horizontal(|ui| {
                ui.add_space(pad);
                ui.label(egui::RichText::new(crate::tr!("settings-keep-pitch")).font(theme::semibold(13.5)).color(theme::text()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(pad);
                    p::toggle(ui, &mut app.keep_pitch, crate::tr!("settings-keep-pitch"));
                });
            });
            ui.add_space(4.0);
            let mut transpose = app.transpose as f32;
            let max = MAX_SEMITONES as f32;
            tempo_slider(ui, crate::tr!("settings-transpose"), &p::semitones(app.transpose), &mut transpose, (-max, max, 1.0), 0.0);
            app.transpose = transpose.round() as i32;
            let mut reverb = app.reverb as f32;
            tempo_slider(ui, crate::tr!("settings-reverb"), &p::reverb_amount(app.reverb), &mut reverb, (0.0, 100.0, 5.0), 0.0);
            app.reverb = reverb.round() as u8;
            // The room sizes share the sliders' width.
            ui.horizontal(|ui| {
                ui.add_space(pad);
                let rooms = crate::audio::reverb::RoomSize::ALL;
                let gap = 6.0;
                ui.spacing_mut().item_spacing.x = gap;
                let each = (ui.available_width() - pad - gap * (rooms.len() - 1) as f32) / rooms.len() as f32;
                for room in rooms {
                    if widgets::chip_at_least(ui, room.label(), room == app.reverb_room, each).clicked() {
                        app.reverb_room = room;
                    }
                }
            });
            ui.add_space(4.0);
            // Always there, so the card keeps its size while the sliders move.
            widgets::menu_divider(ui);
            let normal = !app.tempo_changed();
            ui.add_enabled_ui(!normal, |ui| {
                if normal {
                    ui.multiply_opacity(0.4);
                }
                if widgets::menu_action(ui, Some(icon::HISTORY), crate::tr!("ui-back-normal")) {
                    (app.speed, app.transpose, app.reverb) = (1.0, 0, 0);
                }
            });
        });
        ui.add_space(4.0);
    });
}

/// One of the speed card's sliders: its name and value over it.
fn tempo_slider(ui: &mut Ui, name: &str, value: &str, v: &mut f32, range: (f32, f32, f32), home: f32) {
    let pad = 10.0;
    ui.horizontal(|ui| {
        ui.add_space(pad);
        ui.label(egui::RichText::new(name).font(theme::semibold(13.5)).color(theme::text()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(pad);
            ui.label(egui::RichText::new(value).font(theme::regular(13.0)).color(theme::text_dim()));
        });
    });
    ui.horizontal(|ui| {
        ui.add_space(pad - 8.0);
        super::pages::slider_track(ui, v, range, Some(home), ui.available_width() - pad + 8.0, name);
    });
}

/// How far above the player bar's progress line, along its top edge, a press still grabs it.
const SEEK_LIP: f32 = 6.0;

/// The player bar's grid, the same whether a song or a station is on it.
pub(super) struct BarGrid {
    /// Inside the bar's padding.
    pub row: Rect,
    pub cy: f32,
    /// The cover's side.
    pub art_side: f32,
    /// Stock YouTube Music's order: the transport on the left, the song in the middle.
    pub song_middle: bool,
    /// The transport's middle, before the time moves it up or down.
    pub transport: Pos2,
}

pub(super) fn bar_grid(chrome: &crate::preset::Chrome, full: Rect) -> BarGrid {
    let [pad_x, pad_top] = chrome.bar_pad.unwrap_or([16.0, 6.0]);
    let row = Rect::from_min_max(pos2(full.left() + pad_x, full.top() + pad_top), pos2(full.right() - pad_x, full.bottom()));
    let cy = row.center().y;
    let song_middle = chrome.bar_layout == crate::preset::BarLayout::SongMiddle;
    let x = if song_middle { row.left() + 130.0 } else { row.center().x };
    BarGrid {
        row,
        cy,
        art_side: chrome.thumb_px.unwrap_or(full.height() - 26.0).clamp(28.0, 64.0),
        song_middle,
        transport: pos2(x + chrome.transport_shift + chrome.transport_shift_frac * full.width(), cy),
    }
}

const RIGHT_BUTTON_STEP: f32 = 40.0;
const MIN_RIGHT_BUTTON_STEP: f32 = 23.0;
const COMPACT_VOLUME_ROOM: f32 = 36.0;
const FULL_VOLUME_ROOM: f32 = 140.0;

fn transport_outer(tight: bool) -> f32 {
    if tight { 108.0 } else { 124.0 }
}

fn transport_extent(chrome: &crate::preset::Chrome, tight: bool) -> f32 {
    transport_outer(tight) * chrome.transport_gap.clamp(0.7, 1.5)
        + (18.0 * chrome.icon_scale.clamp(0.75, 1.5) * chrome.transport_scale.clamp(0.75, 1.5) + 16.0) / 2.0
}

fn right_button_count(modes: u8, tempo: bool) -> f32 {
    // Now playing, More, output (on macOS, Devices: the paired iPhone, in the same slot),
    // queue and lyrics; then one for each mode that's on (DJ mixing, a jam) and the
    // optional speed button.
    (5 + modes + u8::from(tempo)) as f32
}

/// Past its icon, the room a name takes on one of the bar's right-hand buttons.
const BAR_NAME_PAD: f32 = 8.0;
/// The room for the line between the named buttons and the icons after them.
const BAR_RULE_W: f32 = 9.0;
/// The room for the cross on a mode that a click turns off.
const BAR_MODE_CLOSE_W: f32 = 16.0;

fn bar_name_font() -> egui::FontId {
    theme::semibold(13.0)
}

fn bar_name_w(ui: &Ui, name: &str) -> f32 {
    ui.painter().layout_no_wrap(name.to_owned(), bar_name_font(), Color32::PLACEHOLDER).size().x + BAR_NAME_PAD
}

/// The song bar's right-hand buttons, laid from its right edge leftward: `x` is where the
/// next one ends.
struct RightButtons {
    x: f32,
    cy: f32,
    step: f32,
    size: f32,
    rest: f32,
    accent: Color32,
    dot_floor: f32,
}

impl RightButtons {
    /// The next slot, `extra` wider than an icon's.
    fn slot(&mut self, extra: f32) -> Rect {
        let right = self.x - self.step / 2.0 + 2.0 + self.size / 2.0 + 8.0;
        self.x -= self.step + extra;
        Rect::from_min_max(pos2(right - self.size - 16.0 - extra, self.cy - self.size / 2.0 - 8.0), pos2(right, self.cy + self.size / 2.0 + 8.0))
    }

    fn dot(&self, ui: &Ui, x: f32) {
        ui.painter().circle_filled(pos2(x, (self.cy + self.size / 2.0 + 11.0).min(self.dot_floor)), 2.0, self.accent);
    }

    /// An icon alone, lit with a dot under it when `active`.
    fn icon(&mut self, ui: &mut Ui, glyph: char, name: &str, active: bool) -> egui::Response {
        let r = self.slot(0.0);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
        child.multiply_opacity(self.rest);
        let resp = icon_button(&mut child, glyph, self.size, name, active);
        if active {
            self.dot(ui, r.center().x);
        }
        resp
    }

    /// An icon with what it opens named beside it (`label`), where the bar has the room.
    fn named(&mut self, ui: &mut Ui, glyph: char, label: Option<&str>, name: &str, active: bool) -> egui::Response {
        let Some(label) = label else { return self.icon(ui, glyph, name, active) };
        let r = self.slot(bar_name_w(ui, label));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
        child.multiply_opacity(self.rest);
        let resp = named(child.allocate_rect(r, Sense::click()), name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
        let c = &crate::preset::active().app.controls;
        if h > 0.0 {
            child.painter().rect_filled(r, r.height() / 2.0, theme::glass(0.10 * h));
        }
        widgets::focus_ring(&child, &resp, r, r.height() / 2.0);
        let color = if active { theme::text() } else { theme::lerp_color(theme::with_alpha(theme::text_dim(), c.idle_alpha.clamp(0.5, 1.0)), theme::text(), h) };
        let icon_x = r.left() + r.height() / 2.0;
        icon_at(&child, pos2(icon_x, self.cy), glyph, self.size, color);
        child.painter().text(pos2(icon_x + self.size / 2.0 + 5.0, self.cy), Align2::LEFT_CENTER, label, bar_name_font(), color);
        if active {
            self.dot(ui, r.center().x);
        }
        resp
    }

    /// A mode that's on, tinted in the accent: its icon alone, or with its name (`label`)
    /// where the bar has the room, and a cross when a click turns it off (`closes`).
    fn mode(&mut self, ui: &mut Ui, glyph: char, label: Option<&str>, name: &str, closes: bool) -> egui::Response {
        let extra = label.map_or(0.0, |l| bar_name_w(ui, l) + if closes { BAR_MODE_CLOSE_W } else { 0.0 });
        let r = self.slot(extra).shrink2(vec2(0.0, 2.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
        child.multiply_opacity(self.rest);
        let resp = named(child.allocate_rect(r, Sense::click()), name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
        child.painter().rect_filled(r, r.height() / 2.0, theme::with_alpha(self.accent, 0.22 + 0.10 * h));
        widgets::focus_ring(&child, &resp, r, r.height() / 2.0);
        let size = self.size - 2.0;
        let icon_x = if label.is_some() { r.left() + r.height() / 2.0 + 2.0 } else { r.center().x };
        icon_at(&child, pos2(icon_x, self.cy), glyph, size, theme::text());
        if let Some(label) = label {
            child.painter().text(pos2(icon_x + size / 2.0 + 5.0, self.cy), Align2::LEFT_CENTER, label, bar_name_font(), theme::text());
            if closes {
                icon_at(&child, pos2(r.right() - 15.0, self.cy), icon::X, 12.0, theme::lerp_color(theme::text_dim(), theme::text(), h));
            }
        }
        resp
    }

    /// The line between the named buttons and the icons after them.
    fn rule(&mut self, ui: &Ui) {
        self.x -= BAR_RULE_W;
        let x = self.x + BAR_RULE_W / 2.0 + 2.0;
        ui.painter().vline(x, self.cy - 10.0..=self.cy + 10.0, egui::Stroke::new(1.0, theme::glass(0.14 * self.rest)));
    }
}

/// Listen together's name on its button: how many are listening, while a session is on.
fn jam_label(app: &App) -> String {
    match app.jam.member_count() {
        n if app.jam.active() && n > 0 => crate::tr!("jam-listening-count", count = n),
        _ => crate::tr!("nav-listen-together").to_owned(),
    }
}

/// Listen together's button on the radio's bar and the remote one, centred at `at`, as on
/// the song player's: lit while a session is on; a click opens it.
pub(super) fn jam_button(app: &mut App, ui: &mut Ui, at: Pos2, dot_floor: f32) {
    let active = app.jam.active();
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_center_size(at, Vec2::splat(34.0))));
    c.multiply_opacity(app.look().chrome.icon_alpha.clamp(0.5, 1.0));
    let resp = icon_button(&mut c, icon::USERS, 18.0, &jam_label(app), active);
    if active {
        ui.painter().circle_filled(pos2(resp.rect.center().x, (resp.rect.bottom() + 2.0).min(dot_floor)), 2.0, app.accent_color());
    }
    if resp.clicked() {
        app.actions.push(Action::Go(Page::Jam));
    }
}

/// The time's widths in the song bar: its click target's, the widest it gets, wherever it
/// goes; and the room it takes from the volume's side, only where it goes there.
#[derive(Debug, PartialEq)]
struct TimeWidths {
    target: f32,
    room: f32,
}

fn time_widths(at: crate::preset::TimeAt, widest: f32) -> TimeWidths {
    TimeWidths { target: widest, room: if at == crate::preset::TimeAt::Right { widest } else { 0.0 } }
}

#[derive(Debug, PartialEq)]
struct SongBarRoom {
    right_step: f32,
    tight: bool,
    compact_vol: bool,
    time_fits: bool,
}

fn song_bar_room(chrome: &crate::preset::Chrome, grid: &BarGrid, right_count: f32, song_end: f32, time_w: f32) -> SongBarRoom {
    let end = |tight| (grid.transport.x + transport_extent(chrome, tight)).max(song_end);
    let ideal_right = grid.row.right() - RIGHT_BUTTON_STEP * right_count;
    let tight = ideal_right - end(false) < FULL_VOLUME_ROOM + time_w;
    // Hide the time before squeezing the buttons; only squeeze them to make room for
    // the compact volume icon and the rest of the transport on the narrowest bars.
    let right_step = ((grid.row.right() - end(tight) - COMPACT_VOLUME_ROOM) / right_count)
        .clamp(MIN_RIGHT_BUTTON_STEP, RIGHT_BUTTON_STEP);
    let free = grid.row.right() - right_step * right_count - end(tight);
    let compact_vol = free < FULL_VOLUME_ROOM + time_w || chrome.volume_on_hover || chrome.hide_volume;
    let time_fits = free >= if compact_vol { COMPACT_VOLUME_ROOM } else { FULL_VOLUME_ROOM } + time_w;
    SongBarRoom { right_step, tight, compact_vol, time_fits }
}

fn song_title_width(grid: &BarGrid, room: f32) -> f32 {
    (grid.row.width() * 0.3 - 110.0).max(80.0).min(room).max(10.0)
}

/// The artwork center, title start, and room for the title with the song in the middle.
fn song_bar_place(chrome: &crate::preset::Chrome, grid: &BarGrid, song_text: f32, dislike: bool, right_count: f32) -> (f32, f32, f32) {
    let row = grid.row;
    let half_art = grid.art_side / 2.0;
    let tail = if dislike { 116.0 } else { 80.0 };
    let title_offset = half_art + 14.0 + chrome.disc_secs.map_or(0.0, |_| grid.art_side * 0.46);
    let limit = |step| row.right() - step * right_count - COMPACT_VOLUME_ROOM - tail;
    let art = if grid.song_middle {
        let desired = row.center().x - (title_offset + song_text.min(song_title_width(grid, f32::INFINITY)) + tail - half_art) / 2.0;
        let min = row.left() + if dislike { 290.0 } else { 300.0 };
        desired.max(min)
            .min(limit(RIGHT_BUTTON_STEP) - title_offset - 10.0)
            .max(grid.transport.x + transport_extent(chrome, false) + half_art + 4.0)
    } else {
        row.left() + 30.0
    };
    let title = art + title_offset;
    // Trim a long song title before making the buttons any smaller than necessary.
    let room = (limit(RIGHT_BUTTON_STEP) - title).max(40.0).min(limit(MIN_RIGHT_BUTTON_STEP) - title);
    (art, title, room)
}

/// One of the transport's buttons, round `at`; lit (with a dot under it) when `active`.
#[allow(clippy::too_many_arguments)]
pub(super) fn transport_button(ui: &mut Ui, chrome: &crate::preset::Chrome, at: Pos2, glyph: char, name: &str, active: bool, size: f32, accent: Color32, dot_floor: f32) -> bool {
    let size = size * chrome.icon_scale.clamp(0.75, 1.5) * chrome.transport_scale.clamp(0.75, 1.5);
    let r = Rect::from_center_size(at, Vec2::splat(size + 16.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
    if matches!(glyph, icon::SKIP_BACK | icon::SKIP_FORWARD) {
        child.multiply_opacity(chrome.side_alpha.clamp(0.5, 1.0));
    }
    let resp = icon_button(&mut child, glyph, size, name, active);
    if active {
        ui.painter().circle_filled(pos2(r.center().x, (r.bottom() + 2.0).min(dot_floor)), 2.0, accent);
    }
    resp.clicked()
}

/// The bar's Play button, as the theme draws it: a pause while `playing`, a spinner while
/// `buffering`. No wider than `fit`.
pub(super) fn play_button(app: &App, ui: &mut Ui, center: Pos2, playing: bool, buffering: bool, now: f64, fit: f32) -> egui::Response {
    let play_size = app.look().chrome.play_scale.clamp(0.8, 1.5).min(fit / 46.0);
    let pr = Rect::from_center_size(center, Vec2::splat(46.0 * play_size));
    let presp = ui.interact(pr, ui.scope_id().with("play"), Sense::click());
    let presp = named(presp, if playing { crate::tr!("ui-pause") } else { crate::tr!("ui-play") }).on_hover_cursor(egui::CursorIcon::PointingHand);
    let ph = theme::anim_bool(ui.ctx(), presp.id.with("h"), presp.hovered(), 0.15);
    let controls = &app.look().app.controls;
    let scale = play_size * if presp.is_pointer_button_down_on() { 0.92 } else { 1.0 + (controls.play_hover_scale - 1.0) * ph };
    use crate::preset::PlayButton;
    let kind = if app.look().app.accent_controls || app.accent_controls { PlayButton::Accent } else { app.look().chrome.play_button };
    let glyph = match kind {
        PlayButton::Disc => {
            let rest = if theme::light() { theme::text() } else { Color32::WHITE };
            ui.painter().circle_filled(center, 23.0 * scale, rest);
            theme::on_text()
        }
        PlayButton::Bare => {
            ui.painter().circle_filled(center, 23.0 * scale, theme::glass(0.1 * ph));
            theme::text()
        }
        PlayButton::Ghost => {
            ui.painter().circle_filled(center, 23.0 * scale, theme::glass(0.1 + 0.05 * ph));
            ui.painter().circle_stroke(center, 23.0 * scale, egui::Stroke::new(1.0, theme::glass(0.2)));
            theme::text()
        }
        PlayButton::Accent => {
            let a = app.accent_color();
            ui.painter().circle_filled(center, 23.0 * scale, a);
            theme::on_fill(a)
        }
    };
    let morph = theme::anim_bool(ui.ctx(), "play-morph", playing || buffering, 0.18);
    if buffering {
        let a = now as f32 * 6.0;
        ui.painter().add(egui::Shape::Path(egui::epaint::PathShape::line(
            (0..20).map(|i| {
                let t = a + i as f32 * 0.22;
                center + vec2(t.cos(), t.sin()) * 9.0
            })
            .collect(),
            egui::epaint::PathStroke::new(2.5, glyph),
        )));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    } else if morph > 0.5 {
        widgets::pause_bars(ui, center, 8.0 * (2.0 * morph - 1.0).max(0.4), glyph);
    } else {
        widgets::play_triangle(ui, center, 8.5 * (1.0 - 2.0 * morph).max(0.4), glyph);
    }
    presp
}

pub fn player_bar(app: &mut App, ui: &mut Ui, now: f64) {
    let full = ui.max_rect();
    // A station on: the bar is the radio's (see `radio::bar`).
    let remote = super::handoff::remote_on_bar(app).cloned();
    let radio = super::radio::on_bar(app);
    if radio.is_none() && remote.is_none() {
        // A click on the bar's empty space opens Now playing, or closes it, as on the website.
        // Registered first, so everything on the bar keeps its own clicks.
        if ui.interact(full, ui.scope_id().with("bar-np"), Sense::click()).clicked() {
            app.actions.push(Action::OpenNowPlaying(!app.np_open));
        }
        // A finger swiping up the bar opens it too, and down closes it.
        super::bar_swipe::swipe(app, ui.ctx(), full, "bar", None);
    }
    // A floating bar is rounded: keep the progress line clear of its corners.
    let look = app.look();
    let inset = if look.chrome.player_bar == crate::preset::PlayerBar::Floating { look.chrome.bar_radius.min(full.height() / 2.0) } else { 0.0 };
    let inset = inset.max(look.chrome.progress_inset);
    let track_rect = full.shrink2(vec2(inset, 0.0));
    let (progress_px, progress_r, progress_thumb) = (look.chrome.progress_px, look.chrome.progress_radius, look.chrome.progress_thumb);
    let at_bottom = look.chrome.progress_at == crate::preset::ProgressAt::Bottom;
    let progress_color = crate::preset::paint(&look.chrome.progress_color, app.accent_color());
    let progress_color = if look.chrome.progress_color == "white" { theme::text() } else { progress_color };
    // A fill meant for a dark bar has to show on a light one: at least 3:1 on its track.
    let progress_track = theme::over(theme::glass(look.chrome.progress_track), theme::bg());
    let readable = |c: Color32| if theme::light() { theme::deepen(c, progress_track, 3.0) } else { c };
    let progress_color = theme::with_alpha(readable(progress_color), look.chrome.progress_alpha);
    let chrome = &look.chrome;
    if chrome.bar_tint.len() >= 2 && chrome.bar_tint_alpha > 0.0 && !theme::light() {
        let stops = chrome.bar_tint.len();
        for i in 0..stops - 1 {
            let at = |k: usize| theme::with_alpha(crate::preset::paint(&chrome.bar_tint[k], app.accent_color()), chrome.bar_tint_alpha);
            let seg = Rect::from_min_max(pos2(egui::lerp(full.x_range(), i as f32 / (stops - 1) as f32), full.top()), pos2(egui::lerp(full.x_range(), (i + 1) as f32 / (stops - 1) as f32), full.bottom()));
            hgradient(ui.painter(), seg, at(i), at(i + 1));
        }
    }
    if chrome.player_bar != crate::preset::PlayerBar::Floating {
        if chrome.bar_edge_top && chrome.bar_border_alpha.is_some() && (chrome.bar_np_border || !app.np_open) {
            let a = chrome.bar_border_alpha.unwrap_or(0.1);
            let c = crate::preset::hex(&chrome.bar_edge_color).map_or(theme::glass(a), |c| theme::with_alpha(c, a));
            ui.painter().hline(full.x_range(), full.top() + 0.5, egui::Stroke::new(1.0, c));
        }
        if let Some([px, a]) = chrome.bar_docked_shadow.filter(|_| !app.np_open) {
            let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Middle, egui::Id::unique("bar-shadow")));
            vgradient(&p, Rect::from_min_max(pos2(full.left(), full.top() - px), pos2(full.right(), full.top())), Color32::TRANSPARENT, theme::shade(a));
        }
    }
    if let Some(state) = remote {
        return super::handoff::remote_bar(app, ui, &state, now);
    }
    if let Some(snap) = radio {
        return super::radio::bar(app, ui, &snap, now);
    }
    let status = app.audio.status.clone();
    let track = app.current().map(crate::display_meta::display_track);
    let playing = app.playing();
    let total = status
        .duration()
        .map(|d| d.as_secs_f32())
        .or(track.as_ref().and_then(|t| t.duration).map(|d| d as f32))
        .unwrap_or(0.0);
    let pos = app.seek_drag.unwrap_or(status.position_smooth().as_secs_f32()).min(total.max(0.0));

    // The cover showing through the bar while now playing is closed, under the progress line.
    // Its blurred colours: the picture itself, stretched across a thin bar, is an unreadable crop.
    if chrome.bar_cover_alpha > 0.0
        && !app.np_open
        && track.is_some()
        && let Some(bg) = app.bg.as_ref()
    {
        let b = &look.background;
        let screen = ui.ctx().content_rect();
        bg.paint(&ui.painter().with_clip_rect(full), screen, crate::shader::Params { time: 0.0, blend: 1.0, intensity: 0.0, saturation: b.saturation, dim: chrome.bar_cover_alpha, scale: b.scale, contrast: 1.0, dither: b.dither, rotate: 0.0, alpha: 1.0 });
    }

    // Progress line along the top edge; thickens with a knob on hover.
    let above = look.chrome.progress_at == crate::preset::ProgressAt::AboveTransport;
    // Over the transport, as wide as a third of the bar.
    let track_rect = if above { Rect::from_center_size(pos2(full.center().x + look.chrome.transport_shift + look.chrome.transport_shift_frac * full.width(), track_rect.center().y), vec2(look.chrome.progress_width_frac.map_or((full.width() * 0.34).clamp(220.0, 520.0), |f| (full.width() * f).max(160.0)), track_rect.height())) } else { track_rect };
    // The time sits over the line, the line coming down to make room.
    let time_over = above && look.chrome.time_at == crate::preset::TimeAt::AboveProgress;
    let edge_y = if time_over { track_rect.top() + 24.0 } else if above { track_rect.top() + 7.0 } else if at_bottom { track_rect.bottom() - progress_px } else { track_rect.top() };
    // The bar's clip would cut a target centred on a line along its edge: those grow inward.
    let bar_hit = if above {
        Rect::from_min_size(pos2(track_rect.left(), edge_y - 6.0), vec2(track_rect.width(), 14.0))
    } else if at_bottom {
        Rect::from_min_max(pos2(track_rect.left(), full.bottom() - 14.0), pos2(track_rect.right(), full.bottom()))
    } else {
        Rect::from_min_size(pos2(track_rect.left(), edge_y), vec2(track_rect.width(), 14.0))
    };
    let resp = ui.interact(bar_hit, ui.scope_id().with("progress"), Sense::click_and_drag());
    let resp = if total > 0.0 { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
    resp.widget_info(|| egui::WidgetInfo::slider(total > 0.0, pos as f64, crate::tr!("ui-seek")));
    // Right-click: A-B repeat, from or to the point clicked.
    super::ab_loop::loop_menu(app, ui, &resp, track_rect, total, pos);
    // A knob shown all the time sticks out of the bar, past the clip that cuts the line's
    // target: it gets a target of its own, above now playing and under menus. Not where the
    // narrow window's queue floats over it.
    let knob_at = pos2(track_rect.left() + track_rect.width() * if total > 0.0 { pos / total } else { 0.0 }, edge_y + progress_px / 2.0);
    let knob_rect = Rect::from_center_size(knob_at, chrome.progress_thumb_pill.map_or(Vec2::splat(2.0 * chrome.progress_thumb_px), |[w, h]| vec2(w, h)));
    let always = progress_thumb && app.seek_knob_always && total > 0.0 && !app.queue_float.is_some_and(|q| q.intersects(knob_rect));
    let knob_resp = always.then(|| {
        let knob = egui::Area::new(ui.scope_id().with("seek-knob-hit")).order(egui::Order::Middle).constrain(false).fixed_pos(knob_rect.min).show(ui.ctx(), |ui| ui.allocate_rect(knob_rect, Sense::click_and_drag()));
        ui.ctx().move_to_top(knob.response.layer_id);
        knob.inner.on_hover_cursor(egui::CursorIcon::PointingHand)
    });
    // A line along the bar's top edge can be grabbed from a little above it too, over the
    // page: aimed at, a thin line is easy to miss on that side. Its own target, as the knob's.
    // Neither is kept on screen: egui would move the area up to fit its first guess at a size,
    // and it would go on covering the page that far above (see `widgets::pointer_on`).
    let lip = Rect::from_min_max(pos2(track_rect.left(), edge_y - SEEK_LIP), pos2(track_rect.right(), edge_y));
    let lip_resp = (!above && !at_bottom && total > 0.0).then(|| {
        let area = egui::Area::new(ui.scope_id().with("seek-lip-hit")).order(egui::Order::Middle).constrain(false).fixed_pos(lip.min).show(ui.ctx(), |ui| ui.allocate_rect(lip, Sense::click_and_drag()));
        // Kept above what can be over the page there, or it would take the press: now playing
        // (the bar has a layer of its own over it then, kept above the sheet), or the narrow
        // window's floating queue, whose bottom edge is empty padding above the bar.
        if ui.layer_id().order == egui::Order::Middle {
            ui.ctx().set_sublayer(super::nowplaying::layer(), area.response.layer_id);
        } else if app.queue_float.is_some() {
            ui.ctx().set_sublayer(super::queue_float_layer(), area.response.layer_id);
        }
        area.inner.on_hover_cursor(egui::CursorIcon::PointingHand)
    });
    // The targets on their layers, as one.
    let any = |f: fn(&egui::Response) -> bool| f(&resp) || knob_resp.as_ref().is_some_and(f) || lip_resp.as_ref().is_some_and(f);
    let at = |f: fn(&egui::Response) -> Option<egui::Pos2>| f(&resp).or_else(|| knob_resp.as_ref().and_then(f)).or_else(|| lip_resp.as_ref().and_then(f));
    // Pointed at, the wheel seeks (see `seek_wheel`).
    app.seek_wheel.hover(&resp);
    if let Some(k) = &knob_resp {
        app.seek_wheel.hover(k);
        // Right on the knob, the same menu as on the line.
        super::ab_loop::loop_menu(app, ui, k, track_rect, total, pos);
    }
    if let Some(l) = &lip_resp {
        app.seek_wheel.hover(l);
        super::ab_loop::loop_menu(app, ui, l, track_rect, total, pos);
    }
    let h = theme::anim_bool(ui.ctx(), "progress-h", any(egui::Response::hovered) || any(egui::Response::dragged), 0.15);
    let thick = progress_px + if progress_thumb { 2.0 * h } else { 0.0 };
    // Along the bottom edge it thickens upward, staying inside the bar.
    let line_y = if at_bottom { edge_y - (thick - progress_px) } else { edge_y };
    let line = Rect::from_min_size(pos2(track_rect.left(), line_y), vec2(track_rect.width(), thick));
    ui.painter().rect_filled(line, progress_r, theme::glass(chrome.progress_track));
    let frac = if total > 0.0 { pos / total } else { 0.0 };
    let filled = Rect::from_min_size(line.min, vec2(line.width() * frac, thick));
    if app.retro {
        for (n, color) in [Color32::from_rgb(255,48,84), Color32::from_rgb(255,120,45),Color32::from_rgb(255,203,64)].into_iter().enumerate() {
            let y = filled.center().y + (n as f32 - 1.) * 2.;
            ui.painter().hline(filled.x_range(), y, egui::Stroke::new(1.45, color));
        }
    } else if chrome.progress_gradient.len() >= 2 {
        // Stops along the whole bar, cut off at the position: four vertices a stop.
        let stops = chrome.progress_gradient.len();
        let at = |i: usize| readable(crate::preset::paint(&chrome.progress_gradient[i], app.accent_color()));
        for i in 0..stops - 1 {
            let (a, b) = (i as f32 / (stops - 1) as f32, (i + 1) as f32 / (stops - 1) as f32);
            if a >= frac {
                break;
            }
            let end = b.min(frac);
            let seg = Rect::from_min_max(pos2(line.left() + line.width() * a, line.top()), pos2(line.left() + line.width() * end, line.bottom()));
            hgradient(ui.painter(), seg, at(i), theme::lerp_color(at(i), at(i + 1), (end - a) / (b - a)));
        }
    } else {
        ui.painter().rect_filled(filled, progress_r, progress_color);
    }
    super::ab_loop::paint_loop(app, ui, line, total, pos, progress_r, theme::text());
    super::dj::mix_marker(app, ui, line, total);
    if (h > 0.0 || always) && total > 0.0 {
        if progress_thumb {
            // It sticks out above the bar, over now playing (a higher layer than the bar), so
            // it goes on a layer above both and outside the bar's clip, still under menus.
            let over = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Middle, ui.scope_id().with("seek-knob")));
            let k = if always { 1.0 } else { h };
            let knob = pos2(filled.right(), line.center().y);
            // A knob colour of the theme's own is for a dark bar: on a light one the knob is
            // white with a hairline round it, as Windows' light sliders.
            let edge = (theme::light() && crate::preset::hex(&chrome.progress_thumb_color).is_some()).then(|| egui::Stroke::new(1.0, theme::shade(0.15)));
            let knob_c = match edge {
                Some(_) => Color32::WHITE,
                None if chrome.progress_thumb_color.is_empty() => progress_color,
                None => crate::preset::paint(&chrome.progress_thumb_color, app.accent_color()),
            };
            match chrome.progress_thumb_pill {
                Some([kw, kh]) => {
                    let r = Rect::from_center_size(knob, vec2(kw, kh) * k);
                    over.rect_filled(r, kw.min(kh) / 2.0, knob_c);
                    if let Some(s) = edge {
                        over.rect_stroke(r, kw.min(kh) / 2.0, s, egui::StrokeKind::Outside);
                    }
                }
                None => {
                    over.circle_filled(knob, chrome.progress_thumb_px * k, knob_c);
                    if let Some(s) = edge {
                        over.circle_stroke(knob, chrome.progress_thumb_px * k + 0.5, s);
                    }
                }
            }
            if chrome.progress_thumb_dot {
                let dot_c = if chrome.progress_thumb_dot_color.is_empty() { theme::on_text() } else { crate::preset::paint(&chrome.progress_thumb_dot_color, app.accent_color()) };
                over.circle_filled(knob, chrome.progress_thumb_px * chrome.progress_thumb_dot_frac * k, dot_c);
            }
        }
        if let Some(p) = at(egui::Response::hover_pos) {
            // The time tip goes over everything, now playing included.
            let over = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, ui.scope_id().with("seek-over")));
            let t = ((p.x - line.left()) / line.width()).clamp(0.0, 1.0) * total;
            let tip = pos2(p.x, line.top() - 16.0);
            let tip_text = crate::preset::hex(&chrome.tip_text).unwrap_or(Color32::WHITE);
            let g = widgets::time_galley(ui, &fmt_time(t as u32), theme::semibold(12.0), tip_text);
            let bg = Rect::from_center_size(tip, g.size() + vec2(12.0, 6.0));
            over.rect_filled(bg, 6.0, crate::preset::hex(&chrome.tip_fill).unwrap_or(theme::shade(0.75)));
            over.galley(bg.min + vec2(6.0, 3.0), g, tip_text);
        }
    }
    if total > 0.0
        && let Some(p) = at(egui::Response::interact_pointer_pos)
    {
        let t = ((p.x - line.left()) / line.width()).clamp(0.0, 1.0) * total;
        // Dragged with the left button: a right-click held or moved a little is the menu's.
        if any(|r| r.dragged_by(egui::PointerButton::Primary)) {
            app.seek_drag = Some(t);
        }
        if any(|r| r.drag_stopped_by(egui::PointerButton::Primary)) || any(egui::Response::clicked) {
            app.seek_drag = None;
            app.actions.push(Action::Seek(t));
        }
    }
    // A drag here whose target went away under it (the knob or the strip, as the queue opens
    // over them) ends with no drag stopped: seek to where it got to, rather than leave the
    // line there. Only this line's drag: now playing's and the mini player's set the same.
    let dragging = any(|r| r.dragged_by(egui::PointerButton::Primary));
    let was_id = ui.scope_id().with("seek-was-dragged");
    if ui.ctx().data_mut(|d| std::mem::replace(d.get_temp_mut_or_default::<bool>(was_id), dragging))
        && !dragging
        && let Some(t) = app.seek_drag.take()
    {
        app.actions.push(Action::Seek(t));
    }

    let grid = bar_grid(chrome, full);
    let (row, cy, song_middle) = (grid.row, grid.cy, grid.song_middle);
    let time_under = chrome.time_at == crate::preset::TimeAt::UnderTransport;
    let bar_scale = chrome.icon_scale.clamp(0.75, 1.5);
    let bar_rest = chrome.icon_alpha.clamp(0.5, 1.0);

    // Narrow windows give way in steps so nothing overlaps: the transport tightens, the
    // volume slider folds into its icon (hover to show it), then the time goes (the
    // progress line still shows it on hover). The title shortens to keep clear on the left.
    let time_c = [theme::with_alpha(theme::text_dim(), chrome.time_alpha), theme::text()];
    let time_galley = |pos: f32, left: bool| widgets::time_galley(ui, &super::fmt_running(pos, total, left), theme::weighted(chrome.time_weight, 13.0), time_c[0]);
    let time_g = (total > 0.0).then(|| time_galley(pos, app.time_left));
    // Room for the widest it gets, all the time left from the start, so neither a click on
    // the time nor its counting down folds it away or moves it.
    let time = time_widths(chrome.time_at, time_g.as_ref().map_or(0.0, |_| time_galley(0.0, true).size().x));
    let time_w = time.target;
    // Where the song starts: at the left, or just right of the left-hand transport, the
    // middle of what's left then being about the bar's.
    let art_side = grid.art_side;
    let show_dislike = app.rating_settings.player_button;
    let song_tail = if show_dislike { 116.0 } else { 80.0 };
    let title_w = |room: f32| song_title_width(&grid, room);
    // How wide the longer of the title and byline really is, buttons excluded: without the
    // album that follows the artists (see below), and with it when they leave room for some.
    let (plain_text, album_text) = track.as_ref().map_or((0.0, 0.0), |t| {
        let width = |s: String, font: egui::FontId| ui.painter().layout_no_wrap(s, font, Color32::PLACEHOLDER).size().x;
        let byline = theme::regular(chrome.bar_byline_px);
        let artists = width(t.artist_line(), byline.clone());
        let plain = width(t.title.clone(), theme::weighted(chrome.bar_title_weight, chrome.bar_title_px)).max(artists);
        let album = t.album.as_ref().filter(|a| !a.name.trim().is_empty()).map_or(plain, |a| {
            let before = if t.artists.is_empty() { 0.0 } else { artists + width(" \u{2022} ".to_owned(), byline.clone()) };
            if before + ALBUM_MIN_W > title_w(f32::INFINITY) { plain } else { plain.max(before + width(a.name.clone(), byline)) }
        });
        (plain, album)
    });
    let dj_on = app.dj_on();
    let jam_on = app.jam.active();
    let icons = right_button_count(u8::from(dj_on) + u8::from(jam_on), app.tempo_on);
    let place = |text: f32, count: f32| {
        let (art, title, room) = song_bar_place(chrome, &grid, text, show_dislike, count);
        let song_end = if song_middle && track.is_some() { title + text.min(title_w(room)).max(10.0) + song_tail } else { 0.0 };
        (art, title, room, song_bar_room(chrome, &grid, count, song_end, time.room))
    };
    // Lyrics and Queue are named, and so are the modes that are on, only in room that's
    // free: where the names would fold the volume, hide the time, squeeze the buttons or
    // move the song, the icons stand alone. The modes' names go first.
    let jam_name = jam_label(app);
    let names_w = bar_name_w(ui, crate::tr!("settings-lyrics")) + bar_name_w(ui, crate::tr!("ui-queue")) + BAR_RULE_W;
    let modes_w = if dj_on { bar_name_w(ui, crate::tr!("dj-mixing")) + BAR_MODE_CLOSE_W } else { 0.0 } + if jam_on { bar_name_w(ui, &jam_name) } else { 0.0 };
    let bare = place(plain_text, icons);
    let free = |extra: f32| {
        let named = place(plain_text, icons + extra / RIGHT_BUTTON_STEP);
        named.3.right_step >= RIGHT_BUTTON_STEP && named.3 == bare.3 && (!song_middle || (named.0, named.1, named.2) == (bare.0, bare.1, bare.2))
    };
    let (names, mode_names) = if free(names_w + modes_w) { (true, true) } else { (free(names_w), false) };
    let named_w = if names { names_w } else { 0.0 } + if mode_names { modes_w } else { 0.0 };
    let right_count = icons + named_w / RIGHT_BUTTON_STEP;
    let place = |text: f32| place(text, right_count);
    // The album only takes room that's free: never the volume slider's or the time's.
    let plain = place(plain_text);
    let album = place(album_text);
    let album_fits = album.3 == plain.3;
    let (art_x, song_x, middle_room, room) = if album_fits { album } else { plain };
    let SongBarRoom { right_step, tight, compact_vol, time_fits } = room;
    let shuffle_left = grid.transport.x - transport_extent(chrome, tight);
    let show_time = time_fits && chrome.time_at == crate::preset::TimeAt::Right;
    // In a narrow window the thumbs-down folds into the song's menu (Dislike is there too)
    // rather than leave the title a few points: it was cut to "…" at the smallest size. Only
    // with the song on the left, where the room depends on the window's width alone. A disliked
    // song keeps it: the red thumb is all that shows it, and the menu can't take it back.
    let disliked = app.playing_track().is_some_and(|t| app.ratings.get(&t.id) == Some(crate::ytm::SongRating::Dislike));
    let show_dislike = show_dislike && (song_middle || disliked || shuffle_left - 14.0 - 116.0 - song_x >= MIN_TITLE_W);
    let song_tail = if show_dislike { 116.0 } else { 80.0 };

    // Left: now playing
    if let Some(t) = &track {
        let art = Rect::from_center_size(pos2(art_x, cy), Vec2::splat(art_side));
        let thumb_r = chrome.thumb_radius.unwrap_or(theme::thumb_radius() + 1.0);
        // Under the song, sized once the title and its buttons have been placed.
        let block_slot = chrome.track_block.map(|_| ui.painter().add(egui::Shape::Noop));
        let x = song_x;
        // With the song on the left, its buttons end before the shuffle button.
        let room = if song_middle { middle_room } else { shuffle_left - 14.0 - song_tail - x };
        let w = title_w(room);
        // Right click on the song has everything about it, like on any song's row. Registered
        // first, so the art, title and artist links above it keep their clicks; they get the
        // same menu below.
        let song_area = Rect::from_min_max(art.left_top(), pos2(x + w + song_tail, art.bottom()));
        let song_menu = ui.interact(song_area, ui.scope_id().with("song-menu"), Sense::click());
        // Between the art, the title and the artists, a click is on the bar's empty space.
        if song_menu.clicked() {
            app.actions.push(Action::OpenNowPlaying(!app.np_open));
        }
        let mut menu_on = vec![song_menu];
        if let Some(secs) = look.chrome.disc_secs {
            // A record peeking out from behind the thumbnail, spinning while it plays.
            let turn = if playing { (now / secs.max(1.0) as f64 % 1.0) as f32 * std::f32::consts::TAU } else { 0.0 };
            // Out of its sleeve while playing, back in on pause, if the theme has it move.
            let slide = look.cover.disc_slide_secs;
            let out = if slide > 0.0 { theme::ease_in_out(ui.ctx().animate_bool_with_time(egui::Id::unique("bar-disc-out"), playing, slide / theme::anim_speed())) } else { 1.0 };
            let c = art.center().lerp(art.right_center(), out);
            ui.painter().circle_filled(c, art.height() * 0.46, Color32::from_gray(18));
            // Its edge, or on a dark bar only the label in the middle shows.
            ui.painter().circle_stroke(c, art.height() * 0.46, egui::Stroke::new(1.0, theme::glass(0.25)));
            let dot = c + vec2(turn.cos(), turn.sin()) * art.height() * 0.28;
            ui.painter().circle_filled(c, art.height() * 0.14, progress_color);
            ui.painter().circle_filled(dot, 1.6, theme::glass(0.5));
        }
        let ar = ui.interact(art, ui.scope_id().with("np-art"), Sense::click());
        // Like the corner's button: opens now playing, or closes it while it's open.
        let np_open = app.np_open;
        let ar = named(ar, if np_open { crate::tr!("ui-close-now-playing") } else { crate::tr!("ui-open-now-playing") }).on_hover_cursor(egui::CursorIcon::PointingHand);
        menu_on.push(ar.clone());
        let ah = theme::anim_bool(ui.ctx(), ar.id.with("h"), ar.hovered(), 0.15);
        if let Some(secs) = chrome.thumb_disc_secs {
            if let Some([blur, a]) = chrome.thumb_glow {
                let c = crate::preset::paint(&chrome.thumb_glow_color, app.accent_color());
                ui.painter().add(egui::epaint::Shadow { offset: [0, 0], blur: blur as u8, spread: 0, color: theme::with_alpha(c, a) }.as_shape(art, egui::CornerRadius::same((art.width() / 2.0) as u8)));
            }
            // The thumbnail as a little record. Frames for it come from the player's own
            // pace; paused, it holds still.
            let turn = if playing { (now / secs.max(1.0) as f64 % 1.0) as f32 * std::f32::consts::TAU } else { 0.0 };
            widgets::paint_disc(ui, art.center(), art.width() / 2.0, &t.thumbs, turn, Color32::WHITE, (art.width() * ui.ctx().pixels_per_point()) as u32);
            ui.painter().circle_filled(art.center(), 2.0, theme::shade(0.8));
            ui.painter().circle_stroke(art.center(), art.width() / 2.0, egui::Stroke::new(1.0, theme::glass(0.2)));
        } else {
            if let Some([blur, a]) = chrome.thumb_glow {
                let c = crate::preset::paint(&chrome.thumb_glow_color, app.accent_color());
                ui.painter().add(egui::epaint::Shadow { offset: [0, 0], blur: blur as u8, spread: 0, color: theme::with_alpha(c, a) }.as_shape(art, egui::CornerRadius::same(thumb_r as u8)));
            }
            paint_cover(ui, art, &t.thumbs, thumb_r, 1.0);
        }
        if ah > 0.0 {
            ui.painter().rect_filled(art, thumb_r, theme::shade(0.45 * ah));
            icon_at(ui, art.center(), if np_open { icon::CHEVRON_DOWN } else { icon::CHEVRON_UP }, 22.0, theme::with_alpha(Color32::WHITE, ah));
        }
        if ar.clicked() {
            app.actions.push(Action::OpenNowPlaying(!np_open));
        }
        let (tr, title_elided) = widgets::title_at_elided(ui, pos2(x, cy - 19.0), &t.title, t.explicit, theme::weighted(chrome.bar_title_weight, chrome.bar_title_px), theme::text(), w);
        let tresp = ui.interact(tr, ui.scope_id().with("np-title"), Sense::click());
        menu_on.push(tresp.clone());
        let tresp = named(tresp, &widgets::song_name(&t.title, t.explicit)).on_hover_cursor(egui::CursorIcon::PointingHand);
        let tresp = if title_elided { tresp.on_hover_text(&t.title) } else { tresp };
        if tresp.clicked() {
            app.actions.push(Action::OpenNowPlaying(true));
        }
        let mut ax = x;
        // A byline too long for its room scrolls while hovered, and still opens the artist.
        let byline_font = theme::regular(chrome.bar_byline_px);
        let byline_color = theme::with_alpha(theme::text_dim(), chrome.bar_byline_alpha);
        let byline_area = Rect::from_min_size(pos2(x, cy + 2.0), vec2(w, chrome.bar_byline_px + 4.0));
        let on_song = ui.rect_contains_pointer(song_area);
        let long = if chrome.byline_marquee && ui.rect_contains_pointer(byline_area) {
            Some(ui.painter().layout_no_wrap(t.artist_line(), byline_font.clone(), byline_color)).filter(|g| g.size().x > w)
        } else {
            None
        };
        if let Some(g) = long {
            const GAP: f32 = 40.0;
            let cycle = g.size().x + GAP;
            let speed = chrome.marquee_secs.map_or(30.0, |s| cycle / s.max(1.0));
            let shift = (now as f32 * speed) % cycle;
            let clip = ui.painter().with_clip_rect(byline_area);
            clip.galley(byline_area.min - vec2(shift, 0.0), g.clone(), byline_color);
            clip.galley(byline_area.min + vec2(cycle - shift, 0.0), g, byline_color);
            if chrome.marquee_fade > 0.0 {
                // The bar's own colour over each end, so it fades rather than cuts.
                let edge = bar_fill(look, 1.0);
                let f = chrome.marquee_fade.min(w / 3.0);
                hgradient(&clip, Rect::from_min_size(byline_area.min, vec2(f, byline_area.height())), edge, Color32::TRANSPARENT);
                hgradient(&clip, Rect::from_min_max(pos2(byline_area.right() - f, byline_area.top()), byline_area.max), Color32::TRANSPARENT, edge);
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
            let resp = named(ui.interact(byline_area, ui.scope_id().with("byline"), Sense::click()), &t.artist_line()).on_hover_cursor(egui::CursorIcon::PointingHand);
            menu_on.push(resp.clone());
            if resp.clicked()
                && let Some(id) = t.artists.first().and_then(|a| a.id.clone())
            {
                app.actions.push(Action::Open(Target::Artist(id)));
            }
            ax = x + w;
        } else {
            let full_artists = t.artist_line();
            let mut cut = false;
            for (i, a) in t.artists.iter().enumerate() {
                let s = if i + 1 < t.artists.len() { format!("{}, ", a.name) } else { a.name.clone() };
                let (r, elided) = widgets::text_at_elided(ui, pos2(ax, cy + 2.0), &s, byline_font.clone(), byline_color, (x + w - ax).max(10.0));
                let clipped = elided || (i + 1 < t.artists.len() && r.right() > x + w);
                cut |= clipped;
                if let Some(id) = &a.id {
                    let resp = ui.interact(r, ui.scope_id().with(("artist", i)), Sense::click());
                    let resp = named(resp, &a.name).on_hover_cursor(egui::CursorIcon::PointingHand);
                    let resp = if clipped { resp.on_hover_text(&full_artists) } else { resp };
                    menu_on.push(resp.clone());
                    if resp.hovered() {
                        ui.painter().hline(r.x_range(), r.bottom(), egui::Stroke::new(1.0, theme::text_dim()));
                    }
                    if resp.clicked() {
                        app.actions.push(Action::Open(Target::Artist(id.clone())));
                    }
                } else if clipped {
                    ui.interact(r, ui.scope_id().with(("artist-tip", i)), Sense::hover()).on_hover_text(&full_artists);
                }
                ax = r.right();
                if ax > x + w {
                    break;
                }
            }
            // Then the album, as on the website, when the artists leave room for some of it;
            // it opens the album (#491). Most videos and episodes have none.
            if let Some(album) = t.album.as_ref().filter(|a| album_fits && !cut && !a.name.trim().is_empty()) {
                let sep = if t.artists.is_empty() { "" } else { " \u{2022} " };
                let sep_w = ui.painter().layout_no_wrap(sep.to_owned(), byline_font.clone(), byline_color).size().x;
                let room = x + w - ax - sep_w;
                if room >= ALBUM_MIN_W {
                    ui.painter().text(pos2(ax, cy + 2.0), Align2::LEFT_TOP, sep, byline_font.clone(), byline_color);
                    let (r, elided) = widgets::text_at_elided(ui, pos2(ax + sep_w, cy + 2.0), &album.name, byline_font.clone(), byline_color, room);
                    if let Some(id) = &album.id {
                        let resp = ui.interact(r, ui.scope_id().with("album"), Sense::click());
                        let resp = named(resp, &album.name).on_hover_cursor(egui::CursorIcon::PointingHand);
                        let resp = if elided { resp.on_hover_text(&album.name) } else { resp };
                        menu_on.push(resp.clone());
                        if resp.hovered() {
                            ui.painter().hline(r.x_range(), r.bottom(), egui::Stroke::new(1.0, theme::text_dim()));
                        }
                        if resp.clicked() {
                            app.actions.push(Action::Open(Target::Album(id.clone())));
                        }
                    } else if elided {
                        ui.interact(r, ui.scope_id().with("album-tip"), Sense::hover()).on_hover_text(&album.name);
                    }
                    ax = r.right();
                }
            }
        }
        // Like: a heart right after the title/artist, filled red when liked.
        // What's heard, like Now playing's menu: a song version standing in for the music video.
        let t = &app.playing_track().cloned().unwrap_or_else(|| t.clone());
        let liked = app.heard_liked();
        let text_end = tr.right().max(ax).min(x + w);
        let lpos = pos2(text_end + 24.0, cy);
        let lr = Rect::from_center_size(lpos, Vec2::splat(36.0));
        let dpos = lpos + vec2(36.0, 0.0);
        let dr = Rect::from_center_size(dpos, Vec2::splat(34.0));
        let menu_x = if show_dislike { dpos.x } else { lpos.x };
        let kr = Rect::from_center_size(pos2(menu_x + 34.0, cy), Vec2::splat(30.0));
        if let (Some(slot), Some([a, r])) = (block_slot, chrome.track_block) {
            let block = Rect::from_min_max(art.min - Vec2::splat(4.0), pos2(kr.right() + 4.0, art.bottom() + 4.0));
            ui.painter().set(slot, egui::epaint::RectShape::filled(block, r, theme::glass(a)));
        }
        for r in &menu_on {
            widgets::context_popup(r).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| widgets::song_menu(ui, t, None, liked, None, &mut app.actions));
        }
        let lresp = ui.interact(lr, ui.scope_id().with(("like", &t.id, app.generation)), Sense::click());
        let like_name = super::ratings::Heart::of(liked, app.heard_loved()).name();
        let lresp = named(lresp, like_name).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(like_name);
        let lh = theme::anim_bool(ui.ctx(), lresp.id.with("h"), lresp.hovered(), 0.15);
        let pop = theme::anim_bool(ui.ctx(), ("liked", &t.id), liked, 0.3);
        ui.painter().circle_filled(lpos, 18.0, theme::glass(0.1 * lh));
        let rating_size = 19.0;
        let size = rating_size * (1.0 + (chrome.like_hover_scale - 1.0) * lh) * (1.0 + 0.25 * (pop * std::f32::consts::PI).sin());
        // Hidden at rest in some themes, there as soon as the pointer's on the song, and a liked song always shows it.
        let show_like = !chrome.like_on_hover || liked || on_song || lresp.has_focus();
        let like_a = theme::anim_bool(ui.ctx(), lresp.id.with("show"), show_like, 0.15);
        let idle = theme::lerp_color(theme::text_dim(), theme::text(), lh);
        let outline = theme::with_alpha(theme::lerp_color(idle, super::ratings::liked_color(), pop), like_a);
        if let Some(action) = super::ratings::player_heart(app, ui, &lresp, lpos, size, pop, outline, like_a) {
            app.actions.push(action);
        }
        if show_dislike {
            super::ratings::player_button(app, ui, dr, t, rating_size, show_like);
        }
        // Hidden at rest with the heart in the same themes; kept while its menu is open.
        let kid = ui.scope_id().with("song-more");
        let open_id = kid.with("open");
        if !chrome.like_on_hover || on_song || ui.data(|d| d.get_temp::<bool>(open_id).unwrap_or(false)) {
            let more = widgets::more_button(ui, kr, kid, crate::tr!("ui-song-options")).on_hover_text(crate::tr!("ui-song-options"));
            // Up from the bar: below it is the window's edge.
            widgets::menu_popup(&more).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).align(egui::RectAlign::TOP_START).show(|ui| widgets::song_menu(ui, t, None, liked, None, &mut app.actions));
            let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&more));
            ui.data_mut(|d| d.insert_temp(open_id, open));
        }
    }

    // Centre: transport
    let accent = app.accent_color();
    // Active dots stay inside a short bar, clear of a progress line along its bottom.
    let dot_floor = full.bottom() - 5.0 - if at_bottom { progress_px } else { 0.0 };
    let center = grid.transport + vec2(0.0, if time_under { -9.0 } else if time_over { 12.0 } else { 0.0 });
    let ctl = |ui: &mut Ui, dx: f32, glyph: char, name: &str, active: bool, size: f32| -> bool {
        let at = center + vec2(dx * chrome.transport_gap.clamp(0.7, 1.5), 0.0);
        transport_button(ui, chrome, at, glyph, name, active, size, accent, dot_floor)
    };
    let outer = transport_outer(tight);
    let inner = if tight { 56.0 } else { 64.0 };
    let smart_shuf = app.smart_shuffle_active();
    let shuf_label = if smart_shuf { crate::tr!("settings-smart-shuffle") } else { crate::tr!("ui-shuffle") };
    if ctl(ui, -outer, icon::SHUFFLE, shuf_label, app.queue.shuffled(), 18.0) {
        app.toggle_shuffle();
    }
    if smart_shuf {
        let at = center + vec2(-outer * chrome.transport_gap.clamp(0.7, 1.5) + 10.0, -9.0);
        icon_at(ui, at, icon::SPARKLES, 10.0, accent);
    }
    if ctl(ui, -inner, icon::SKIP_BACK, crate::tr!("ui-previous"), false, 22.0) {
        app.prev();
    }
    let (rep_icon, rep_on) = match app.queue.repeat {
        Repeat::Off => (icon::REPEAT, false),
        Repeat::All => (icon::REPEAT, true),
        Repeat::One => (icon::REPEAT_1, true),
    };
    // While songs mix, Next is Mix now (Shift-click still skips).
    let mixes = app.dj_on() && app.queue.upcoming().is_some();
    if mixes {
        let at = center + vec2(inner * chrome.transport_gap.clamp(0.7, 1.5), 0.0);
        super::dj::mix_button(app, ui, at, 22.0 * chrome.icon_scale.clamp(0.75, 1.5) * chrome.transport_scale.clamp(0.75, 1.5), now);
    } else if ctl(ui, inner, icon::SKIP_FORWARD, crate::tr!("ui-next"), false, 22.0) {
        app.next();
    }
    if ctl(ui, outer, rep_icon, crate::tr!("ui-repeat"), rep_on, 18.0) {
        app.queue.repeat = app.queue.repeat.next();
    }
    let presp = play_button(app, ui, center, playing, app.buffering, now, f32::INFINITY);
    let pr = presp.rect;
    if presp.clicked() {
        app.toggle();
    }
    if time_under
        && let Some(g) = time_g.clone()
    {
        let at = pos2(center.x - g.size().x / 2.0, center.y + 21.0);
        // As wide as the wider of the two, so a second click lands on it too; clear of Play above.
        let hit = Rect::from_x_y_ranges(center.x - time_w / 2.0..=center.x + time_w / 2.0, at.y.max(pr.bottom())..=at.y + g.size().y);
        widgets::time_toggle(ui, hit, at, g, time_c, &mut app.time_left);
    }
    if time_over
        && let Some(g) = time_g.clone()
    {
        let at = pos2(line.center().x - g.size().x / 2.0, edge_y - g.size().y - 3.0);
        // Clear of the progress line's target below, which a press there drags.
        let hit = Rect::from_x_y_ranges(line.center().x - time_w / 2.0..=line.center().x + time_w / 2.0, at.y..=(at.y + g.size().y).min(bar_hit.top()));
        widgets::time_toggle(ui, hit, at, g, time_c, &mut app.time_left);
    }

    // Right: time, volume, the modes that are on, lyrics, queue, output, More, now playing
    let size = (18.0 * bar_scale).min(right_step - 16.0);
    let mut right = RightButtons { x: row.right(), cy, step: right_step, size, rest: bar_rest, accent, dot_floor };
    // Right to left: now playing keeps the corner (as in YouTube Music).
    if right.icon(ui, if app.np_open { icon::CHEVRON_DOWN } else { icon::CHEVRON_UP }, crate::tr!("ui-now-playing"), app.np_open).clicked() {
        app.actions.push(Action::OpenNowPlaying(!app.np_open));
    }
    // What's used now and then goes in a menu: Listen together, DJ mixing and the mini player.
    let more = right.icon(ui, ' ', crate::tr!("ui-more-options"), false);
    let dots = if more.hovered() || egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&more)) { theme::text() } else { theme::with_alpha(theme::text_dim(), bar_rest) };
    for dx in [-5.5, 0.0, 5.5] {
        ui.painter().circle_filled(more.rect.center() + vec2(dx, 0.0), 1.7 * size / 18.0, dots);
    }
    widgets::menu_popup(&more).align(egui::RectAlign::TOP_END).align_alternatives(&[egui::RectAlign::BOTTOM_END]).show(|ui| {
        widgets::menu_body(ui, 230.0);
        if widgets::menu_action(ui, Some(icon::USERS), &jam_name) {
            app.actions.push(Action::Go(Page::Jam));
        }
        // Mixing goes on for the session, or off (whichever turned it on).
        // A right-click on it opens Edit transition, as one on its button in the bar does.
        let mixing = ui.scope(|ui| if dj_on { widgets::menu_choice(ui, crate::tr!("dj-mixing"), true) } else { widgets::menu_action(ui, Some(icon::DISC_3), crate::tr!("dj-mixing")) });
        if mixing.inner {
            app.dj_click();
        }
        if ui.rect_contains_pointer(mixing.response.rect) && ui.input(|i| i.pointer.secondary_clicked()) {
            app.dj_open_panel(None);
            ui.close();
        }
        if widgets::menu_action(ui, Some(icon::SETTINGS), crate::tr!("dj-edit-transition")) {
            app.dj_toggle_panel();
        }
        widgets::menu_divider(ui);
        if widgets::menu_action(ui, Some(icon::PICTURE_IN_PICTURE), crate::tr!("ui-mini-shortcut")) {
            app.actions.push(Action::Mini(true));
        }
    });
    if cfg!(target_os = "macos") {
        let button = right.icon(ui, icon::MONITOR_SPEAKER, crate::tr!("handoff-devices"), super::handoff::devices_online(app));
        super::handoff::devices_menu(app, &button);
    } else {
        // Where the music plays: the speaker is lit only while playback goes to it.
        use crate::audio::RemoteState;
        let kind = app.destination.kind();
        let state = app.audio.remote_state();
        let lit = kind.is_some() && matches!(state, RemoteState::Connecting | RemoteState::Playing);
        let name = if kind.is_none() {
            crate::tr!("settings-output-device").to_owned()
        } else {
            let to = super::pages::destination_label(app);
            let to = to.as_str();
            match state {
                RemoteState::Connecting => crate::tr!("settings-connecting-to", name = to).to_owned(),
                RemoteState::Playing => crate::tr!("settings-playing-on", name = to).to_owned(),
                RemoteState::Failed(_) => crate::tr!("settings-couldnt-play-on", name = to).to_owned(),
                RemoteState::Idle => crate::tr!("settings-play-on-picked", name = to).to_owned(),
            }
        };
        let out = right.icon(ui, kind.map_or(icon::MONITOR_SPEAKER, crate::destination::Kind::icon), &name, lit);
        let popup = widgets::menu_popup(&out).align(egui::RectAlign::TOP_END).align_alternatives(&[egui::RectAlign::BOTTOM_END]);
        super::pages::play_on_menu(app, out.clicked(), popup, 320.0);
    }
    if names {
        right.rule(ui);
    }
    // The two panels a song has, named where there's room.
    if right.named(ui, icon::LIST_MUSIC, names.then_some(crate::tr!("ui-queue")), &crate::tr!("player-with-shortcut", action = crate::tr!("ui-queue"), key = "Q"), app.queue_shown()).clicked() {
        app.toggle_queue();
    }
    // Not lit for a song without lyrics: now playing shows its artwork instead.
    let lyrics_on = app.np_open && app.np_tab == NpTab::Lyrics && !app.no_lyrics();
    if right.named(ui, icon::MIC_VOCAL, names.then_some(crate::tr!("settings-lyrics")), crate::tr!("settings-lyrics"), lyrics_on).clicked() {
        app.toggle_lyrics();
    }
    if app.tempo_on {
        tempo_button(app, ui, right.slot(0.0), size, bar_rest, accent, dot_floor);
    }
    // A mode that's on says so here, and a click on it does what its tip says. DJ mixing:
    // off for the session (whichever turned it on); a right-click opens Edit transition.
    if dj_on {
        let dj = right.mode(ui, icon::DISC_3, mode_names.then_some(crate::tr!("dj-mixing")), app.dj_tip(), true);
        if dj.clicked() {
            app.dj_click();
        }
        if dj.secondary_clicked() {
            app.dj_open_panel(None);
        }
    }
    // A jam: how many are listening. Leaving one isn't a single click (the host's ends it
    // for everyone): the chip opens the way out, and the way to its page.
    if jam_on {
        let jam = right.mode(ui, icon::USERS, mode_names.then_some(jam_name.as_str()), &jam_name, false);
        widgets::menu_popup(&jam).align(egui::RectAlign::TOP_END).align_alternatives(&[egui::RectAlign::BOTTOM_END]).show(|ui| {
            widgets::menu_body(ui, 210.0);
            if widgets::menu_action(ui, Some(icon::USERS), crate::tr!("nav-listen-together")) {
                app.actions.push(Action::Go(Page::Jam));
            }
            if widgets::menu_action(ui, Some(icon::LOG_OUT), if app.jam.is_host() { crate::tr!("jam-end") } else { crate::tr!("jam-leave") }) {
                super::jam::leave(app);
            }
        });
    }
    let rx = right.x;
    // Every button drawn (Devices, on macOS, in the output's slot) is one the budget made room for.
    debug_assert!((row.right() - rx - right_step * right_count).abs() < 0.5, "song bar drew buttons right_button_count doesn't budget for");
    // Volume: a slider beside its icon, or in a narrow window the icon alone with the
    // slider in a small popup above it while the pointer is over either. A theme that
    // hides the volume hides only the slider in the bar: the icon and its popup stay.
    let vi = volume_control(app, ui, full, rx, cy, compact_vol);
    if let Some(g) = time_g.filter(|_| show_time) {
        let gap = if compact_vol { 4.0 } else { 10.0 };
        let right = vi.left() - gap;
        let at = pos2(right - g.size().x, cy - g.size().y / 2.0);
        let hit = Rect::from_x_y_ranges(right - time_w..=right, at.y..=at.y + g.size().y);
        widgets::time_toggle(ui, hit, at, g, time_c, &mut app.time_left);
    }
}

/// The bar's volume, its right edge at `rx`: a slider beside its icon, or `compact`, the
/// icon alone with the slider in a small popup above it while the pointer is over either.
/// Gives the icon's rect.
pub(super) fn volume_control(app: &mut App, ui: &mut Ui, full: Rect, rx: f32, cy: f32, compact_vol: bool) -> Rect {
    let vol = app.audio.volume();
    let vi = if compact_vol {
        Rect::from_center_size(pos2(rx - 16.0, cy), Vec2::splat(32.0))
    } else {
        let slider = Rect::from_min_size(pos2(rx - 96.0, cy - 10.0), vec2(90.0, 20.0));
        volume_slider(app, ui, slider, "vol");
        Rect::from_center_size(pos2(slider.left() - 18.0, cy), Vec2::splat(32.0))
    };
    let vglyph = if vol == 0.0 { icon::VOLUME_X } else if vol < 0.5 { icon::VOLUME_1 } else { icon::VOLUME_2 };
    let mresp = named(ui.interact(vi, ui.scope_id().with("mute"), Sense::click()), crate::tr!("ui-mute")).on_hover_cursor(egui::CursorIcon::PointingHand);
    icon_at(ui, vi.center(), vglyph, 18.0, if mresp.hovered() { theme::text() } else { theme::text_dim() });
    if compact_vol {
        let pop_id = ui.scope_id().with("vol-pop");
        let pop = Rect::from_center_size(pos2(vi.center().x, full.top() - 30.0), vec2(140.0, 40.0));
        // Stays open across the gap between icon and popup, and while dragging.
        let keep = ui.ctx().pointer_hover_pos().is_some_and(|p| pop.union(vi).expand(4.0).contains(p))
            || ui.input(|i| i.pointer.any_down());
        let open = mresp.hovered() || (ui.data(|d| d.get_temp::<bool>(pop_id).unwrap_or(false)) && keep);
        ui.data_mut(|d| d.insert_temp(pop_id, open));
        let a = theme::anim_bool(ui.ctx(), pop_id.with("a"), open, 0.12);
        if a > 0.0 {
            egui::Area::new(pop_id).order(egui::Order::Foreground).fixed_pos(pop.min).interactable(open).show(ui.ctx(), |ui| {
                ui.set_opacity(a);
                let (r, _) = ui.allocate_exact_size(pop.size(), Sense::hover());
                ui.painter().rect_filled(r, 20.0, theme::menu_fill_solid());
                ui.painter().rect_stroke(r, 20.0, egui::Stroke::new(1.0, theme::glass(0.08)), egui::StrokeKind::Inside);
                volume_slider(app, ui, Rect::from_center_size(r.center(), vec2(r.width() - 32.0, 20.0)), "s");
            });
        }
        // Scrolling over the icon still sets the volume.
        let scroll = if mresp.hovered() { super::autoscroll::wheel_y(ui) } else { 0.0 };
        if scroll != 0.0 {
            app.audio.set_volume((vol + scroll / 600.0).clamp(0.0, 1.0));
        }
    }
    if mresp.clicked() {
        super::mini::toggle_mute(app, ui);
    }
    vi
}

/// Where Mute keeps the volume to go back to (the player bar's and the mini player's).
pub fn unmute_id() -> egui::Id {
    egui::Id::unique("unmute")
}

/// What volume normalization does to the song playing, for its setting. None while it's off.
pub(super) fn normalization_note(app: &App) -> Option<String> {
    if app.normalize == crate::audio::Normalize::Off {
        return None;
    }
    Some(match app.audio.normalization() {
        None => crate::tr!("settings-normalization-song-no-figure").to_owned(),
        Some(db) if db.abs() < 0.05 => crate::tr!("settings-normalization-song-level").to_owned(),
        Some(db) => {
            let by = format!("{:.1}", db.abs());
            if db > 0.0 { crate::tr!("settings-normalization-song-up", db = by) } else { crate::tr!("settings-normalization-song-down", db = by) }
        }
    })
}

/// The volume track: click or drag to set, scroll over it to nudge. Pointed at, the
/// volume shows above the knob.
pub(super) fn volume_slider(app: &mut App, ui: &mut Ui, slider: Rect, salt: &str) {
    let vol = app.audio.volume();
    let vresp = ui.interact(slider, ui.scope_id().with(salt), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
    vresp.widget_info(|| egui::WidgetInfo::slider(true, vol as f64, crate::tr!("ui-volume")));
    let vh = theme::anim_bool(ui.ctx(), ui.scope_id().with((salt, "h")), vresp.hovered() || vresp.dragged(), 0.15);
    let track_r = Rect::from_center_size(slider.center(), vec2(slider.width(), 4.0));
    ui.painter().rect_filled(track_r, 2.0, theme::glass(0.15));
    let fill = Rect::from_min_size(track_r.min, vec2(track_r.width() * vol, 4.0));
    let accent = app.accent_color();
    let (rest, full) = if app.look().app.accent_controls || app.accent_controls { (accent, accent) } else { (theme::text_dim(), theme::text()) };
    ui.painter().rect_filled(fill, 2.0, theme::lerp_color(rest, full, vh));
    ui.painter().circle_filled(pos2(fill.right(), track_r.center().y), 2.0 + 4.5 * vh, full);
    if let Some(p) = vresp.interact_pointer_pos()
        && (vresp.dragged() || vresp.clicked())
    {
        app.audio.set_volume(((p.x - track_r.left()) / track_r.width()).clamp(0.0, 1.0));
    }
    if vresp.hovered() {
        let scroll = super::autoscroll::wheel_y(ui);
        if scroll != 0.0 {
            app.audio.set_volume((vol + scroll / 600.0).clamp(0.0, 1.0));
        }
    }
    if vh > 0.0 {
        // Where the volume is now, after this frame's drag or scroll. Above everything,
        // so the player bar's popup slider doesn't cut it off.
        let now = app.audio.volume();
        let at = pos2(track_r.left() + track_r.width() * now, track_r.top() - 12.0);
        let layer = egui::LayerId::new(egui::Order::Tooltip, ui.scope_id().with((salt, "pct")));
        ui.ctx().layer_painter(layer).text(at, Align2::CENTER_BOTTOM, format!("{}%", (now * 100.0).round()), theme::semibold(12.0), theme::with_alpha(theme::text(), vh));
    }
}

// ------------------------------------------------------------------ queue drawer

/// The side Up next's width: narrowest, as it starts, and widest.
pub const QUEUE_W: (f32, f32, f32) = (300.0, 340.0, 720.0);
/// What the page keeps beside a widened Up next.
pub const QUEUE_PAGE_MIN: f32 = 480.0;

/// The width saved, or as it starts.
pub fn load_queue_w(saved: Option<String>) -> f32 {
    saved.and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite()).unwrap_or(QUEUE_W.1).clamp(QUEUE_W.0, QUEUE_W.2)
}

/// How wide Up next is drawn: as dragged, within `room`, but never narrower than its least.
pub fn queue_w(app: &App, room: f32) -> f32 {
    app.queue_w.min(room).max(QUEUE_W.0)
}

/// Up next's left edge (`panel` is the panel): drag it to make Up next wider or narrower,
/// within `room`; a double click puts it back.
pub fn queue_resize_handle(app: &mut App, ctx: &egui::Context, panel: Rect, room: f32) {
    // Below the title bar's row, which moves the window, and mostly over the panel: the
    // page's scroll bar is just left of it.
    let edge = Rect::from_min_max(pos2(panel.left() - 2.0, panel.top() + super::titlebar::HEIGHT), pos2(panel.left() + 5.0, panel.bottom()));
    egui::Area::new(egui::Id::unique("queue-resize")).order(egui::Order::Middle).fixed_pos(edge.min).show(ctx, |ui| {
        let resp = ui.allocate_rect(edge, Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::ResizeHorizontal);        if resp.dragged() {
            // Leftwards is wider. From the width drawn, so a drag starts where the edge is.
            let from = app.queue_w.min(room).max(QUEUE_W.0);
            app.queue_w = (from - resp.drag_delta().x).clamp(QUEUE_W.0, room.clamp(QUEUE_W.0, QUEUE_W.2));
        }
        if resp.double_clicked() {
            app.queue_w = QUEUE_W.1;
        }
        let shown = theme::anim_bool(ctx, "queue-resize-hover", resp.hovered() || resp.dragged(), 0.12);
        if shown > 0.0 {
            let x = panel.left() + 1.0;
            ui.painter().line_segment([pos2(x, edge.top()), pos2(x, edge.bottom())], egui::Stroke::new(2.0, theme::with_alpha(theme::text(), 0.3 * shown)));
        }
    });
}

pub fn queue_drawer(app: &mut App, ui: &mut Ui) {
    // Edit transition takes Up next's place while it's open.
    if app.dj.panel.is_some() {
        return super::dj::panel(app, ui);
    }
    let q = &app.look().app;
    // The card is dark in light mode too: what's on it stays white.
    let mut white_on_card = false;
    if q.queue_card
        && let Some(t) = app.current().cloned()
    {
        // The heading on a card of what's playing.
        let r = Rect::from_min_size(ui.cursor().min - vec2(4.0, 6.0), vec2(ui.available_width() + 8.0, 44.0));
        widgets::paint_cover_fill(ui, r, &t.thumbs, Color32::from_gray(110));
        ui.painter().rect_filled(r, 0.0, theme::shade(0.35));
        white_on_card = theme::light();
    }
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Left of the window buttons, which sit over the drawer's top right.
            ui.add_space(super::titlebar::right_gap(ui.ctx(), ui.max_rect(), 0.0));
            let close = if white_on_card {
                let (r, resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
                let resp = named(resp, crate::tr!("ui-close-queue")).on_hover_text(crate::tr!("ui-close-queue")).on_hover_cursor(egui::CursorIcon::PointingHand);
                let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
                ui.painter().circle_filled(r.center(), 16.0, theme::with_alpha(Color32::WHITE, 0.15 * h));
                widgets::focus_ring(ui, &resp, r, 16.0);
                icon_at(ui, r.center(), icon::X, 16.0, Color32::WHITE);
                resp
            } else {
                icon_button(ui, icon::X, 16.0, crate::tr!("ui-close-queue"), false)
            };
            if close.clicked() {
                app.queue_open = false;
            }
            // Left of Close, with more in the queue than the song playing.
            if app.queue.entries.len() > usize::from(app.queue.index.is_some()) && icon_button(ui, icon::TRASH_2, 15.0, crate::tr!("ui-clear-queue"), false).clicked() {
                app.actions.push(Action::QueueClear);
            }
            // Left of Clear queue, signed in: all of it into a new playlist or one of yours.
            if app.logged_in && !app.queue.entries.is_empty() && icon_button(ui, icon::LIST_PLUS, 15.0, crate::tr!("ui-save-queue"), false).clicked() {
                app.actions.push(Action::AddToPlaylist(app.queue.songs_once()));
            }
            // The heading last, in what's left: a long translation is cut short, not drawn under the buttons.
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let label = crate::tr!("ui-up-next");
                let (label, size) = if q.queue_upper { (label.to_uppercase(), 13.0) } else { (label.to_owned(), 20.0) };
                let font = theme::bold(size);
                // Cut at its end, which in Arabic is its left: egui's own truncation keeps the end.
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ui.fonts_mut(|f| f.row_height(&font))), Sense::hover());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &label));
                text_at(ui, r.min, &label, font, if white_on_card { Color32::WHITE } else { theme::text() }, r.width());
            });
        });
    });
    ui.add_space(8.0);
    queue_list(app, ui, "drawer");
}

/// "Play similar songs automatically". A long translation wraps: one wider than Up next
/// would widen it past the window, and the page would take that overflow, over the drawer.
fn autoplay_toggle(ui: &mut Ui, on: &mut bool, pad: f32, text: &str) {
    ui.horizontal(|ui| {
        ui.add_space(pad);
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        ui.checkbox(on, egui::RichText::new(text).color(theme::text_dim())).on_hover_cursor(egui::CursorIcon::PointingHand);
    });
}

/// "Playing from playlist", and its name, which opens it.
fn playing_from(app: &mut App, ui: &mut Ui) {
    let Some((label, name, target)) = app.playing_from() else { return };
    ui.label(egui::RichText::new(label).font(theme::regular(12.5)).color(theme::text_dim()));
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, 22.0), Sense::hover());
    let (r, elided) = widgets::text_at_elided(ui, pos2(rect.left(), rect.top() + 1.0), &name, theme::semibold(15.0), theme::text(), w);
    let resp = named(ui.interact(r, ui.scope_id().with("playing-from"), Sense::click()), &name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let resp = if elided { resp.on_hover_text(&name) } else { resp };
    if resp.hovered() {
        ui.painter().hline(r.x_range(), r.bottom(), egui::Stroke::new(1.0, theme::text()));
    }
    if resp.clicked() {
        // Liked Music is Library › Songs, where it was played from.
        let liked = matches!(&target, Target::Playlist(id) if id == super::lists::LIKED_MUSIC);
        app.actions.push(if liked { Action::Go(Page::Library(LibTab::Songs)) } else { Action::Open(target) });
    }
    ui.add_space(8.0);
}

/// How tall the queue's "Next in queue" and "Next from" headings are.
const SECTION_HEADING_H: f32 = 30.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Heading {
    /// "Next in queue": the songs added by hand.
    Queue,
    /// "Next from" the list it was played from.
    From,
}

/// The queue's headings, each with the row it goes under: "Next in queue" when songs were
/// added by hand (`manual`, of `n` songs), "Next from" when the list has more to come.
/// None with nothing playing.
fn section_headings(has_current: bool, current: usize, manual: std::ops::Range<usize>, n: usize) -> Vec<(usize, Heading)> {
    if !has_current {
        return Vec::new();
    }
    let mut out = Vec::new();
    if !manual.is_empty() {
        out.push((current, Heading::Queue));
    }
    if manual.end.max(current + 1) < n {
        out.push((manual.end.max(current + 1) - 1, Heading::From));
    }
    out
}

/// The whole queue, scrolled to the current song when it changes: the songs already
/// played are above it. Shared by the drawer and now playing.
pub fn queue_list(app: &mut App, ui: &mut Ui, salt: &str) {
    let rows = super::pages::Rows::new(app, ui.input(|i| i.time));
    let q = app.look().app.queue_look;
    let differs = q.thumb_radius.is_some() || q.radius.is_some() || q.pad.is_some() || q.hover_border.is_some() || q.image_zoom.is_some() || q.image_dim.is_some();
    if app.queue.entries.is_empty() {
        ui.label(egui::RichText::new(crate::tr!("ui-empty-queue")).color(theme::text_dim()));
        return;
    }
    let start = app.queue.index.unwrap_or(0);
    // Above the list, so they stay in sight however far up it's scrolled.
    playing_from(app, ui);
    autoplay_toggle(ui, &mut app.autoplay, q.side_pad, crate::tr!("ui-auto-similar"));
    if app.jam.is_host() {
        super::jam::order_row(app, ui, q.side_pad);
    }
    ui.add_space(6.0);
    // A new current song (or a new queue) brings it back to the top of the list.
    let mut area = egui::ScrollArea::vertical().id_salt(("queue", salt)).auto_shrink(false);
    let shown = egui::Id::unique(("queue-at", salt));
    let at = (app.queue.index, app.queue.current().map(|t| t.id.clone()));
    if ui.data(|d| d.get_temp::<(Option<usize>, Option<String>)>(shown)).as_ref() != Some(&at) {
        ui.data_mut(|d| d.insert_temp(shown, at));
        // Peek the 2 most recently played history tracks greyed out right above Now Playing.
        let peek = start.saturating_sub(2);
        area = area.vertical_scroll_offset(peek as f32 * widgets::row_height(ui));
    }
    ui.data_mut(|d| d.insert_temp(egui::Id::unique("in-queue"), differs));
    // Mixing: the line between two songs to come opens their transition.
    let dj_gaps = app.dj_on() && !app.jam.guest();
    let mut dj_pick = None;
    // What's to come in its two parts, each under its heading: "Next in queue", the songs
    // added by hand, then "Next from" the list (or autoplay).
    let manual = app.queue.manual_range();
    let from_name = app.next_from().map(|name| crate::tr!("queue-next-from", name = name.as_str())).unwrap_or_else(|| crate::tr!("queue-next-up").to_owned());
    area.show(ui, |ui| {
        let accent = app.accent_color();
        let (queue_state, liked, acts, has_current, drag) = (&app.queue, &app.liked, &mut app.actions, app.queue.index.is_some(), &mut app.row_drag);
        let queue = &queue_state.entries;
        // Songs can be dragged into another order, those played too, as in YouTube Music's
        // queue, and songs dragged in from other lists land where they're let go; in a jam,
        // by the host.
        let (list, movable) = (egui::Id::unique(("queue", salt)), !app.jam.guest());
        let current_gap = if has_current { q.current_gap } else { 0.0 };
        let headings = section_headings(has_current, start, manual.clone(), queue.len());
        let gaps: Vec<(usize, f32)> = headings.iter().enumerate().map(|(k, (after, _))| (*after, if k == 0 { current_gap } else { 0.0 } + SECTION_HEADING_H)).collect();
        let gaps = if headings.is_empty() && current_gap > 0.0 { vec![(start, current_gap)] } else { gaps };
        let h = widgets::row_height(ui);
        // Global cross-device recent play history (Mac + iPhone combined, greyed out above current queue).
        let current_vid = queue.get(start).map(|e| e.track.id.as_str());
        let queue_history_vids: std::collections::HashSet<&str> = queue.iter().take(start).map(|e| e.track.id.as_str()).collect();
        let global_history: Vec<crate::model::Track> = app
            .library_db
            .recent_play_history(20)
            .unwrap_or_default()
            .into_iter()
            .filter(|ev| Some(ev.video_id.as_str()) != current_vid && !queue_history_vids.contains(ev.video_id.as_str()))
            .fold(Vec::new(), |mut acc, ev| {
                if !acc.iter().any(|t: &crate::model::Track| t.id == ev.video_id) && acc.len() < 8 {
                    acc.push(crate::model::Track {
                        id: ev.video_id,
                        title: ev.title,
                        artists: if ev.artist.is_empty() { Vec::new() } else { vec![crate::model::Link { name: ev.artist, id: None }] },
                        album: ev.album.map(|name| crate::model::Link { name, id: None }),
                        duration: ev.duration_secs,
                        thumbs: ev.art_url.map(|url| vec![crate::model::Thumb { url, width: 0, height: 0 }]).unwrap_or_default(),
                        ..Default::default()
                    });
                }
                acc
            });
        let history_total = (if has_current { start } else { 0 }) + global_history.len();
        if history_total > 0 {
            ui.horizontal(|ui| {
                ui.add_space(q.side_pad);
                ui.label(egui::RichText::new(format!("HISTORY ({history_total})")).font(theme::semibold(11.0)).color(theme::text_faint()));
            });
            ui.add_space(2.0);
            for t in global_history.iter().rev() {
                let o = widgets::RowOpts { in_queue: true, ..rows.opts(liked, t, None, false) };
                let row = ui
                    .scope(|ui| {
                        ui.multiply_opacity(0.42);
                        widgets::track_row(ui, t, &o, acts)
                    })
                    .inner;
                if row.clicked() {
                    acts.push(Action::Play(vec![t.clone()], 0));
                }
            }
        }
        // Capture top AFTER history rows so "Next up" aligns cleanly below the currently playing row!
        let top = ui.cursor().top();
        widgets::visible_rows_gaps(ui, queue.len(), &gaps, |ui, i| {
            let entry = &queue[i];
            let t = &entry.track;
            let current = i == start && has_current;
            let is_history = has_current && i < start;
            if movable && !current {
                row_drag::grip_entry(ui, drag, list, i, entry);
            }
            let queue_remove = (!current && drag.is_none()).then_some(i);
            let added = match entry.jam.as_ref().and_then(|j| j.by.as_deref()) {
                Some(name) => Some(crate::tr!("player-added-by", name = name)),
                None => queue_state.is_mixed(&t.id).then(|| crate::tr!("settings-smart-shuffle").to_owned()),
            };
            let o = widgets::RowOpts { current, added, queue_remove, in_queue: true, ..rows.opts(liked, t, None, false) };
            let row = if is_history {
                ui.scope(|ui| {
                    ui.multiply_opacity(0.45);
                    widgets::track_row(ui, t, &o, acts)
                })
                .inner
            } else {
                widgets::track_row(ui, t, &o, acts)
            };
            if row.clicked() {
                // The playing row pauses/resumes instead of doing nothing.
                acts.push(if current { Action::TogglePlay } else { Action::QueueJump(i) });
            }
            if dj_gaps && i >= start && i + 1 < queue.len() && drag.is_none() && super::dj::queue_gap(ui, row.rect, i) {
                dj_pick = Some((t.clone(), queue[i + 1].track.clone()));
            }
        });
        // The headings, in the spaces left for them.
        let left = ui.max_rect().left() + q.side_pad;
        for (k, (after, heading)) in headings.iter().enumerate() {
            let above: f32 = gaps.iter().take(k).map(|(_, px)| px).sum();
            let y = top + (after + 1) as f32 * h + above + if k == 0 { current_gap } else { 0.0 };
            let text = match heading {
                Heading::Queue => crate::tr!("queue-next-in-queue").to_owned(),
                Heading::From => from_name.clone(),
            };
            let r = Rect::from_min_size(pos2(left, y), vec2(ui.max_rect().right() - left, SECTION_HEADING_H));
            if ui.is_rect_visible(r) {
                let font = theme::semibold(13.0);
                // "Next in queue" has its own Clear, at its right end: only its songs go.
                let clear_w = match heading {
                    Heading::Queue => clear_next_in_queue(ui, r.with_max_x(r.right() - q.side_pad), acts),
                    Heading::From => 0.0,
                };
                let at = pos2(r.left(), r.center().y - ui.fonts_mut(|f| f.row_height(&font)) / 2.0);
                let shown = text_at(ui, at, &text, font, theme::text_dim(), r.width() - 8.0 - clear_w);
                ui.interact(shown, ui.scope_id().with(("queue-heading", k)), Sense::hover()).widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &text));
            }
        }
        let spaced = [gaps.first().copied(), gaps.get(1).copied()];
        let rows = row_drag::Rows { top, first: 0, lowest: 0, end: queue.len(), accent, spaced };
        if let Some(d) = row_drag::feedback(ui, drag, list, rows) {
            acts.push(Action::QueueMove { from: d.from, gap: d.gap, id: d.id, entry: d.entry });
        }
        if movable && let Some((gap, track)) = row_drag::receive(ui, drag, list, rows) {
            acts.push(Action::QueueInsert { gap, track });
        }
    });
    ui.data_mut(|d| d.insert_temp(egui::Id::unique("in-queue"), false));
    if let Some(pair) = dj_pick {
        app.dj_open_panel(Some(pair));
    }
}

/// A dim Clear at the right end of the "Next in queue" heading in `rect`, brighter on
/// hover: its songs go, the song playing and "Next from" staying. How wide it is, with a gap.
fn clear_next_in_queue(ui: &mut Ui, rect: Rect, acts: &mut Vec<Action>) -> f32 {
    let font = theme::semibold(13.0);
    let label = crate::tr!("queue-clear");
    let size = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), theme::text_dim()).size();
    let area = Align2::RIGHT_CENTER.anchor_size(pos2(rect.right() - 2.0, rect.center().y), size);
    let name = crate::tr!("queue-clear-next-in-queue");
    let link = named(ui.interact(area.expand(4.0), ui.scope_id().with("queue-clear-manual"), Sense::click()), name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let color = if link.hovered() { theme::text() } else { theme::text_dim() };
    widgets::focus_ring(ui, &link, area.expand(4.0), 6.0);
    ui.painter().text(area.right_center(), Align2::RIGHT_CENTER, label, font, color);
    if link.clicked() {
        acts.push(Action::QueueClearManual);
    }
    size.x + 16.0
}

// ------------------------------------------------------------------ toast

pub(super) fn toast_hovered(ctx: &egui::Context) -> bool {
    let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("toast"));
    ctx.pointer_hover_pos().is_some_and(|pointer| ctx.memory(|m| {
        m.areas().is_visible(&layer) && m.area_rect(layer.id).is_some_and(|r| r.contains(pointer))
    }))
}

/// Whether files dropped on the window go onto the Uploader's list rather than straight up
/// to the library: while it's open, and while signed out, when the list holds them until
/// sign-in.
pub fn drops_to_uploader(on_uploader: bool, signed_in: bool) -> bool {
    on_uploader || !signed_in
}

/// What the drop overlay says: a title and the lines under it.
#[derive(Clone, Debug, PartialEq)]
struct DropMessage {
    title: String,
    lines: Vec<String>,
}

/// What letting go of `paths` will do (`hovered` files, where the platform doesn't say
/// which): upload them, stage them in the Uploader (until sign-in, signed out), or nothing,
/// for files that aren't audio it takes.
fn drop_message(paths: &[std::path::PathBuf], hovered: usize, on_uploader: bool, signed_in: bool) -> DropMessage {
    let staging = drops_to_uploader(on_uploader, signed_in);
    let takes = |p: &std::path::PathBuf| if staging { crate::uploader::is_supported_audio(p) } else { super::account::uploadable(p) };
    let (taken, total) = if paths.is_empty() { (hovered, hovered) } else { (paths.iter().filter(|p| takes(p)).count(), paths.len()) };
    let formats = if staging { crate::tr!("nav-drop-stage-formats") } else { crate::tr!("nav-drop-formats") };
    if taken == 0 {
        return DropMessage { title: crate::tr!("nav-drop-none", count = total.max(1)), lines: vec![crate::tr!("nav-drop-only-audio", formats = formats)] };
    }
    let title = if staging { crate::tr!("nav-drop-stage", count = taken) } else { crate::tr!("nav-drop-upload", count = taken) };
    let mut lines = vec![formats.to_owned()];
    if !signed_in {
        lines.push(crate::tr!("nav-drop-staged-until-sign-in").to_owned());
    }
    if total > taken {
        lines.push(crate::tr!("nav-drop-skipped", count = total - taken));
    }
    DropMessage { title, lines }
}

/// While files are dragged over the window: what letting go of them will do (see
/// [`drop_message`]; `logic` does it).
pub fn drop_overlay(app: &App, ctx: &egui::Context) {
    let dragging = ctx.input(|i| !i.raw.hovered_files.is_empty());
    let e = theme::anim_bool(ctx, "drop-overlay", dragging, 0.15);
    if e <= 0.001 {
        return;
    }
    // Kept while it fades out, once the files have gone.
    let kept = egui::Id::unique("drop-overlay-message");
    let message = if dragging {
        let (paths, hovered): (Vec<std::path::PathBuf>, usize) = ctx.input(|i| (i.raw.hovered_files.iter().filter_map(|f| f.path.clone()).collect(), i.raw.hovered_files.len()));
        let m = drop_message(&paths, hovered, app.page == Page::Uploader, app.logged_in);
        ctx.data_mut(|d| d.insert_temp(kept, m.clone()));
        m
    } else {
        let Some(m) = ctx.data(|d| d.get_temp::<DropMessage>(kept)) else { return };
        m
    };
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::unique("drop-overlay")).order(egui::Order::Foreground).fixed_pos(screen.min).interactable(false).show(ctx, |ui| {
        ui.multiply_opacity(theme::ease_out(e));
        let p = ui.painter();
        p.rect_filled(screen, 0.0, theme::with_alpha(theme::chrome()[0], 0.82));
        let accent = app.accent_color();
        // The whole window takes the drop: its edge says so.
        let zone = screen.shrink(CARD_GAP * 2.0);
        p.rect_stroke(zone, CARD_RADIUS + 4.0, egui::Stroke::new(2.0, theme::with_alpha(accent, 0.7)), egui::StrokeKind::Inside);
        p.rect_filled(zone.shrink(2.0), CARD_RADIUS + 2.0, theme::with_alpha(accent, 0.05));
        let c = zone.center() - vec2(0.0, 30.0) + vec2(0.0, 8.0 * (1.0 - theme::ease_out(e)));
        p.circle_filled(c, 34.0, theme::with_alpha(accent, 0.16));
        icon_at(ui, c, icon::UPLOAD, 28.0, accent);
        let title = widgets::galley(ui, &message.title, theme::semibold(20.0), theme::text(), zone.width() - 64.0);
        p.galley(pos2(c.x - title.size().x / 2.0, c.y + 50.0), title, theme::text());
        let mut y = c.y + 82.0;
        for line in &message.lines {
            let g = widgets::galley(ui, line, theme::regular(14.0), theme::text_dim(), zone.width() - 64.0);
            let h = g.size().y;
            p.galley(pos2(c.x - g.size().x / 2.0, y), g, theme::text_dim());
            y += h + 4.0;
        }
    });
}

pub fn toast(app: &mut App, ctx: &egui::Context, now: f64) {
    let Some((msg, shown)) = &app.toast else { return };
    if *shown < 0.0 {
        return;
    }
    let (msg, shown) = (msg.clone(), *shown);
    let age = (now - shown) as f32;
    let tl = app.look().app.toast_look.clone();
    let hold = app.toast_hold();
    let undo = app.undo.is_some();
    // With animations off it's there from its first frame, not a frame later.
    let shown = if theme::anim_off() { 1.0 } else { theme::ease_out(age / theme::secs(0.25) as f32) };
    let t = shown * (1.0 - ((age - hold) / theme::secs(0.4) as f32).clamp(0.0, 1.0));
    let screen = ctx.content_rect();
    let mut clicked = false;
    egui::Area::new(egui::Id::unique("toast"))
        .order(egui::Order::Tooltip)
        .pivot(Align2::CENTER_BOTTOM)
        // Above the player bar; in the mini player, over the strip's middle.
        .fixed_pos(Pos2::new(screen.center().x, if screen.height() < 200.0 { screen.center().y + 22.0 } else { screen.bottom() - 104.0 } + 14.0 * (1.0 - t)))
        .show(ctx, |ui| {
            ui.set_opacity(t);
            let glass = app.look().app.glass.toast.filter(|_| crate::shader::glass_ready());
            // One radius for the frost and the frame, so the frost doesn't show past a capped corner.
            let radius = tl.radius.clamp(0.0, 40.0);
            if let (Some(g), Some(last)) = (glass, ctx.memory(|m| m.area_rect(egui::Id::unique("toast")))) {
                crate::shader::frost(ui.painter(), last, crate::shader::Frost { look: g, radius, opacity: t, fade: 0.0 });
            }
            egui::Frame::new()
                .fill(match crate::preset::hex(&tl.color).filter(|_| !theme::light()) {
                    // A pale see-through toast under light text only works frosted.
                    Some(c) if glass.is_none() && tl.alpha < 0.6 && tl.text_color.is_empty() && c.r() as u32 + c.g() as u32 + c.b() as u32 > 380 => theme::menu_fill_solid(),
                    Some(c) => theme::with_alpha(c, if glass.is_some() { tl.alpha } else { tl.alpha.max(0.85) }),
                    None if glass.is_some() => theme::menu_fill(),
                    None => theme::menu_fill_solid(),
                })
                .stroke(egui::Stroke::new(tl.border[1], theme::glass(tl.border[0])))
                .corner_radius(radius as u8)
                .inner_margin(egui::Margin::symmetric(18, 12))
                .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: theme::shade(0.45) })
                .show(ui, |ui| {
                    ui.set_max_width(520.0);
                    let color = crate::preset::hex(&tl.text_color).filter(|_| !theme::light()).unwrap_or_else(theme::text);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(msg.as_str()).font(theme::regular(14.0)).color(color));
                        if undo {
                            ui.add_space(10.0);
                            let text = ui.painter().layout_no_wrap(crate::tr!("ui-undo").to_owned(), theme::semibold(14.0), color);
                            let (r, resp) = ui.allocate_exact_size(text.size(), Sense::click());
                            let resp = named(resp, crate::tr!("ui-undo")).on_hover_text(crate::tr!("ui-undo-shortcut")).on_hover_cursor(egui::CursorIcon::PointingHand);
                            if resp.hovered() {
                                ui.painter().hline(r.x_range(), r.bottom(), egui::Stroke::new(1.0, color));
                            }
                            widgets::focus_ring(ui, &resp, r.expand(3.0), 4.0);
                            ui.painter().galley(r.min, text, color);
                            clicked = resp.clicked();
                        }
                    });
                });
        });
    if clicked {
        app.actions.push(Action::Undo);
    }
    // Frames only while it fades in or out; in between it just waits.
    if (theme::secs(0.25) as f32..hold).contains(&age) {
        ctx.request_repaint_after(std::time::Duration::from_secs_f32(hold - age));
    } else if age < hold + theme::secs(0.4) as f32 {
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::{BG_BRIGHTNESS, BG_SPEED, QUEUE_W, autoplay_toggle, load_anim_speed, load_factor, fitted_sidebar_w, load_queue_w, logo_in_bar, parse_sidebar_w, save_anim_speed, search_box_layout, tempo_parts, toolbar_mark_budget, toolbar_mark_height, toolbar_section_mark};

    #[test]
    fn song_bar_controls_clear_each_other_in_every_theme() {
        use super::{bar_grid, right_button_count, song_bar_place, song_bar_room, song_title_width, transport_extent, COMPACT_VOLUME_ROOM, FULL_VOLUME_ROOM};
        use egui::{Pos2, Rect, vec2};
        for theme in crate::preset::all() {
            let chrome = &theme.chrome;
            for window in [760.0, 900.0, 1200.0] {
                let width = if chrome.player_bar == crate::preset::PlayerBar::Floating {
                    (window - 2.0 * chrome.bar_margin[0]).min(chrome.bar_max_px.unwrap_or(f32::INFINITY))
                } else if theme.app.page_card {
                    // On its own surface, inset from the window's sides.
                    window - 2.0 * super::CARD_GAP
                } else {
                    window
                };
                let grid = bar_grid(chrome, Rect::from_min_size(Pos2::ZERO, vec2(width, chrome.bar_height)));
                // None on, or both: DJ mixing and a jam.
                for modes in [0, 2] {
                    for tempo in [false, true] {
                        for dislike in [false, true] {
                            let at = format!("{} at {window} px (modes on: {modes}, speed: {tempo}, Dislike: {dislike})", theme.id);
                            // Without their names, which only take room that's free.
                            let count = right_button_count(modes, tempo);
                            // Now playing, More, output, queue and lyrics.
                            assert_eq!(count, 5.0 + f32::from(modes) + if tempo { 1.0 } else { 0.0 }, "{at}: a mode that's on has its slot");
                            let tail = if dislike { 116.0 } else { 80.0 };
                            let (art, title, room) = song_bar_place(chrome, &grid, 2_000.0, dislike, count);
                            let middle_end = if grid.song_middle { title + song_title_width(&grid, room) + tail } else { 0.0 };
                            let time_w = super::time_widths(chrome.time_at, if theme.app.all_bold { 88.0 } else { 76.0 }).room;
                            let plan = song_bar_room(chrome, &grid, count, middle_end, time_w);
                            let extent = transport_extent(chrome, plan.tight);
                            let transport_min = grid.transport.x - extent;
                            let transport_max = grid.transport.x + extent;
                            if grid.song_middle {
                                assert!(transport_max <= art - grid.art_side / 2.0, "{at}: Repeat overlaps the cover");
                            } else {
                                let title_w = song_title_width(&grid, transport_min - 14.0 - tail - title);
                                assert!(title + title_w + tail <= transport_min, "{at}: song buttons overlap Shuffle");
                            }
                            let time_right = grid.row.right() - count * plan.right_step
                                - if plan.compact_vol { COMPACT_VOLUME_ROOM } else { FULL_VOLUME_ROOM };
                            let time_left = time_right - if plan.time_fits { time_w } else { 0.0 };
                            assert!(time_left + 0.01 >= transport_max.max(middle_end), "{at}: time or volume overlaps the song or Repeat ({plan:?})");
                        }
                    }
                }
            }
        }
    }

    /// The drop overlay says what letting go does: files that aren't audio are said to be
    /// skipped, or that nothing will happen; signed out, the songs wait in the Uploader
    /// until sign-in; the Uploader takes the formats it converts too.
    #[test]
    fn the_drop_overlay_says_what_a_drop_will_do() {
        use super::drop_message;
        let paths = |names: &[&str]| names.iter().map(std::path::PathBuf::from).collect::<Vec<_>>();
        // Not audio, signed in or out: nothing goes up.
        for signed_in in [false, true] {
            let m = drop_message(&paths(&["notes.txt"]), 1, false, signed_in);
            assert_eq!(m.title, "This file can't be uploaded", "signed in: {signed_in}");
            assert!(m.lines[0].starts_with("Only audio files"), "{m:?}");
        }
        // Signed out: staged until sign-in, WAV among them.
        let m = drop_message(&paths(&["a.mp3", "b.wav", "c.txt"]), 3, false, false);
        assert_eq!(m.title, "Drop to add 2 songs to the Uploader");
        assert!(m.lines[0].contains("WAV"), "{m:?}");
        assert!(m.lines.iter().any(|l| l.contains("until you sign in")), "{m:?}");
        assert!(m.lines.iter().any(|l| l.contains("1 file that isn't audio")), "{m:?}");
        // Signed in, the Uploader open: staged, WAV and all, no sign-in line.
        let m = drop_message(&paths(&["b.wav"]), 1, true, true);
        assert_eq!(m.title, "Drop to add this song to the Uploader");
        assert!(m.lines[0].contains("WAV") && m.lines.len() == 1, "{m:?}");
        // Signed in elsewhere: straight up to the library, which doesn't take WAV.
        let m = drop_message(&paths(&["a.mp3", "b.wav"]), 2, false, true);
        assert_eq!(m.title, "Drop to upload this song to your library");
        assert!(!m.lines[0].contains("WAV"), "{m:?}");
    }

    /// The time over the progress line (or under the transport) takes no room by the
    /// volume, but its click target stays as wide as the time gets: a click on its
    /// digits away from the middle still flips elapsed and remaining.
    #[test]
    fn time_target_keeps_its_width_wherever_the_time_goes() {
        use super::{TimeWidths, time_widths};
        use crate::preset::TimeAt;
        assert_eq!(time_widths(TimeAt::Right, 76.0), TimeWidths { target: 76.0, room: 76.0 });
        assert_eq!(time_widths(TimeAt::AboveProgress, 76.0), TimeWidths { target: 76.0, room: 0.0 });
        assert_eq!(time_widths(TimeAt::UnderTransport, 76.0), TimeWidths { target: 76.0, room: 0.0 });
    }

    #[test]
    fn tempo_tooltip_only_lists_changes_from_normal() {
        assert!(tempo_parts(1.0, 0, 0).next().is_none());
        assert_eq!(tempo_parts(1.25, 0, 0).collect::<Vec<_>>(), ["1.25×"]);
        assert_eq!(tempo_parts(1.0, -1, 0).collect::<Vec<_>>(), ["−1 semitone"]);
        assert_eq!(tempo_parts(1.25, 2, 40).collect::<Vec<_>>(), ["1.25×", "+2 semitones", "Reverb 40%"]);
    }

    /// A theme with the app's name in the top bar shows it there only beside the rail: the
    /// open sidebar has it at its top already (#414).
    #[test]
    fn the_apps_name_shows_once() {
        let bar = crate::preset::all().iter().map(|p| &p.app.top_bar).find(|tb| tb.logo_in_bar).expect("a theme with the name in the bar");
        assert!(logo_in_bar(bar, true, 1200.0));
        assert!(!logo_in_bar(bar, false, 1200.0));
        assert!(!logo_in_bar(bar, true, 500.0));
    }

    /// A long translation of the autoplay toggle stays inside Up next: wider, it would push
    /// the drawer past the window and the page beside it into the drawer (#327).
    #[test]
    fn a_long_autoplay_toggle_keeps_the_page_out_of_up_next() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 600.0));
        let page = std::cell::Cell::new(egui::Rect::NOTHING);
        for _ in 0..2 {
            let raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            ctx.run_ui(raw, |ui| {
                egui::Panel::right("queue").resizable(false).exact_size(QUEUE_W.0).show(ui, |ui| {
                    autoplay_toggle(ui, &mut true, 8.0, &"Reproducir canciones similares automáticamente ".repeat(3));
                });
                egui::CentralPanel::default().show(ui, |ui| page.set(ui.max_rect()));
            })
            .textures_delta
            .clear();
        }
        assert!(page.get().right() <= screen.right() - QUEUE_W.0, "{:?}", page.get());
    }

    /// Up next starts at its own width; saved, it stays between its narrowest and widest.
    #[test]
    fn queue_width_loads_within_its_range() {
        assert_eq!(load_queue_w(None), QUEUE_W.1);
        assert_eq!(load_queue_w(Some("x".into())), QUEUE_W.1);
        assert_eq!(load_queue_w(Some("NaN".into())), QUEUE_W.1);
        assert_eq!(load_queue_w(Some("512".into())), 512.0);
        assert_eq!(load_queue_w(Some("10".into())), QUEUE_W.0);
        assert_eq!(load_queue_w(Some("5000".into())), QUEUE_W.2);
    }

    /// Unsaved or unreadable, the sidebar is the theme's width; saved, it stays in range.
    #[test]
    fn a_saved_sidebar_width_keeps_to_its_range() {
        assert_eq!(parse_sidebar_w("240"), Some(240.0));
        assert_eq!(parse_sidebar_w(" 236\n"), Some(236.0));
        assert_eq!(parse_sidebar_w("10"), Some(200.0));
        assert_eq!(parse_sidebar_w("5000"), Some(300.0));
        assert_eq!(parse_sidebar_w("NaN"), None);
        assert_eq!(parse_sidebar_w(""), None);
        assert_eq!(parse_sidebar_w("wide"), None);
    }

    /// A dragged width leaves the page its room, but the window never takes it below the
    /// theme's; never dragged, it's the theme's.
    #[test]
    fn a_dragged_sidebar_leaves_the_page_room() {
        assert_eq!(fitted_sidebar_w(None, 236.0, 100.0), 236.0);
        assert_eq!(fitted_sidebar_w(Some(290.0), 236.0, 1000.0), 290.0);
        assert_eq!(fitted_sidebar_w(Some(290.0), 236.0, 250.0), 250.0);
        assert_eq!(fitted_sidebar_w(Some(290.0), 236.0, 100.0), 236.0);
        assert_eq!(fitted_sidebar_w(Some(210.0), 236.0, 100.0), 210.0);
    }

    /// Unsaved or unreadable, the background is the theme's own; saved, it stays in range.
    #[test]
    fn background_factors_default_to_the_theme() {
        assert_eq!(load_factor(None, BG_SPEED), 1.0);
        assert_eq!(load_factor(Some("NaN".into()), BG_BRIGHTNESS), 1.0);
        assert_eq!(load_factor(Some("x".into()), BG_SPEED), 1.0);
        assert_eq!(load_factor(Some("1.50".into()), BG_SPEED), 1.5);
        assert_eq!(load_factor(Some("9".into()), BG_BRIGHTNESS), BG_BRIGHTNESS.1);
        assert_eq!(load_factor(Some("0".into()), BG_SPEED), BG_SPEED.0);
        // Off its steps (an older or hand-edited save), it comes back onto them.
        assert_eq!(load_factor(Some("1.05".into()), BG_SPEED), 1.0);
        assert_eq!(load_factor(Some("0.93".into()), BG_BRIGHTNESS), 0.9);
    }

    /// Animation speed goes from the theme's own up to four times as fast, in quarters.
    #[test]
    fn a_saved_animation_speed_loads_on_its_steps_and_in_range() {
        let load = |v: &str| load_factor(Some(v.to_owned()), crate::theme::ANIM_SPEED_RANGE);
        assert_eq!(load_factor(None, crate::theme::ANIM_SPEED_RANGE), 1.0);
        assert_eq!(load("2.00"), 2.0);
        assert_eq!(load("1.3"), 1.25);
        assert_eq!(load("0.5"), 1.0);
        assert_eq!(load("9"), 4.0);
        assert_eq!(load("0"), 1.0);
        assert_eq!(load("fast"), 1.0);
        assert_eq!(load("NaN"), 1.0);
        // Off, the step past the fastest, comes back as Off; a number never loads as it.
        assert_eq!(load_anim_speed(Some(save_anim_speed(crate::theme::ANIM_OFF))), crate::theme::ANIM_OFF);
        assert_eq!(load_anim_speed(Some(save_anim_speed(2.5))), 2.5);
        assert_eq!(load_anim_speed(Some("1000".into())), 4.0);
        assert_eq!(load_anim_speed(None), 1.0);
    }

    /// Off by default, the search box stays beside the navigation buttons with no leading gap.
    #[test]
    fn search_box_layout_defaults_to_left_aligned() {
        let row = egui::Rangef::new(28.0, 1228.0);
        let (lead, w) = search_box_layout(row, 168.0, 70.0, (240.0, 460.0), None, false);
        assert_eq!(lead, 0.0);
        assert_eq!(w, 460.0);

        let (lead, w) = search_box_layout(egui::Rangef::new(28.0, 528.0), 168.0, 70.0, (240.0, 460.0), None, false);
        assert_eq!(lead, 0.0);
        assert_eq!(w, 290.0);
    }

    /// Centered on a wide row, the search box sits on the row's midpoint; on narrow rows it
    /// clamps against left and right controls without overlapping either.
    #[test]
    fn centered_search_box_centers_when_wide_and_clamps_when_narrow() {
        // Wide row: centered on (28 + 1228) / 2 = 628.
        let row = egui::Rangef::new(28.0, 1228.0);
        let left_edge = 168.0;
        let reserve = 70.0;
        let (lead, w) = search_box_layout(row, left_edge, reserve, (240.0, 460.0), None, true);
        let box_left = left_edge + lead;
        assert_eq!(w, 460.0);
        assert_eq!(box_left + w * 0.5, 628.0);
        assert!(box_left >= left_edge);
        assert!(box_left + w <= row.max - reserve);

        // Narrow row where ideal center would cross left controls: clamps to left_edge.
        let narrow = egui::Rangef::new(0.0, 700.0);
        let (lead, w) = search_box_layout(narrow, 160.0, 70.0, (240.0, 460.0), None, true);
        assert_eq!(lead, 0.0);
        assert_eq!(w, 460.0);
        assert!(160.0 + lead + w <= narrow.max - 70.0);

        // Asymmetric right reserve (e.g. window buttons): clamps clear of the right reserve.
        let row = egui::Rangef::new(0.0, 800.0);
        let (lead, w) = search_box_layout(row, 140.0, 280.0, (240.0, 300.0), None, true);
        let box_left = 140.0 + lead;
        assert_eq!(w, 300.0);
        assert!(box_left >= 140.0);
        assert_eq!(box_left + w, row.max - 280.0);

        // Cramped row narrower than narrowest: falls back to left_edge at narrowest width.
        let cramped = egui::Rangef::new(0.0, 360.0);
        let (lead, w) = search_box_layout(cramped, 140.0, 70.0, (240.0, 460.0), None, true);
        assert_eq!(lead, 0.0);
        assert_eq!(w, 240.0);
    }

    /// With a capsule theme on a very wide window, the centered search box centers within the
    /// capsule and stays inside its right edge.
    #[test]
    fn centered_search_box_stays_within_capsule() {
        let row = egui::Rangef::new(28.0, 1828.0);
        let left_edge = 168.0;
        let (lead, w) = search_box_layout(row, left_edge, 70.0, (240.0, 460.0), Some(1400.0), true);
        let box_left = left_edge + lead;
        assert_eq!(w, 460.0);
        // Capsule spans 28..=1428, midpoint 728.
        assert_eq!(box_left + w * 0.5, 728.0);
        assert!(box_left + w <= row.min + 1400.0 - 16.0);
    }

    #[test]
    fn toolbar_section_mark_only_matches_home_and_radio() {
        assert!(toolbar_section_mark(&super::Page::Home).is_some());
        assert!(toolbar_section_mark(&super::Page::Explore).is_some());
        assert!(toolbar_section_mark(&super::Page::Radio).is_some());
        assert!(toolbar_section_mark(&super::Page::ListenLater).is_none());
        assert!(toolbar_section_mark(&super::Page::Settings).is_none());
    }

    #[test]
    fn toolbar_mark_scales_and_hides_before_crowding_search() {
        let ratio = super::super::comet::Mark::Home.ratio();
        let pad = 26.0;
        // Wide row: full 30px height and centered search stays clear of both ends.
        let wide = egui::Rangef::new(28.0, 1028.0);
        let budget = toolbar_mark_budget(wide, 140.0, 70.0, 240.0, None, pad);
        let h = toolbar_mark_height(budget, ratio).unwrap();
        assert_eq!(h, 30.0);
        let after_mark = 140.0 + pad + h * ratio;
        let (lead, w) = search_box_layout(wide, after_mark, 70.0, (240.0, 460.0), None, true);
        assert!(after_mark + lead >= after_mark);
        assert!(after_mark + lead + w <= wide.max - 70.0);

        // Tight row (e.g. expanded sidebar on a narrower window): scales down between 24..30px.
        let tight = egui::Rangef::new(0.0, 575.0);
        let h = toolbar_mark_height(toolbar_mark_budget(tight, 140.0, 70.0, 240.0, None, pad), ratio).unwrap();
        assert!((24.0..30.0).contains(&h));

        // Cramped row: Comet mark hides while a compact Plain title can still fit or hide cleanly.
        let cramped = toolbar_mark_budget(egui::Rangef::new(0.0, 520.0), 140.0, 70.0, 240.0, None, pad);
        assert!(toolbar_mark_height(cramped, ratio).is_none());
        assert!(cramped >= 44.0);
        assert!(toolbar_mark_budget(egui::Rangef::new(0.0, 480.0), 140.0, 70.0, 240.0, None, pad) < 44.0);

        // Slim Mac window (e.g. 680x780 with expanded sidebar, ~400px content row):
        // mark stays hidden and search shrinks gracefully without overlapping the right reserve.
        let slim = egui::Rangef::new(0.0, 400.0);
        assert!(toolbar_mark_budget(slim, 110.0, 70.0, 240.0, None, pad) < 0.0);
        let (lead, w) = search_box_layout(slim, 122.0, 70.0, (120.0, 460.0), None, true);
        assert_eq!(lead, 0.0);
        assert_eq!(w, 208.0);
        assert!(122.0 + lead + w <= slim.max - 70.0);
    }
}
