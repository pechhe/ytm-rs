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
    /// DJ Fresh" with only DJ Fresh linked: Diplo), else by the credit.
    static func of(_ song: TrackInputDTO) -> ArtistRoute? {
        if song.is_upload || song.video_id.hasPrefix("file://") { return nil }
        if let id = song.artist_id, !id.isEmpty { return ArtistRoute(browseId: id, name: song.artist) }
        let first = song.first_artist?.trimmingCharacters(in: .whitespaces) ?? ""
        let name = first.isEmpty ? song.artist.trimmingCharacters(in: .whitespaces) : first
        return name.isEmpty ? nil : ArtistRoute(browseId: nil, name: name)
    }
}
