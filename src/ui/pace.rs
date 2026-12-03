//! Frame pacing: no more frames than the screen can show.
//!
//! Vsync holds frames to the refresh rate, unless the graphics driver is set to force it
//! off (NVIDIA's "Vertical sync: Off"): then every input event is a frame, ~1000 fps
//! with a 1000 Hz mouse (issue #71).

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

static STATE: Mutex<Option<Pace>> = Mutex::new(None);

struct Pace {
    last: Instant,
    gap: Option<Duration>,
    gap_checked: Instant,
    window: Instant,
    frames: u32,
    worst: Duration,
}

/// Waits out the rest of the gap since the last frame. The gap is a little under one
/// refresh, so a working vsync sets the pace and this never waits. Only throttle when
/// the monitor rate is known; a guess could hold back a faster screen.
///
/// eframe has no hook after a frame is shown, so the wait comes after input is read:
/// input that arrives meanwhile shows a frame later, about what vsync costs anyway.
///
/// Dev hooks: YTM_FPS=<hz> holds each frame to exactly 1/<hz> s instead, as vsync does
/// on a visible window of that refresh rate (test windows sit off-screen, where Windows
/// gives them ~21 fps); YTM_FPS_LOG logs the rate reached every 5 s.
pub(super) fn frame(ctx: &egui::Context, frame: &eframe::Frame) {
    // A second pass in the same frame is no new frame.
    if ctx.current_pass_index() > 0 {
        return;
    }
    static DEV_HZ: OnceLock<Option<f64>> = OnceLock::new();
    let dev_hz = *DEV_HZ.get_or_init(|| std::env::var("YTM_FPS").ok().and_then(|v| v.parse().ok()));
    let gap = || match dev_hz {
        Some(hz) => Some(Duration::from_secs_f64(1.0 / hz)),
        None => refresh_gap(frame),
    };
    let mut st = STATE.lock().unwrap();
    let now = Instant::now();
    let p = st.get_or_insert_with(|| Pace { last: now, gap: gap(), gap_checked: now, window: now, frames: 0, worst: Duration::ZERO });
    // The window may have moved to a screen with another refresh rate.
    if now - p.gap_checked >= Duration::from_secs(1) {
        p.gap = gap();
        p.gap_checked = now;
    }
    if let Some(next) = p.gap.map(|g| p.last + g)
        && next > now
    {
        std::thread::sleep(next - now);
    }
    let start = Instant::now();
    p.worst = p.worst.max(start - p.last);
    p.last = start;
    p.frames += 1;
    let span = p.last.duration_since(p.window).as_secs_f64();
    if span >= 5.0 {
        if std::env::var_os("YTM_FPS_LOG").is_some() {
            log::info!("fps {:.1}, longest frame {} ms", p.frames as f64 / span, p.worst.as_millis());
        }
        p.window = p.last;
        p.frames = 0;
        p.worst = Duration::ZERO;
    }
}

#[cfg(not(target_os = "macos"))]
fn refresh_gap(_frame: &eframe::Frame) -> Option<Duration> {
    crate::fullscreen::refresh_rate().map(|hz| Duration::from_secs_f64(0.9 / hz))
}

#[cfg(target_os = "macos")]
fn refresh_gap(frame: &eframe::Frame) -> Option<Duration> {
    use objc2::runtime::{NSObject, NSObjectProtocol};
    use objc2::{msg_send, sel};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    // Metal's vsynced drawable queue already paces itself. On Apple Silicon, OpenGL
    // can return from swap before the next refresh even with a swap interval of one.
    if crate::renderer::active() != crate::renderer::Renderer::OpenGl {
        return None;
    }
    let RawWindowHandle::AppKit(handle) = frame.window_handle().ok()?.as_raw() else { return None };
    // SAFETY: eframe calls us on the main thread with a live NSView. Its window and
    // screen can be absent, and the ProMotion API exists only since macOS 12.
    let hz = unsafe {
        let view = &*handle.ns_view.as_ptr().cast::<objc2_app_kit::NSView>();
        view.window().and_then(|window| {
            let screen: Option<objc2::rc::Retained<NSObject>> = msg_send![&*window, screen];
            let screen = screen?;
            if !screen.respondsToSelector(sel!(maximumFramesPerSecond)) {
                return None;
            }
            let hz: isize = msg_send![&*screen, maximumFramesPerSecond];
            (hz > 0).then_some(hz as f64)
        })
    }.or_else(|| frame.winit_window()?.current_monitor()?.refresh_rate_millihertz().filter(|&hz| hz > 0).map(|hz| f64::from(hz) / 1000.0))?;
    // Leave a little slack for the swap/compositor; this is a ceiling, not a display link.
    Some(Duration::from_secs_f64(0.95 / hz))
}

/// Asks for the next frame `gap` after this one began. A delay given to egui counts from
/// the moment it's asked, partway through the frame, so a whole frame's work and the
/// drawing would add to it and miss the screen's refresh.
pub(super) fn repaint_after(ctx: &egui::Context, gap: Duration) {
    let began = STATE.lock().unwrap().as_ref().map_or_else(Instant::now, |p| p.last);
    ctx.request_repaint_after(gap.saturating_sub(began.elapsed()));
}
