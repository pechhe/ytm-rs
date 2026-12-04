import BackgroundTasks
import Combine
import Foundation
import UIKit
import UserNotifications
import YtmCoreC

/// Shows followed, and a local notification as each starts (and, with the heads-up on, 5
/// minutes before), scheduled from the stations' schedules ahead so they come with the app
/// closed. iOS keeps 64 pending at most: the soonest are scheduled. Kept in step on launch,
/// coming back to the app, a follow or unfollow, a schedule read, a sync import, and in
/// background app refresh. Tapping one opens Radio on that station, live. The planning is
/// the Rust `radio::follow`'s, as on the Mac.
@MainActor
final class RadioAlerts: ObservableObject {
    static let shared = RadioAlerts()
    /// Background app refresh's task (Info.plist's BGTaskSchedulerPermittedIdentifiers).
    nonisolated static let refreshTask = "com.henrypetch.ytmrs.radio-alerts"
    private static let headsUpKey = "YtmRadioHeadsUp"
    /// How often the schedules ahead are read again.
    private static let readEvery: TimeInterval = 3 * 3_600
    /// iOS keeps 64 pending at most.
    static let cap = 64
    private nonisolated static let urlKey = "station_url"
    private nonisolated static let nameKey = "station_name"

    /// The shows followed, oldest first.
    @Published private(set) var follows: [RadioFollow] = []
    /// When each is next on, by follow ID, once the schedules are read.
    @Published private(set) var next: [String: RadioNextAiring] = [:]
    @Published private(set) var reading = false
    /// Notifications are turned off for the app in Settings.
    @Published private(set) var denied = false
    /// A heads-up 5 minutes before each show, as well as at its start.
    @Published var headsUp = UserDefaults.standard.bool(forKey: headsUpKey) {
        didSet {
            UserDefaults.standard.set(headsUp, forKey: Self.headsUpKey)
            reschedule()
        }
    }
    /// Bumped when a notification is tapped: Radio comes to the front, on On air.
    @Published private(set) var opened = 0

    private var store: YtmCoreStore?
    private weak var radio: RadioModel?
    /// Every follow and unfollow, as kept; nil until they're read. Until then the
    /// notifications pending stay as they are: a read that failed isn't nothing followed.
    private var all: [RadioFollow]?
    /// Each station's shows ahead as read, by address.
    private var ahead: [String: RadioSchedule] = [:]
    private var readAt: Date?
    private var work: Task<Void, Never>?
    /// A notification tapped before the app was ready to tune in.
    private var pendingOpen: (url: String, name: String)?
    private var imports: AnyCancellable?

    func bind(store: YtmCoreStore, radio: RadioModel) {
        self.store = store
        self.radio = radio
        load()
        imports = store.$radioImportRevision.dropFirst().sink { [weak self] _ in
            Task { @MainActor in
                self?.load()
                self?.reschedule()
            }
        }
        reschedule()
        if let open = pendingOpen {
            pendingOpen = nil
            self.open(url: open.url, name: open.name)
        }
    }

    /// A read that fails keeps what was read before.
    private func load() {
        if let read = store?.radioFollows() { all = read }
        follows = (all ?? []).filter(\.following)
    }

    // MARK: - Following

    /// The follow each of `shows` on the station streaming from `url` is of, if any.
    func followIDs(_ shows: [RadioShow], on url: String) -> [String?] {
        guard let all, !all.isEmpty,
              let follows = try? JSONEncoder().encode(all), let list = try? JSONEncoder().encode(shows) else {
            return shows.map { _ in nil }
        }
        let ids = String(decoding: follows, as: UTF8.self).withCString { f in
            url.withCString { u in
                String(decoding: list, as: UTF8.self).withCString { radioJSON([String?].self, ytm_radio_followed_json(f, u, $0)) }
            }
        }
        return ids ?? shows.map { _ in nil }
    }

    /// Whether the station streaming from `url` has a schedule, so its shows can be followed.
    static func canFollow(on url: String) -> Bool {
        url.withCString { radioJSON([String].self, ytm_radio_ahead_requests_json($0, 0)) } != nil
    }

    /// Follows `show`: asks to send notifications (the first time), then schedules them.
    func follow(_ show: RadioShow, on station: RadioStation) {
        guard store?.followRadioShow(show, url: station.url, name: station.name) == true else { return }
        load()
        Task {
            _ = try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound])
            reschedule(readNow: true)
        }
    }

    func unfollow(_ id: String) {
        guard store?.unfollowRadioShow(id) == true else { return }
        load()
        next[id] = nil
        reschedule()
    }

    // MARK: - Scheduling

    /// Keeps the pending notifications in step, reading the schedules ahead if they're
    /// stale (or `readNow`). A later call supersedes one under way.
    func reschedule(readNow: Bool = false) {
        work?.cancel()
        work = Task { await run(readNow: readNow) }
    }

    /// A station's line-up read (for what's on now and next): what's followed on it is
    /// planned from that too. It covers less time than the schedule ahead, and replaces
    /// that only where it says what's on: a complete read from when it was made to its last
    /// show's end, so an airing moved there, or gone, is cancelled; a part read only where
    /// its shows run unbroken. Not where a read made after it (the schedule ahead read
    /// again meanwhile) said so already: whichever ends last, the later-made one counts.
    func lineupRead(_ read: RadioSchedule, url: String) {
        guard let schedule = ahead[url] else { return }
        let overlaid = schedule.overlaid(with: read)
        guard overlaid != schedule else { return }
        ahead[url] = overlaid
        reschedule()
    }

    private func run(readNow: Bool) async {
        let stations = stationsToRead()
        let toRead = readNow || readAt.map({ -$0.timeIntervalSinceNow > Self.readEvery }) ?? true || stations.contains(where: { ahead[$0.url] == nil })
        // Each run says whether it's reading, so one cancelled while it read (by a follow, say)
        // can't say it's done while the one after it reads on.
        reading = toRead
        if toRead {
            let read = await Self.readAhead(stations.map(\.url))
            // Kept even if cancelled meanwhile: it's as read.
            // One that failed keeps what it had; one part read keeps it where it didn't read.
            for (url, fresh) in read {
                ahead[url] = ahead[url].map { $0.overlaid(with: fresh) } ?? fresh
            }
            guard !Task.isCancelled else { return }
            reading = false
            // Read again in a few hours, or soon if any of them wasn't read in full.
            let whole = stations.allSatisfy { read[$0.url]?.complete == true }
            readAt = whole ? .now : Date(timeIntervalSinceNow: Self.retryIn - Self.readEvery)
        }
        // With whatever has been read: a station not read (yet, or since its read failed)
        // keeps its notifications, but an unfollow takes its show's away all the same.
        await apply(stations)
    }

    /// After a read that wasn't whole, how soon to try again.
    private static let retryIn: TimeInterval = 10 * 60

    /// The stations with a show followed on their network: the presets and the user's (as
    /// the library has them, so a background refresh without the app's window reads the
    /// same ones), and those the follows were made on.
    private func stationsToRead() -> [RadioStation] {
        var known = store?.radioStations() ?? radio?.stations ?? []
        let all = all ?? []
        for f in all where !known.contains(where: { $0.url == f.station_url }) {
            known.append(RadioStation(name: f.station_name, url: f.station_url, about: "", added: false))
        }
        guard let follows = try? JSONEncoder().encode(all), let urls = try? JSONEncoder().encode(known.map(\.url)) else { return [] }
        let read = String(decoding: follows, as: UTF8.self).withCString { f in
            String(decoding: urls, as: UTF8.self).withCString { radioJSON([String].self, ytm_radio_stations_to_read_json(f, $0)) }
        } ?? []
        return read.compactMap { url in known.first { $0.url == url } }
    }

    private func apply(_ stations: [RadioStation]) async {
        let center = UNUserNotificationCenter.current()
        let settings = await center.notificationSettings()
        denied = settings.authorizationStatus == .denied
        let pending = await center.pendingNotificationRequests().map(\.identifier)
        guard !Task.isCancelled else { return }
        let now = Int64(Date().timeIntervalSince1970 * 1_000)
        let read = stations.compactMap { s in ahead[s.url].map { (url: s.url, name: s.name, schedule: $0) } }
        // The follows not read: no plan, so notifications aren't touched. Read, and none
        // followed (the last unfollowed, or hidden by a later version's row), every one of
        // the app's pending goes.
        guard let plan = RadioAlertPlan.make(follows: all, stations: read, now_ms: now, headsUp: headsUp, cap: Self.cap, pending: pending) else { return }
        next = Dictionary(plan.next.map { ($0.follow_id, $0) }, uniquingKeysWith: { a, _ in a })
        // Without permission there's nothing to schedule; the plan is made again once
        // it's given.
        guard [.authorized, .provisional, .ephemeral].contains(settings.authorizationStatus) else { return }
        if !plan.remove.isEmpty { center.removePendingNotificationRequests(withIdentifiers: plan.remove) }
        for alert in plan.add {
            let content = UNMutableNotificationContent()
            content.title = alert.heads_up
                ? String(localized: "\(alert.title) starts on \(alert.station_name) in 5 minutes")
                : String(localized: "\(alert.title) is on \(alert.station_name) now")
            if let hosts = alert.hosts { content.body = String(localized: "with \(hosts)") }
            content.sound = .default
            content.threadIdentifier = alert.station_url
            content.userInfo = [Self.urlKey: alert.station_url, Self.nameKey: alert.station_name]
            let trigger = UNTimeIntervalNotificationTrigger(timeInterval: alert.delay(from: Int64(Date().timeIntervalSince1970 * 1_000)), repeats: false)
            try? await center.add(UNNotificationRequest(identifier: alert.id, content: content, trigger: trigger))
        }
    }

    /// Each station's shows ahead, as far as its schedule goes, and whether read in full;
    /// those that fail are left out.
    private nonisolated static func readAhead(_ urls: [String]) async -> [String: RadioSchedule] {
        var out: [String: RadioSchedule] = [:]
        let now = Int64(Date().timeIntervalSince1970 * 1_000)
        for url in urls {
            guard let requests = url.withCString({ radioJSON([String].self, ytm_radio_ahead_requests_json($0, now)) }) else { continue }
            var responses: [(url: String, body: String)] = []
            for asked in requests {
                guard let address = URL(string: asked) else { continue }
                var request = URLRequest(url: address, timeoutInterval: 20)
                request.setValue(RadioStream.agent, forHTTPHeaderField: "User-Agent")
                guard let (data, response) = try? await URLSession.shared.data(for: request),
                      (try? RadioStream.checked(response)) != nil else { continue }
                // By the address as asked for: the core matches each response to its request.
                responses.append((url: asked, body: String(decoding: data, as: UTF8.self)))
            }
            guard var schedule = RadioSchedule.read(url: url, requests: requests, responses: responses, now_ms: now) else { continue }
            schedule.shows = RadioFake.added(to: schedule.shows, on: url)
            out[url] = schedule
        }
        return out
    }

    // MARK: - Tapped

    /// A notification was tapped: its station, live, on On air.
    func open(url: String, name: String) {
        guard let radio else {
            pendingOpen = (url, name)
            return
        }
        // Live on the station only if it's on and its stream is coming in; otherwise (another
        // station, or this one connecting, reconnecting, failed or ended) tuned in afresh, not
        // left on what's held of a dead stream.
        if radio.currentStation?.url == url, radio.health == .ready {
            radio.goLive()
        } else {
            radio.tune(radio.stations.first { $0.url == url } ?? RadioStation(name: name, url: url, about: "", added: false))
        }
        opened &+= 1
    }

    #if DEBUG
    /// Debug builds: `-YtmRadioOpenAfter "<station address>|<name>|<seconds>"` does, that
    /// long after launch, what tapping a followed show's notification does (`open`), short
    /// of iOS's own tap: for UI tests on a Simulator that can't show notifications.
    func openAfterLaunch() {
        guard let spec = UserDefaults.standard.string(forKey: "YtmRadioOpenAfter") else { return }
        let parts = spec.split(separator: "|", omittingEmptySubsequences: false).map(String.init)
        guard parts.count == 3, let secs = Double(parts[2]) else { return }
        Task {
            try? await Task.sleep(for: .seconds(secs))
            open(url: parts[0], name: parts[1])
        }
    }
    #endif

    nonisolated static func station(of response: UNNotificationResponse) -> (url: String, name: String)? {
        let info = response.notification.request.content.userInfo
        guard let url = info[urlKey] as? String else { return nil }
        return (url, info[nameKey] as? String ?? "")
    }

    // MARK: - Background app refresh

    nonisolated static func registerBackgroundRefresh() {
        BGTaskScheduler.shared.register(forTaskWithIdentifier: refreshTask, using: nil) { task in
            Task { @MainActor in
                RadioAlerts.shared.refreshInBackground(task)
            }
        }
    }

    /// Asks to be woken in a few hours to keep the notifications going further ahead.
    static func scheduleBackgroundRefresh() {
        let request = BGAppRefreshTaskRequest(identifier: refreshTask)
        request.earliestBeginDate = Date(timeIntervalSinceNow: readEvery)
        try? BGTaskScheduler.shared.submit(request)
    }

    private func refreshInBackground(_ task: BGTask) {
        Self.scheduleBackgroundRefresh()
        // Woken without the app's window: the library is opened here.
        if store == nil {
            store = YtmCoreStore(directory: YtmIOSApp.libraryDirectory)
            load()
        }
        work?.cancel()
        let job = Task { await run(readNow: true) }
        work = job
        task.expirationHandler = { job.cancel() }
        Task {
            await job.value
            task.setTaskCompleted(success: !job.isCancelled)
        }
    }
}

/// Shows notifications while the app is open too, and passes on a tap.
final class RadioAlertsDelegate: NSObject, UNUserNotificationCenterDelegate {
    func userNotificationCenter(_ center: UNUserNotificationCenter, willPresent notification: UNNotification) async -> UNNotificationPresentationOptions {
        [.banner, .list, .sound]
    }

    func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse) async {
        guard let station = RadioAlerts.station(of: response) else { return }
        await MainActor.run { RadioAlerts.shared.open(url: station.url, name: station.name) }
    }
}

/// Before the app finishes launching: the notification delegate, so a tap that launched
/// the app is passed on, and background app refresh's task.
final class YtmAppDelegate: NSObject, UIApplicationDelegate {
    private let alerts = RadioAlertsDelegate()

    func application(_ application: UIApplication, didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        UNUserNotificationCenter.current().delegate = alerts
        RadioAlerts.registerBackgroundRefresh()
        return true
    }
}

/// Debug builds: `-YtmRadioFakeShow "<station address>|<title>|<starts in seconds>|<minutes>"`
/// adds that show to the station's line-up and schedule ahead, starting that long after
/// launch, to try following and its notification without waiting for a real show. A
/// title of `<title> w/ <host>` gives it a host. The Mac's `YTM_RADIO_FAKE_SHOW`.
enum RadioFake {
    #if DEBUG
    private static let fake: (url: String, show: RadioShow)? = {
        guard let spec = UserDefaults.standard.string(forKey: "YtmRadioFakeShow") else { return nil }
        let parts = spec.split(separator: "|", omittingEmptySubsequences: false).map(String.init)
        guard parts.count >= 3, let secs = Int64(parts[2].trimmingCharacters(in: .whitespaces)) else { return nil }
        let minutes = parts.count > 3 ? Int64(parts[3].trimmingCharacters(in: .whitespaces)) ?? 30 : 30
        let start = (Int64(Date().timeIntervalSince1970) + secs) * 1_000
        let named = parts[1].components(separatedBy: " w/ ")
        let show = RadioShow(title: named[0], hosts: named.count > 1 ? named[1] : nil, start_ms: start, end_ms: start + minutes * 60_000,
                             about: "A show added by -YtmRadioFakeShow.", image: nil, key: "fake")
        return (parts[0], show)
    }()
    #endif

    static func added(to shows: [RadioShow], on url: String) -> [RadioShow] {
        #if DEBUG
        guard let fake, fake.url == url else { return shows }
        let show = fake.show
        // In place of what it overlaps: the show on before it ends when it starts.
        let kept = shows.filter { $0.end_ms <= show.start_ms || $0.start_ms >= show.end_ms || $0.start_ms < show.start_ms }.map { s in
            s.start_ms < show.start_ms && s.end_ms > show.start_ms
                ? RadioShow(title: s.title, hosts: s.hosts, start_ms: s.start_ms, end_ms: show.start_ms, about: s.about, image: s.image, key: s.key)
                : s
        }
        return (kept + [show]).sorted { $0.start_ms < $1.start_ms }
        #else
        shows
        #endif
    }
}
