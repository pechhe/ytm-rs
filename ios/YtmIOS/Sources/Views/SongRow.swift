import SwiftUI

/// A song in a list: cover, title and artist, and its menu at the end. The song playing
/// now has moving bars over its cover.
struct SongRow: View {
    @Environment(\.dynamicTypeSize) private var typeSize
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var downloads: OfflineDownloadManager
    let song: TrackInputDTO
    @State private var editingInfo = false
    /// Tempo and key, where the song's been analyzed for DJ mixing.
    var tempo: String?
    /// The playlist entry the row shows, for its menu's "Remove from this playlist".
    var origin: PlaylistOrigin?

    init(track: TrackRecordDTO, origin: PlaylistOrigin? = nil) {
        song = track.toInput()
        tempo = track.bpm.map { bpm in
            [String(localized: "\(Int(bpm.rounded())) BPM"), track.musical_key].compactMap { $0 }.joined(separator: " · ")
        }
        self.origin = origin
    }

    /// What shows under the title instead of the artist: on an artist's page, the album.
    var detail: String?
    /// The colour of what says less (the detail, the menu's dots) where `.secondary`, the
    /// title's colour faded, wouldn't read: on an artist page's tint, the tint's own.
    var ink: Color?

    init(song: TrackInputDTO, detail: String? = nil, ink: Color? = nil) {
        self.song = song
        self.detail = detail
        self.ink = ink
    }

    var body: some View {
        let current = player.currentTrack?.video_id == song.video_id
        HStack(spacing: 11) {
            ArtworkView(url: song.art_url, placeholder: song.is_upload ? "arrow.up.circle.fill" : "music.note", size: 42, corner: 6)
                .overlay {
                    if current { PlayingBars(playing: player.isPlaying) }
                }
            VStack(alignment: .leading, spacing: 2) {
                Text(store.displayTitle(for: song))
                    .font(.subheadline.weight(current ? .bold : .medium))
                    .foregroundStyle(.primary)
                    .lineLimit(typeSize.isAccessibilitySize ? 2 : 1)
                HStack(spacing: 5) {
                    if downloads.isDownloaded(song.video_id) {
                        DownloadedBadge(size: 11)
                    } else if downloads.isDownloading(song.video_id) {
                        ProgressView().controlSize(.mini)
                    }
                    Text(subtitle)
                        .font(.footnote)
                        .foregroundStyle(ink ?? Color.primary.opacity(0.76))
                        .lineLimit(typeSize.isAccessibilitySize ? 2 : 1)
                }
            }
            .alignmentGuide(.listRowSeparatorLeading) { $0[.leading] }
            Spacer(minLength: 6)
            Menu {
                SongMenuItems(track: song, origin: origin)
                Button {
                    editingInfo = true
                } label: {
                    Label("Edit Song Info", systemImage: "pencil")
                }
            } label: {
                Image(systemName: "ellipsis")
                    .font(.subheadline.weight(.medium))
                    .foregroundStyle(ink ?? Color.primary.opacity(0.8))
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.borderless)
            .accessibilityLabel("More")
        }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(current ? .isSelected : [])
        .sheet(isPresented: $editingInfo) {
            EditSongInfoSheet(
                track: song,
                resolvedTitle: store.displayTitle(for: song),
                resolvedArtist: store.displayArtist(for: song),
                resolvedAlbum: store.displayAlbum(for: song) ?? "",
                hasOverride: store.displayOverrides[song.video_id] != nil
            )
        }
    }

    private var subtitle: String {
        [detail ?? store.displayArtist(for: song), tempo].compactMap { $0 }.joined(separator: " · ")
    }
}

/// The playing song's mark over its cover: bars that move while it plays.
struct PlayingBars: View {
    let playing: Bool

    var body: some View {
        ZStack {
            Rectangle().fill(.black.opacity(0.45))
            Image(systemName: "waveform")
                .font(.body.weight(.semibold))
                .foregroundStyle(.white)
                .symbolEffect(.variableColor.iterative.dimInactiveLayers, options: .repeating, isActive: playing)
        }
        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
        .accessibilityHidden(true)
    }
}

extension View {
    /// A song row's tap to play, its swipes to queue (or, given `remove`, to take it out
    /// of the queue it's in), and its long-press menu with a bigger look at the song.
    /// `play` returns the question to ask when the song waits on one (`DjAudioEngine.pick`).
    func songRowActions(_ song: TrackInputDTO, from origin: PlaylistOrigin? = nil, remove: (() -> Void)? = nil, play: @escaping () -> PendingPick?) -> some View {
        modifier(SongRowActions(song: song, origin: origin, remove: remove, play: play))
    }
}

private struct SongRowActions: ViewModifier {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var player: DjAudioEngine
    let song: TrackInputDTO
    let origin: PlaylistOrigin?
    let remove: (() -> Void)?
    let play: () -> PendingPick?

    /// This row's song was picked while songs were queued: what it should do is asked here,
    /// and forgotten once the question goes, however it goes.
    @State private var pending: PendingPick?

    func body(content: Content) -> some View {
        content
            .contentShape(Rectangle())
            .onTapGesture(perform: pick)
            .accessibilityAction(named: "Play", pick)
            .confirmationDialog("You have songs queued", isPresented: asking, titleVisibility: .visible, presenting: pending) { pending in
                Button("Add to queue") { player.resolve(pending, .addToQueue) }
                Button("Play next") { player.resolve(pending, .playNext) }
                Button("Play now") { player.resolve(pending, .playNow) }
                Button("Cancel", role: .cancel) {}
            } message: { pending in
                Text("What should “\(pending.item.track.title)” do?")
            }
            .swipeActions(edge: .leading, allowsFullSwipe: true) {
                Button {
                    if let rec = store.ensureRecord(for: song) {
                        player.playNext(rec, from: origin)
                    }
                } label: {
                    Label("Play next", systemImage: "text.insert")
                }
                .tint(.indigo)
            }
            .swipeActions(edge: .trailing, allowsFullSwipe: true) {
                if let remove {
                    Button(role: .destructive, action: remove) { Label("Remove from queue", systemImage: "trash") }
                } else {
                    Button {
                        if let rec = store.ensureRecord(for: song) {
                            player.addToQueue(rec, from: origin)
                        }
                    } label: {
                        Label("Add to queue", systemImage: "text.badge.plus")
                    }
                    .tint(.orange)
                }
            }
            .contextMenu {
                SongMenuItems(track: song, origin: origin)
            } preview: {
                SongPreview(song: song)
            }
    }

    private var asking: Binding<Bool> {
        Binding(get: { pending != nil }, set: { if !$0 { pending = nil } })
    }

    /// Plays the song, or asks what it should do while songs are queued.
    private func pick() {
        pending = play()
    }

}

/// A long-pressed song: its cover, large, with its title.
private struct SongPreview: View {
    let song: TrackInputDTO

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ArtworkImage(url: Artwork.url(song.art_url, px: 720), placeholder: "music.note")
                .frame(width: 240, height: 240)
                .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
            VStack(alignment: .leading, spacing: 2) {
                Text(song.title).font(.headline).lineLimit(2)
                Text(song.artist).font(.subheadline).foregroundStyle(.secondary).lineLimit(1)
            }
        }
        .padding(16)
        .frame(width: 272, alignment: .leading)
    }
}

/// A smart playlist's cover: its first four songs' covers, two by two, or the one it has.
struct MosaicArtwork: View {
    let urls: [String]
    var size: CGFloat = 48
    var corner: CGFloat = 8

    var body: some View {
        let half = size / 2
        Group {
            if urls.count >= 4 {
                Grid(horizontalSpacing: 0, verticalSpacing: 0) {
                    GridRow { tile(urls[0], half); tile(urls[1], half) }
                    GridRow { tile(urls[2], half); tile(urls[3], half) }
                }
            } else {
                ArtworkImage(url: Artwork.url(urls.first, px: Int(size * 3)), placeholder: "sparkles")
            }
        }
        .frame(width: size, height: size)
        .clipShape(RoundedRectangle(cornerRadius: corner, style: .continuous))
    }

    private func tile(_ url: String, _ side: CGFloat) -> some View {
        ArtworkImage(url: Artwork.url(url, px: Int(side * 3)), placeholder: "music.note")
            .frame(width: side, height: side)
            .clipped()
    }
}
