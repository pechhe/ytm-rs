//! Native full-color Apple Color Emoji rendering for egui on macOS.
//!
//! Splits strings into regular text runs and emoji clusters, rasterizing each unique
//! emoji cluster once via AppKit (`NSBitmapImageRep` + `NSGraphicsContext` + `Apple Color Emoji`)
//! into a Retina RGBA `egui::TextureHandle` so playlist, folder, and divider emojis render
//! in vibrant full color rather than monochrome fallback outlines.

use std::collections::HashMap;
use std::sync::Mutex;

use egui::{Align2, Color32, ColorImage, FontId, Rect, TextureHandle, TextureOptions, Ui, pos2, vec2};

/// A parsed segment of a string: either regular text or a single emoji grapheme cluster.
#[derive(Debug, PartialEq, Eq)]
pub enum Segment<'a> {
    Text(&'a str),
    Emoji(&'a str),
}

/// True if `c` starts or belongs to an emoji sequence that benefits from color rasterization.
fn is_emoji_base(c: char) -> bool {
    let u = c as u32;
    matches!(
        u,
        0x1F1E6..=0x1F1FF // Regional indicator flags
            | 0x1F300..=0x1F5FF // Misc symbols & pictographs (🌗, 🍂, 🌞, 🍄, 🎁, 💍, 🏁...)
            | 0x1F600..=0x1F64F // Emoticons
            | 0x1F680..=0x1F6FF // Transport & map symbols
            | 0x1F7E0..=0x1F7FF // Colored geometric shapes
            | 0x1F900..=0x1F9FF // Supplemental symbols & pictographs (👾...)
            | 0x1FA00..=0x1FAFF // Symbols & pictographs extended-A (🩵...)
            | 0x23E9..=0x23FA // Media symbols (⏩, ⏭, ⏯, ⏹...)
            | 0x2600..=0x26FF // Misc symbols (☀️, ❄️, ⚡, ☕, ☠️...)
            | 0x2700..=0x27BF // Dingbats (✨, ❤️, ❄️...)
            | 0x2B50 // ⭐
            | 0x2B55 // ⭕
            | 0x3030
            | 0x303D
            | 0x3297
            | 0x3299
    )
}

fn is_emoji_modifier(c: char) -> bool {
    let u = c as u32;
    matches!(
        u,
        0xFE0E..=0xFE0F // Variation selectors
            | 0x200D // Zero-width joiner
            | 0x20E3 // Combining enclosing keycap
            | 0x1F3FB..=0x1F3FF // Skin tone modifiers
            | 0xE0020..=0xE007F // Tag characters (subdivision flags)
    )
}

/// Split `s` into plain text and color-emoji grapheme clusters.
pub fn split_segments(s: &str) -> Vec<Segment<'_>> {
    let mut out = Vec::new();
    let mut text_start = 0usize;
    let mut chars = s.char_indices().peekable();

    while let Some((idx, c)) = chars.next() {
        // Keycap sequences (e.g. "1️⃣") or standard emoji bases.
        let is_keycap = matches!(c, '0'..='9' | '#' | '*')
            && chars
                .peek()
                .is_some_and(|&(_, n)| n == '\u{FE0F}' || n == '\u{20E3}');
        if !is_emoji_base(c) && !is_keycap {
            continue;
        }
        if idx > text_start {
            out.push(Segment::Text(&s[text_start..idx]));
        }
        let emoji_start = idx;
        let mut emoji_end = idx + c.len_utf8();

        // Regional indicator pair (flags).
        if matches!(c as u32, 0x1F1E6..=0x1F1FF)
            && let Some(&(ni, nc)) = chars.peek()
            && matches!(nc as u32, 0x1F1E6..=0x1F1FF)
        {
            chars.next();
            emoji_end = ni + nc.len_utf8();
        }

        // Consume modifiers, variation selectors, and ZWJ chains.
        while let Some(&(ni, nc)) = chars.peek() {
            if nc == '\u{200D}' {
                chars.next();
                emoji_end = ni + nc.len_utf8();
                if let Some((ji, jc)) = chars.next() {
                    emoji_end = ji + jc.len_utf8();
                }
            } else if is_emoji_modifier(nc) {
                chars.next();
                emoji_end = ni + nc.len_utf8();
            } else {
                break;
            }
        }
        out.push(Segment::Emoji(&s[emoji_start..emoji_end]));
        text_start = emoji_end;
    }

    if text_start < s.len() {
        out.push(Segment::Text(&s[text_start..]));
    }
    out
}

/// True if `s` contains any emoji cluster we rasterize in color.
pub fn contains_emoji(s: &str) -> bool {
    s.chars().any(is_emoji_base)
}

static CACHE: Mutex<Option<HashMap<String, Option<TextureHandle>>>> = Mutex::new(None);

fn texture_for(ctx: &egui::Context, cluster: &str) -> Option<TextureHandle> {
    let mut guard = CACHE.lock().unwrap();
    let map = guard.get_or_insert_with(HashMap::new);
    if let Some(cached) = map.get(cluster) {
        return cached.clone();
    }
    let handle = rasterize_emoji(cluster).map(|img| {
        ctx.load_texture(
            format!("apple-emoji-{cluster}"),
            img,
            TextureOptions::LINEAR,
        )
    });
    map.insert(cluster.to_owned(), handle.clone());
    handle
}

/// Paint single-line text at `pos` (left-aligned, vertically centered on `center_y`)
/// with inline full-color Apple Color Emoji and clean ellipsis truncation at `max_width`.
pub fn paint_line_centered(
    ui: &Ui,
    x: f32,
    center_y: f32,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) {
    if max_width <= 4.0 || text.is_empty() {
        return;
    }
    if !contains_emoji(text) {
        let galley = ui.fonts_mut(|f| {
            let mut job = egui::text::LayoutJob::single_section(
                text.to_owned(),
                egui::TextFormat::simple(font, color),
            );
            job.wrap = egui::text::TextWrapping {
                max_width,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            f.layout_job(job)
        });
        let y = center_y - galley.size().y * 0.5;
        ui.painter().galley(pos2(x, y), galley, color);
        return;
    }

    let emoji_px = (font.size * 1.12).round();
    let mut cursor_x = x;
    let right_limit = x + max_width;
    let segments = split_segments(text);

    for (idx, seg) in segments.iter().enumerate() {
        let remaining = right_limit - cursor_x;
        if remaining <= 4.0 {
            break;
        }
        match seg {
            Segment::Emoji(cluster) => {
                if remaining < emoji_px {
                    ui.painter().text(
                        pos2(cursor_x, center_y),
                        Align2::LEFT_CENTER,
                        "…",
                        font.clone(),
                        color,
                    );
                    break;
                }
                if let Some(tex) = texture_for(ui.ctx(), cluster) {
                    let rect = Rect::from_center_size(
                        pos2(cursor_x + emoji_px * 0.5, center_y),
                        vec2(emoji_px, emoji_px),
                    );
                    let tint = Color32::from_rgba_unmultiplied(255, 255, 255, color.a());
                    ui.painter().image(
                        tex.id(),
                        rect,
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        tint,
                    );
                    cursor_x += emoji_px + 1.0;
                } else {
                    let galley = ui.fonts_mut(|f| {
                        f.layout_no_wrap((*cluster).to_owned(), font.clone(), color)
                    });
                    let w = galley.size().x;
                    ui.painter()
                        .galley(pos2(cursor_x, center_y - galley.size().y * 0.5), galley, color);
                    cursor_x += w;
                }
            }
            Segment::Text(run) => {
                let is_last = idx + 1 == segments.len();
                let galley = ui.fonts_mut(|f| {
                    let mut job = egui::text::LayoutJob::single_section(
                        (*run).to_owned(),
                        egui::TextFormat::simple(font.clone(), color),
                    );
                    job.wrap = egui::text::TextWrapping {
                        max_width: remaining,
                        max_rows: 1,
                        break_anywhere: true,
                        overflow_character: Some('…'),
                    };
                    f.layout_job(job)
                });
                let w = galley.size().x;
                let y = center_y - galley.size().y * 0.5;
                ui.painter().galley(pos2(cursor_x, y), galley, color);
                cursor_x += w;
                if !is_last && w >= remaining - 2.0 {
                    break;
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn rasterize_emoji(cluster: &str) -> Option<ColorImage> {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{AnyThread as _, class, msg_send};
    use objc2_app_kit::{NSBitmapImageRep, NSDeviceRGBColorSpace};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    const PX: usize = 48;
    const FONT_PT: f64 = 38.0;

    // SAFETY: AppKit drawing into an offscreen NSBitmapImageRep on the main UI thread.
    unsafe {
        let rep = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            PX as isize,
            PX as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            (PX * 4) as isize,
            32,
        )?;

        let data_ptr = rep.bitmapData();
        if data_ptr.is_null() {
            return None;
        }
        std::ptr::write_bytes(data_ptr, 0, PX * PX * 4);

        let ctx_cls = class!(NSGraphicsContext);
        let prev_ctx: Option<Retained<AnyObject>> = msg_send![ctx_cls, currentContext];
        let new_ctx: Option<Retained<AnyObject>> =
            msg_send![ctx_cls, graphicsContextWithBitmapImageRep: &*rep];
        let new_ctx = new_ctx?;
        let _: () = msg_send![ctx_cls, setCurrentContext: &*new_ctx];

        let font_name = NSString::from_str("AppleColorEmoji");
        let font_cls = class!(NSFont);
        let font: Option<Retained<AnyObject>> =
            msg_send![font_cls, fontWithName: &*font_name, size: FONT_PT];
        let font = match font {
            Some(f) => f,
            None => {
                let fallback: Option<Retained<AnyObject>> =
                    msg_send![font_cls, systemFontOfSize: FONT_PT];
                fallback?
            }
        };

        let key = NSString::from_str("NSFont");
        let dict_cls = class!(NSDictionary);
        let attrs: Retained<AnyObject> =
            msg_send![dict_cls, dictionaryWithObject: &*font, forKey: &*key];

        let ns_str = NSString::from_str(cluster);
        let size: NSSize = msg_send![&*ns_str, sizeWithAttributes: &*attrs];
        let x = ((PX as f64 - size.width) * 0.5).max(0.0);
        let y = ((PX as f64 - size.height) * 0.5).max(0.0);
        let draw_rect = NSRect::new(NSPoint::new(x, y), NSSize::new(size.width.max(1.0), size.height.max(1.0)));
        let _: () = msg_send![&*ns_str, drawInRect: draw_rect, withAttributes: &*attrs];

        let _: () = msg_send![&*new_ctx, flushGraphics];
        let prev_ptr: *const AnyObject = prev_ctx.as_deref().map_or(std::ptr::null(), std::ptr::from_ref);
        let _: () = msg_send![ctx_cls, setCurrentContext: prev_ptr];

        let raw = std::slice::from_raw_parts(data_ptr, PX * PX * 4);
        let mut pixels = Vec::with_capacity(PX * PX);
        let mut any_visible = false;
        for chunk in raw.as_chunks::<4>().0 {
            let a = chunk[3];
            if a > 0 {
                any_visible = true;
            }
            // NSBitmapImageRep stores premultiplied RGBA; Color32::from_rgba_premultiplied matches directly.
            pixels.push(Color32::from_rgba_premultiplied(chunk[0], chunk[1], chunk[2], a));
        }
        any_visible.then_some(ColorImage {
            size: [PX, PX],
            source_size: vec2(PX as f32, PX as f32),
            pixels,
        })
    }
}

#[cfg(not(target_os = "macos"))]
fn rasterize_emoji(_cluster: &str) -> Option<ColorImage> {
    None
}
