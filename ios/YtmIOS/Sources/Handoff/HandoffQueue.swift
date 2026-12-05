import Foundation

/// The songs a Handoff carries, as this library knows them and as it sends them.
enum HandoffQueue {
    /// The song and what's up next, each as kept here where it is (its plays, its cues),
    /// else as sent, with what the sender knew of its first artist where this one doesn't
    /// know it: a song saved before ids were opens the artist the Mac had.
    static func records(_ state: HandoffState, known: [TrackRecordDTO]) -> [TrackRecordDTO] {
        guard let first = state.track else { return [] }
        let kept = Dictionary(known.map { ($0.video_id, $0) }, uniquingKeysWith: { a, _ in a })
        return ([first] + state.upcoming).map { sent in kept[sent.video_id].map { filled($0, from: sent) } ?? record(sent) }
    }

    /// A song kept here, as sent: its credit as shown, with its id and its first artist's
    /// name where it has them.
    static func sent(_ t: TrackRecordDTO) -> HandoffTrack {
        HandoffTrack(video_id: t.video_id, title: t.title, artists: t.artist.isEmpty ? [] : [t.artist], album: t.album,
                     artwork_url: t.art_url, duration_ms: UInt64(t.duration_secs ?? 0) * 1_000, artist_id: t.artist_id,
                     first_artist: t.trustedFirstArtist)
    }

    /// The song as sent.
    static func record(_ t: HandoffTrack) -> TrackRecordDTO {
        let credit = t.artists.joined(separator: ", ")
        return TrackRecordDTO(video_id: t.video_id, title: t.title, artist: credit, album: t.album,
                              duration_secs: t.duration_ms > 0 ? UInt32(t.duration_ms / 1_000) : nil, art_url: t.artwork_url,
                              is_upload: false, liked_at: nil, first_seen_at: 0, play_count: 0, skip_count: 0, last_played_at: nil,
                              release_year: nil, bpm: nil, musical_key: nil, beat_offset_ms: nil, outro_cue_ms: nil, intro_cue_ms: nil,
                              source: "handoff", spotify_uri: nil, artist_id: t.artistID,
                              first_artist: firstArtist(t).flatMap { ArtistName.starts(credit, with: $0) ? $0 : nil })
    }

    /// The first artist the sender names: the name it sends, else, with an id, the first
    /// of its credit (an older Mac sends its names one link each). Without either it
    /// doesn't say: a credit kept on the Mac split at its commas ("Tyler", "The Creator")
    /// isn't one name per artist.
    static func firstArtist(_ t: HandoffTrack) -> String? {
        t.first_artist ?? (t.artistID != nil ? t.artists.first : nil)
    }

    /// `local`, with what the sent song knows of its first artist where it doesn't know it.
    /// A first artist kept here counts over the sender's: its id is taken only for that
    /// same name ("Simon & Garfunkel" kept, Simon's id sent: not taken). Without one, the
    /// sender's name and id are, while the credit here starts with that name.
    static func filled(_ local: TrackRecordDTO, from sent: HandoffTrack) -> TrackRecordDTO {
        guard let first = firstArtist(sent) else { return local }
        var out = local
        if let mine = local.trustedFirstArtist {
            if local.artist_id == nil, let id = sent.artistID, ArtistName.same(mine, first) { out.artist_id = id }
        } else if ArtistName.starts(local.artist, with: first) {
            out.first_artist = first
            if local.artist_id == nil, let id = sent.artistID { out.artist_id = id }
        }
        return out
    }
}
