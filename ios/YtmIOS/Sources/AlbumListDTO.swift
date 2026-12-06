import Foundation

// ytm-core's album lists (`crates/ytm-core/src/album_list.rs`), as its JSON has them.

/// What a library sync knows of a saved album.
public struct AlbumInputDTO: Codable, Hashable {
    public var browse_id: String
    public var title: String
    public var artist: String
    public var art_url: String?
    public var year: Int32?
}

/// An album's genres, by where they came from.
public struct AlbumGenresDTO: Codable, Hashable {
    public var musicbrainz: [String]?
    public var spotify: [String]?

    /// Every genre once, MusicBrainz's first.
    public var all: [String] {
        var seen = Set<String>()
        return ((musicbrainz ?? []) + (spotify ?? [])).filter { seen.insert($0.replacingOccurrences(of: "-", with: " ")).inserted }
    }
}

/// An album the app knows: saved in the library (`saved_at` set), or only put in a list.
public struct SavedAlbumDTO: Codable, Hashable, Identifiable {
    public var browse_id: String
    public var title: String
    public var artist: String
    public var art_url: String?
    public var year: Int32?
    public var saved_at: Int64?
    public var genres: AlbumGenresDTO?
    public var genres_fetched_at: Int64?

    public var id: String { browse_id }

    public var input: AlbumInputDTO {
        AlbumInputDTO(browse_id: browse_id, title: title, artist: artist, art_url: art_url, year: year)
    }
}

/// A smart list's rule: a field (`Stars`, `SavedDate`, `LikedSongs`, `FirstLiked`,
/// `Artist`, `Year`, `Genre`), an operator (`smart_playlist::RuleOp`), and its values.
public struct AlbumRuleDTO: Codable, Hashable {
    public var field: String
    public var op: String
    public var value: String
    public var value2: String
    public var negate: Bool?

    public init(field: String, op: String, value: String, value2: String = "") {
        self.field = field
        self.op = op
        self.value = value
        self.value2 = value2
    }

    /// A date as rules keep it: YYYY-MM-DD.
    public static let day: DateFormatter = {
        let f = DateFormatter()
        f.calendar = Calendar(identifier: .gregorian)
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyy-MM-dd"
        return f
    }()

    public static func isDay(_ s: String) -> Bool { day.date(from: s) != nil }

    /// Its operator was just changed: a value the new one can't read starts afresh, as
    /// what the editor shows for it (`today` for a date it can't read), so it can be saved.
    public mutating func opChanged(isDate: Bool, today: String) {
        let dated = ["Between", "After", "Before"].contains(op)
        if op == "InThis" {
            value = "season"
        } else if dated, isDate {
            if !Self.isDay(value) { value = today }
            if op == "Between", !Self.isDay(value2) { value2 = today }
        } else if op == "Between", value2.trimmingCharacters(in: .whitespaces).isEmpty {
            value2 = value
        } else if ["InLastDays", "NotInLastDays"].contains(op), Int(value) == nil, !value.contains(" ") {
            value = "90"
        }
    }
}

/// A smart list's top-level rule or group in the editor, by an id of its own: a row
/// deleted takes that row, whichever it is, and none is read past the end.
public struct AlbumNodeRow: Identifiable, Hashable {
    public let id: UUID
    public var node: AlbumNodeDTO

    public init(_ node: AlbumNodeDTO) {
        id = UUID()
        self.node = node
    }

    /// A group (made on the Mac): kept as it is, not edited or deleted here.
    public var isGroup: Bool { node.rule == nil }
}

extension Array where Element == AlbumNodeRow {
    /// Delete the rules at `offsets` (groups stay); left with none, a list gets `fallback`.
    public mutating func removeRules(atOffsets offsets: IndexSet, fallback: AlbumRuleDTO) {
        for i in offsets.sorted(by: >) where indices.contains(i) && !self[i].isGroup {
            remove(at: i)
        }
        if isEmpty { append(AlbumNodeRow(.rule(fallback))) }
    }
}

public struct AlbumGroupDTO: Codable, Hashable {
    public var match_all: Bool
    public var negate: Bool?
    public var rules: [AlbumNodeDTO]
}

/// A rule, or a group of them (untagged, as Rust has it). The editor shows groups made
/// on the Mac and keeps them as they are.
public indirect enum AlbumNodeDTO: Codable, Hashable {
    case rule(AlbumRuleDTO)
    case group(AlbumGroupDTO)

    public init(from decoder: Decoder) throws {
        if let rule = try? AlbumRuleDTO(from: decoder) {
            self = .rule(rule)
        } else {
            self = .group(try AlbumGroupDTO(from: decoder))
        }
    }

    public func encode(to encoder: Encoder) throws {
        switch self {
        case .rule(let r): try r.encode(to: encoder)
        case .group(let g): try g.encode(to: encoder)
        }
    }

    public var rule: AlbumRuleDTO? {
        get { if case .rule(let r) = self { r } else { nil } }
        set { if let newValue { self = .rule(newValue) } }
    }
}

/// A smart list repeating over a date window: a section a window.
public struct AlbumSeriesDTO: Codable, Hashable {
    public var field: String
    public var length: UInt32
    public var unit: String
    public var anchor: String
    public var labels: [String]
    public var name_template: String
    public var year_rule: String

    /// One a season ("Winter 2026"), from the last December: as the Mac makes it.
    public static func seasons(now: Date = Date(), field: String = "SavedDate") -> AlbumSeriesDTO {
        let parts = Calendar.current.dateComponents([.year, .month], from: now)
        let year = parts.month == 12 ? parts.year! : parts.year! - 1
        return AlbumSeriesDTO(field: field, length: 3, unit: "months", anchor: "\(year)-12-01",
                              labels: ["Winter", "Spring", "Summer", "Fall"], name_template: "{label} {year}", year_rule: "midpoint")
    }
}

public struct AlbumListItemDTO: Codable, Hashable {
    public var album_id: String
    public var added_at: Int64
}

public struct AlbumListDTO: Codable, Hashable, Identifiable {
    public var id: String
    public var name: String
    /// `manual` or `smart`.
    public var kind: String
    public var match_all: Bool
    public var rules: [AlbumNodeDTO]
    public var sort_by: String
    public var sort_desc: Bool
    public var limit: Int?
    public var series: AlbumSeriesDTO?
    public var items: [AlbumListItemDTO]
    public var created_at: Int64
    public var updated_at: Int64

    public var isSmart: Bool { kind == "smart" }

    /// A new list, named: a manual one empty, a smart one albums with three or more
    /// liked songs, newest saved first.
    public static func new(name: String, smart: Bool) -> AlbumListDTO {
        let now = Int64(Date().timeIntervalSince1970)
        return AlbumListDTO(
            id: "al-\(UUID().uuidString.lowercased())", name: name, kind: smart ? "smart" : "manual", match_all: true,
            rules: smart ? [.rule(AlbumRuleDTO(field: "LikedSongs", op: "GreaterOrEqual", value: "3"))] : [],
            sort_by: "SavedDate", sort_desc: true, limit: nil, series: nil, items: [], created_at: now, updated_at: now
        )
    }
}

/// An album as a list shows it: its stars, and its liked songs.
public struct AlbumMatchDTO: Codable, Hashable, Identifiable {
    public var album: SavedAlbumDTO
    public var stars: UInt8?
    public var liked_songs: UInt32
    public var first_liked: Int64?

    public var id: String { album.browse_id }
}

/// A list's albums: one section, or one a window of a repeating list, newest first.
public struct AlbumSectionDTO: Codable, Hashable {
    public var name: String
    public var start: String?
    public var end: String?
    public var albums: [AlbumMatchDTO]
}
