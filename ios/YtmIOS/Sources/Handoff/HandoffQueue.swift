import Foundation

/// The songs a Handoff from the Mac plays here, as this library knows them.
enum HandoffQueue {
    /// The song and what's up next, each as kept here where it is (its plays, its cues),
    /// else as sent. A kept one without its artist's id takes the one sent with it while
    /// the credits agree, as do its first artist's name: a song saved before ids were opens
    /// the artist the Mac had.
    static func records(_ state: HandoffState, known: [TrackRecordDTO]) -> [TrackRecordDTO] {
        guard let first = state.track else { return [] }
        let kept = Dictionary(known.map { ($0.video_id, $0) }, uniquingKeysWith: { a, _ in a })
        return ([first] + state.upcoming).map { sent in kept[sent.video_id].map { filled($0, from: sent) } ?? record(sent) }
    }

    /// The song as sent: its first artist's id is the credit's first name's.
    static func record(_ t: HandoffTrack) -> TrackRecordDTO {
        TrackRecordDTO(video_id: t.video_id, title: t.title, artist: t.artists.joined(separator: ", "), album: t.album,
                       duration_secs: t.duration_ms > 0 ? UInt32(t.duration_ms / 1_000) : nil, art_url: t.artwork_url,
                       is_upload: false, liked_at: nil, first_seen_at: 0, play_count: 0, skip_count: 0, last_played_at: nil,
                       release_year: nil, bpm: nil, musical_key: nil, beat_offset_ms: nil, outro_cue_ms: nil, intro_cue_ms: nil,
                       source: "handoff", spotify_uri: nil, artist_id: t.artistID, first_artist: t.artists.first)
    }

    /// `local`, with the sent song's artist's id where it has none and its credit starts
    /// with the same first artist ("Diplo & DJ Fresh" here, ["Diplo", "DJ Fresh"] sent).
    static func filled(_ local: TrackRecordDTO, from sent: HandoffTrack) -> TrackRecordDTO {
        guard local.artist_id == nil, let id = sent.artistID, let first = sent.artists.first,
              credits(local.artist, first: first) else { return local }
        var out = local
        out.artist_id = id
        if out.first_artist == nil { out.first_artist = first }
        return out
    }

    /// The names a song kept here is sent with: its credit whole, as shown ("Tyler, The
    /// Creator" is one artist), and its id the credit's; or, without its id but with its
    /// first artist's name, that name first, so the Mac looks them up and not the credit.
    static func artists(of t: TrackRecordDTO) -> [String] {
        let credit = t.artist.trimmingCharacters(in: .whitespaces)
        guard !credit.isEmpty else { return [] }
        guard t.artist_id == nil, let first = t.first_artist?.trimmingCharacters(in: .whitespaces), first != credit,
              credits(credit, first: first) else { return [credit] }
        let rest = credit.dropFirst(first.count).drop { $0.isWhitespace || $0 == "," || $0 == "&" }
        return rest.isEmpty ? [first] : [first, String(rest)]
    }

    /// Whether `credit` names `first` first: all of it, or it then a break ("Diplo, …",
    /// "Diplo & …", "Diplo feat. …"), not a longer name ("Diplomat").
    static func credits(_ credit: String, first: String) -> Bool {
        let credit = credit.trimmingCharacters(in: .whitespaces), first = first.trimmingCharacters(in: .whitespaces)
        guard !first.isEmpty, let range = credit.range(of: first, options: [.caseInsensitive, .anchored]) else { return false }
        return credit[range.upperBound...].first.map { !$0.isLetter && !$0.isNumber } ?? true
    }
}
