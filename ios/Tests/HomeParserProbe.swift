// Run on the host with
// swiftc ios/YtmIOS/Sources/AlbumListDTO.swift ios/YtmIOS/Sources/YTMAPI.swift ios/Tests/HomeParserProbe.swift -o /tmp/ytm-home-probe && /tmp/ytm-home-probe
// Given a saved `FEmusic_home` response as an argument, it also prints what it reads of it.
import Foundation

/// Home, read as the Mac reads it (`src/ytm.rs`: `parse_home`, `shelf`, `two_row`), from a
/// response shaped as YouTube Music sends one, trimmed: the chips (Podcasts left out, a
/// selected chip's params the ones that clear it), Quick picks' song rows (videos left out,
/// the album from its link, not the play count, every artist of a credit without links), cards for songs, releases, playlists and
/// artists (videos and pages Home can't open left out, a shelf left empty dropped), the
/// continuation and its page, and playlist ids kept without the page's `VL`, so they're
/// never read as `VLVL…`.
@main
struct HomeParserProbe {
    static func main() throws {
        if CommandLine.arguments.count > 1 {
            let data = try Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[1]))
            let page = YTMAPI.homePage(try JSONSerialization.jsonObject(with: data) as! [String: Any])
            print("chips: \(page.chips.map(\.title)), continuation: \(page.continuation != nil)")
            for shelf in page.shelves {
                switch shelf.kind {
                case let .songs(songs, rows): print("\(shelf.title): \(songs.count) songs, \(rows) a column, first \(songs[0].title) by \(songs[0].artist) on \(songs[0].album ?? "-")")
                case let .cards(cards): print("\(shelf.title): \(cards.count) cards, first \(cards[0].title) (\(cards[0].target))")
                }
            }
            return
        }
        var failures = [String]()
        func check(_ ok: Bool, _ what: String) { if !ok { failures.append(what) } }

        let page = YTMAPI.homePage(try json(first))
        check(page.chips.map(\.title) == ["Relax", "Energize"], "chips: \(page.chips.map(\.title))")
        check(page.chips.first?.params == "ggNCrelax" && page.chips.first?.selected == false, "an unselected chip selects itself")
        check(page.chips.last?.params == "ggNCclear" && page.chips.last?.selected == true, "a selected chip's params clear it")
        check(page.continuation == "CONT1", "continuation: \(String(describing: page.continuation))")
        check(page.shelves.map(\.title) == ["Quick picks", "Listen again", "Unlinked"], "shelves: \(page.shelves.map(\.title))")

        let shelf = { (title: String) in page.shelves.first { $0.title == title } }
        if case let .songs(songs, rows)? = shelf("Quick picks")?.kind, songs.count == 2 {
            check(rows == 4, "Quick picks: \(rows) a column")
            check(songs.map(\.videoId) == ["song1", "song2"], "Quick picks' songs, without the video: \(songs.map(\.videoId))")
            let s = songs[0]
            check(s.title == "Let It Happen" && s.artist == "Tame Impala" && s.artistId == "UCtame", "a song's credit: \(s)")
            check(s.album == "Currents", "a song's album is its link, not its plays: \(String(describing: s.album))")
            check(s.artURL?.contains("w120") == true, "a song's cover")
        } else {
            failures.append("Quick picks isn't its two songs")
        }
        // Artists without links: every one of them, never "Song" or the first alone.
        if case let .songs(songs, _)? = shelf("Unlinked")?.kind, songs.count == 2 {
            check(songs[0].artist == "Artist A & Artist B" && songs[0].artistId == nil, "an unlinked credit after Song: \(songs[0].artist)")
            check(songs[1].artist == "Artist A & Artist B", "an unlinked credit in runs: \(songs[1].artist)")
        } else {
            failures.append("Unlinked isn't its two songs")
        }
        check(shelf("Quick picks")?.strapline == nil && shelf("Listen again")?.strapline == "HENRY", "straplines")

        if case let .cards(cards)? = shelf("Listen again")?.kind, cards.count == 6 {
            check(cards.map(\.target) == [
                .song(YtmTrack(videoId: "card1", title: "Glue", artist: "Bicep", album: nil, durationSecs: nil, artURL: "https://i/glue=w544",
                               setVideoId: nil, artistId: "UCbicep", firstArtist: "Bicep")),
                .album(browseId: "MPREb_currents", playlistId: "OLAK5uy_currents"),
                .playlist("PLlate"),
                .playlist("RDCLAK5uy_mix"),
                .artist("UCtame"),
                .artist("UCmine"),
            ], "cards: \(cards.map(\.target))")
            check(cards.allSatisfy { !$0.id.contains("VLVL") && !$0.id.hasPrefix("playlist:VL") }, "a playlist's id is without VL: \(cards.map(\.id))")
            check(cards[1].artist == "Tame Impala" && cards[1].artistId == "UCtame", "an album's artist: \(cards[1])")
            check(cards[4].round && !cards[1].round, "artists are round")
            check(Set(cards.map(\.id)).count == cards.count, "cards' ids are their own")
        } else {
            failures.append("Listen again isn't its six cards: \(String(describing: shelf("Listen again")?.kind))")
        }
        check(Set(page.shelves.map(\.id)).count == page.shelves.count, "shelves' ids are their own")

        let more = YTMAPI.homePage(try json(continuation))
        check(more.chips.isEmpty && more.continuation == "CONT2", "the next page: \(more.chips), \(String(describing: more.continuation))")
        check(more.shelves.map(\.title) == ["Mixed for you"], "the next page's shelves: \(more.shelves.map(\.title))")

        check(YTMAPI.playlistPage("PLlate") == "VLPLlate", "a playlist's page")
        check(YTMAPI.playlistPage("VLPLlate") == "VLPLlate", "a playlist's page, given it: never VLVL")
        check(YTMAPI.homePage([:]).shelves.isEmpty, "nothing in, nothing out")

        if failures.isEmpty {
            print("HomeParserProbe: all checks passed")
        } else {
            failures.forEach { print("FAIL: \($0)") }
            exit(1)
        }
    }

    static func json(_ text: String) throws -> [String: Any] {
        try JSONSerialization.jsonObject(with: Data(text.utf8)) as! [String: Any]
    }

    static func browse(_ id: String, _ type: String) -> String {
        #"{"browseEndpoint": {"browseId": "\#(id)", "browseEndpointContextSupportedConfigs": {"browseEndpointContextMusicConfig": {"pageType": "\#(type)"}}}}"#
    }

    static func chip(_ title: String, select: String, deselect: String, selected: Bool) -> String {
        #"""
        {"chipCloudChipRenderer": {"text": {"runs": [{"text": "\#(title)"}]}, "isSelected": \#(selected),
         "navigationEndpoint": {"browseEndpoint": {"browseId": "FEmusic_home", "params": "\#(select)"}},
         "onDeselectedCommand": {"browseEndpoint": {"browseId": "FEmusic_home", "params": "\#(deselect)"}}}}
        """#
    }

    static let linkedByline = #"[{"text": "Tame Impala", "navigationEndpoint": \#(browse("UCtame", "MUSIC_PAGE_TYPE_ARTIST"))}, {"text": " • "}, {"text": "512M plays"}]"#

    static func row(_ id: String, _ title: String, video: String = "MUSIC_VIDEO_TYPE_ATV", byline: String = linkedByline) -> String {
        #"""
        {"musicResponsiveListItemRenderer": {
          "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [{"url": "https://i/\#(id)=w60"}, {"url": "https://i/\#(id)=w120"}]}}},
          "overlay": {"musicItemThumbnailOverlayRenderer": {"content": {"musicPlayButtonRenderer": {"playNavigationEndpoint": {"watchEndpoint": {"videoId": "\#(id)",
            "watchEndpointMusicSupportedConfigs": {"watchEndpointMusicConfig": {"musicVideoType": "\#(video)"}}}}}}}},
          "flexColumns": [
            {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "\#(title)", "navigationEndpoint": {"watchEndpoint": {"videoId": "\#(id)"}}}]}}},
            {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": \#(byline)}}},
            {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Currents", "navigationEndpoint": \#(browse("MPREb_currents", "MUSIC_PAGE_TYPE_ALBUM"))}]}}}
          ],
          "playlistItemData": {"videoId": "\#(id)"}}}
        """#
    }

    static func card(_ title: String, subtitle: String, nav: String, overlay: String = "{}") -> String {
        #"""
        {"musicTwoRowItemRenderer": {"title": {"runs": [{"text": "\#(title)"}]}, "subtitle": {"runs": \#(subtitle)},
         "thumbnailRenderer": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [{"url": "https://i/\#(title.lowercased())=w226"}, {"url": "https://i/\#(title.lowercased())=w544"}]}}},
         "navigationEndpoint": \#(nav), "thumbnailOverlay": \#(overlay)}}
        """#
    }

    static let tame = #"[{"text": "Album"}, {"text": " • "}, {"text": "Tame Impala", "navigationEndpoint": \#(browse("UCtame", "MUSIC_PAGE_TYPE_ARTIST"))}, {"text": " • "}, {"text": "2015"}]"#

    static let first = #"""
    {"contents": {"singleColumnBrowseResultsRenderer": {"tabs": [{"tabRenderer": {"content": {"sectionListRenderer": {
      "header": {"chipCloudRenderer": {"chips": [
        \#(chip("Podcasts", select: "ggNCSgQIDBAD", deselect: "ggNC", selected: false)),
        \#(chip("Relax", select: "ggNCrelax", deselect: "ggNCclear", selected: false)),
        \#(chip("Energize", select: "ggNCenergize", deselect: "ggNCclear", selected: true))
      ]}},
      "contents": [
        {"musicCarouselShelfRenderer": {"header": {"musicCarouselShelfBasicHeaderRenderer": {"title": {"runs": [{"text": "Quick picks"}]}}},
          "numItemsPerColumn": "4",
          "contents": [\#(row("song1", "Let It Happen")), \#(row("video1", "The Less I Know (Official Video)", video: "MUSIC_VIDEO_TYPE_OMV")), \#(row("song2", "Eventually"))]}},
        {"musicCarouselShelfRenderer": {"header": {"musicCarouselShelfBasicHeaderRenderer": {"title": {"runs": [{"text": "Listen again"}]}, "strapline": {"runs": [{"text": "HENRY"}]}}},
          "contents": [
            \#(card("Glue", subtitle: #"[{"text": "Song"}, {"text": " • "}, {"text": "Bicep", "navigationEndpoint": \#(browse("UCbicep", "MUSIC_PAGE_TYPE_ARTIST"))}]"#,
                    nav: #"{"watchEndpoint": {"videoId": "card1", "watchEndpointMusicSupportedConfigs": {"watchEndpointMusicConfig": {"musicVideoType": "MUSIC_VIDEO_TYPE_ATV"}}}}"#)),
            \#(card("Video", subtitle: "[]", nav: #"{"watchEndpoint": {"videoId": "vid", "watchEndpointMusicSupportedConfigs": {"watchEndpointMusicConfig": {"musicVideoType": "MUSIC_VIDEO_TYPE_UGC"}}}}"#)),
            \#(card("Currents", subtitle: tame, nav: browse("MPREb_currents", "MUSIC_PAGE_TYPE_ALBUM"),
                    overlay: #"{"musicItemThumbnailOverlayRenderer": {"content": {"musicPlayButtonRenderer": {"playNavigationEndpoint": {"watchPlaylistEndpoint": {"playlistId": "OLAK5uy_currents"}}}}}}"#)),
            \#(card("Late Night Drives", subtitle: #"[{"text": "Playlist"}, {"text": " • "}, {"text": "Henry"}]"#, nav: browse("VLPLlate", "MUSIC_PAGE_TYPE_PLAYLIST"))),
            \#(card("Chill Mix", subtitle: #"[{"text": "Playlist"}]"#, nav: #"{"watchPlaylistEndpoint": {"playlistId": "RDCLAK5uy_mix"}}"#)),
            \#(card("Tame Impala", subtitle: #"[{"text": "Artist"}]"#, nav: browse("UCtame", "MUSIC_PAGE_TYPE_ARTIST"))),
            \#(card("My Channel", subtitle: "[]", nav: browse("MPLAUCmine", "MUSIC_PAGE_TYPE_LIBRARY_ARTIST"))),
            \#(card("Somewhere Else", subtitle: "[]", nav: browse("FEmusic_moods", "MUSIC_PAGE_TYPE_UNKNOWN")))
          ]}},
        {"musicCarouselShelfRenderer": {"header": {"musicCarouselShelfBasicHeaderRenderer": {"title": {"runs": [{"text": "Music videos for you"}]}}},
          "contents": [\#(card("Video", subtitle: "[]", nav: #"{"watchEndpoint": {"videoId": "vid2", "watchEndpointMusicSupportedConfigs": {"watchEndpointMusicConfig": {"musicVideoType": "MUSIC_VIDEO_TYPE_OMV"}}}}"#))]}},
        {"musicCarouselShelfRenderer": {"header": {"musicCarouselShelfBasicHeaderRenderer": {"title": {"runs": [{"text": "Unlinked"}]}}},
          "contents": [
            \#(row("song3", "Duet", byline: #"[{"text": "Song"}, {"text": " • "}, {"text": "Artist A & Artist B"}]"#)),
            \#(row("song4", "Duet Again", byline: #"[{"text": "Artist A"}, {"text": " & "}, {"text": "Artist B"}, {"text": " • "}, {"text": "1.2M plays"}]"#))
          ]}},
        {"musicTastebuilderShelfRenderer": {}}
      ],
      "continuations": [{"nextContinuationData": {"continuation": "CONT1"}}]
    }}}}]}}}
    """#

    static let continuation = #"""
    {"continuationContents": {"sectionListContinuation": {
      "contents": [
        {"musicCarouselShelfRenderer": {"header": {"musicCarouselShelfBasicHeaderRenderer": {"title": {"runs": [{"text": "Mixed for you"}]}}},
          "contents": [\#(card("My Supermix", subtitle: #"[{"text": "Mix"}]"#, nav: browse("VLRDTMAK5uy_super", "MUSIC_PAGE_TYPE_PLAYLIST")))]}}
      ],
      "continuations": [{"nextContinuationData": {"continuation": "CONT2"}}]
    }}}
    """#
}
