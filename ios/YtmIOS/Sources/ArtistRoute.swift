import Foundation

/// An artist page to open: by its id, or, for a song kept without one, by the name it
/// credits, found by searching.
struct ArtistRoute: Identifiable, Hashable {
    let browseId: String?
    let name: String

    var id: String { browseId ?? "name:\(name)" }

    /// The artist a song from YouTube Music credits first: by the id its credit carries
    /// (two artists can share a name, and one can hold a comma), else by the first
    /// artist's name where the credit's runs told it, never the whole credit's ("Diplo &
    /// DJ Fresh" with only DJ Fresh linked: Diplo), while the credit starts with it, else by
    /// the credit.
    static func of(_ song: TrackInputDTO) -> ArtistRoute? {
        if song.is_upload || song.video_id.hasPrefix("file://") { return nil }
        if let id = song.artist_id, !id.isEmpty { return ArtistRoute(browseId: id, name: song.artist) }
        let name = (song.trustedFirstArtist ?? song.artist).trimmingCharacters(in: .whitespaces)
        return name.isEmpty ? nil : ArtistRoute(browseId: nil, name: name)
    }
}

/// Artists' names as credits hold them.
enum ArtistName {
    /// Whether `credit` names `first` first: all of it, or it then a break ("Diplo, …",
    /// "Diplo & …", "Diplo feat. …"), not a longer name ("Diplomat"), case and Unicode form
    /// aside. As the core's `credit_starts_with`.
    static func starts(_ credit: String, with first: String) -> Bool {
        let credit = folded(credit), first = folded(first)
        guard !first.isEmpty, credit.hasPrefix(first) else { return false }
        return credit.dropFirst(first.count).first.map { !$0.isLetter && !$0.isNumber } ?? true
    }

    /// Whether two names are the same artist's, case and Unicode form aside.
    static func same(_ a: String, _ b: String) -> Bool { folded(a) == folded(b) }

    private static func folded(_ s: String) -> String {
        s.trimmingCharacters(in: .whitespaces).precomposedStringWithCanonicalMapping.lowercased()
    }
}

extension TrackInputDTO {
    /// `first_artist`, while the credit starts with it: an older build that changes the
    /// credit leaves the name beside it as it was.
    var trustedFirstArtist: String? { first_artist.flatMap { ArtistName.starts(artist, with: $0) ? $0 : nil } }
}

extension TrackRecordDTO {
    /// `first_artist`, while the credit starts with it.
    var trustedFirstArtist: String? { first_artist.flatMap { ArtistName.starts(artist, with: $0) ? $0 : nil } }
}
