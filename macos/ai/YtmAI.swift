// Describe a smart playlist in plain words: a bridge from the app (Rust) to Apple's
// on-device language model (Foundation Models, macOS 26 on), over a C interface.
//
// The model only picks a recipe: rule fields, operators, values, and for a series its
// window. It looks at the library through tools, which the app answers (the callback),
// and the app works out every date. Built by build.rs into a static library; on older
// macOS, or without Apple Intelligence, availability says so and nothing else runs.

import Foundation
#if canImport(FoundationModels)
import FoundationModels
#endif

/// Answers a tool call: (context, tool name, arguments as JSON) -> JSON, which the app
/// allocated and `FreeCallback` gives back.
public typealias ToolCallback = @convention(c) (UnsafeMutableRawPointer?, UnsafePointer<CChar>?, UnsafePointer<CChar>?) -> UnsafeMutablePointer<CChar>?
public typealias FreeCallback = @convention(c) (UnsafeMutablePointer<CChar>?) -> Void

/// Strings handed back to the app, freed with `ytm_ai_free`.
private func out(_ s: String) -> UnsafeMutablePointer<CChar>? { strdup(s) }

private func json(_ object: [String: Any]) -> String {
    (try? JSONSerialization.data(withJSONObject: object)).flatMap { String(data: $0, encoding: .utf8) } ?? "{}"
}

@_cdecl("ytm_ai_free")
public func ytm_ai_free(_ p: UnsafeMutablePointer<CChar>?) {
    free(p)
}

/// "available", or "unavailable:<reason>" (reason: old_os, device, not_enabled,
/// not_ready, other).
@_cdecl("ytm_ai_availability")
public func ytm_ai_availability() -> UnsafeMutablePointer<CChar>? {
    #if canImport(FoundationModels)
    if #available(macOS 26.0, *) {
        switch SystemLanguageModel.default.availability {
        case .available: return out("available")
        case .unavailable(.deviceNotEligible): return out("unavailable:device")
        case .unavailable(.appleIntelligenceNotEnabled): return out("unavailable:not_enabled")
        case .unavailable(.modelNotReady): return out("unavailable:not_ready")
        case .unavailable: return out("unavailable:other")
        }
    }
    #endif
    return out("unavailable:old_os")
}

/// Run the model on `prompt` with `instructions` and the library tools; blocks until it
/// answers. Returns `{"recipe": {...}}` or `{"error": "..."}`.
@_cdecl("ytm_ai_generate")
public func ytm_ai_generate(
    _ instructions: UnsafePointer<CChar>,
    _ prompt: UnsafePointer<CChar>,
    _ context: UnsafeMutableRawPointer?,
    _ tool: ToolCallback,
    _ release: FreeCallback
) -> UnsafeMutablePointer<CChar>? {
    #if canImport(FoundationModels)
    if #available(macOS 26.0, *) {
        let bridge = Bridge(context: context, tool: tool, release: release)
        let instructions = String(cString: instructions)
        let prompt = String(cString: prompt)
        let done = DispatchSemaphore(value: 0)
        let result = ResultBox()
        Task.detached {
            result.value = await generate(instructions: instructions, prompt: prompt, bridge: bridge)
            done.signal()
        }
        done.wait()
        return out(result.value)
    }
    #endif
    return out(json(["error": "unavailable:old_os"]))
}

final class ResultBox: @unchecked Sendable {
    var value = ""
}

/// The app's side of the tools: its context and callbacks, used from the model's tasks.
struct Bridge: @unchecked Sendable {
    let context: UnsafeMutableRawPointer?
    let tool: ToolCallback
    let release: FreeCallback

    /// The app's answer to a tool; throws when the app says the model has asked enough.
    func ask(_ name: String, _ arguments: [String: Any]) throws -> String {
        let answer = call(name, arguments)
        if answer == #"{"stop":true}"# { throw StopAsking() }
        return answer
    }

    func call(_ name: String, _ arguments: [String: Any]) -> String {
        let args = json(arguments)
        let answer = name.withCString { n in args.withCString { a in tool(context, n, a) } }
        guard let answer else { return "{}" }
        defer { release(answer) }
        return String(cString: answer)
    }
}

#if canImport(FoundationModels)
/// The app's answer `{"stop": true}`: the model has asked enough.
struct StopAsking: Error {}

@available(macOS 26.0, *)
private func generate(instructions: String, prompt: String, bridge: Bridge) async -> String {
    let tools: [any Tool] = [
        CountSongs(bridge: bridge), TopMatches(bridge: bridge), DateRange(bridge: bridge), LibraryTotals(bridge: bridge),
    ]
    do {
        let session = LanguageModelSession(tools: tools, instructions: instructions)
        return try await recipe(session, prompt)
    } catch {
        // The model can keep asking until its 4096-token context runs out, or the app
        // stops it. Then it answers once more without tools, from the library's facts.
        // (Context overflow isn't always reported as such, so any failure gets the retry.)
        let facts = bridge.call("facts", [:])
        let session = LanguageModelSession(instructions: instructions + "\nThe library: " + facts)
        do {
            return try await recipe(session, prompt)
        } catch {
            return json(["error": String(describing: error)])
        }
    }
}

@available(macOS 26.0, *)
private func recipe(_ session: LanguageModelSession, _ prompt: String) async throws -> String {
    let response = try await session.respond(to: prompt, generating: Recipe.self)
    let recipe = (try? JSONSerialization.jsonObject(with: Data(response.rawContent.jsonString.utf8))) ?? [:]
    return json(["recipe": recipe])
}

@available(macOS 26.0, *)
@Generable
struct Rule {
    @Guide(.anyOf([
        "LikedDate", "LovedDate", "LikeLevel", "PlayCount", "RecentPlays", "SkipCount", "SkipRate", "LastPlayed",
        "FirstPlayed", "Playlist", "Source", "AlbumRating", "Artist", "Album", "Title", "Bpm", "MusicalKey",
        "Energy", "Bass", "ReleaseYear", "DurationSecs",
    ]))
    var field: String
    @Guide(.anyOf([
        "InLastDays", "NotInLastDays", "InThis", "Between", "After", "Before", "IsSet", "IsNotSet", "GreaterOrEqual",
        "LessOrEqual", "Equals", "Contains", "NotContains", "HarmonicCompatible", "IsAnyOf", "IsIn", "IsNotIn",
    ]))
    var op: String
    @Guide(description: "date, number, text, levels, playlist or source")
    var value: String
    @Guide(description: "Between's end; RecentPlays' count of units; Source's playlist or station; else empty")
    var value2: String
    @Guide(.anyOf(["", "days", "weeks", "months", "years"]))
    var unit: String
    var negate: Bool
    @Guide(description: "0 or a group's number")
    var group: Int
}

@available(macOS 26.0, *)
@Generable
struct Group {
    var matchAll: Bool
    var negate: Bool
    @Guide(description: "0 or an earlier group's number")
    var parent: Int
}

@available(macOS 26.0, *)
@Generable
struct Series {
    @Guide(.anyOf(["LikedDate", "LovedDate", "LastPlayed"]))
    var field: String
    @Guide(description: "a window's unit: months for seasons", .anyOf(["months", "weeks", "days", "years"]))
    var unit: String
    @Guide(description: "units per window: 3 for a season", .range(1...100))
    var length: Int
    @Guide(description: "the whole cycle of window names in order, such as all four seasons: Winter, Spring, Summer, Autumn; else empty")
    var labels: [String]
    @Guide(description: "the month the first label's window starts in: December for Winter", .anyOf([
        "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December",
    ]))
    var startMonth: String
    var nameTemplate: String
    var groupName: String
}

@available(macOS 26.0, *)
@Generable
struct Recipe {
    var name: String
    @Guide(description: "only for one playlist per period")
    var series: Series?
    var matchAll: Bool
    var rules: [Rule]
    @Guide(description: "numbered from 1; usually none")
    var groups: [Group]
    @Guide(.anyOf([
        "LikedDate", "LovedDate", "PlayCount", "RecentPlays", "SkipRate", "LastPlayed", "FirstPlayed", "Title",
        "Artist", "AlbumRating", "Bpm", "Energy", "Bass", "DurationSecs", "ReleaseYear", "Shuffle",
    ]))
    var sortBy: String
    var sortDescending: Bool
    @Guide(description: "songs; 0: no limit")
    var limit: Int
    @Guide(description: "0: no limit")
    var maxMinutes: Int
    @Guide(description: "songs per artist; 0: no limit")
    var perArtist: Int
    var djOrder: Bool
    var refreshDaily: Bool
}

@available(macOS 26.0, *)
struct CountSongs: Tool {
    let bridge: Bridge
    let name = "countSongs"
    let description = "Counts songs matching rules"

    @Generable
    struct Arguments {
        var matchAll: Bool
        var rules: [Rule]
    }

    func call(arguments: Arguments) async throws -> String {
        let rules = arguments.rules.map {
            ["field": $0.field, "op": $0.op, "value": $0.value, "value2": $0.value2, "unit": $0.unit, "negate": $0.negate] as [String: Any]
        }
        return try bridge.ask(name, ["matchAll": arguments.matchAll, "rules": rules])
    }
}

@available(macOS 26.0, *)
struct TopMatches: Tool {
    let bridge: Bridge
    let name = "topMatches"
    let description = "Top artists, albums or playlists containing a term"

    @Generable
    struct Arguments {
        @Guide(.anyOf(["artist", "album", "playlist"]))
        var kind: String
        var term: String
    }

    func call(arguments: Arguments) async throws -> String {
        try bridge.ask(name, ["kind": arguments.kind, "term": arguments.term])
    }
}

@available(macOS 26.0, *)
struct DateRange: Tool {
    let bridge: Bridge
    let name = "dateRange"
    let description = "Earliest and latest date of a date field"

    @Generable
    struct Arguments {
        @Guide(.anyOf(["LikedDate", "LovedDate", "LastPlayed"]))
        var field: String
    }

    func call(arguments: Arguments) async throws -> String {
        try bridge.ask(name, ["field": arguments.field])
    }
}

@available(macOS 26.0, *)
struct LibraryTotals: Tool {
    let bridge: Bridge
    let name = "libraryTotals"
    let description = "Library song totals"

    @Generable
    struct Arguments {}

    func call(arguments: Arguments) async throws -> String {
        try bridge.ask(name, [:])
    }
}
#endif
