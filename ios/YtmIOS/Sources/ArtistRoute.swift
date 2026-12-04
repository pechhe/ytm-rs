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
    /// "Diplo & …", "Diplo feat. …"), not a longer name ("Diplomat", "İ" for "I", which goes
    /// on with a mark), case and Unicode form aside (`folded`). The core's
    /// `credit_starts_with`, character for character; both run `testdata/artist_names.json`.
    static func starts(_ credit: String, with first: String) -> Bool {
        let credit = folded(credit), first = folded(first)
        guard !first.isEmpty, credit.starts(with: first) else { return false }
        guard let next = credit.dropFirst(first.count).first?.properties else { return true }
        let goesOn = next.isAlphabetic || [.decimalNumber, .letterNumber, .otherNumber, .nonspacingMark, .spacingMark, .enclosingMark].contains(next.generalCategory)
        return !goesOn
    }

    /// Whether two names are the same artist's, case and Unicode form aside (`folded`).
    static func same(_ a: String, _ b: String) -> Bool { folded(a) == folded(b) }

    /// The core's `folded`: trimmed, decomposed, each character lower-, upper- then
    /// lower-cased by its own full mapping, without context ("ß", "ẞ" and "SS" are all "ss"),
    /// then composed. Compared character by character (Unicode scalars), as the core does.
    private static func folded(_ s: String) -> [Unicode.Scalar] {
        let scalars = Array(s.decomposedStringWithCanonicalMapping.unicodeScalars)
        guard let from = scalars.firstIndex(where: { !$0.properties.isWhitespace }),
              let to = scalars.lastIndex(where: { !$0.properties.isWhitespace }) else { return [] }
        func lower(_ s: [Unicode.Scalar]) -> [Unicode.Scalar] { s.flatMap { $0.properties.lowercaseMapping.unicodeScalars } }
        func upper(_ s: [Unicode.Scalar]) -> [Unicode.Scalar] { s.flatMap { $0.properties.uppercaseMapping.unicodeScalars } }
        var cased = String.UnicodeScalarView()
        cased.append(contentsOf: lower(upper(lower(Array(scalars[from...to])))))
        return Array(String(cased).precomposedStringWithCanonicalMapping.unicodeScalars)
    }
}

// MARK: - A song heard on the radio

extension RadioCapture {
    /// The song YouTube Music matched, saved in the desktop app's track shape, read as the
    /// core's `capture_input` reads it: the credit as its names, the first's id, and the
    /// first artist's name kept beside a whole credit ("Diplo & DJ Fresh": Diplo), else
    /// the first of a credit read link by link. `ArtistRoute.of` trusts that name only while
    /// the credit starts with it.
    var song: TrackInputDTO? {
        struct Name: Decodable { let name: String }
        struct Credit: Decodable { let name: String; let id: String? }
        struct Thumb: Decodable { let url: String }
        struct Track: Decodable {
            let id: String
            let title: String
            let artists: [Credit]?
            let first_artist: String?
            let album: Name?
            let duration: UInt32?
            let thumbs: [Thumb]?
        }
        guard let json = track_json, let t = try? JSONDecoder().decode(Track.self, from: Data(json.utf8)), !t.id.isEmpty else { return nil }
        let names = t.artists?.map(\.name) ?? []
        let credit = names.joined(separator: ", ")
        return TrackInputDTO(video_id: t.id, title: t.title, artist: credit.isEmpty ? artist : credit, album: t.album?.name,
                             duration_secs: t.duration, art_url: t.thumbs?.last?.url, is_upload: false,
                             artist_id: t.artists?.first?.id, first_artist: t.first_artist ?? (names.count > 1 ? names[0] : nil))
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
