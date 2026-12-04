import Foundation
import YtmCoreC

// Following radio shows, the part without the system: what to schedule, from the Rust
// `radio::follow` (`ytm_radio_alert_plan_json`). RadioAlerts schedules it; the host probe
// ios/Tests/RadioAlertPlanProbe.swift checks it.

/// A show followed, or one that was (`following` false, kept so the change reaches the
/// Mac in the sync snapshot): the Rust `radio::follow::Follow`.
public struct RadioFollow: Codable, Hashable, Identifiable {
    public let id: String
    let network: String
    let key: String?
    let title_key: String
    public let title: String
    public let station_url: String
    public let station_name: String
    let updated_at_ms: Int64
    let following: Bool
    /// The other follows of its show it's kept as one with, each as followed: kept as the
    /// core has them, so its airings stay theirs too.
    var also: [RadioFollowedAs]? = nil
}

extension RadioFollow {
    /// Every follow and unfollow the store `core` keeps, or nil if they couldn't be read:
    /// that's not nothing followed.
    static func kept(in core: OpaquePointer) -> [RadioFollow]? {
        radioJSON([RadioFollow].self, ytm_core_radio_follows_json(core))
    }
}

/// A follow kept as one with another of the same show: the provider's ID for the airing
/// it was followed from, and the title it was followed by.
public struct RadioFollowedAs: Codable, Hashable {
    let key: String?
    let title: String
}

/// When a followed show is next on, in the schedules read.
struct RadioNextAiring: Decodable, Hashable {
    let follow_id: String
    let station_url: String
    let station_name: String
    let title: String
    let hosts: String?
    let start_ms: Int64
    let end_ms: Int64
}

/// One notification: the Rust `radio::follow::Alert`.
struct RadioAlert: Decodable {
    let id: String
    let station_url: String
    let station_name: String
    let title: String
    let hosts: String?
    let start_ms: Int64
    let fire_at_ms: Int64
    let heads_up: Bool
}

struct RadioAlertPlan: Decodable {
    let remove: [String]
    let add: [RadioAlert]
    let next: [RadioNextAiring]
}

extension RadioAlert {
    /// Seconds from `now_ms` until it's due: a time interval trigger's, at least 1.
    func delay(from now_ms: Int64) -> TimeInterval {
        max(1, Double(fire_at_ms - now_ms) / 1_000)
    }
}

/// A station's shows ahead as read: the Rust `radio::follow::Schedule`. `complete` only if
/// every request for them was answered and read. `known` is where it says what's on, so an
/// airing missing there isn't, each part `[from, to, read_ms]` with when the read saying so
/// was made: a complete read's, from when it was made to its last show's end, and a date
/// range asked for and answered, shows or none; a part read's, only where its shows run on
/// unbroken, so a failed request never cancels a notification. Left out, it's worked out
/// from the shows and `complete`, as of a read at an unknown time.
struct RadioSchedule: Codable, Equatable {
    var shows: [RadioShow]
    var complete: Bool
    var known: [[Int64]]? = nil

    private struct Response: Encodable {
        let url: String
        let body: String
    }

    /// From the responses (address, body) to `requests` made at `now_ms` (the station's
    /// `ytm_radio_ahead_requests_json`, or its line-up's `ytm_radio_show_requests_json`),
    /// those that failed left out. Nil if none could be read.
    static func read(url: String, requests: [String], responses: [(url: String, body: String)], now_ms: Int64) -> RadioSchedule? {
        guard let asked = try? JSONEncoder().encode(requests),
              let json = try? JSONEncoder().encode(responses.map { Response(url: $0.url, body: $0.body) }) else { return nil }
        return url.withCString { u in
            String(decoding: asked, as: UTF8.self).withCString { q in
                String(decoding: json, as: UTF8.self).withCString { radioJSON(RadioSchedule.self, ytm_radio_schedule_read_json(u, q, $0, now_ms)) }
            }
        }
    }

    /// With `fresh`, another read of the same station's shows (its schedule ahead again, or
    /// a line-up read for what's on now), taken in where it says what's on and no read made
    /// after it has already, whichever ended first; the rest kept.
    func overlaid(with fresh: RadioSchedule) -> RadioSchedule {
        guard let a = try? JSONEncoder().encode(self), let b = try? JSONEncoder().encode(fresh) else { return self }
        return String(decoding: a, as: UTF8.self).withCString { a in
            String(decoding: b, as: UTF8.self).withCString { radioJSON(RadioSchedule.self, ytm_radio_ahead_overlay_json(a, $0)) }
        } ?? self
    }
}

extension RadioAlertPlan {
    private struct Station: Encodable {
        let url: String
        let name: String
        let shows: [RadioShow]
        let complete: Bool
        let known: [[Int64]]?
    }

    private struct Request: Encodable {
        let follows: [RadioFollow]
        let stations: [Station]
        let now_ms: Int64
        let heads_up: Bool
        let cap: Int
        let pending: [String]
    }

    /// The notifications to remove from `pending` (their identifiers) and to add, soonest
    /// first and at most `cap` in all, for `follows` and each station's shows ahead as read.
    /// A station left out keeps its notifications, but for a show no longer followed. With
    /// none followed (the last unfollowed, or hidden by a later version's row), every one of
    /// the app's pending goes; others' are left alone. With `follows` not read (nil), there's
    /// no plan: what's pending stays as it is.
    static func make(follows: [RadioFollow]?, stations: [(url: String, name: String, schedule: RadioSchedule)],
                     now_ms: Int64, headsUp: Bool, cap: Int, pending: [String]) -> RadioAlertPlan? {
        guard let follows else { return nil }
        let request = Request(follows: follows,
                              stations: stations.map { Station(url: $0.url, name: $0.name, shows: $0.schedule.shows, complete: $0.schedule.complete, known: $0.schedule.known) },
                              now_ms: now_ms, heads_up: headsUp, cap: cap, pending: pending)
        guard let json = try? JSONEncoder().encode(request) else { return nil }
        return String(decoding: json, as: UTF8.self).withCString { radioJSON(RadioAlertPlan.self, ytm_radio_alert_plan_json($0)) }
    }
}
