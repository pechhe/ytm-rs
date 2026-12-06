// Run on the host with swiftc ios/YtmIOS/Sources/AlbumListDTO.swift ios/YtmIOS/Sources/YTMAPI.swift ios/Tests/AlbumListDTOProbe.swift -o /tmp/ytm-album-probe
import Foundation

@main
struct AlbumListDTOProbe {
    static func main() throws {
        try listsRoundTrip()
        try savedAlbumsRead()
        operatorChanges()
        editorRows()
    }

    /// A rule switched to another operator keeps values it can save: an After date rule
    /// made Between gets a To date (today, as the editor shows it), a number one a To number.
    private static func operatorChanges() {
        let today = "2026-03-04"
        var rule = AlbumRuleDTO(field: "SavedDate", op: "After", value: "2025-01-01")
        rule.op = "Between"
        rule.opChanged(isDate: true, today: today)
        precondition(rule.value == "2025-01-01" && rule.value2 == today, "\(rule)")
        precondition(AlbumRuleDTO.isDay(rule.value2))
        var span = AlbumRuleDTO(field: "FirstLiked", op: "InLastDays", value: "90")
        span.op = "Before"
        span.opChanged(isDate: true, today: today)
        precondition(span.value == today)
        var year = AlbumRuleDTO(field: "Year", op: "After", value: "2015")
        year.op = "Between"
        year.opChanged(isDate: false, today: today)
        precondition(year.value == "2015" && year.value2 == "2015")
        var this = AlbumRuleDTO(field: "SavedDate", op: "InLastDays", value: "90")
        this.op = "InThis"
        this.opChanged(isDate: true, today: today)
        precondition(this.value == "season")
        print("A rule's values follow its operator, so Between saves.")
    }

    /// Rows deleted by position take that rule (none read past the end); a Mac-made group stays.
    private static func editorRows() {
        let group = AlbumNodeDTO.group(AlbumGroupDTO(match_all: false, negate: nil, rules: [.rule(AlbumRuleDTO(field: "Genre", op: "Contains", value: "house"))]))
        let rule = { (v: String) in AlbumNodeDTO.rule(AlbumRuleDTO(field: "Stars", op: "GreaterOrEqual", value: v)) }
        let fallback = AlbumRuleDTO(field: "Stars", op: "GreaterOrEqual", value: "4")
        var rows = [rule("1"), group, rule("2"), rule("3")].map(AlbumNodeRow.init)
        let ids = rows.map(\.id)
        rows.removeRules(atOffsets: IndexSet([0]), fallback: fallback)
        precondition(rows.map(\.id) == Array(ids[1...]), "the first, not the last")
        rows.removeRules(atOffsets: IndexSet([0, 9]), fallback: fallback)
        precondition(rows.count == 3 && rows[0].isGroup, "the group stays; a row past the end is no row")
        rows.removeRules(atOffsets: IndexSet([1, 2]), fallback: fallback)
        precondition(rows.map(\.node) == [group])
        var last = [rule("5")].map(AlbumNodeRow.init)
        last.removeRules(atOffsets: IndexSet([0]), fallback: fallback)
        precondition(last.map(\.node) == [.rule(fallback)], "never left without a rule")
        print("Editor rows delete by identity; Mac-made groups stay.")
    }

    /// Lists as ytm-core writes them (a Mac-made group, a series) come back unchanged, and a
    /// flat rule's edit lands where the editor's binding writes it.
    private static func listsRoundTrip() throws {
        let source = Data(#"""
        [
          {"id":"al-1","name":"Hand-picked","kind":"manual","match_all":true,"rules":[],"sort_by":"SavedDate","sort_desc":true,"limit":null,"series":null,
           "items":[{"album_id":"MPREb_b","added_at":5},{"album_id":"MPREb_a","added_at":6}],"created_at":1,"updated_at":6},
          {"id":"al-2","name":"By season","kind":"smart","match_all":false,
           "rules":[{"field":"Stars","op":"GreaterOrEqual","value":"4","value2":""},
                    {"match_all":false,"negate":true,"rules":[{"field":"Genre","op":"IsAnyOf","value":"house, techno","value2":"","negate":true}]}],
           "sort_by":"Stars","sort_desc":false,"limit":25,
           "series":{"field":"FirstLiked","length":3,"unit":"months","anchor":"2025-12-01","labels":["Winter","Spring","Summer","Fall"],"name_template":"{label} {year}","year_rule":"midpoint"},
           "items":[],"created_at":2,"updated_at":3}
        ]
        """#.utf8)
        let decoder = JSONDecoder()
        var lists = try decoder.decode([AlbumListDTO].self, from: source)
        precondition(!lists[0].isSmart && lists[1].isSmart)
        precondition(lists[0].items.map(\.album_id) == ["MPREb_b", "MPREb_a"])
        guard case .group(let group) = lists[1].rules[1] else { preconditionFailure("the group reads as a group") }
        precondition(group.negate == true && group.rules[0].rule?.negate == true)
        precondition(lists[1].series?.field == "FirstLiked" && lists[1].limit == 25)
        let original = try JSONSerialization.jsonObject(with: source) as! NSArray
        let back = try JSONSerialization.jsonObject(with: JSONEncoder().encode(lists)) as! NSArray
        precondition(normalized(back) == normalized(original), "round trip keeps every field")

        lists[1].rules[0].rule?.value = "5"
        let edited = try decoder.decode([AlbumListDTO].self, from: JSONEncoder().encode(lists))
        precondition(edited[1].rules[0].rule?.value == "5")
        precondition(edited[1].rules[1] == lists[1].rules[1], "editing a rule leaves the group as it was")

        let seasons = AlbumSeriesDTO.seasons(now: date("2026-01-15"))
        precondition(seasons.anchor == "2025-12-01" && seasons.labels.count == 4)
        precondition(AlbumSeriesDTO.seasons(now: date("2026-12-02")).anchor == "2026-12-01")
        precondition(AlbumListDTO.new(name: "New", smart: false).id.hasPrefix("al-"))
        print("Album lists round-trip as ytm-core writes them, groups and series kept.")
    }

    /// Library › Albums' cards: each album once, its year and artist read from its line.
    private static func savedAlbumsRead() throws {
        func card(_ id: String, _ title: String, _ line: String) -> [String: Any] {
            ["musicTwoRowItemRenderer": [
                "title": ["runs": [["text": title]]],
                "subtitle": ["runs": line.components(separatedBy: "|").map { ["text": $0] }],
                "navigationEndpoint": ["browseEndpoint": ["browseId": id]],
                "thumbnailRenderer": ["musicThumbnailRenderer": ["thumbnail": ["thumbnails": [["url": "small"], ["url": "large"]]]]],
            ]]
        }
        let page: [String: Any] = ["contents": [
            card("MPREb_one", "Currents", "Album| • |Tame Impala| • |2015"),
            card("MPREb_two", "BUBBA", "KAYTRANADA| • |2019"),
            card("MPREb_one", "Currents", "Album| • |Tame Impala| • |2015"),
            card("VLPLnot", "A playlist", "Playlist| • |Henry"),
        ]]
        let albums = YTMAPI.albums(in: page)
        precondition(albums.map(\.browse_id) == ["MPREb_one", "MPREb_two"], "\(albums)")
        precondition(albums[0].artist == "Tame Impala" && albums[0].year == 2015 && albums[0].art_url == "large")
        precondition(albums[1].artist == "KAYTRANADA" && albums[1].year == 2019)
        print("Saved albums read from Library › Albums, each once, with artist and year.")
    }

    private static func date(_ s: String) -> Date {
        let f = DateFormatter()
        f.dateFormat = "yyyy-MM-dd"
        return f.date(from: s)!
    }

    /// JSON as compared: explicit nulls dropped, as a missing optional encodes.
    private static func normalized(_ value: Any) -> NSObject {
        switch value {
        case let d as NSDictionary:
            let kept = d.compactMap { k, v -> (String, NSObject)? in v is NSNull ? nil : (k as! String, normalized(v)) }
            return NSDictionary(dictionary: Dictionary(uniqueKeysWithValues: kept))
        case let a as NSArray:
            return NSArray(array: a.map { normalized($0) })
        default:
            return value as! NSObject
        }
    }
}
