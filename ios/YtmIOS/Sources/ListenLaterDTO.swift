import Foundation

// ytm-core's Listen Later types (`crates/ytm-core/src/listen_later.rs`), matching its JSON.

public enum ListenLaterKindDTO: String, Codable, Hashable {
    case song
    case album
}

public struct ListenLaterAlbumTrackDTO: Codable, Identifiable, Hashable {
    public var id: String { video_id }
    public let position: Int32
    public let video_id: String
    public let title: String
    public let artist: String
    public let artist_id: String?
    public let duration_secs: UInt32?
    public let art_url: String?
    public let explicit: Bool
    public let listened_at: Int64?

    public var isListened: Bool { listened_at != nil }

    public func toTrackInput(album: ListenLaterItemDTO) -> TrackInputDTO {
        TrackInputDTO(
            video_id: video_id,
            title: title,
            artist: artist.isEmpty ? album.artist : artist,
            album: album.title,
            duration_secs: duration_secs,
            art_url: art_url ?? album.art_url,
            is_upload: false,
            artist_id: artist_id ?? album.artist_id,
            first_artist: nil
        )
    }
}

public struct ListenLaterItemDTO: Codable, Identifiable, Hashable {
    public let id: String
    public let kind: ListenLaterKindDTO
    public let item_id: String
    public let title: String
    public let artist: String
    public let artist_id: String?
    public let album_name: String?
    public let album_id: String?
    public let duration_secs: UInt32?
    public let art_url: String?
    public let explicit: Bool
    public let is_upload: Bool
    public let added_at: Int64
    public let listened_at: Int64?
    public let track_count: Int
    public let tracks: [ListenLaterAlbumTrackDTO]

    public var isListened: Bool { listened_at != nil }
    public var listenedTrackCount: Int { tracks.filter(\.isListened).count }
    public var totalTrackCount: Int { max(tracks.count, track_count) }
    public var firstUnlistenedIndex: Int { tracks.firstIndex(where: { !$0.isListened }) ?? 0 }

    public func toTrackInput() -> TrackInputDTO {
        TrackInputDTO(
            video_id: item_id,
            title: title,
            artist: artist,
            album: album_name,
            duration_secs: duration_secs,
            art_url: art_url,
            is_upload: is_upload,
            artist_id: artist_id,
            first_artist: nil
        )
    }

    func albumSongRoute() -> SongListRoute {
        let release = YtmRelease(
            id: item_id,
            title: title,
            kind: "Album",
            year: nil,
            artURL: art_url,
            playlistId: nil,
            explicit: false
        )
        let sub = artist.isEmpty ? String(localized: "Album") : "\(String(localized: "Album")) · \(artist)"
        return SongListRoute(
            title: title,
            source: .release(release, artist: artist, artistId: artist_id ?? ""),
            artURL: art_url,
            subtitle: sub
        )
    }
}

public struct SaveListenLaterSongDTO: Codable {
    public let video_id: String
    public let title: String
    public let artist: String
    public let artist_id: String?
    public let album_name: String?
    public let album_id: String?
    public let duration_secs: UInt32?
    public let art_url: String?
    public let explicit: Bool
    public let is_upload: Bool

    public init(track: TrackInputDTO) {
        self.video_id = track.video_id
        self.title = track.title
        self.artist = track.artist
        self.artist_id = track.artist_id
        self.album_name = track.album
        self.album_id = nil
        self.duration_secs = track.duration_secs
        self.art_url = track.art_url
        self.explicit = false
        self.is_upload = track.is_upload
    }
}

public struct SaveListenLaterAlbumDTO: Codable {
    public let album_id: String
    public let title: String
    public let artist: String
    public let artist_id: String?
    public let art_url: String?
    public let tracks: [ListenLaterAlbumTrackDTO]

    public init(
        albumId: String,
        title: String,
        artist: String,
        artistId: String? = nil,
        artURL: String? = nil,
        tracks: [TrackInputDTO] = []
    ) {
        self.album_id = albumId
        self.title = title
        self.artist = artist
        self.artist_id = artistId
        self.art_url = artURL
        self.tracks = tracks.enumerated().map { idx, t in
            ListenLaterAlbumTrackDTO(
                position: Int32(idx),
                video_id: t.video_id,
                title: t.title,
                artist: t.artist,
                artist_id: t.artist_id,
                duration_secs: t.duration_secs,
                art_url: t.art_url,
                explicit: false,
                listened_at: nil
            )
        }
    }
}

public enum ListenLaterSaveOutcome: Equatable {
    case added
    case movedBack
    case alreadySaved
    case failed

    init(ffiCode: Int32) {
        switch ffiCode {
        case 0: self = .added
        case 1: self = .movedBack
        case 2: self = .alreadySaved
        default: self = .failed
        }
    }

    public func notice(title: String) -> String? {
        switch self {
        case .added: return String(localized: "Saved \"\(title)\" to Listen Later")
        case .movedBack: return String(localized: "Moved \"\(title)\" back to Listen Later")
        case .alreadySaved: return String(localized: "\"\(title)\" is already in Listen Later")
        case .failed: return nil
        }
    }
}

public enum ListenLaterPresence: Equatable {
    case notSaved
    case unlistened
    case listened
}
