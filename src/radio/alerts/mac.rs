//! macOS: the alerts as the system's user notifications, scheduled with the notification
//! center so they come whether or not the app is running. Only an app bundle has an
//! identity to send them as; run as a bare binary (`cargo run`), there are none.

use std::ptr::NonNull;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, define_class, msg_send};
use objc2_foundation::{NSArray, NSBundle, NSDictionary, NSError, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification, UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSettings, UNNotificationSound, UNTimeIntervalNotificationTrigger, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};

use ytm_core::radio::follow::Alert;

const URL_KEY: &str = "station_url";
const NAME_KEY: &str = "station_name";

static OPENED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
static WAKE: OnceLock<fn()> = OnceLock::new();
/// What the person last said to notifications: 0 not known, 1 allowed, 2 turned off.
static ALLOWED: AtomicU8 = AtomicU8::new(0);

pub fn available() -> bool {
    static BUNDLED: OnceLock<bool> = OnceLock::new();
    *BUNDLED.get_or_init(|| NSBundle::mainBundle().bundleIdentifier().is_some())
}

fn center() -> Option<Retained<UNUserNotificationCenter>> {
    available().then(UNUserNotificationCenter::currentNotificationCenter)
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the delegate keeps no state.
    #[unsafe(super(NSObject))]
    #[name = "PeachMusicRadioAlerts"]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        /// Pressed: the app opens on its station (see `take_opened`).
        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(&self, _center: &UNUserNotificationCenter, response: &UNNotificationResponse, done: &block2::DynBlock<dyn Fn()>) {
            pressed(&response.notification().request().content().userInfo());
            done.call(());
        }

        /// With the app in front: shown all the same.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(&self, _center: &UNUserNotificationCenter, _n: &UNNotification, done: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>) {
            done.call((UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::List | UNNotificationPresentationOptions::Sound,));
        }
    }
);

pub fn set_wake(wake: fn()) {
    let _ = WAKE.set(wake);
}

/// Before the app finishes launching, so a notification that launched it is passed on.
pub fn install() {
    let Some(center) = center() else { return };
    // SAFETY: a plain NSObject subclass's init.
    let delegate: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(), init] };
    center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // The center holds its delegate weakly: this one lives as long as the app.
    std::mem::forget(delegate);
}

/// A notification pressed, by what it carries (`add`'s `userInfo`): its station is opened.
fn pressed(info: &NSDictionary) {
    let get = |key: &str| {
        let key = NSString::from_str(key);
        // SAFETY: an NSString is an object, as the dictionary's keys are.
        let key: &AnyObject = unsafe { &*(&*key as *const NSString).cast::<AnyObject>() };
        info.objectForKey(key).and_then(|v| v.downcast::<NSString>().ok()).map(|s| s.to_string())
    };
    let Some(url) = get(URL_KEY) else { return };
    log::info!("radio alerts: opened, for {url}");
    OPENED.lock().unwrap().push((url, get(NAME_KEY).unwrap_or_default()));
    if let Some(wake) = WAKE.get() {
        wake();
    }
}

/// What a notification for `alert` carries, to open its station when pressed.
fn user_info(alert: &Alert) -> Retained<NSDictionary> {
    let keys = [NSString::from_str(URL_KEY), NSString::from_str(NAME_KEY)];
    let values = [NSString::from_str(&alert.station_url), NSString::from_str(&alert.station_name)];
    let info: Retained<NSDictionary<NSString, NSString>> = NSDictionary::from_retained_objects(&[&*keys[0], &*keys[1]], &values);
    // SAFETY: strings both, as property-list values must be.
    unsafe { Retained::cast_unchecked(info) }
}

/// Dev hook, in debug builds: a notification for `alert` pressed, as the delegate has it,
/// short of macOS's own click (see `YTM_SCRIPT`'s `n:` step).
#[cfg(debug_assertions)]
pub fn dev_press(alert: &Alert) {
    pressed(&user_info(alert));
}

/// Dev hook, in debug builds: logs what's waiting to show and what has shown.
#[cfg(debug_assertions)]
pub fn dev_report() {
    let Some(center) = center() else { return };
    let pending = RcBlock::new(|list: NonNull<NSArray<UNNotificationRequest>>| {
        // SAFETY: the center passes a valid array for the duration of the call.
        let list = unsafe { list.as_ref() };
        log::info!("radio alerts: {} pending", list.count());
        // Not the body: one without hosts has it empty, which comes back as null.
        for r in list.iter() {
            log::info!("radio alerts: pending {} {:?}", r.identifier(), r.content().title().to_string());
        }
    });
    center.getPendingNotificationRequestsWithCompletionHandler(&pending);
    let delivered = RcBlock::new(|list: NonNull<NSArray<UNNotification>>| {
        // SAFETY: as above.
        for n in unsafe { list.as_ref() }.iter() {
            let r = n.request();
            log::info!("radio alerts: delivered {} {:?} at {}", r.identifier(), r.content().title().to_string(), n.date().timeIntervalSince1970());
        }
    });
    center.getDeliveredNotificationsWithCompletionHandler(&delivered);
}

pub fn take_opened() -> Vec<(String, String)> {
    std::mem::take(&mut *OPENED.lock().unwrap())
}

pub fn denied() -> bool {
    ALLOWED.load(Ordering::Relaxed) == 2
}

/// Asks to show notifications, the first time a show is followed (macOS asks once).
pub fn ask() {
    let Some(center) = center() else { return };
    let done = RcBlock::new(|granted: Bool, e: *mut NSError| {
        // SAFETY: null, or an error valid for the call.
        let why = unsafe { e.as_ref() }.map(|e| format!(": {}", e.localizedDescription())).unwrap_or_default();
        log::info!("radio alerts: notifications {}{why}", if granted.as_bool() { "allowed" } else { "not allowed" });
        ALLOWED.store(if granted.as_bool() { 1 } else { 2 }, Ordering::Relaxed);
    });
    let mut options = UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound;
    // Dev hook, in debug builds: YTM_ALERTS_PROVISIONAL=1 asks for quiet delivery, which
    // macOS grants without asking, for checks no one is there to answer.
    if cfg!(debug_assertions) && std::env::var_os("YTM_ALERTS_PROVISIONAL").is_some() {
        options = UNAuthorizationOptions::Provisional;
    }
    center.requestAuthorizationWithOptions_completionHandler(options, &done);
}

/// The IDs of the notifications waiting to show; none if the center doesn't answer.
pub fn pending() -> Option<Vec<String>> {
    let center = center()?;
    let (tx, rx) = mpsc::channel();
    let done = RcBlock::new(move |list: NonNull<NSArray<UNNotificationRequest>>| {
        // SAFETY: the center passes a valid array for the duration of the call.
        let list = unsafe { list.as_ref() };
        let _ = tx.send(list.iter().map(|r| r.identifier().to_string()).collect::<Vec<_>>());
    });
    center.getPendingNotificationRequestsWithCompletionHandler(&done);
    let settings = RcBlock::new(|s: NonNull<UNNotificationSettings>| {
        // SAFETY: as above.
        let status = unsafe { s.as_ref() }.authorizationStatus();
        let allowed = if status == UNAuthorizationStatus::Denied { 2 } else if status == UNAuthorizationStatus::NotDetermined { 0 } else { 1 };
        ALLOWED.store(allowed, Ordering::Relaxed);
    });
    center.getNotificationSettingsWithCompletionHandler(&settings);
    rx.recv_timeout(Duration::from_secs(10)).inspect_err(|_| log::warn!("radio alerts: the notification center didn't answer")).ok()
}

pub fn remove(ids: &[String]) {
    let Some(center) = center() else { return };
    let ids: Vec<Retained<NSString>> = ids.iter().map(|i| NSString::from_str(i)).collect();
    center.removePendingNotificationRequestsWithIdentifiers(&NSArray::from_retained_slice(&ids));
}

/// Asks the center to schedule `alert`: its answer comes on the receiver (see
/// `acknowledged`), an error's description or none.
pub fn add(alert: &Alert, title: &str, body: &str) -> mpsc::Receiver<Option<String>> {
    let (tx, rx) = mpsc::channel();
    let Some(center) = center() else {
        let _ = tx.send(Some("no notification center".into()));
        return rx;
    };
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(body));
    content.setSound(Some(&UNNotificationSound::defaultSound()));
    // One thread per station, so a station's alerts group together.
    content.setThreadIdentifier(&NSString::from_str(&alert.station_url));
    // SAFETY: strings both, as property-list values must be.
    unsafe { content.setUserInfo(&user_info(alert)) };
    // At the moment itself, however long until then (the clock's, not the app's).
    let secs = ((alert.fire_at_ms - super::now_ms()) as f64 / 1_000.0).max(1.0);
    let trigger = UNTimeIntervalNotificationTrigger::triggerWithTimeInterval_repeats(secs, false);
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(&alert.id), &content, Some(&trigger));
    let id = alert.id.clone();
    let done = RcBlock::new(move |e: *mut NSError| {
        // SAFETY: null, or an error valid for the call.
        let why = unsafe { e.as_ref() }.map(|e| e.localizedDescription().to_string());
        if let Some(why) = &why {
            log::warn!("radio alerts: couldn't schedule {id}: {why}");
        }
        let _ = tx.send(why);
    });
    center.addNotificationRequest_withCompletionHandler(&request, Some(&done));
    rx
}

/// Whether the center scheduled every one of `added` (`add`'s answers), waiting a while
/// for them: one it didn't answer counts as not.
pub fn acknowledged(added: Vec<mpsc::Receiver<Option<String>>>) -> bool {
    let until = std::time::Instant::now() + Duration::from_secs(10);
    added.into_iter().all(|rx| rx.recv_timeout(until.saturating_duration_since(std::time::Instant::now())).is_ok_and(|why| why.is_none()))
}
