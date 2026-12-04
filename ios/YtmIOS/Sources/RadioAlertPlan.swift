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

extension RadioAlertPlan {
    private struct Station: Encodable {
        let url: String
        let name: String
        let shows: [RadioShow]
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
    /// first and at most `cap` in all, for `follows` and each station's shows ahead.
    static func make(follows: [RadioFollow], stations: [(url: String, name: String, shows: [RadioShow])],
                     now_ms: Int64, headsUp: Bool, cap: Int, pending: [String]) -> RadioAlertPlan? {
        let request = Request(follows: follows, stations: stations.map { Station(url: $0.url, name: $0.name, shows: $0.shows) },
                              now_ms: now_ms, heads_up: headsUp, cap: cap, pending: pending)
        guard let json = try? JSONEncoder().encode(request) else { return nil }
        return String(decoding: json, as: UTF8.self).withCString { radioJSON(RadioAlertPlan.self, ytm_radio_alert_plan_json($0)) }
    }
}
