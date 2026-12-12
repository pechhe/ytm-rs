//! Phase opens with one motion per launch, then holds through the final chord.
//! Decode only while opening, and keep just one frame on the GPU.
use std::sync::{Arc, Condvar, Mutex};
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

fn decode_frame_into(bytes: &mut Vec<u8>, payload: &[u8]) -> Option<egui::ColorImage> {
    // Present the selected frame's VP8 chunk as a still WebP to the image decoder.
    bytes.clear();
    bytes.reserve(payload.len() + 12);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(payload.len() as u32 + 4).to_le_bytes());
    bytes.extend_from_slice(b"WEBP");
    bytes.extend_from_slice(payload);
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::WebP)
        .ok()?
        .into_rgba8();
    Some(egui::ColorImage::from_rgba_premultiplied(
        [image.width() as usize, image.height() as usize],
        &image,
    ))
}

fn decode_frame(payload: &[u8]) -> Option<egui::ColorImage> {
    decode_frame_into(&mut Vec::new(), payload)
}

#[derive(Default)]
struct PrefetchSlot {
    request: Option<usize>,
    ready: Option<(usize, egui::ColorImage)>,
    stop: bool,
}

/// One replaceable request and one completed frame. Never wait for a decode or
/// repeat it on the UI thread when the decoder falls behind the opening clock.
struct Prefetcher {
    slot: Arc<(Mutex<PrefetchSlot>, Condvar)>,
}

impl Prefetcher {
    fn new(frames: Arc<Vec<&'static [u8]>>) -> Option<Self> {
        let slot = Arc::new((Mutex::new(PrefetchSlot::default()), Condvar::new()));
        let worker = Arc::clone(&slot);
        std::thread::Builder::new()
            .name("splash-decode".into())
            .spawn(move || {
                let mut buf = Vec::new();
                let (lock, wake) = &*worker;
                loop {
                    let idx = {
                        let mut s = lock.lock().unwrap();
                        while !s.stop && s.request.is_none() {
                            s = wake.wait(s).unwrap();
                        }
                        if s.stop {
                            return;
                        }
                        s.request.take().unwrap()
                    };
                    if let Some(image) = decode_frame_into(&mut buf, frames[idx]) {
                        lock.lock().unwrap().ready = Some((idx, image));
                    }
                }
            })
            .ok()?;
        Some(Self { slot })
    }

    /// Called only as the playhead advances. On a skipped tick present the most
    /// recent completed frame and request the next one, not the missed backlog.
    fn advance(&self, target: usize, count: usize) -> Option<egui::ColorImage> {
        let (lock, wake) = &*self.slot;
        let mut s = lock.lock().unwrap();
        s.request = (target + 1 < count).then_some(target + 1);
        wake.notify_one();
        let (idx, image) = s.ready.take()?;
        // An initial jump or the final still must resolve exactly.
        (idx == target || (idx < target && target + 1 < count)).then_some(image)
    }
}

impl Drop for Prefetcher {
    fn drop(&mut self) {
        let (lock, wake) = &*self.slot;
        let mut s = lock.lock().unwrap();
        s.stop = true;
        s.request = None;
        s.ready = None;
        wake.notify_one();
    }
}

fn next_repaint(t: f64, next: usize, still: bool, sound: bool) -> Duration {
    let fade_start = if still && !sound { 0.35 } else { DURATION - FADE };
    if t >= fade_start {
        return Duration::from_millis(16);
    }
    let target_t = if still {
        fade_start
    } else {
        (next as f64 / FPS).min(fade_start)
    };
    Duration::from_secs_f64((target_t - t).max(0.0))
}

#[derive(Default)]
pub(super) struct Clock {
    start: Option<f64>,
    gone: bool,
    frames: Option<Arc<Vec<&'static [u8]>>>,
    prefetch: Option<Prefetcher>,
    next: usize,
    texture: Option<egui::TextureHandle>,
    #[cfg(target_os = "macos")]
    sound: Option<objc2::rc::Retained<objc2_app_kit::NSSound>>,
}

impl Clock {
    pub(super) fn end(&mut self) {
        self.gone = true;
        self.prefetch = None;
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
            self.frames = index_frames(OPENINGS[choice]).map(Arc::new);
            self.prefetch = self.frames.as_ref().and_then(|f| Prefetcher::new(Arc::clone(f)));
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
        let image = if let Some(worker) = &self.prefetch {
            let ready = worker.advance(target, frames.len());
            if self.texture.is_none() || self.next == frames.len() {
                ready.or_else(|| decode_frame(frames[target]))
            } else {
                ready
            }
        } else {
            decode_frame(frames[target])
        };
        if self.next == frames.len() {
            self.prefetch = None;
        }
        let Some(image) = image else {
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
    super::super::pace::repaint_after(ctx, next_repaint(t, clock.next, still, sound));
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

    #[test]
    fn repaint_pacing_sleeps_through_static_holds_and_tracks_60fps() {
        assert!((next_repaint(0.0, 0, true, false).as_secs_f64() - 0.35).abs() < 1e-6);
        assert!(
            (next_repaint(0.0, 0, true, true).as_secs_f64() - (DURATION - FADE)).abs() < 1e-6
        );
        assert_eq!(next_repaint(0.4, 0, true, false), Duration::from_millis(16));
        assert!((next_repaint(0.0, 1, false, false).as_secs_f64() - 1.0 / FPS).abs() < 1e-6);
        assert_eq!(
            next_repaint(DURATION - FADE, 132, false, false),
            Duration::from_millis(16)
        );
    }

    #[test]
    fn prefetcher_skips_the_backlog_and_resolves_the_final_frame_exactly() {
        // Drive the slot without starting a worker, so a slow decode is deterministic.
        let slot = Arc::new((Mutex::new(PrefetchSlot::default()), Condvar::new()));
        let worker = Prefetcher { slot: Arc::clone(&slot) };
        let frame = || egui::ColorImage::filled([1, 1], Color32::WHITE);
        assert!(worker.advance(0, 12).is_none());
        assert!(worker.advance(6, 12).is_none());
        assert_eq!(slot.0.lock().unwrap().request, Some(7));
        slot.0.lock().unwrap().ready = Some((7, frame()));
        assert!(worker.advance(8, 12).is_some());
        slot.0.lock().unwrap().ready = Some((9, frame()));
        assert!(worker.advance(11, 12).is_none());
        assert!(slot.0.lock().unwrap().request.is_none());
    }
}
