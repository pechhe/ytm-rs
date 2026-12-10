//! Read the active browser page URL on macOS (Phi Browser agent socket + AppleScript browsers).

#[derive(Clone, Debug)]
pub struct ForeignApp {
    pub bundle_id: String,
    pub name: String,
}

#[cfg(target_os = "macos")]
mod mac {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use anyhow::{Result, bail};
    use base64::Engine as _;
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceApplicationKey, NSWorkspaceDidActivateApplicationNotification};
    use objc2_foundation::{NSBundle, NSNotification, NSString};

    use super::ForeignApp;

    static LAST_FOREIGN: Mutex<Option<ForeignApp>> = Mutex::new(None);
    static TRACKER_STARTED: OnceLock<()> = OnceLock::new();

    const PHI_BUILDS: &[&str] = &["com.phibrowser.canary.Mac", "com.phibrowser.Mac"];

    const SCRIPTABLE_BROWSERS: &[(&str, &str)] = &[
        ("com.apple.Safari", "current tab"),
        ("com.google.Chrome", "active tab"),
        ("com.brave.Browser", "active tab"),
        ("com.microsoft.edgemac", "active tab"),
        ("company.thebrowser.Browser", "active tab"),
        ("com.vivaldi.Vivaldi", "active tab"),
        ("org.chromium.Chromium", "active tab"),
    ];

    fn own_bundle_id() -> Option<String> {
        let bundle = NSBundle::mainBundle();
        bundle.bundleIdentifier().map(|s| s.to_string())
    }

    fn app_info(app: &NSRunningApplication) -> Option<ForeignApp> {
        let bundle_id = app.bundleIdentifier()?.to_string();
        let name = app
            .localizedName()
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| bundle_id.clone());
        Some(ForeignApp { bundle_id, name })
    }

    /// Observe macOS app activations so clicking Peach Music's menu bar item (or opening
    /// Peach Music's window) remembers which browser the user was just in.
    pub fn start_tracker() {
        TRACKER_STARTED.get_or_init(|| {
            let own = own_bundle_id();
            let ws = NSWorkspace::sharedWorkspace();
            if let Some(front) = ws.frontmostApplication()
                && let Some(info) = app_info(&front)
                && own.as_deref() != Some(info.bundle_id.as_str())
            {
                *LAST_FOREIGN.lock().unwrap() = Some(info);
            }
            let nc = ws.notificationCenter();
            let block = RcBlock::new(move |note: std::ptr::NonNull<NSNotification>| {
                // SAFETY: AppKit passes a valid NSNotification pointer to the observer callback.
                let note = unsafe { note.as_ref() };
                let Some(info) = note.userInfo() else { return };
                // SAFETY: NSWorkspaceApplicationKey is a constant Foundation string.
                let key: &NSString = unsafe { NSWorkspaceApplicationKey };
                let Some(val) = info.objectForKey(key) else { return };
                let Ok(app) = Retained::downcast::<NSRunningApplication>(val) else { return };
                let Some(foreign) = app_info(&app) else { return };
                if own.as_deref() == Some(foreign.bundle_id.as_str()) {
                    return;
                }
                *LAST_FOREIGN.lock().unwrap() = Some(foreign);
            });
            // SAFETY: notification name constant and observer registration on the main thread.
            let name: &NSString = unsafe { NSWorkspaceDidActivateApplicationNotification };
            let observer = unsafe { nc.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block) };
            // Keep the observer registered for the lifetime of the app.
            std::mem::forget(observer);
            std::mem::forget(block);
        });
    }

    /// Snapshot the browser app the user was in right now (must be called on the main thread
    /// before spawning background work).
    pub fn snapshot_browser() -> Option<ForeignApp> {
        let own = own_bundle_id();
        let ws = NSWorkspace::sharedWorkspace();
        if let Some(front) = ws.frontmostApplication()
            && let Some(info) = app_info(&front)
            && own.as_deref() != Some(info.bundle_id.as_str())
        {
            *LAST_FOREIGN.lock().unwrap() = Some(info.clone());
            return Some(info);
        }
        LAST_FOREIGN.lock().unwrap().clone()
    }

    fn phi_socket_paths(preferred_bundle: Option<&str>) -> Vec<PathBuf> {
        let Some(user_dirs) = directories::UserDirs::new() else {
            return Vec::new();
        };
        let support = user_dirs.home_dir().join("Library").join("Application Support");
        let mut ordered: Vec<&str> = Vec::new();
        if let Some(pref) = preferred_bundle
            && PHI_BUILDS.contains(&pref)
        {
            ordered.push(pref);
        }
        for &b in PHI_BUILDS {
            if !ordered.contains(&b) {
                ordered.push(b);
            }
        }
        ordered
            .into_iter()
            .filter_map(|build| {
                let pointer = support.join(build).join("CDPAgentSocket");
                let text = std::fs::read_to_string(pointer).ok()?;
                let first = text.lines().next()?.trim();
                (!first.is_empty()).then(|| PathBuf::from(first))
            })
            .collect()
    }

    /// Minimal RFC 6455 WebSocket client over a Unix domain socket for Phi's `/phi-agent`.
    struct PhiSocket {
        stream: UnixStream,
        buf: Vec<u8>,
    }

    impl PhiSocket {
        fn connect(path: &PathBuf, deadline: Instant) -> Result<Self> {
            let stream = UnixStream::connect(path).map_err(|_| anyhow::anyhow!("Phi isn't running"))?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                bail!("the browser didn't answer in time");
            }
            stream.set_read_timeout(Some(remaining))?;
            stream.set_write_timeout(Some(remaining))?;

            let mut key_bytes = [0u8; 16];
            getrandom::fill(&mut key_bytes).map_err(|e| anyhow::anyhow!("random key: {e}"))?;
            let key = base64::engine::general_purpose::STANDARD.encode(key_bytes);

            let req = format!(
                "GET /phi-agent HTTP/1.1\r\n\
                 Host: localhost\r\n\
                 Upgrade: websocket\r\n\
                 Connection: Upgrade\r\n\
                 Sec-WebSocket-Key: {key}\r\n\
                 Sec-WebSocket-Version: 13\r\n\r\n"
            );
            let mut sock = Self { stream, buf: Vec::new() };
            sock.stream.write_all(req.as_bytes())?;

            let terminator = b"\r\n\r\n";
            loop {
                if let Some(pos) = sock.buf.windows(4).position(|w| w == terminator) {
                    let head = String::from_utf8_lossy(&sock.buf[..pos]).into_owned();
                    sock.buf.drain(..pos + 4);
                    if !head.contains(" 101 ") {
                        if head.contains(" 403 ") {
                            bail!(
                                "Phi refused this app. Allow it in Phi's prompt, or under \
                                 Settings ▸ Developer ▸ Remembered agents."
                            );
                        }
                        let status = head.lines().next().unwrap_or(&head);
                        bail!("Phi refused the connection ({status})");
                    }
                    return Ok(sock);
                }
                sock.fill(deadline)?;
            }
        }

        fn fill(&mut self, deadline: Instant) -> Result<()> {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                bail!("the browser didn't answer in time");
            }
            self.stream.set_read_timeout(Some(remaining))?;
            let mut chunk = [0u8; 8192];
            let n = self.stream.read(&mut chunk).map_err(|e| {
                if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) {
                    anyhow::anyhow!("the browser didn't answer in time")
                } else {
                    anyhow::anyhow!("Phi closed the connection")
                }
            })?;
            if n == 0 {
                bail!("Phi closed the connection");
            }
            self.buf.extend_from_slice(&chunk[..n]);
            Ok(())
        }

        fn read_exact_bytes(&mut self, count: usize, deadline: Instant) -> Result<Vec<u8>> {
            while self.buf.len() < count {
                self.fill(deadline)?;
            }
            Ok(self.buf.drain(..count).collect())
        }

        fn write_frame(&mut self, opcode: u8, payload: &[u8], deadline: Instant) -> Result<()> {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                bail!("the browser didn't answer in time");
            }
            self.stream.set_write_timeout(Some(remaining))?;

            let mut frame = Vec::with_capacity(payload.len() + 14);
            frame.push(0x80 | opcode);
            let len = payload.len();
            if len < 126 {
                frame.push(0x80 | (len as u8));
            } else if len < 65_536 {
                frame.push(0x80 | 126);
                frame.extend_from_slice(&(len as u16).to_be_bytes());
            } else {
                frame.push(0x80 | 127);
                frame.extend_from_slice(&(len as u64).to_be_bytes());
            }
            let mut mask = [0u8; 4];
            getrandom::fill(&mut mask).map_err(|e| anyhow::anyhow!("random mask: {e}"))?;
            frame.extend_from_slice(&mask);
            for (i, &b) in payload.iter().enumerate() {
                frame.push(b ^ mask[i % 4]);
            }
            self.stream.write_all(&frame)?;
            Ok(())
        }

        fn read_text(&mut self, deadline: Instant) -> Result<String> {
            let mut fragments = Vec::new();
            loop {
                let head = self.read_exact_bytes(2, deadline)?;
                let fin = (head[0] & 0x80) != 0;
                let opcode = head[0] & 0x0f;
                let masked = (head[1] & 0x80) != 0;
                let mut len = (head[1] & 0x7f) as usize;
                if len == 126 {
                    let ext = self.read_exact_bytes(2, deadline)?;
                    len = u16::from_be_bytes([ext[0], ext[1]]) as usize;
                } else if len == 127 {
                    let ext = self.read_exact_bytes(8, deadline)?;
                    let mut arr = [0u8; 8];
                    arr.copy_from_slice(&ext);
                    len = u64::from_be_bytes(arr) as usize;
                }
                let mask = if masked { Some(self.read_exact_bytes(4, deadline)?) } else { None };
                let mut payload = self.read_exact_bytes(len, deadline)?;
                if let Some(m) = mask {
                    for (i, b) in payload.iter_mut().enumerate() {
                        *b ^= m[i % 4];
                    }
                }
                match opcode {
                    0x0 => fragments.extend_from_slice(&payload),
                    0x1 | 0x2 => fragments = payload,
                    0x9 => {
                        self.write_frame(0xA, &payload, deadline)?;
                        continue;
                    }
                    0x8 => bail!("Phi closed the connection"),
                    _ => continue,
                }
                if fin {
                    return String::from_utf8(fragments)
                        .map_err(|_| anyhow::anyhow!("Phi sent an unreadable message"));
                }
            }
        }
    }

    fn phi_page(deadline: Instant, bundle: Option<&str>) -> Result<String> {
        let paths = phi_socket_paths(bundle);
        if paths.is_empty() {
            bail!("Phi Browser isn't running");
        }
        let mut denial: Option<anyhow::Error> = None;
        let mut last_err: Option<anyhow::Error> = None;
        let mut connected: Option<PhiSocket> = None;

        for path in &paths {
            match PhiSocket::connect(path, deadline) {
                Ok(sock) => {
                    connected = Some(sock);
                    break;
                }
                Err(e) => {
                    if e.to_string().contains("refused this app") {
                        denial = Some(e);
                    } else {
                        last_err = Some(e);
                    }
                    if bundle.is_some() {
                        break;
                    }
                }
            }
        }

        let Some(mut sock) = connected else {
            return Err(denial.or(last_err).unwrap_or_else(|| anyhow::anyhow!("Phi Browser isn't running")));
        };

        sock.write_frame(
            0x1,
            br#"{"id":1,"type":"agentSpace.spaces.focus","payloadJson":"{}"}"#,
            deadline,
        )?;

        loop {
            let reply = sock.read_text(deadline)?;
            let Ok(msg) = serde_json::from_str::<serde_json::Value>(&reply) else {
                continue;
            };
            if msg.get("id").and_then(|v| v.as_i64()) != Some(1) {
                continue;
            }
            if let Some(err) = msg.get("error").and_then(|v| v.as_str()) {
                bail!("{err}");
            }
            let Some(json_str) = msg.get("responseJson").and_then(|v| v.as_str()) else {
                bail!("Phi sent an unreadable reply");
            };
            let payload: serde_json::Value =
                serde_json::from_str(json_str).map_err(|_| anyhow::anyhow!("Phi sent an unreadable reply"))?;
            if let Some(err) = payload.get("error").and_then(|v| v.as_str()) {
                bail!("{err}");
            }
            let Some(url) = payload
                .get("tab")
                .and_then(|t| t.get("url"))
                .and_then(|u| u.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                bail!("Phi's focused Space has no page open");
            };
            return Ok(url.to_owned());
        }
    }

    fn applescript_url(bundle: &str, tab: &str, timeout: Duration) -> Option<String> {
        let source = format!("tell application id \"{bundle}\" to get URL of {tab} of front window");
        let mut child = Command::new("/usr/bin/osascript")
            .args(["-e", &source])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;

        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        return None;
                    }
                    let mut out = String::new();
                    if let Some(mut stdout) = child.stdout.take() {
                        let _ = stdout.read_to_string(&mut out);
                    }
                    let url = out.trim().to_owned();
                    return (!url.is_empty()).then_some(url);
                }
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(_) => return None,
            }
        }
    }

    /// Resolve the URL of the active page in `browser` (or Phi Browser as fallback if no
    /// specific browser was recently focused). Blocking — run off the UI thread.
    pub fn read_current_page(browser: Option<ForeignApp>) -> Result<String> {
        // Phi's consent prompt waits on the user, so allow up to 70 seconds.
        let deadline = Instant::now() + Duration::from_secs(70);

        if let Some(app) = browser {
            if app.bundle_id.starts_with("com.phibrowser.") {
                return phi_page(deadline, Some(&app.bundle_id)).map_err(|e| anyhow::anyhow!("Phi: {e}"));
            }
            if let Some((_, tab)) = SCRIPTABLE_BROWSERS.iter().find(|(b, _)| *b == app.bundle_id) {
                if let Some(url) = applescript_url(&app.bundle_id, tab, Duration::from_secs(20)) {
                    return Ok(url);
                }
                bail!(
                    "{} has no page in front, or hasn't allowed Peach Music yet \
                     (System Settings ▸ Privacy & Security ▸ Automation).",
                    app.name
                );
            }
            if app.bundle_id == "org.mozilla.firefox" {
                bail!("Firefox can't be asked for its current page. Paste the URL or use Phi or Safari.");
            }
            if let Ok(url) = phi_page(Instant::now() + Duration::from_secs(10), None) {
                return Ok(url);
            }
            bail!("{} isn't a browser — open the page in Phi, Safari, or Chrome first.", app.name);
        }

        if let Ok(url) = phi_page(deadline, None) {
            return Ok(url);
        }
        bail!("Open the page you want in Phi, Safari, or Chrome, then click Grab This Page again.");
    }
}

#[cfg(target_os = "macos")]
pub use mac::{read_current_page, snapshot_browser, start_tracker};

#[cfg(not(target_os = "macos"))]
pub fn start_tracker() {}

#[cfg(not(target_os = "macos"))]
pub fn snapshot_browser() -> Option<ForeignApp> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn read_current_page(_browser: Option<ForeignApp>) -> anyhow::Result<String> {
    anyhow::bail!("Grab This Page reads your active browser on macOS. Paste a URL instead.")
}
