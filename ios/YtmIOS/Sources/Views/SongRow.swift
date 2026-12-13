import SwiftUI
import UIKit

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
            .modifier(QueueSwipes(remove: remove, playNext: playNext, addToQueue: addToQueue))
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
        SwipedToQueue.flush()
        OpenSwipe.close(except: nil)
        pending = play()
    }

    private func playNext() {
        if let rec = store.ensureRecord(for: song) {
            player.playNext(rec, from: origin)
        }
    }

    private func addToQueue() {
        if let rec = store.ensureRecord(for: song) {
            player.addToQueue(rec, from: origin)
        }
    }
}

/// A song row's swipes: from its leading edge to play it next, from its trailing edge to add
/// it to the queue, or, given `remove`, to take it out of the queue it's in.
private struct QueueSwipes: ViewModifier {
    let remove: (() -> Void)?
    let playNext: () -> Void
    let addToQueue: () -> Void

    @ViewBuilder func body(content: Content) -> some View {
        if let remove {
            content
                .swipeActions(edge: .leading, allowsFullSwipe: true) { playNextButton }
                .swipeActions(edge: .trailing, allowsFullSwipe: true) {
                    Button(role: .destructive, action: remove) { Label("Remove from queue", systemImage: "trash") }
                }
        } else if #available(iOS 18.0, *) {
            content.modifier(QueueSwipe(playNext: playNext, addToQueue: addToQueue))
        } else {
            content
                .swipeActions(edge: .leading, allowsFullSwipe: true) { playNextButton }
                .swipeActions(edge: .trailing, allowsFullSwipe: true) {
                    Button(action: addToQueue) { Label("Add to queue", systemImage: "text.badge.plus") }
                        .tint(.orange)
                }
        }
    }

    private var playNextButton: some View {
        Button(action: playNext) { Label("Play next", systemImage: "text.insert") }
            .tint(.indigo)
    }
}

/// A song swiped along its row, under the finger. Let go once the finger has gone
/// `commitDistance`, it's played next (swiped from the leading edge) or added to the queue
/// (from the trailing edge); a shorter but deliberate drag leaves it open on its button, and
/// a brush, or a flick back, closes it. The system's row swipes leave a song open on its
/// button a long way across, so this tracks a sideways pan itself, in place of the row's own.
@available(iOS 18.0, *)
private struct QueueSwipe: ViewModifier {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.layoutDirection) private var layoutDirection
    let playNext: () -> Void
    let addToQueue: () -> Void

    /// How far the row shows moved towards its trailing edge (negative: towards its leading).
    @State private var offset: CGFloat = 0
    /// Where the row was when this drag began: home, open on its button, or on its way.
    @State private var start: CGFloat = 0
    @State private var dragging = false
    /// Pulled out past `commitDistance` in this swipe, from short of it: letting go now plays
    /// it next or queues it. Kept on the way home, so its icon stays grown rather than
    /// shrinking as it goes; a row grabbed again on its way home, still past it, isn't armed.
    @State private var armed = false
    /// Where on screen the row came to rest open, to close it once scrolled away from there.
    @State private var restingAt: CGFloat?
    @State private var settling: Settling?

    private static let commitDistance: CGFloat = 60
    /// Let go short of this, the row closes; past it, it rests open on its button.
    private static let openDistance: CGFloat = 40
    private static let buttonWidth: CGFloat = 50
    /// How far past `commitDistance` the row can be pulled, however far the finger goes.
    private static let give: CGFloat = 28
    /// How far a button reaches past the row, to the screen's edge in a list that insets it.
    private static let bleed: CGFloat = 40
    /// Each button's width: wide enough to fill the gap at the row's furthest.
    private static let stripWidth: CGFloat = bleed + commitDistance + give + 12

    func body(content: Content) -> some View {
        let resting = !dragging && abs(offset) == Self.buttonWidth
        content
            .accessibilityAction(named: "Play next") { SwipedToQueue.flush(); playNext() }
            .accessibilityAction(named: "Add to queue") { SwipedToQueue.flush(); addToQueue() }
            // A tap on a row left open closes it rather than playing the song, and scrolling
            // closes it too.
            .overlay {
                if resting {
                    Color.clear
                        .contentShape(Rectangle())
                        .onTapGesture(perform: close)
                        .accessibilityHidden(true)
                        .onGeometryChange(for: CGFloat.self) { $0.frame(in: .global).minY } action: { y in
                            if let restingAt { if abs(y - restingAt) > 1 { close() } } else { restingAt = y }
                        }
                }
            }
            .offset(x: offset)
            // Both buttons are always there, moved rather than resized or added, so a swipe
            // changes nothing but where things are drawn.
            .background {
                ZStack {
                    button(leading: true, resting: resting)
                    button(leading: false, resting: resting)
                }
                .clipped()
                .padding(.horizontal, -Self.bleed)
                .accessibilityHidden(true)
            }
            .gesture(SidewaysPan(track: track))
            .onDisappear {
                SwipedToQueue.flush()
                OpenSwipe.forget(settling)
                guard offset != 0 else { return }
                settling?.stop()
                dragging = false
                armed = false
                restingAt = nil
                offset = 0
            }
    }

    private func button(leading: Bool, resting: Bool) -> some View {
        let shown = leading ? max(offset, 0) : max(-offset, 0)
        let width = Self.stripWidth
        // Its inner edge meets the row's. Faded in over the first few points, since in a list
        // that insets its rows it shows in the inset from the start.
        let place = Self.bleed + shown - width
        let grown = armed && shown > 0
        // Centred in the gap while it opens, then riding along with the row.
        let icon = (Self.buttonWidth - min(shown, Self.buttonWidth)) / 2
        return (leading ? Color.indigo : Color.orange)
            .frame(width: width)
            .overlay(alignment: leading ? .trailing : .leading) {
                Image(systemName: leading ? "text.insert" : "text.badge.plus")
                    .font(.title3)
                    .foregroundStyle(.white)
                    .scaleEffect(grown ? 1.2 : 1)
                    .animation(reduceMotion ? nil : .easeOut(duration: 0.12), value: grown)
                    .frame(width: Self.buttonWidth)
                    .offset(x: leading ? icon : -icon)
                    .opacity(min(1, max(0, (shown - 14) / 22)))
            }
            .contentShape(Rectangle())
            .onTapGesture { commit(leading) }
            // Only while it rests open, not on its way home after a tap.
            .allowsHitTesting(resting && shown > 0)
            .offset(x: leading ? place : -place)
            .opacity(min(1, shown / 18))
            .frame(maxWidth: .infinity, alignment: leading ? .leading : .trailing)
    }

    /// `dx` and `vx` are along the screen, left to right.
    private func track(_ state: UIGestureRecognizer.State, dx: CGFloat, vx: CGFloat) {
        let flip: CGFloat = layoutDirection == .rightToLeft ? -1 : 1
        let reach = start + dx * flip
        switch state {
        case .began:
            settling?.stop()
            SwipedToQueue.flush()
            OpenSwipe.close(except: settling)
            armed = false
            restingAt = nil
            start = offset
            dragging = true
            move(to: offset + dx * flip)
        case .changed:
            move(to: reach)
        case .ended:
            // The last sample can carry the end of a short swipe.
            move(to: reach)
            dragging = false
            release(reach: reach, velocity: vx * flip)
        default:
            dragging = false
            settle(at: 0)
        }
    }

    /// Follows the finger to `commitDistance`, then gives less and less, up to `give` more.
    private func move(to reach: CGFloat) {
        let past = Self.commitDistance
        let distance = abs(reach)
        let shown = distance <= past ? distance : past + Self.give * (1 - exp(-(distance - past) / Self.give))
        let x = reach < 0 ? -shown : shown
        let fromShort = abs(offset) < past || (x > 0) != (offset > 0)
        offset = x
        if shown < past {
            armed = false
        } else if fromShort, !armed {
            armed = true
            Haptics.soft()
        }
    }

    private func release(reach: CGFloat, velocity: CGFloat) {
        let distance = abs(reach)
        if armed {
            commit(reach > 0)
        } else if distance < Self.openDistance || distance >= Self.commitDistance
                    || (reach * velocity < 0 && abs(velocity) > 500) {
            settle(at: 0)
        } else {
            settle(at: reach > 0 ? Self.buttonWidth : -Self.buttonWidth)
            if let settling { OpenSwipe.remember(settling, close: close) }
        }
    }

    private func commit(_ leading: Bool) {
        SwipedToQueue.add(leading ? playNext : addToQueue)
        close()
    }

    private func close() {
        OpenSwipe.forget(settling)
        restingAt = nil
        settle(at: 0)
    }

    /// Moves the row a frame at a time rather than by animation: in a `List`, a redraw of the
    /// row from elsewhere in the same moment drops its animation, and it jumps home.
    private func settle(at x: CGFloat) {
        let settling = settling ?? Settling()
        if self.settling == nil { self.settling = settling }
        settling.run(from: offset, to: x, duration: reduceMotion ? 0.12 : 0.19) { value in
            offset = value
            guard value == 0, !dragging else { return }
            armed = false
            SwipedToQueue.flush()
        }
    }
}

/// A value easing from one place to another over a duration, one display frame at a time:
/// quick at first without a kick, and no long creep at the end.
@MainActor
private final class Settling: NSObject {
    private var link: CADisplayLink?
    private var from: CGFloat = 0
    private var to: CGFloat = 0
    private var duration: CFTimeInterval = 0
    /// The first frame's time, so a busy moment after letting go delays the start rather than
    /// skipping it.
    private var began: CFTimeInterval?
    private var step: ((CGFloat) -> Void)?

    func run(from: CGFloat, to: CGFloat, duration: CFTimeInterval, step: @escaping (CGFloat) -> Void) {
        stop()
        guard from != to else { return step(to) }
        (self.from, self.to, self.duration, self.step, began) = (from, to, duration, step, nil)
        let link = CADisplayLink(target: self, selector: #selector(tick(_:)))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: 120, preferred: 120)
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    func stop() {
        link?.invalidate()
        link = nil
        step = nil
    }

    @objc private func tick(_ link: CADisplayLink) {
        let began = began ?? link.timestamp
        self.began = began
        let t = min(1, (link.targetTimestamp - began) / duration)
        let eased = sin(t * .pi / 2)
        let step = step
        if t >= 1 { stop() }
        step?(t >= 1 ? to : from + (to - from) * eased)
    }
}

/// The one song row resting open on its swipe button, by the row's `Settling`: it closes
/// when another row is swiped or played.
@MainActor
private enum OpenSwipe {
    private static var open: (row: ObjectIdentifier, close: () -> Void)?

    static func remember(_ row: Settling, close: @escaping () -> Void) {
        open = (ObjectIdentifier(row), close)
    }

    /// Forgets `row` if it's the one open, leaving another row's open state alone.
    static func forget(_ row: Settling?) {
        if let row, open?.row == ObjectIdentifier(row) { open = nil }
    }

    /// Closes the row open, unless it's `row`.
    static func close(except row: Settling?) {
        guard let closing = open, row.map(ObjectIdentifier.init) != closing.row else { return forget(row) }
        open = nil
        closing.close()
    }
}

/// Queue changes swiped in, made in order once the row is home (or sooner, when another
/// swipe or tap needs the queue as it will be): the change redraws much of the screen, which
/// would stall the row on its way back.
@MainActor
private enum SwipedToQueue {
    private static var due: [() -> Void] = []

    static func add(_ action: @escaping () -> Void) { due.append(action) }

    static func flush() {
        let now = due
        due = []
        for action in now { action() }
    }
}

/// A one-finger pan that only begins mostly sideways, so a vertical or diagonal drag stays
/// the list's scroll, a drag from the leading edge stays the swipe back, and a shelf that
/// scrolls sideways keeps its scrolling.
@available(iOS 18.0, *)
private struct SidewaysPan: UIGestureRecognizerRepresentable {
    let track: (UIGestureRecognizer.State, _ dx: CGFloat, _ vx: CGFloat) -> Void

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator { Coordinator() }

    func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
        let pan = UIPanGestureRecognizer()
        pan.maximumNumberOfTouches = 1
        pan.delegate = context.coordinator
        return pan
    }

    func handleUIGestureRecognizerAction(_ pan: UIPanGestureRecognizer, context: Context) {
        track(pan.state, pan.translation(in: nil).x, pan.velocity(in: nil).x)
    }

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
            guard let pan = recognizer as? UIPanGestureRecognizer, let window = pan.view?.window else { return false }
            let velocity = pan.velocity(in: nil)
            guard abs(velocity.x) > abs(velocity.y) * 1.4 else { return false }
            let now = pan.location(in: nil), moved = pan.translation(in: nil)
            let from = CGPoint(x: now.x - moved.x, y: now.y - moved.y)
            let rtl = window.effectiveUserInterfaceLayoutDirection == .rightToLeft
            let fromLeadingEdge = rtl ? window.bounds.width - from.x : from.x
            if (rtl ? velocity.x < 0 : velocity.x > 0), fromLeadingEdge < 28 { return false }
            var view = window.hitTest(from, with: nil)
            while let next = view {
                if let scroll = next as? UIScrollView, Self.scrollsSideways(scroll) { return false }
                view = next.superview
            }
            return true
        }

        /// The list's scroll and the page's swipe back from anywhere on it wait for the row to
        /// decide, so a sideways swipe neither nudges the list nor leaves the page.
        func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldBeRequiredToFailBy other: UIGestureRecognizer) -> Bool {
            if let scroll = other.view as? UIScrollView, other === scroll.panGestureRecognizer {
                return !Self.scrollsSideways(scroll)
            }
            return other.view?.next is UINavigationController && !(other is UIScreenEdgePanGestureRecognizer)
        }

        static func scrollsSideways(_ scroll: UIScrollView) -> Bool {
            scroll.alwaysBounceHorizontal || scroll.contentSize.width > scroll.bounds.width + 1
        }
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
