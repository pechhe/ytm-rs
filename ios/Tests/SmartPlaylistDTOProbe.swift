// Run on the host with swiftc ios/YtmIOS/Sources/SmartPlaylistDTO.swift ios/Tests/SmartPlaylistDTOProbe.swift -o /tmp/ytm-dto-probe
import Foundation

@main
struct SmartPlaylistDTOProbe {
    static func main() throws {
        let source = Data(#"""
        [
          {"id":"flat","name":"Flat","match_all":true,"rules":[{"field":"LikedDate","op":"InThis","value":"month","negate":true,"future_rule":[1,2]}],"sort_by":"Title","sort_desc":false,"created_at":1,"updated_at":2},
          {"id":"nested","name":"Nested","match_all":true,"rules":[{"match_all":false,"negate":true,"rules":[{"match_all":true,"rules":[{"field":"Playlist","op":"IsIn","value":"PLx"},{"future_node":true}]}],"future_group":{"extra":null}}],"sort_by":"Shuffle","sort_desc":false,"limit":42,"output":{"refresh":"Daily","dj_order":true,"max_minutes":60,"per_artist":3,"future_output":1.5},"created_at":1,"updated_at":2,"future_playlist":"yes"}
        ]
        """#.utf8)
        let decoder = JSONDecoder()
        let encoder = JSONEncoder()
        var playlists = try decoder.decode([SmartPlaylistDTO].self, from: source)
        precondition(playlists[1].rules[0].group?.negate == true)
        precondition(playlists[1].rules[0].group?.rules[0].group?.rules[0].rule?.value == "PLx")
        precondition(playlists[1].output != nil)
        let before = try decoder.decode(SmartJSON.self, from: encoder.encode(playlists))
        let original = try decoder.decode(SmartJSON.self, from: source)
        precondition(before == original)

        // Exercise the same nested writeback a SwiftUI binding does for a flat rule edit.
        playlists[0].rules[0].rule?.value = "week"
        playlists[1].name = "Edited"
        let actual = try decoder.decode(SmartJSON.self, from: encoder.encode(playlists))
        let expected = try decoder.decode(SmartJSON.self, from: Data(String(decoding: source, as: UTF8.self)
            .replacingOccurrences(of: #""value":"month""#, with: #""value":"week""#)
            .replacingOccurrences(of: #""name":"Nested""#, with: #""name":"Edited""#).utf8))
        precondition(actual == expected)
        print("Flat edits and nested smart playlist JSON round-trip without losing fields.")
    }
}
