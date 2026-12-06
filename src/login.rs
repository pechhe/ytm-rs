//! "Sign in with Google" and "Sign in to Spotify" windows.
//!
//! Opens the service's normal sign-in page in the system webview (WebView2 on Windows,
//! WKWebView on macOS, WebKitGTK on Linux), waits until the flow lands on the app's
//! site, then hands the session cookies (HttpOnly ones included) to the app.
//!
//! The window runs in a child process (`ytm-rs --login <dir>`): tao and winit crash
//! when both pump windows in one process (STATUS_FATAL_USER_CALLBACK_EXCEPTION), and a
//! separate process also returns all webview memory to the OS once sign-in ends.

use std::path::PathBuf;

use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::WindowBuilder;
use wry::{PageLoadEvent, WebContext, WebViewBuilder};

/// Which sign-in.
#[derive(Clone, Copy)]
pub enum Site {
    /// youtube.com, for YouTube Music.
    Google,
    /// open.spotify.com, for the Spotify transfer.
    Spotify,
}

impl Site {
    fn flag(self) -> &'static str {
        match self {
            Site::Google => FLAG,
            Site::Spotify => SPOTIFY_FLAG,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Site::Google => crate::tr!("login-youtube"),
            Site::Spotify => crate::tr!("transfer-sign-in-spotify"),
        }
    }

    fn start(self) -> &'static str {
        match self {
            Site::Google => "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F",
            Site::Spotify => "https://accounts.spotify.com/en/login?continue=https%3A%2F%2Fopen.spotify.com%2F",
        }
    }

    /// Where the flow lands once signed in.
    fn home(self) -> &'static str {
        match self {
            Site::Google => "https://music.youtube.com/",
            Site::Spotify => "https://open.spotify.com/",
        }
    }

    /// The cookie that only a signed-in session has.
    fn session_cookie(self) -> &'static str {
        match self {
            Site::Google => "SAPISID",
            Site::Spotify => "sp_dc",
        }
    }
}

pub enum Outcome {
    /// Google: the `Cookie` header value for youtube.com. Spotify: the `sp_dc` cookie's value.
    Cookie(String),
    Cancelled,
    Failed(String),
}

/// Safari's user agent (macOS always reports 10_15_7 here, whatever the version).
#[cfg(target_os = "macos")]
const SAFARI_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";

/// Command-line flags that make the binary run only a sign-in window.
pub const FLAG: &str = "--login";
pub const SPOTIFY_FLAG: &str = "--login-spotify";

/// Show the sign-in window in a child process; `done` is called exactly once.
pub fn spawn(site: Site, profile_dir: PathBuf, done: impl FnOnce(Outcome) + Send + 'static) {
    std::thread::Builder::new()
        .name("login".into())
        .spawn(move || {
            let res = std::env::current_exe().and_then(|exe| {
                let mut cmd = std::process::Command::new(exe);
                crate::proxy::pass_to(&mut cmd);
                webkit_env(&mut cmd);
                cmd.arg(site.flag())
                    .arg(&profile_dir)
                    .arg(crate::i18n::current())
                    .stdin(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .output()
            });
            done(match res {
                Err(e) => Outcome::Failed(format!("could not start sign-in window: {e}")),
                Ok(out) => {
                    let text = String::from_utf8_lossy(&out.stdout);
                    let line = text.lines().last().unwrap_or_default();
                    if let Some(c) = line.strip_prefix("cookie ") {
                        Outcome::Cookie(c.to_owned())
                    } else if let Some(e) = line.strip_prefix("failed ") {
                        Outcome::Failed(e.to_owned())
                    } else if line == "cancelled" {
                        Outcome::Cancelled
                    } else {
                        Outcome::Failed(format!("sign-in window exited unexpectedly ({})", out.status))
                    }
                }
            })
        })
        .expect("spawn login thread");
}

/// For a webview window's process. WebKitGTK's DMA-BUF renderer draws nothing at all
/// with NVIDIA's own driver on many cards, so the window stays blank: there it draws
/// the older way. `WEBKIT_DISABLE_DMABUF_RENDERER=0` keeps it.
pub fn webkit_env(cmd: &mut std::process::Command) {
    const VAR: &str = "WEBKIT_DISABLE_DMABUF_RENDERER";
    if cfg!(target_os = "linux") && std::env::var_os(VAR).is_none() && std::path::Path::new("/proc/driver/nvidia/version").exists() {
        cmd.env(VAR, "1");
    }
}

/// Entry point of the child process: run the window and report on stdout.
pub fn child_main(site: Site, profile_dir: PathBuf) {
    match run(site, profile_dir) {
        Ok(Outcome::Cookie(c)) => println!("cookie {c}"),
        Ok(Outcome::Cancelled) => println!("cancelled"),
        Ok(Outcome::Failed(e)) => println!("failed {e}"),
        Err(e) => println!("failed {e:#}"),
    }
}

/// Put the webview in its window. On Linux it goes in the GTK box tao made for it:
/// wry's plain `build` only works with an X11 window that already exists, and these
/// start hidden (and Wayland has no such window at all).
pub fn build_in<'a>(builder: WebViewBuilder<'a>, window: &'a tao::window::Window) -> wry::Result<wry::WebView> {
    #[cfg(target_os = "linux")]
    {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        builder.build_gtk(window.default_vbox().expect("tao makes a vbox by default"))
    }
    #[cfg(not(target_os = "linux"))]
    builder.build(window)
}

/// The cookies the browser would send to `url`.
#[cfg(not(target_os = "macos"))]
fn cookies_for(webview: &wry::WebView, url: &str) -> wry::Result<Vec<wry::cookie::Cookie<'static>>> {
    webview.cookies_for_url(url)
}

/// On macOS wry's `cookies_for_url` keeps only cookies set for exactly the page's host, so
/// Google's, set for `.youtube.com`, never came back and signing in never finished.
#[cfg(target_os = "macos")]
fn cookies_for(webview: &wry::WebView, url: &str) -> wry::Result<Vec<wry::cookie::Cookie<'static>>> {
    let host = url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
    Ok(webview.cookies()?.into_iter().filter(|c| c.domain().is_some_and(|d| domain_matches(&host, d))).collect())
}

/// Whether a cookie for `domain` (".youtube.com", "youtube.com", "music.youtube.com")
/// goes to `host`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn domain_matches(host: &str, domain: &str) -> bool {
    let domain = domain.trim_start_matches('.').to_ascii_lowercase();
    let host = host.to_ascii_lowercase();
    !domain.is_empty() && (host == domain || host.ends_with(&format!(".{domain}")))
}

/// Delete the webview profile so the next sign-in starts fresh (on sign-out, and after
/// signing in). The browser processes can hold its files for a moment after the
/// window closes, so it tries again for a few seconds; blocks meanwhile.
pub fn forget(profile_dir: &std::path::Path) {
    for tries in 1..=10 {
        match std::fs::remove_dir_all(profile_dir) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) if tries == 10 => log::warn!("couldn't delete the sign-in window's profile {}: {e}", profile_dir.display()),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(500)),
        }
    }
}

/// WKWebView has no profile folder (wry ignores the context's on macOS), so each
/// profile gets a data store of its own (macOS 14+; older ones share the default),
/// named by an id kept in the folder. `forget` deletes the folder, so the next sign-in
/// starts from a fresh store.
#[cfg(target_os = "macos")]
fn store_id(profile_dir: &std::path::Path) -> [u8; 16] {
    use sha1::Digest;
    let file = profile_dir.join("store-id");
    if let Ok(saved) = std::fs::read(&file)
        && let Ok(id) = <[u8; 16]>::try_from(saved.as_slice())
    {
        return id;
    }
    let seed = format!("{} {:?} {}", profile_dir.display(), std::time::SystemTime::now(), std::process::id());
    let mut id = [0u8; 16];
    id.copy_from_slice(&sha1::Sha1::digest(seed)[..16]);
    let _ = std::fs::create_dir_all(profile_dir);
    let _ = std::fs::write(&file, id);
    id
}

/// The sign-in window's macOS menu bar. Without one WKWebView takes no Command shortcuts:
/// it hands them to the main menu, so Command-V couldn't paste an email, password or code.
#[cfg(target_os = "macos")]
mod menu {
    use objc2::runtime::Sel;
    use objc2::{MainThreadOnly, sel};
    use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem};
    use objc2_foundation::{MainThreadMarker, NSString};

    /// A menu item that sends `action` to whatever has focus, on Command-`key`
    /// (Shift-Command-`key` with `shift`).
    pub(super) struct Item {
        pub title: &'static str,
        pub action: Sel,
        pub key: &'static str,
        pub shift: bool,
    }

    fn item(title: &'static str, action: Sel, key: &'static str, shift: bool) -> Option<Item> {
        Some(Item { title, action, key, shift })
    }

    /// Each menu's title and items; `None` is a separator. Quit and Close both close the
    /// window, so the event loop sees `CloseRequested` and reports "cancelled": the
    /// application's own `terminate:` would end the process before it says anything.
    pub(super) fn menus() -> [(&'static str, Vec<Option<Item>>); 3] {
        [
            // macOS shows the app's name for the first menu, whatever its title.
            ("", vec![item(crate::tr!("login-menu-hide"), sel!(hide:), "h", false), None, item(crate::tr!("login-menu-quit"), sel!(performClose:), "q", false)]),
            (
                crate::tr!("login-menu-edit"),
                vec![
                    item(crate::tr!("login-menu-undo"), sel!(undo:), "z", false),
                    item(crate::tr!("login-menu-redo"), sel!(redo:), "z", true),
                    None,
                    item(crate::tr!("login-menu-cut"), sel!(cut:), "x", false),
                    item(crate::tr!("login-menu-copy"), sel!(copy:), "c", false),
                    item(crate::tr!("login-menu-paste"), sel!(paste:), "v", false),
                    item(crate::tr!("login-menu-select-all"), sel!(selectAll:), "a", false),
                ],
            ),
            (
                crate::tr!("login-menu-window"),
                vec![item(crate::tr!("login-menu-minimize"), sel!(performMiniaturize:), "m", false), item(crate::tr!("login-menu-close"), sel!(performClose:), "w", false)],
            ),
        ]
    }

    /// Make `menus` the application's main menu. Called once the app has finished
    /// launching, as AppKit expects; tao never sets a main menu of its own.
    pub(super) fn install(mtm: MainThreadMarker) {
        let bar = NSMenu::new(mtm);
        for (title, items) in menus() {
            let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
            for entry in items {
                let Some(i) = entry else {
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    continue;
                };
                // SAFETY: each action is a standard responder message with no target, so
                // AppKit sends it only to a responder in focus that implements it.
                let mi = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &NSString::from_str(i.title), Some(i.action), &NSString::from_str(i.key)) };
                if i.shift {
                    mi.setKeyEquivalentModifierMask(NSEventModifierFlags::Command | NSEventModifierFlags::Shift);
                }
                menu.addItem(&mi);
            }
            let top = NSMenuItem::new(mtm);
            top.setSubmenu(Some(&menu));
            bar.addItem(&top);
        }
        NSApplication::sharedApplication(mtm).setMainMenu(Some(&bar));
    }
}

fn run(site: Site, profile_dir: PathBuf) -> anyhow::Result<Outcome> {
    let mut event_loop = EventLoopBuilder::<()>::with_user_event().build();

    let window = WindowBuilder::new()
        .with_title(site.title())
        .with_inner_size(tao::dpi::LogicalSize::new(480.0, 720.0))
        .build(&event_loop)?;

    let proxy = event_loop.create_proxy();
    #[cfg(target_os = "macos")]
    let store = store_id(&profile_dir);
    let mut context = WebContext::new(Some(profile_dir));
    let builder = WebViewBuilder::new_with_web_context(&mut context);
    #[cfg(target_os = "macos")]
    let builder = {
        use wry::WebViewBuilderExtDarwin;
        // WKWebView's own user agent has no "Version/… Safari/…", so YouTube Music takes it
        // for an unknown browser and shows "not optimized for your browser" instead of the
        // site. Say it's Safari, which is the engine it is.
        builder.with_data_store_identifier(store).with_user_agent(SAFARI_UA)
    };
    // Google binds a sign-in from a browser that offers device-bound sessions to a key
    // only that browser holds (`__Secure-1PSIDRTS`, renewed every 10 minutes), so the
    // copy the app takes stops working after some hours. Without them Google signs in
    // the way it does Firefox and Safari, and the copy lasts.
    let webview = build_in(
        crate::proxy::webview(builder, matches!(site, Site::Google))
            .with_url(site.start())
            .with_on_page_load_handler(move |ev, url| {
                if matches!(ev, PageLoadEvent::Finished) && url.starts_with(site.home()) {
                    let _ = proxy.send_event(());
                }
            }),
        &window,
    )?;

    let mut outcome = Outcome::Cancelled;
    event_loop.run_return(|event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            #[cfg(target_os = "macos")]
            Event::NewEvents(tao::event::StartCause::Init) => menu::install(objc2_foundation::MainThreadMarker::new().expect("tao runs on the main thread")),
            Event::UserEvent(()) => match cookies_for(&webview, site.home()) {
                Ok(cookies) => {
                    // Landing there while signed out also fires this; only a signed-in
                    // session has the session cookie (SAPISID, sp_dc).
                    if let Some(c) = cookies.iter().find(|c| c.name() == site.session_cookie()) {
                        outcome = Outcome::Cookie(match site {
                            Site::Spotify => c.value().to_owned(),
                            Site::Google => cookies.iter().map(|c| format!("{}={}", c.name(), c.value())).collect::<Vec<_>>().join("; "),
                        });
                        *flow = ControlFlow::Exit;
                    }
                }
                Err(e) => {
                    outcome = Outcome::Failed(format!("could not read cookies: {e}"));
                    *flow = ControlFlow::Exit;
                }
            },
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *flow = ControlFlow::Exit,
            _ => {}
        }
    });
    drop(webview);
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::domain_matches;

    #[test]
    fn parent_domain_cookies_go_to_subdomains() {
        assert!(domain_matches("music.youtube.com", ".youtube.com"));
        assert!(domain_matches("music.youtube.com", "youtube.com"));
        assert!(domain_matches("music.youtube.com", "music.youtube.com"));
        assert!(!domain_matches("music.youtube.com", "accounts.google.com"));
        assert!(!domain_matches("music.youtube.com", "tube.com"));
        assert!(!domain_matches("evilyoutube.com", ".youtube.com"));
    }

    /// The menu's actions, shortcuts and titles, from `menus()` (no AppKit objects, so
    /// this runs off the main thread).
    #[cfg(target_os = "macos")]
    fn shortcuts(menu: usize) -> Vec<Option<(&'static str, &'static str, &'static str, bool)>> {
        super::menu::menus()[menu].1.iter().map(|e| e.as_ref().map(|i| (i.title, i.action.name().to_str().unwrap(), i.key, i.shift))).collect()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn edit_menu_has_the_standard_shortcuts() {
        let menus = super::menu::menus();
        assert_eq!(menus[1].0, "Edit");
        assert_eq!(
            shortcuts(1),
            [
                Some(("Undo", "undo:", "z", false)),
                Some(("Redo", "redo:", "z", true)),
                None,
                Some(("Cut", "cut:", "x", false)),
                Some(("Copy", "copy:", "c", false)),
                Some(("Paste", "paste:", "v", false)),
                Some(("Select All", "selectAll:", "a", false)),
            ]
        );
    }

    /// Quit and Close close the window (which reports "cancelled") rather than ending the
    /// process, which would leave the app with no answer.
    #[cfg(target_os = "macos")]
    #[test]
    fn quit_and_close_close_the_window() {
        assert_eq!(shortcuts(0), [Some(("Hide", "hide:", "h", false)), None, Some(("Quit", "performClose:", "q", false))]);
        assert_eq!(shortcuts(2), [Some(("Minimize", "performMiniaturize:", "m", false)), Some(("Close", "performClose:", "w", false))]);
    }
}
