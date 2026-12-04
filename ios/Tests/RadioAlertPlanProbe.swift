// What the iPhone schedules for followed shows (RadioAlertPlan.make, as RadioAlerts uses
// it), against fixture schedules, through a core made of the host Rust build. Build it with
// cargo build -p ytm-core --locked, then run:
// mkdir -p /tmp/radio-alert-plan-probe
// swiftc -parse-as-library -I crates/ytm-core/include -L "$CARGO_TARGET_DIR/debug" -lytm_core \
//   ios/YtmIOS/Sources/RadioStream.swift ios/YtmIOS/Sources/RadioAlertPlan.swift \
//   ios/Tests/RadioAlertPlanProbe.swift -o /tmp/radio-alert-plan-probe/probe
// /tmp/radio-alert-plan-probe/probe
import Foundation
import SQLite3
import YtmCoreC

@main
struct RadioAlertPlanProbe {
    static let nts1 = "https://stream-relay-geo.ntslive.net/stream"
    static let nts2 = "https://stream-relay-geo.ntslive.net/stream2"
    static let rinse = "https://admin.stream.rinse.fm/proxy/rinse_uk/stream"
    static let hour: Int64 = 3_600_000
    static let day = 24 * hour
    /// Monday 7 December 2026, 00:00 UTC.
    static let monday: Int64 = 1_796_601_600_000
    static let now = monday + 6 * hour

    static var failures = 0
    static func check(_ ok: Bool, _ what: String) {
        print(ok ? "ok: \(what)" : "FAIL: \(what)")
        if !ok { failures += 1 }
    }

    static func show(_ title: String, _ hosts: String?, _ start: Int64, hours: Int64 = 2, key: String? = nil) -> RadioShow {
        RadioShow(title: title, hosts: hosts, start_ms: start, end_ms: start + hours * hour, about: nil, image: nil, key: key)
    }

    /// The Early Bird Show, 07:00 on weekdays for `days`, its host changing each day (and
    /// with it NTS's alias for the episode), a rerun on the weekend; around it, other shows.
    static func nts1Shows(days: Int64) -> [RadioShow] {
        let hosts = ["MARIA SOMERVILLE", "JACK ROLLO", "SPIRIT BLUE", "PAM", "JOHN GÓMEZ"]
        var out: [RadioShow] = []
        for d in 0..<days {
            let at = monday + d * day
            if d % 7 < 5 {
                let host = hosts[Int(d) % hosts.count]
                // Live, NTS titles some episodes "<show> W/ <host>", others plain with the host apart.
                out.append(d % 2 == 0
                    ? show("THE EARLY BIRD SHOW W/ \(host)", nil, at + 7 * hour, hours: 3, key: "the-early-bird-show-\(host.lowercased().replacingOccurrences(of: " ", with: "-"))")
                    : show("The Early Bird Show", host, at + 7 * hour, hours: 3, key: "early-bird-\(d)"))
            } else {
                out.append(show("The Early Bird Show (R)", nil, at + 8 * hour, key: "early-bird-rerun"))
            }
            out.append(show("Soup To Nuts", "Maï-Linh", at + 11 * hour))
            out.append(show("THE EARLY BIRD SHOWCASE", nil, at + 14 * hour))
        }
        return out
    }

    /// Rhythm Section on NTS 2, Thursdays at 13:00, titled two ways with the same key.
    static func nts2Shows(days: Int64) -> [RadioShow] {
        var out: [RadioShow] = []
        for d in 0..<days {
            let at = monday + d * day
            if d % 7 == 3 {
                out.append(show(d % 14 == 3 ? "BRADLEY ZERO PRESENTS: RHYTHM SECTION" : "Rhythm Section w/ Bradley Zero", nil, at + 13 * hour, key: "rhythmsection"))
            }
            out.append(show("Rhythm Section", "someone else", at + 16 * hour, key: "rhythm-section-other"))
        }
        return out
    }

    static let bbc = "https://as-hls-ww-live.akamaized.net/pool_904/live/ww/bbc_6music/bbc_6music.isml/bbc_6music-audio%3d96000.norewind.m3u8"
    /// The repository, from this file's place in it.
    static let repo = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()

    /// Each station's shows as a complete read of its schedule ahead.
    static func whole(_ stations: [(url: String, name: String, shows: [RadioShow])]) -> [(url: String, name: String, schedule: RadioSchedule)] {
        stations.map { (url: $0.url, name: $0.name, schedule: RadioSchedule(shows: $0.shows, complete: true)) }
    }

    static func openCore(_ dir: URL, _ name: String) throws -> OpaquePointer {
        let path = dir.appendingPathComponent(name)
        try FileManager.default.createDirectory(at: path, withIntermediateDirectories: true)
        guard let core = path.path.withCString({ ytm_core_open($0) }) else { fatalError("core didn't open") }
        return core
    }

    static func follow(_ core: OpaquePointer, _ s: RadioShow, _ url: String, _ name: String, at: Int64 = now) -> RadioFollow? {
        let json = String(decoding: try! JSONEncoder().encode(s), as: UTF8.self)
        return url.withCString { u in name.withCString { n in json.withCString { radioJSON(RadioFollow.self, ytm_core_radio_follow_json(core, u, n, $0, at)) } } }
    }

    static func follows(_ core: OpaquePointer) -> [RadioFollow] { RadioFollow.kept(in: core) ?? [] }

    /// `sql` run on the library of the core opened as `name` in `dir`, as another version
    /// of the app (or a broken file) would leave it.
    static func alter(_ dir: URL, _ name: String, _ sql: String) {
        var db: OpaquePointer?
        defer { sqlite3_close(db) }
        let path = dir.appendingPathComponent(name).appendingPathComponent("library.db").path
        guard sqlite3_open(path, &db) == SQLITE_OK, sqlite3_exec(db, sql, nil, nil, nil) == SQLITE_OK else { fatalError("couldn't alter \(path)") }
    }

    static func lineup(_ url: String, _ responses: [[String: String]], at: Int64) -> [RadioShow] {
        let data = try! JSONSerialization.data(withJSONObject: responses)
        return url.withCString { u in String(decoding: data, as: UTF8.self).withCString { radioJSON(RadioLineup.self, ytm_radio_lineup_json(u, $0, at)) } }?.shows ?? []
    }

    /// A review's counterexamples (/tmp/radio-alert-review-scratch's EdgeProbe and
    /// RefreshProbe), kept: each now as it should be.
    static func reviewCounterexamples() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("radio-alert-edges-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: dir) }
        let mac = try openCore(dir, "mac"), phone = try openCore(dir, "phone")
        defer { ytm_core_close(mac); ytm_core_close(phone) }

        // 7. NTS 1's captured schedule: an Early Bird Show listed under Flo's Breakfast
        // Show's ID. Following Flo's show schedules no Early Bird.
        let fixture = try String(contentsOf: repo.appendingPathComponent("crates/ytm-core/src/radio/testdata/shows-nts-schedule-1-ahead.json"), encoding: .utf8)
        let captured = lineup(nts1, [["url": "https://www.nts.live/api/v2/radio/schedule/1", "body": fixture]], at: monday)
        let flo = captured.first { $0.title.uppercased().hasPrefix("THE NTS BREAKFAST SHOW") && $0.key == "the-breakfast-show-flo" }
        let early = captured.filter { $0.title.uppercased().hasPrefix("THE EARLY BIRD SHOW") }
        check(early.contains { $0.key == "the-breakfast-show-flo" }, "the capture has an Early Bird under Flo's ID")
        let floFollow = flo.flatMap { follow(mac, $0, nts1, "NTS 1") }
        let floPlan = RadioAlertPlan.make(follows: floFollow.map { [$0] } ?? [], stations: whole([(nts1, "NTS 1", captured)]), now_ms: monday, headsUp: false, cap: 64, pending: [])
        check(floPlan.map { !$0.add.isEmpty && !$0.add.contains { $0.title.uppercased().contains("EARLY BIRD") } } == true,
              "following Flo's Breakfast Show schedules none of the Early Bird's airings")
        _ = floFollow.map { f in f.id.withCString { ytm_core_radio_unfollow(mac, $0, now + 1) } }

        // 8. Maria's Early Bird followed on the Mac, Jack's on the phone: one follow once
        // synced, and unfollowing it there leaves none.
        let maria = follow(mac, show("The Early Bird Show", nil, now, key: "early-bird-show-maria-somerville"), nts1, "NTS 1")
        let jack = follow(phone, show("THE EARLY BIRD SHOW", nil, now, key: "early-bird-show-jack-rollo"), nts1, "NTS 1")
        check(maria != nil && maria?.id == jack?.id, "both hosts' episodes give one follow ID (\(maria?.id ?? "-"))")
        let exported = ytm_core_export_sync_json(phone).map { p in defer { ytm_core_free_string(p) }; return String(cString: p) } ?? ""
        _ = exported.withCString { ytm_core_merge_sync_json(mac, $0) }
        let earlyBirds = follows(mac).filter { $0.following && $0.title_key == "the early bird show" }
        check(earlyBirds.count == 1, "synced: one Early Bird follow, not one per host")
        _ = maria.map { m in m.id.withCString { ytm_core_radio_unfollow(mac, $0, now + 2) } }
        check(!follows(mac).contains { $0.following && $0.title_key == "the early bird show" }, "unfollowed on the Mac: none left")

        // 9. Two BBC programmes, their titles alike up to " - ": following one schedules it only.
        let house = show("Night Shift - House", nil, now + hour, hours: 1, key: "b0011111")
        let jazz = show("Night Shift - Jazz", nil, now + 2 * hour, hours: 1, key: "b0022222")
        let brand = follow(mac, house, bbc, "BBC 6 Music")
        let brandPlan = RadioAlertPlan.make(follows: brand.map { [$0] } ?? [], stations: whole([(bbc, "BBC 6 Music", [house, jazz])]), now_ms: now, headsUp: false, cap: 64, pending: [])
        check(brandPlan?.add.map(\.title) == ["Night Shift - House"], "a BBC programme's own PID only, not another sharing its title's start")

        // 10. BBC 6 Music's week read with one day's request failing: what was read is
        // scheduled, but that day's pending requests stay.
        let dec4 = "https://rms.api.bbc.co.uk/v2/experience/inline/schedules/bbc_6music/2026-12-04"
        let dec5 = "https://rms.api.bbc.co.uk/v2/experience/inline/schedules/bbc_6music/2026-12-05"
        let bbcDay = try String(contentsOf: repo.appendingPathComponent("crates/ytm-core/src/radio/testdata/shows-bbc-6music-2026-12-04.json"), encoding: .utf8)
        let bbcNext = bbcDay.replacingOccurrences(of: "2026-12-04", with: "2026-12-05").replacingOccurrences(of: "2026-12-05T00:00", with: "2026-12-06T00:00")
        let readAt: Int64 = 1_796_381_100_000 // 4 December 2026, 10:45 UTC
        let week = bbc.withCString { radioJSON([String].self, ytm_radio_ahead_requests_json($0, readAt)) } ?? []
        let full = RadioSchedule.read(url: bbc, requests: week, responses: [(dec4, bbcDay), (dec5, bbcNext)], now_ms: readAt)
        let part = RadioSchedule.read(url: bbc, requests: week, responses: [(dec4, bbcDay)], now_ms: readAt)
        check(full?.complete == false && part?.complete == false, "two of the week's eight days read: not complete")
        let tomorrow = full?.shows.first { s in s.start_ms > readAt && !(part?.shows.contains { $0.start_ms == s.start_ms } ?? true) && s.key != nil }
        let tomorrowFollow = tomorrow.flatMap { follow(mac, $0, bbc, "BBC 6 Music") }
        let follows6 = tomorrowFollow.map { [$0] } ?? []
        let queued = full.flatMap { RadioAlertPlan.make(follows: follows6, stations: [(bbc, "BBC 6 Music", $0)], now_ms: readAt, headsUp: false, cap: 64, pending: []) }?.add.map(\.id) ?? []
        let partly = part.flatMap { RadioAlertPlan.make(follows: follows6, stations: [(bbc, "BBC 6 Music", $0)], now_ms: readAt, headsUp: false, cap: 64, pending: queued) }
        check(!queued.isEmpty && partly?.remove.isEmpty == true, "a day not read cancels none of its \(queued.count) requests")

        // 11. A cold background refresh that read no station: nothing it didn't read goes;
        // an unfollow's do all the same.
        let cold = RadioAlertPlan.make(follows: follows6, stations: [], now_ms: readAt, headsUp: false, cap: 64, pending: queued)
        check(cold?.remove.isEmpty == true && cold?.add.isEmpty == true, "nothing read: every request kept")
        _ = tomorrowFollow.map { f in f.id.withCString { ytm_core_radio_unfollow(mac, $0, now + 3) } }
        let unfollowed = RadioAlertPlan.make(follows: follows(mac), stations: [], now_ms: readAt, headsUp: false, cap: 64, pending: queued)
        check(Set(unfollowed?.remove ?? []) == Set(queued) && !queued.isEmpty, "unfollowed, nothing read: its requests cancelled")

        // 12. The schedule ahead read in full; then the station's line-up, read for what's on
        // now, has the followed airing an hour later. The old request goes, the new one comes.
        let mover = RadioFollow(id: "nts:title:followed", network: "nts", key: nil, title_key: "followed", title: "Followed", station_url: nts1, station_name: "NTS 1", updated_at_ms: 0, following: true)
        let onNow = show("Breakfast", nil, now, hours: 3)
        var schedule = RadioSchedule(shows: [onNow, show("Followed", nil, now + 3 * hour, hours: 1), show("After", nil, now + 4 * hour)], complete: true)
        func movePlan(_ pending: [String]) -> RadioAlertPlan? {
            RadioAlertPlan.make(follows: [mover], stations: [(nts1, "NTS 1", schedule)], now_ms: now, headsUp: false, cap: 64, pending: pending)
        }
        let before = movePlan([])?.add.map(\.id) ?? []
        schedule = schedule.overlaid(with: RadioSchedule(shows: [show("Breakfast", nil, now, hours: 4), show("Followed", nil, now + 4 * hour, hours: 1)], complete: false))
        let moved = movePlan(before)
        check(before.count == 1 && moved?.remove == before && moved?.add.map(\.start_ms) == [now + 4 * hour],
              "a line-up read moves the airing: its old request removed, the new one added")

        // 13. The reviewer's RefreshProbe, as it was (its follow in the shape an earlier
        // version made, by its NTS ID): the schedule ahead has the followed
        // airing at 10 s; the line-up, read in full at 0, has it at 20 s and nothing before.
        // A complete read says what's on from when it was made, so the old request goes too.
        let s: (Int64) -> RadioShow = { RadioShow(title: "Followed", hosts: nil, start_ms: $0, end_ms: $0 + 100, about: nil, image: nil, key: "followed") }
        let keyed = RadioFollow(id: "nts:followed", network: "nts", key: "followed", title_key: "followed", title: "Followed", station_url: nts1, station_name: "NTS", updated_at_ms: 0, following: true)
        var cache = RadioSchedule(shows: [s(10_000)], complete: true)
        func refreshPlan(_ pending: [String]) -> RadioAlertPlan? {
            RadioAlertPlan.make(follows: [keyed], stations: [(nts1, "NTS", cache)], now_ms: 0, headsUp: false, cap: 64, pending: pending)
        }
        let ids = refreshPlan([])?.add.map(\.id) ?? []
        // As RadioSchedule.read has a complete read made at 0 (checked on NTS's own below).
        cache = cache.overlaid(with: RadioSchedule(shows: [s(20_000)], complete: true, known: [[0, 20_100]]))
        let refreshed = refreshPlan(ids)
        check(ids.count == 1 && refreshed?.remove == ids && refreshed?.add.map(\.start_ms) == [20_000],
              "reviewer's moved airing: the 10 s request removed, the 20 s one added")
        // Part read, the gap before its first show isn't its: the old request stays.
        let partCache = RadioSchedule(shows: [s(10_000)], complete: true).overlaid(with: RadioSchedule(shows: [s(20_000)], complete: false))
        let kept = RadioAlertPlan.make(follows: [keyed], stations: [(nts1, "NTS", partCache)], now_ms: 0, headsUp: false, cap: 64, pending: ids)
        check(kept?.remove.isEmpty == true, "a part line-up read keeps the request in the gap before its first show")

        // 14. NTS 1's line-up as read (its live listing and schedule), an hour before its
        // first show: complete, and known from then. Without the live listing: neither.
        let live = try String(contentsOf: repo.appendingPathComponent("crates/ytm-core/src/radio/testdata/shows-nts-live.json"), encoding: .utf8)
        let sched = try String(contentsOf: repo.appendingPathComponent("crates/ytm-core/src/radio/testdata/shows-nts-schedule-1.json"), encoding: .utf8)
        let lineupAsked = nts1.withCString { radioJSON([String].self, ytm_radio_show_requests_json($0, now)) } ?? []
        let bodies = lineupAsked.map { ($0, $0.hasSuffix("/live") ? live : sched) }
        let first = RadioSchedule.read(url: nts1, requests: lineupAsked, responses: bodies, now_ms: now)?.shows.first?.start_ms ?? 0
        let readEarly = RadioSchedule.read(url: nts1, requests: lineupAsked, responses: bodies, now_ms: first - hour)
        let noLive = RadioSchedule.read(url: nts1, requests: lineupAsked, responses: bodies.filter { !$0.0.hasSuffix("/live") }, now_ms: first - hour)
        check(lineupAsked.count == 2 && readEarly?.complete == true && readEarly?.known?.first?.first == first - hour
              && noLive?.complete == false && noLive?.known?.first?.first == first && noLive?.known?.allSatisfy { $0.last == first - hour } == true,
              "a line-up read in full is known from when it was made; one missing its live listing isn't complete, and is known only where its shows are")
    }

    /// The second review's counterexamples (/tmp/radio-alert-r2-review-scratch's
    /// EdgeProbe), kept: each now as it should be.
    static func secondReviewCounterexamples() throws {
        let a = nts1, b = nts2
        let ww = "https://worldwide-fm.radiocult.fm/stream"
        func s(_ title: String, _ start: Int64, _ key: String? = nil) -> RadioShow {
            RadioShow(title: title, hosts: nil, start_ms: start, end_ms: start + 90, about: nil, image: nil, key: key)
        }
        // In the shape an earlier version made them: the core makes each its series' again.
        func legacy(_ title: String, _ url: String = nts1, _ network: String = "nts", _ key: String? = nil) -> RadioFollow {
            RadioFollow(id: "legacy", network: network, key: key, title_key: title.lowercased(), title: title,
                        station_url: url, station_name: "Radio", updated_at_ms: 0, following: true)
        }
        func plan(_ fs: [RadioFollow], _ ss: [(url: String, name: String, schedule: RadioSchedule)], _ pending: [String] = [], now: Int64 = 0) -> RadioAlertPlan? {
            RadioAlertPlan.make(follows: fs, stations: ss, now_ms: now, headsUp: false, cap: 64, pending: pending)
        }
        func whole(_ url: String, _ shows: [RadioShow]) -> (url: String, name: String, schedule: RadioSchedule) {
            (url, "Radio", RadioSchedule(shows: shows, complete: true))
        }

        // 15. 64 requests pending for a station not read this time, another read with 64
        // sooner: 64 pending afterwards, the soonest.
        let daily = [legacy("Daily")]
        let pending = plan(daily, [whole(a, (1...64).map { s("Daily", 100_000 + Int64($0) * 100) })])?.add.map(\.id) ?? []
        let sooner = plan(daily, [whole(b, (1...64).map { s("Daily", 1_000 + Int64($0) * 100) })], pending)
        check(pending.count == 64 && sooner?.add.count == 64 && Set(sooner?.remove ?? []) == Set(pending)
              && sooner?.add.allSatisfy { $0.start_ms < 100_000 } == true,
              "the cap holds after reconciling: 64 sooner added, the 64 later removed")

        // 16. NTS, one ID, the show's title one way and the other: both airings.
        let rhythm = legacy("Bradley Zero Presents: Rhythm Section", a, "nts", "rhythmsection")
        let titles = whole(a, [s("BRADLEY ZERO PRESENTS: RHYTHM SECTION", 100, "rhythmsection"), s("Rhythm Section w/ Bradley Zero", 200, "rhythmsection")])
        check(plan([rhythm], [titles])?.add.map(\.start_ms) == [100, 200], "Rhythm Section's two titles under its one ID: both airings")

        // 17. Worldwide FM: Miche followed from the page (Radiocult down) is Radiocult's
        // "Miche" in the same slot once it's back.
        let at: Int64 = 1_796_371_200_000 // 4 December 2026, 08:00 UTC
        let html = try String(contentsOf: repo.appendingPathComponent("crates/ytm-core/src/radio/testdata/shows-worldwide-fm-schedule.html"), encoding: .utf8)
        let data = try String(contentsOf: repo.appendingPathComponent("crates/ytm-core/src/radio/testdata/shows-radiocult-worldwide-fm.json"), encoding: .utf8)
        let lineupAsked = ww.withCString { radioJSON([String].self, ytm_radio_show_requests_json($0, at)) } ?? []
        let aheadAsked = ww.withCString { radioJSON([String].self, ytm_radio_ahead_requests_json($0, at)) } ?? []
        let page = lineupAsked.count == 2 ? RadioSchedule.read(url: ww, requests: lineupAsked, responses: [(lineupAsked[1], html)], now_ms: at) : nil
        let full = aheadAsked.first.flatMap { RadioSchedule.read(url: ww, requests: aheadAsked, responses: [($0, data)], now_ms: at) }
        let pageMiche = page?.shows.first { $0.title == "Miche (Live From DJOON)" }
        let apiMiche = full?.shows.first { $0.start_ms == pageMiche?.start_ms && $0.title == "Miche" }
        let readAt = (pageMiche?.start_ms ?? 0) - 1
        let fromPage = legacy("Miche (Live From DJOON)", ww, "radiocult:worldwide-fm")
        let fromAPI = legacy("Miche", ww, "radiocult:worldwide-fm", apiMiche?.key)
        let pageResult = full.flatMap { plan([fromPage], [(ww, "Worldwide FM", $0)], now: readAt) }
        check(apiMiche?.key != nil && pageResult?.add.map(\.start_ms) == [pageMiche?.start_ms ?? -1] && pageResult?.next.isEmpty == false,
              "Miche followed from Worldwide FM's page: Radiocult's Miche, in the same slot, alerted")

        // 18. Radiocult answering the date range asked for with no shows: nothing's on then,
        // so the request there goes.
        let before = full.flatMap { plan([fromAPI], [(ww, "Worldwide FM", $0)], now: readAt) }?.add.map(\.id) ?? []
        let later = at + hour
        let laterAsked = ww.withCString { radioJSON([String].self, ytm_radio_ahead_requests_json($0, later)) } ?? []
        let cleared = laterAsked.first.flatMap { RadioSchedule.read(url: ww, requests: laterAsked, responses: [($0, #"{"schedules":[]}"#)], now_ms: later) }
        let canceled = full.flatMap { f in cleared.flatMap { plan([fromAPI], [(ww, "Worldwide FM", f.overlaid(with: $0))], before, now: readAt) } }
        check(cleared?.complete == true && before.count == 1 && canceled?.remove == before && canceled?.add.isEmpty == true,
              "a date range read with no shows cancels the request in it")

        // 19. A read made earlier, taken in after a later one: the later one's airing stays.
        let older = RadioSchedule(shows: [s("Daily", 10_000)], complete: true, known: [[0, 20_100, 100]])
        let newer = RadioSchedule(shows: [s("Daily", 20_000)], complete: true, known: [[0, 20_100, 200]])
        let shouldRemain = plan(daily, [(a, "NTS", newer)])?.add.map(\.id) ?? []
        let delayed = plan(daily, [(a, "NTS", newer.overlaid(with: older))], shouldRemain)
        check(shouldRemain.count == 1 && delayed?.remove.isEmpty == true && delayed?.add.isEmpty == true && newer.overlaid(with: older) == newer,
              "an older read ending last doesn't undo the newer one")
        // The same reads as RadioSchedule.read stamps them, by when each was made.
        let early = RadioSchedule.read(url: ww, requests: aheadAsked, responses: aheadAsked.map { ($0, data) }, now_ms: at)
        let late = laterAsked.first.flatMap { RadioSchedule.read(url: ww, requests: laterAsked, responses: [($0, #"{"schedules":[]}"#)], now_ms: later) }
        let lastIn = late.flatMap { l in early.map { l.overlaid(with: $0) } }
        check(lastIn?.shows.contains { $0.start_ms == pageMiche?.start_ms } == false, "an empty range read later still says nothing's on, the earlier read taken in after it")
    }

    /// The third review's counterexamples, kept: each now as it should be.
    static func thirdReviewCounterexamples() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("radio-alert-r3-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: dir) }
        let mac = try openCore(dir, "mac"), phone = try openCore(dir, "phone")
        defer { ytm_core_close(mac); ytm_core_close(phone) }
        func sync(_ from: OpaquePointer, into to: OpaquePointer) {
            let exported = ytm_core_export_sync_json(from).map { p in defer { ytm_core_free_string(p) }; return String(cString: p) } ?? ""
            _ = exported.withCString { ytm_core_merge_sync_json(to, $0) }
        }

        // 20. Rhythm Section followed by its long title on the Mac and its short one on the
        // phone: one Following row on each once synced, alerting for both titles; unfollowed
        // by that row, nothing of it alerts on either.
        let long = show("BRADLEY ZERO PRESENTS: RHYTHM SECTION", nil, now + day, key: "rhythmsection")
        let short = show("Rhythm Section w/ Bradley Zero", nil, now + 8 * day, key: "rhythmsection")
        _ = follow(mac, long, nts2, "NTS 2", at: now)
        _ = follow(phone, short, nts2, "NTS 2", at: now + 1)
        sync(phone, into: mac)
        sync(mac, into: phone)
        let stations = whole([(nts2, "NTS 2", [long, short])])
        func plan(_ core: OpaquePointer, _ pending: [String] = []) -> RadioAlertPlan? {
            RadioAlertPlan.make(follows: follows(core), stations: stations, now_ms: now, headsUp: false, cap: 64, pending: pending)
        }
        let rows = [mac, phone].map { follows($0).filter(\.following) }
        let queued = plan(phone)?.add.map(\.id) ?? []
        check(rows.allSatisfy { $0.count == 1 } && rows[0].first?.id == rows[1].first?.id
              && [mac, phone].allSatisfy { plan($0)?.add.map(\.start_ms) == [long.start_ms, short.start_ms] },
              "Rhythm Section by its long title on the Mac and short on the phone: one row each, both airings")
        _ = rows[0].first.map { f in f.id.withCString { ytm_core_radio_unfollow(mac, $0, now + 2) } }
        sync(mac, into: phone)
        check(queued.count == 2 && [mac, phone].allSatisfy { follows($0).filter(\.following).isEmpty && Set(plan($0, queued)?.remove ?? []) == Set(queued) },
              "that one row unfollowed: every Rhythm Section request cancelled on both")

        // 21. BBC 6 Music's 4 December read again, answered in full with no programmes:
        // nothing's on that day, so Craig Charles's request goes. Failed, it stays.
        let dec4 = "https://rms.api.bbc.co.uk/v2/experience/inline/schedules/bbc_6music/2026-12-04"
        let bbcDay = try String(contentsOf: repo.appendingPathComponent("crates/ytm-core/src/radio/testdata/shows-bbc-6music-2026-12-04.json"), encoding: .utf8)
        let readAt: Int64 = 1_796_381_100_000 // 4 December 2026, 10:45 UTC
        let empty = #"{"data":[{"id":"schedule_items","data":[]}]}"#
        let full = RadioSchedule.read(url: bbc, requests: [dec4], responses: [(dec4, bbcDay)], now_ms: readAt)
        let craig = full?.shows.first { $0.title == "Craig Charles" }
        let craigFollow = craig.flatMap { follow(mac, $0, bbc, "BBC 6 Music") }.map { [$0] } ?? []
        func bbcPlan(_ s: RadioSchedule?, _ pending: [String] = []) -> RadioAlertPlan? {
            s.flatMap { RadioAlertPlan.make(follows: craigFollow, stations: [(bbc, "BBC 6 Music", $0)], now_ms: readAt, headsUp: false, cap: 64, pending: pending) }
        }
        let craigQueued = bbcPlan(full)?.add.map(\.id) ?? []
        let cleared = RadioSchedule.read(url: bbc, requests: [dec4], responses: [(dec4, empty)], now_ms: readAt + hour)
        let gone = bbcPlan(cleared.flatMap { c in full.map { $0.overlaid(with: c) } }, craigQueued)
        check(craigQueued.count == 1 && cleared?.complete == true && gone?.remove == craigQueued && gone?.add.isEmpty == true,
              "an empty 4 December read cancels Craig Charles")
        let error = #"{"errors":[{"status":500,"message":"Internal Server Error"}]}"#
        let failed = RadioSchedule.read(url: bbc, requests: [dec4], responses: [(dec4, error)], now_ms: readAt + hour)
        let kept = bbcPlan(full.map { f in failed.map { f.overlaid(with: $0) } ?? f }, craigQueued)
        check(failed?.complete != true && kept?.remove.isEmpty == true && kept?.add.isEmpty == true, "a failed 4 December read keeps Craig Charles")

        // 22. A BBC day is London's, midnight to midnight: an empty one read on the day the
        // clocks go forward says so for 23 hours, the day they go back for 25.
        for (date, from, hours) in [("2027-03-28", Int64(1_806_192_000_000), Int64(23)), ("2027-10-31", Int64(1_824_937_200_000), Int64(25))] {
            let url = "https://rms.api.bbc.co.uk/v2/experience/inline/schedules/bbc_6music/\(date)"
            let read = RadioSchedule.read(url: bbc, requests: [url], responses: [(url, empty)], now_ms: from - 7 * day)
            let span = read?.known?.first
            check(read?.complete == true && read?.known?.count == 1 && span?.first == from && span.map { $0[1] - $0[0] } == hours * hour,
                  "an empty BBC read of \(date) covers its \(hours) hours from London's midnight")
        }
    }

    /// The fourth review's counterexample, kept: as it should be.
    static func fourthReviewCounterexamples() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("radio-alert-r4-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: dir) }
        func exported(_ core: OpaquePointer) -> String {
            ytm_core_export_sync_json(core).map { p in defer { ytm_core_free_string(p) }; return String(cString: p) } ?? ""
        }

        // 23. Bradley Zero's long and short titles under rhythmsection, and another show
        // called just "Rhythm Section", each followed on a device of its own; the three
        // snapshots imported in each of the six orders. The same rows and the same requests
        // every time, the other show's among them; unfollowed by its row, none.
        let long = show("BRADLEY ZERO PRESENTS: RHYTHM SECTION", nil, now + day, key: "rhythmsection")
        let short = show("Rhythm Section w/ Bradley Zero", nil, now + 2 * day, key: "rhythmsection")
        let separate = show("Rhythm Section", nil, now + 3 * day, key: "rhythm-section-other")
        var snapshots: [String] = []
        for (i, (s, url)) in [(long, nts1), (short, nts2), (separate, nts1)].enumerated() {
            let core = try openCore(dir, "device-\(i)")
            _ = follow(core, s, url, "NTS", at: now + Int64(i))
            snapshots.append(exported(core))
            ytm_core_close(core)
        }
        let stations = whole([(nts1, "NTS 1", [long, short, separate])])
        func plan(_ fs: [RadioFollow], _ pending: [String] = []) -> RadioAlertPlan? {
            RadioAlertPlan.make(follows: fs, stations: stations, now_ms: now, headsUp: false, cap: 64, pending: pending)
        }
        let orders = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]]
        var results: [(follows: [RadioFollow], requests: [String])] = []
        var cores: [OpaquePointer] = []
        for (n, order) in orders.enumerated() {
            let core = try openCore(dir, "order-\(n)")
            cores.append(core)
            for i in order { _ = snapshots[i].withCString { ytm_core_merge_sync_json(core, $0) } }
            results.append((follows(core), plan(follows(core))?.add.map(\.id) ?? []))
        }
        defer { cores.forEach { ytm_core_close($0) } }
        let starts = plan(results[0].follows)?.add.map(\.start_ms)
        check(results.allSatisfy { $0.follows == results[0].follows && $0.requests == results[0].requests } && results[0].follows.count == 1
              && starts == [long.start_ms, short.start_ms, separate.start_ms],
              "three snapshots in all six orders: the same one row, and requests for all three shows' airings")
        let row = results[0].follows[0]
        _ = row.id.withCString { ytm_core_radio_unfollow(cores[0], $0, now + 10) }
        let tombstone = exported(cores[0])
        for (core, order) in zip(cores, orders).dropFirst() {
            _ = tombstone.withCString { ytm_core_merge_sync_json(core, $0) }
            for i in order { _ = snapshots[i].withCString { ytm_core_merge_sync_json(core, $0) } }
        }
        check(cores.allSatisfy { follows($0).allSatisfy { !$0.following } && Set(plan(follows($0), results[0].requests)?.remove ?? []) == Set(results[0].requests) },
              "unfollowed by its row: every request cancelled on every device, the older follows synced after")
    }

    /// The fifth review's counterexample, kept: as it should be.
    static func fifthReviewCounterexamples() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("radio-alert-r5-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: dir) }
        let phone = try openCore(dir, "phone"), mac = try openCore(dir, "mac")
        defer { ytm_core_close(phone); ytm_core_close(mac) }

        // 24. The other "Rhythm Section" followed on the phone, its request pending; Bradley
        // Zero's two titles followed on the Mac, synced in: one follow now, under another
        // ID. With no schedule read, the request stays; unfollowed, it goes.
        let long = show("BRADLEY ZERO PRESENTS: RHYTHM SECTION", nil, now + day, key: "rhythmsection")
        let short = show("Rhythm Section w/ Bradley Zero", nil, now + 2 * day, key: "rhythmsection")
        let separate = show("Rhythm Section", nil, now + 3 * day, key: "rhythm-section-other")
        let mine = follow(phone, separate, nts1, "NTS 1", at: now)
        let stations = whole([(nts1, "NTS 1", [long, short, separate])])
        let queued = RadioAlertPlan.make(follows: follows(phone), stations: stations, now_ms: now, headsUp: false, cap: 64, pending: [])?.add.map(\.id) ?? []
        _ = follow(mac, long, nts1, "NTS 1", at: now + 1)
        _ = follow(mac, short, nts1, "NTS 1", at: now + 2)
        let exported = ytm_core_export_sync_json(mac).map { p in defer { ytm_core_free_string(p) }; return String(cString: p) } ?? ""
        _ = exported.withCString { ytm_core_merge_sync_json(phone, $0) }
        let merged = follows(phone)
        let unread = RadioAlertPlan.make(follows: merged, stations: [], now_ms: now, headsUp: false, cap: 64, pending: queued)
        // Its title's airings, its own and Bradley Zero's short title's.
        check(queued.count == 2 && merged.count == 1 && merged[0].id != mine?.id && unread?.remove.isEmpty == true && unread?.add.isEmpty == true,
              "a follow kept as one with others by a sync: its pending requests stay, no schedule read")
        _ = merged[0].id.withCString { ytm_core_radio_unfollow(phone, $0, now + 10) }
        let off = RadioAlertPlan.make(follows: follows(phone), stations: [], now_ms: now, headsUp: false, cap: 64, pending: queued)
        check(Set(off?.remove ?? []) == Set(queued) && !queued.isEmpty, "the one unfollowed: every member's pending request cancelled")
    }

    /// The ninth review's: the last show followed hidden, or unfollowed, with requests
    /// queued. Read, and none followed, the plan cancels every one of the app's pending and
    /// leaves others' alone; the follows not read, there's no plan, so nothing is touched.
    static func ninthReviewCounterexamples() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("radio-alert-r9-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: dir) }
        let phone = try openCore(dir, "phone")
        defer { ytm_core_close(phone) }
        // Bradley Zero's long and short titles under rhythmsection: one follow, known by two IDs.
        let long = show("BRADLEY ZERO PRESENTS: RHYTHM SECTION", nil, now + day, key: "rhythmsection")
        let short = show("Rhythm Section w/ Bradley Zero", nil, now + 2 * day, key: "rhythmsection")
        _ = follow(phone, long, nts1, "NTS 1", at: now)
        _ = follow(phone, short, nts1, "NTS 1", at: now + 1)
        let stations = whole([(nts1, "NTS 1", [long, short])])
        let queued = RadioAlertPlan.make(follows: follows(phone), stations: stations, now_ms: now, headsUp: false, cap: 64, pending: [])?.add.map(\.id) ?? []
        let pending = queued + ["someone-else:reminder"]
        let group = follows(phone)
        check(queued.count == 2 && group.count == 1 && Set(group[0].also?.map(\.title) ?? []).count == 1, "two requests queued for one follow kept as one with another title")

        // 25. Hidden by a later version's row under the ID it's known by besides its own: read, nothing's
        // followed, and both go; the other app's stays. Then shown again.
        // Each title's ID, as followed alone: the one it's not shown by is its alias.
        let ids = try [long, short].enumerated().compactMap { i, s -> String? in
            let alone = try openCore(dir, "alone-\(i)")
            defer { ytm_core_close(alone) }
            return follow(alone, s, nts1, "NTS 1")?.id
        }
        let alias = ids.first { $0 != group[0].id } ?? ""
        check(ids.count == 2 && ids.contains(group[0].id) && !alias.isEmpty, "the follow's other ID found")
        alter(dir, "phone", "INSERT OR REPLACE INTO radio_follows (id, follow_json, updated_at_ms) VALUES ('\(alias)', '{\"id\":\"\(alias)\",\"shape\":\"later\"}', 9999)")
        let hidden = RadioFollow.kept(in: phone)
        let cancelled = RadioAlertPlan.make(follows: hidden, stations: stations, now_ms: now, headsUp: false, cap: 64, pending: pending)
        check(hidden?.isEmpty == true && Set(cancelled?.remove ?? []) == Set(queued) && cancelled?.add.isEmpty == true,
              "the last group hidden: both its pending requests cancelled, another app's left")
        let unscheduled = RadioAlertPlan.make(follows: hidden, stations: [], now_ms: now, headsUp: false, cap: 64, pending: pending)
        check(Set(unscheduled?.remove ?? []) == Set(queued), "and with no schedule read")
        alter(dir, "phone", "DELETE FROM radio_follows WHERE id = '\(alias)'")

        // 26. The last show unfollowed: the same.
        let shown = follows(phone)
        check(shown.count == 1 && RadioAlertPlan.make(follows: shown, stations: [], now_ms: now, headsUp: false, cap: 64, pending: pending)?.remove.isEmpty == true, "shown again: its requests stay")
        _ = shown[0].id.withCString { ytm_core_radio_unfollow(phone, $0, now + 10) }
        let off = RadioAlertPlan.make(follows: RadioFollow.kept(in: phone), stations: [], now_ms: now, headsUp: false, cap: 64, pending: pending)
        check(Set(off?.remove ?? []) == Set(queued) && off?.add.isEmpty == true, "the last show unfollowed: every pending request cancelled, another app's left")

        // 27. The follows can't be read: no plan, so the requests stay.
        _ = follow(phone, long, nts1, "NTS 1", at: now + 20)
        alter(dir, "phone", "ALTER TABLE radio_follows RENAME TO radio_follows_away")
        let unread = RadioFollow.kept(in: phone)
        check(unread == nil && RadioAlertPlan.make(follows: unread, stations: stations, now_ms: now, headsUp: false, cap: 64, pending: pending) == nil,
              "the follows not read: no plan, so nothing pending is touched")
    }

    static func main() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("radio-alert-plan-probe-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        guard let core = dir.path.withCString({ ytm_core_open($0) }) else { fatalError("core didn't open") }
        defer { ytm_core_close(core) }

        // Follows, made as the store makes them: from one episode each.
        func follow(_ s: RadioShow, _ url: String, _ name: String) -> RadioFollow? {
            let json = String(decoding: try! JSONEncoder().encode(s), as: UTF8.self)
            return url.withCString { u in name.withCString { n in json.withCString { radioJSON(RadioFollow.self, ytm_core_radio_follow_json(core, u, n, $0, now)) } } }
        }
        func follows() -> [RadioFollow] { radioJSON([RadioFollow].self, ytm_core_radio_follows_json(core)) ?? [] }
        let twoWeeks: Int64 = 14
        let earlyBird = follow(show("The Early Bird Show", "Jack Rollo", monday - 3 * day + 7 * hour, key: "early-bird-jack"), nts1, "NTS 1")
        let rhythm = follow(show("BRADLEY ZERO PRESENTS: RHYTHM SECTION", nil, monday - 4 * day + 13 * hour, key: "rhythmsection"), nts2, "NTS 2")
        check(earlyBird != nil && rhythm != nil, "two follows made through the core")
        let stations: [(url: String, name: String, shows: [RadioShow])] = [
            (nts1, "NTS 1", nts1Shows(days: twoWeeks)), (nts2, "NTS 2", nts2Shows(days: twoWeeks)),
            (rinse, "Rinse FM", [show("The Early Bird Show", nil, monday + 7 * hour + 30 * 60_000)]),
        ]

        // 1. From nothing pending.
        guard let plan = RadioAlertPlan.make(follows: follows(), stations: whole(stations), now_ms: now, headsUp: false, cap: 64, pending: []) else {
            fatalError("no plan")
        }
        let weekdays = (0..<twoWeeks).filter { $0 % 7 < 5 }.count
        let reruns = (0..<twoWeeks).filter { $0 % 7 >= 5 }.count
        let birds = plan.add.filter { $0.station_url == nts1 }
        let rhythms = plan.add.filter { $0.station_url == nts2 }
        check(birds.count == weekdays + reruns, "Early Bird: every episode whatever its host, and the reruns (\(birds.count) of \(weekdays)+\(reruns))")
        check(Set(birds.map { "\($0.title) \($0.hosts ?? "")" }).count >= 5, "Early Bird: its rotating hosts' episodes, under NTS's differing titles and keys")
        check(!plan.add.contains { $0.title.uppercased().contains("SHOWCASE") }, "not a show whose title only starts the same")
        check(!plan.add.contains { $0.station_url == rinse }, "not a same-titled show on another network")
        check(rhythms.count == 2 && rhythms.allSatisfy { $0.title.lowercased().contains("rhythm section") && $0.station_name == "NTS 2" },
              "Rhythm Section: both Thursdays on NTS 2, by its key, under either title")
        check(!plan.add.contains { $0.hosts == "someone else" }, "not NTS's other show called Rhythm Section")
        check(plan.add.map(\.fire_at_ms) == plan.add.map(\.fire_at_ms).sorted(), "soonest first")
        check(plan.add.allSatisfy { $0.fire_at_ms > now && !$0.heads_up && $0.fire_at_ms == $0.start_ms }, "each at its show's start, none already past")
        check(plan.add.allSatisfy { $0.id.hasPrefix("radio-alert:") } && Set(plan.add.map(\.id)).count == plan.add.count, "unique identifiers, all the app's own")
        check(plan.add.allSatisfy { abs($0.delay(from: now) - Double($0.fire_at_ms - now) / 1_000) < 0.001 }, "trigger intervals are the time to each start")
        check(plan.remove.isEmpty, "nothing to remove")
        let firstBird = birds.first
        check(firstBird?.start_ms == monday + 7 * hour, "the first is this morning's 07:00")
        check(plan.next.count == 2 && plan.next.first { $0.follow_id == earlyBird?.id }?.start_ms == monday + 7 * hour, "next airings, for the Following list")

        // 2. Again with those pending: no change. The other app's own and stale ones.
        let ids = plan.add.map(\.id)
        let foreign = "someone-elses-request"
        let stale = "radio-alert:1796000000000:on:0123456789abcdef"
        let again = RadioAlertPlan.make(follows: follows(), stations: whole(stations), now_ms: now, headsUp: false, cap: 64, pending: ids + [foreign, stale])
        check(again?.add.isEmpty == true, "already pending: nothing added")
        check(again?.remove == [stale], "only the app's stale request removed, another's left")

        // 3. A show moved: its old request goes, the new one comes.
        var moved = stations
        moved[0].shows = moved[0].shows.map { $0.start_ms == monday + 8 * day + 7 * hour ? show("The Early Bird Show", "PAM", $0.start_ms + hour, hours: 3, key: "early-bird-8") : $0 }
        let shifted = RadioAlertPlan.make(follows: follows(), stations: whole(moved), now_ms: now, headsUp: false, cap: 64, pending: ids)
        check(shifted?.remove.count == 1 && shifted?.add.count == 1 && shifted?.add.first?.start_ms == monday + 8 * day + 8 * hour,
              "moved an hour: one removed, one added at the new time")

        // 4. Heads-up: one 5 minutes before each, before its start.
        let heads = RadioAlertPlan.make(follows: follows(), stations: whole(stations), now_ms: now, headsUp: true, cap: 64, pending: ids)
        let soon = heads?.add.filter(\.heads_up) ?? []
        check(soon.count == plan.add.count && soon.allSatisfy { $0.fire_at_ms == $0.start_ms - 5 * 60_000 } && heads?.remove.isEmpty == true,
              "heads-up on: \(soon.count) added, 5 minutes before each start, the rest kept")

        // 5. The cap: six weeks of mornings with the heads-up, the soonest 64.
        let long: [(url: String, name: String, shows: [RadioShow])] = [(nts1, "NTS 1", nts1Shows(days: 42)), (nts2, "NTS 2", nts2Shows(days: 42))]
        let all = RadioAlertPlan.make(follows: follows(), stations: whole(long), now_ms: now, headsUp: true, cap: 1_000, pending: [])?.add ?? []
        let capped = RadioAlertPlan.make(follows: follows(), stations: whole(long), now_ms: now, headsUp: true, cap: 64, pending: [])?.add ?? []
        check(all.count > 64 && capped.count == 64, "capped at 64 (\(all.count) wanted)")
        check(capped.map(\.id) == Array(all.prefix(64)).map(\.id), "the 64 soonest")
        let full = RadioAlertPlan.make(follows: follows(), stations: whole(long), now_ms: now + 2 * day, headsUp: true, cap: 64, pending: capped.map(\.id))
        let gone = capped.filter { $0.fire_at_ms <= now + 2 * day }.count
        check(full?.add.count == gone && full?.remove.count == gone, "two days on, \(gone) past ones replaced by as many later ones")

        // 6. Unfollowed: its requests all go; the other's stay.
        _ = rhythm.map { r in r.id.withCString { ytm_core_radio_unfollow(core, $0, now + 1) } }
        check(follows().filter { $0.following }.count == 1, "Rhythm Section unfollowed")
        let after = RadioAlertPlan.make(follows: follows(), stations: whole(stations), now_ms: now, headsUp: false, cap: 64, pending: ids)
        check(Set(after?.remove ?? []) == Set(rhythms.map(\.id)) && after?.add.isEmpty == true, "unfollowed: its 2 removed, nothing else")

        try reviewCounterexamples()
        try secondReviewCounterexamples()
        try thirdReviewCounterexamples()
        try fourthReviewCounterexamples()
        try fifthReviewCounterexamples()
        try ninthReviewCounterexamples()

        print(failures == 0 ? "PASS: radio alert plan probe" : "FAILED: \(failures)")
        exit(failures == 0 ? 0 : 1)
    }
}
