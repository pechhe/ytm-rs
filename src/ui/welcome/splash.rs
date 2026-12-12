//! Phase opens with one motion per launch, then holds through the final chord.
//! Decode only while opening, and keep just one frame on the GPU.
use std::time::Duration;

use egui::{Color32, Rect, Sense, vec2};

use super::super::App;

const DURATION: f64 = 2.6;
const FADE: f64 = 0.416;
const STILL: f64 = 0.5;
const FPS: f64 = 60.;
const OPENINGS: &[&[u8]] = &[
    include_bytes!("../../../assets/comet/Phase.webp"),
    include_bytes!("../../../assets/comet/Drift.webp"),
    include_bytes!("../../../assets/comet/Pulse.webp"),
    include_bytes!("../../../assets/comet/Flywheel.webp"),
    include_bytes!("../../../assets/comet/Cascade.webp"),
];

// The shared WebPs are exported as independent, opaque frames. Index their
// ANMF chunks once so a busy startup can skip ahead without decoding a backlog.
fn index_frames(mut bytes: &[u8]) -> Option<Vec<&[u8]>> {
    let mut frames = Vec::new();
    bytes = bytes.get(12..)?; // RIFF length and WEBP
    while !bytes.is_empty() {
        let size = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
        if bytes.starts_with(b"ANMF") {
            let frame = bytes.get(8..8 + size)?;
            if frame.get(..6)? != [0; 6] || frame.get(15)? & 2 == 0 {
                return None; // offset or blended frame
            }
            frames.push(frame.get(16..)?);
        }
        bytes = bytes.get(8 + size + size % 2..)?;
    }
    (!frames.is_empty()).then_some(frames)
}

fn decode_frame(payload: &[u8]) -> Option<egui::ColorImage> {
    // Present the selected frame's VP8 chunk as a still WebP to the image decoder.
    let mut bytes = Vec::with_capacity(payload.len() + 12);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(payload.len() as u32 + 4).to_le_bytes());
    bytes.extend_from_slice(b"WEBP");
    bytes.extend_from_slice(payload);
    let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::WebP)
        .ok()?
        .into_rgba8();
    Some(egui::ColorImage::from_rgba_premultiplied(
        [image.width() as usize, image.height() as usize],
        &image,
    ))
}

#[derive(Default)]
pub(super) struct Clock {
    start: Option<f64>,
    gone: bool,
    frames: Option<Vec<&'static [u8]>>,
    next: usize,
    texture: Option<egui::TextureHandle>,
    #[cfg(target_os = "macos")]
    sound: Option<objc2::rc::Retained<objc2_app_kit::NSSound>>,
}

impl Clock {
    pub(super) fn end(&mut self) {
        self.gone = true;
        self.frames = None;
        self.texture = None;
        #[cfg(target_os = "macos")]
        if let Some(sound) = self.sound.take() {
            sound.stop();
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn play(&mut self) {
        use objc2::AnyThread;
        use objc2_app_kit::NSSound;
        if let Some(sound) = self.sound.take() {
            sound.stop();
        }
        let data = objc2_foundation::NSData::with_bytes(include_bytes!(
            "../../../assets/comet/Afterimage.wav"
        ));
        self.sound = NSSound::initWithData(NSSound::alloc(), &data).filter(|s| s.play());
    }

    pub(super) fn phase(&mut self, now: f64, sound: bool, still: bool) -> Option<f64> {
        if self.gone {
            return None;
        }
        if self.start.is_none() && !still {
            let choice = getrandom::u32().unwrap_or_default() as usize % OPENINGS.len();
            self.frames = index_frames(OPENINGS[choice]);
        }
        let t = now - *self.start.get_or_insert(now);
        if t >= if still && !sound { STILL } else { DURATION } {
            self.end();
            return None;
        }
        Some(t)
    }

    fn frame(&mut self, ctx: &egui::Context, time: f64) {
        let Some(frames) = &self.frames else { return };
        let target = ((time * FPS) as usize).min(frames.len() - 1);
        if target < self.next {
            return;
        }
        self.next = target + 1;
        let Some(image) = decode_frame(frames[target]) else {
            return;
        };
        if let Some(texture) = &mut self.texture {
            texture.set(image, egui::TextureOptions::LINEAR);
        } else {
            self.texture = Some(ctx.load_texture("phase", image, egui::TextureOptions::LINEAR));
        }
    }
}

pub(super) fn show(app: &mut App, ctx: &egui::Context, now: f64) {
    if app.welcome.splash.gone {
        return;
    }
    let still = super::reduce_motion();
    let sound =
        cfg!(target_os = "macos") && app.startup_sound && !app.playing() && !app.radio_ui.front;
    let clock = &mut app.welcome.splash;
    #[cfg(target_os = "macos")]
    if clock.start.is_none() && sound {
        clock.play();
    }
    if !app.retro {
        // Plain opens directly into the app, even with the optional chime enabled.
        clock.gone = true;
        return;
    }
    let Some(t) = clock.phase(now, sound, still) else {
        return;
    };
    let fade = if still && !sound {
        (t - 0.35) / 0.15
    } else {
        (t - (DURATION - FADE)) / FADE
    };
    let alpha = 1.0 - crate::theme::ease_in_out(fade.clamp(0., 1.) as f32);
    if !still {
        clock.frame(ctx, t);
    }
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::unique("splash"))
        .order(egui::Order::Tooltip)
        .fixed_pos(screen.min)
        .interactable(true)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            let width = (rect.width() * 1.22).min(rect.height() * 1.6).min(1080.);
            let r = Rect::from_center_size(rect.center(), vec2(width, width / 1.6));
            ui.painter()
                .rect_filled(rect, 0., Color32::from_rgb(4, 3, 9).gamma_multiply(alpha));
            let tint = Color32::WHITE.gamma_multiply(alpha);
            if let Some(texture) = &clock.texture {
                ui.painter().image(
                    texture.id(),
                    r,
                    Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                    tint,
                );
            } else {
                egui::Image::new(egui::include_image!("../../../assets/comet/Still.jpg"))
                    .tint(tint)
                    .paint_at(ui, r);
            }
            if resp.clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                clock.end();
            }
        });
    if !still && t < DURATION - FADE {
        ctx.request_repaint();
    } else {
        ctx.request_repaint_after(Duration::from_millis(16));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_opening_can_seek_straight_to_the_resolved_mark() {
        for bytes in OPENINGS {
            let frames = index_frames(bytes).unwrap();
            let hold = ((DURATION - FADE) * FPS) as usize;
            assert_eq!(decode_frame(frames[hold]).unwrap().size, [864, 540]);
            assert_ne!(frames[0], frames[hold]);
        }
    }

    #[test]
    fn sign_on_holds_the_chord_once_and_releases_the_last_frame() {
        let mut clock = Clock::default();
        assert_eq!(clock.phase(10., false, false), Some(0.));
        let ctx = egui::Context::default();
        clock.frame(&ctx, 0.);
        clock.frame(&ctx, 1.5);
        assert_eq!(clock.texture.as_ref().unwrap().size(), [864, 540]);
        assert_eq!(clock.next, 91);
        assert!(clock.phase(12.5, false, false).is_some());
        assert_eq!(clock.phase(12.61, false, false), None);
        assert!(clock.texture.is_none());
        assert_eq!(clock.phase(13., false, false), None);
    }

    #[test]
    fn reduced_motion_is_brief_and_skipping_ends_even_a_chime() {
        let mut clock = Clock::default();
        assert_eq!(clock.phase(0., false, true), Some(0.));
        assert_eq!(clock.phase(0.5, false, true), None);
        let mut clock = Clock::default();
        clock.phase(0., true, true);
        assert!(clock.phase(1., true, true).is_some());
        clock.end();
        assert_eq!(clock.phase(1.01, true, true), None);
    }
}
