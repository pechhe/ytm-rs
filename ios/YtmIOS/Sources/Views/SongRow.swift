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
            .modifier(QueueSwipes(remove: remove, playNext: playNext, addToQueue: addToQueue, queue: queue))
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

    /// Plays the song next (`next`) or adds it to the queue, and says so above the player,
    /// with Undo for the entry it became. What it acts on is taken as the row draws: a swipe
    /// let go is queued a moment later, when the row may already be gone.
    private var queue: (_ next: Bool) -> Void {
        let (store, player, song, origin) = (store, player, song, origin)
        return { next in
            guard let rec = store.ensureRecord(for: song) else { return }
            let entry = next ? player.playNext(rec, from: origin) : player.addToQueue(rec, from: origin)
            QueueConfirmation.shared.show(next: next, title: store.displayTitle(for: song), entry: entry)
        }
    }
}

/// A song row's swipes: from its leading edge to play it next, from its trailing edge to add
/// it to the queue, or, given `remove`, to take it out of the queue it's in.
private struct QueueSwipes: ViewModifier {
    let remove: (() -> Void)?
    let playNext: () -> Void
    let addToQueue: () -> Void
    /// Plays it next (true) or adds it to the queue, confirmed above the player.
    let queue: (_ next: Bool) -> Void

    @ViewBuilder func body(content: Content) -> some View {
        if let remove {
            content
                .swipeActions(edge: .leading, allowsFullSwipe: true) { playNextButton }
                .swipeActions(edge: .trailing, allowsFullSwipe: true) {
                    Button(role: .destructive, action: remove) { Label("Remove from queue", systemImage: "trash") }
                }
        } else if #available(iOS 18.0, *) {
            content.modifier(QueueSwipe(queue: queue))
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
/// (from the trailing edge): the row settles a little way out with a tick where its icon
/// was, holds there a moment, and slides home. Let go short of that, or the swipe cut off,
/// and it slides home with nothing done. The system's row swipes leave a song open on its
/// button a long way across, so this tracks a sideways pan itself, in place of the row's own.
@available(iOS 18.0, *)
private struct QueueSwipe: ViewModifier {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.layoutDirection) private var layoutDirection
    let queue: (_ next: Bool) -> Void

    /// Where the finger has the row, towards its trailing edge (negative: its leading).
    @State private var follow: CGFloat = 0
    /// Where the row is easing on its own, added to `follow`: out to rest, home, or, grabbed
    /// again on its way, back under the finger.
    @State private var glide: CGFloat = 0
    /// The side this swipe has the finger past `commitDistance` on (true: leading), so
    /// letting go now queues it.
    @State private var armed: Bool?
    /// Let go armed: its icon is a tick until the row is home.
    @State private var done = false
    @State private var settling: Settling?

    private static let commitDistance: CGFloat = 60
    /// Where a row let go armed rests while its tick shows.
    private static let restDistance: CGFloat = 84
    /// The row follows the finger this far, then gives less and less, up to `give` more.
    private static let free: CGFloat = 120
    private static let give: CGFloat = 50
    /// How far a panel reaches past the row, to the screen's edge in a list that insets it.
    private static let bleed: CGFloat = 40
    /// Each panel's width: wide enough to fill the gap at the row's furthest.
    private static let stripWidth: CGFloat = bleed + free + give + 12

    private var offset: CGFloat { follow + glide }

    func body(content: Content) -> some View {
        content
            .accessibilityAction(named: "Play next") { SwipedToQueue.flush(); queue(true) }
            .accessibilityAction(named: "Add to queue") { SwipedToQueue.flush(); queue(false) }
            .offset(x: offset)
            // Both panels are always there, moved rather than resized or added, so a swipe
            // changes nothing but where things are drawn.
            .background {
                ZStack {
                    panel(leading: true)
                    panel(leading: false)
                }
                .clipped()
                .padding(.horizontal, -Self.bleed)
                .accessibilityHidden(true)
            }
            .gesture(SidewaysPan(track: track))
            .onDisappear {
                SwipedToQueue.flush()
                settling?.stop()
                rest()
            }
    }

    /// The panel in the gap the row leaves: tinted while the swipe is short, filled once
    /// letting go would queue the song. Its icon stays where it is on the row, uncovered as
    /// the row moves, and in the middle of the gap once the row's at `restDistance`.
    private func panel(leading: Bool) -> some View {
        let shown = leading ? max(offset, 0) : max(-offset, 0)
        let color: Color = leading ? .indigo : .orange
        let full = done || armed == leading
        let progress = min(1, shown / Self.commitDistance)
        // Its inner edge meets the row's. Faded in over the first few points, since in a list
        // that insets its rows it shows in the inset from the start.
        let place = Self.bleed + shown - Self.stripWidth
        return (full ? color : color.opacity(0.2))
            .animation(.easeOut(duration: 0.14), value: full)
            .frame(width: Self.stripWidth)
            .overlay(alignment: leading ? .trailing : .leading) {
                // On success the action's icon goes at once and the tick comes up in its
                // place, rather than one symbol morphing into the other.
                ZStack {
                    Image(systemName: leading ? "text.insert" : "text.badge.plus")
                        .font(.title3.weight(.medium))
                        .foregroundStyle(full ? Color.white : color)
                        .animation(.easeOut(duration: 0.14), value: full)
                        .scaleEffect(0.82 + 0.18 * progress)
                        .opacity(done ? 0 : 0.45 + 0.55 * progress)
                    Image(systemName: "checkmark")
                        .font(.title3.weight(.bold))
                        .foregroundStyle(.white)
                        .scaleEffect(done || reduceMotion ? 1 : 0.7)
                        .opacity(done ? 1 : 0)
                        .animation(done ? .easeOut(duration: 0.12) : nil, value: done)
                }
                .frame(width: Self.restDistance)
                .offset(x: leading ? Self.restDistance - shown : shown - Self.restDistance)
            }
            .clipped()
            .offset(x: leading ? place : -place)
            .opacity(min(1, shown / 18))
            .frame(maxWidth: .infinity, alignment: leading ? .leading : .trailing)
    }

    /// `dx` and `vx` are along the screen, left to right.
    private func track(_ state: UIGestureRecognizer.State, dx: CGFloat, vx: CGFloat) {
        let reach = dx * (layoutDirection == .rightToLeft ? -1 : 1)
        switch state {
        case .began:
            // A swipe let go and still on its way out is queued now, before this one.
            SwipedToQueue.flush()
            done = false
            armed = nil
            // Grabbed on its way, the row eases back under the finger rather than jumping
            // there, and this swipe counts from where the finger starts.
            handOff()
            if glide != 0 { settle(to: 0, duration: 0.16) }
            move(reach)
        case .changed:
            move(reach)
        case .ended:
            // The last sample can carry the end of a short swipe.
            move(reach)
            release()
        default:
            armed = nil
            home()
        }
    }

    /// Follows the finger to `free`, then gives less and less, up to `give` more.
    private func move(_ reach: CGFloat) {
        let distance = abs(reach)
        let shown = distance <= Self.free ? distance
            : Self.free + Self.give * (1 - exp(-(distance - Self.free) * 0.3 / Self.give))
        follow = reach < 0 ? -shown : shown
        let side: Bool? = distance >= Self.commitDistance ? reach > 0 : nil
        if side != armed {
            armed = side
            if side != nil { Haptics.soft() }
        }
    }

    private func release() {
        guard let leading = armed else { return home() }
        done = true
        SwipedToQueue.add { queue(leading) }
        let hold = reduceMotion ? 0.8 : 0.56
        handOff()
        settle(to: leading ? Self.restDistance : -Self.restDistance, duration: reduceMotion ? 0.12 : 0.22) {
            // Queued once the row is still: the change redraws much of the screen, which
            // would stall the row on its way.
            SwipedToQueue.flush()
            settle(to: 0, duration: reduceMotion ? 0.12 : 0.32, after: hold, curve: .inOut, then: rest)
        }
    }

    private func home() {
        handOff()
        settle(to: 0, duration: reduceMotion ? 0.12 : 0.24, then: rest)
    }

    /// Where the row is, all of it to `glide`, which `settle` moves.
    private func handOff() {
        settling?.stop()
        let at = offset
        follow = 0
        glide = at
    }

    private func rest() {
        follow = 0
        glide = 0
        armed = nil
        done = false
    }

    /// Moves the row a frame at a time rather than by animation: in a `List`, a redraw of the
    /// row from elsewhere in the same moment drops its animation, and it jumps home.
    private func settle(to x: CGFloat, duration: CFTimeInterval, after delay: TimeInterval = 0,
                        curve: Settling.Curve = .out, then done: (() -> Void)? = nil) {
        let settling = settling ?? Settling()
        if self.settling == nil { self.settling = settling }
        settling.run(from: glide, to: x, duration: duration, after: delay, curve: curve,
                     step: { glide = $0 }, then: done)
    }
}

/// A value easing from one place to another over a duration, one display frame at a time,
/// after an optional wait.
@MainActor
private final class Settling: NSObject {
    enum Curve {
        /// Quick at first, without a long creep at the end: for what's already moving.
        case out
        /// Gently away and gently in: for what starts still.
        case inOut
    }

    private var link: CADisplayLink?
    private var wait: Task<Void, Never>?
    private var from: CGFloat = 0
    private var to: CGFloat = 0
    private var duration: CFTimeInterval = 0
    private var curve = Curve.out
    /// The first frame's time, so a busy moment delays the start rather than skipping it.
    private var began: CFTimeInterval?
    private var step: ((CGFloat) -> Void)?
    private var done: (() -> Void)?

    func run(from: CGFloat, to: CGFloat, duration: CFTimeInterval, after delay: TimeInterval = 0,
             curve: Curve = .out, step: @escaping (CGFloat) -> Void, then done: (() -> Void)? = nil) {
        stop()
        (self.from, self.to, self.duration, self.curve, self.step, self.done, began) = (from, to, duration, curve, step, done, nil)
        guard delay > 0 else { return start() }
        wait = Task { [weak self] in
            try? await Task.sleep(for: .seconds(delay))
            guard !Task.isCancelled else { return }
            self?.start()
        }
    }

    func stop() {
        wait?.cancel()
        wait = nil
        link?.invalidate()
        link = nil
        step = nil
        done = nil
    }

    private func start() {
        wait = nil
        guard from != to, duration > 0 else { return finish() }
        let link = CADisplayLink(target: self, selector: #selector(tick(_:)))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: 120, preferred: 120)
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    /// Lands on `to`, then says so; what it's told then can run it again.
    private func finish() {
        let (step, done, to) = (step, done, to)
        stop()
        step?(to)
        done?()
    }

    @objc private func tick(_ link: CADisplayLink) {
        let began = began ?? link.timestamp
        self.began = began
        let t = min(1, (link.targetTimestamp - began) / duration)
        guard t < 1 else { return finish() }
        let eased = switch curve {
        case .out: 1 - pow(1 - t, 3)
        case .inOut: t < 0.5 ? 4 * t * t * t : 1 - pow(2 - 2 * t, 3) / 2
        }
        step?(from + (to - from) * eased)
    }
}

/// Queue changes swiped in, made in order once the row comes to rest (or sooner, when
/// another swipe or tap needs the queue as it will be): the change redraws much of the
/// screen, which would stall the row on its way.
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

/// The last song swiped into the queue, said above the player for a few seconds with Undo;
/// a later one takes its place. Only the confirmation reads it, so showing one redraws
/// nothing else.
@MainActor @Observable
final class QueueConfirmation {
    static let shared = QueueConfirmation()

    struct Shown: Identifiable, Equatable {
        let id = UUID()
        /// Played next, rather than added to the queue.
        let next: Bool
        let title: String
        /// The entry it became in "Next in queue", which Undo takes out; none when it played
        /// at once or went to another device.
        let entry: QueueItem.ID?

        var message: String { next ? String(localized: "Playing next") : String(localized: "Added to queue") }
    }

    private(set) var shown: Shown?

    func show(next: Bool, title: String, entry: QueueItem.ID?) {
        let shown = Shown(next: next, title: title, entry: entry)
        self.shown = shown
        let said: String = "\(shown.message), \(title)"
        AccessibilityNotification.Announcement(said).post()
    }

    /// Takes `id` away, unless another has taken its place.
    func dismiss(_ id: Shown.ID) {
        if shown?.id == id { shown = nil }
    }
}

extension View {
    /// Where a song swiped into the queue is confirmed: `clearance` above the bottom of the
    /// safe area, just over the player, drawn over what's there rather than moving it.
    func queueConfirmations(clearance: CGFloat = 0, margin: CGFloat = 16) -> some View {
        overlay(alignment: .bottom) {
            QueueConfirmationSlot(margin: margin)
                .padding(.bottom, clearance + 8)
        }
    }
}

private struct QueueConfirmationSlot: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let margin: CGFloat

    var body: some View {
        let shown = QueueConfirmation.shared.shown
        ZStack {
            // One confirmation, kept as a later one replaces it: it comes and goes, and its
            // words change in place.
            if let shown {
                QueueConfirmationView(shown: shown)
                    .transition(reduceMotion ? .opacity : .opacity.combined(with: .offset(y: 6)))
            }
        }
        .padding(.horizontal, margin)
        .animation(reduceMotion ? .easeOut(duration: 0.16) : .smooth(duration: 0.26), value: shown != nil)
    }
}

/// "Playing next" or "Added to queue", the song's title, and Undo while its entry is still
/// waiting in "Next in queue". It goes after a few seconds (not while VoiceOver is on it),
/// and once its entry plays, is taken out or is cleared.
private struct QueueConfirmationView: View {
    @EnvironmentObject private var player: DjAudioEngine
    @AccessibilityFocusState private var focus: Part?
    let shown: QueueConfirmation.Shown

    private enum Part { case message, undo }
    private struct Watched: Equatable { let id: UUID; let waiting: Bool }

    var body: some View {
        let waiting = shown.entry.map { id in player.upNext.contains { $0.id == id } } ?? false
        HStack(spacing: 10) {
            Image(systemName: "checkmark")
                .font(.system(size: 11, weight: .heavy))
                .foregroundStyle(.white)
                .frame(width: 22, height: 22)
                .background(shown.next ? Color.indigo : Color.orange, in: Circle())
                .accessibilityHidden(true)
            HStack(spacing: 6) {
                Text(shown.message)
                    .font(.subheadline.weight(.semibold))
                    .layoutPriority(1)
                Text(verbatim: shown.title)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .lineLimit(1)
            // Replaced, the new words come up from faint where the old ones were.
            .keyframeAnimator(initialValue: 1.0, trigger: shown.id) { words, opacity in
                words.opacity(opacity)
            } keyframes: { _ in
                MoveKeyframe(0.25)
                CubicKeyframe(1, duration: 0.2)
            }
            .accessibilityElement(children: .combine)
            .accessibilityFocused($focus, equals: .message)
            if waiting {
                Button(action: undo) {
                    Text("Undo")
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(.primary)
                        .padding(.horizontal, 14)
                        .frame(height: 30)
                        .background(.fill.tertiary, in: Capsule())
                        .frame(minHeight: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Undo")
                .accessibilityFocused($focus, equals: .undo)
            }
        }
        .padding(.leading, 12)
        .padding(.trailing, waiting ? 7 : 16)
        .frame(minHeight: 44)
        .modifier(ConfirmationBackground())
        .accessibilityElement(children: .contain)
        .task(id: shown.id) {
            repeat {
                try? await Task.sleep(for: .seconds(6))
                if Task.isCancelled { return }
            } while focus != nil
            QueueConfirmation.shared.dismiss(shown.id)
        }
        // Only its own entry leaving takes it away, not a later one replacing it.
        .onChange(of: Watched(id: shown.id, waiting: waiting)) { was, now in
            if was.id == now.id, was.waiting, !now.waiting { QueueConfirmation.shared.dismiss(shown.id) }
        }
    }

    private func undo() {
        guard let entry = shown.entry else { return }
        player.unqueue(entry)
        QueueConfirmation.shared.dismiss(shown.id)
    }
}

/// Glass like the bar it sits over, where there is glass; the mini player's material before.
private struct ConfirmationBackground: ViewModifier {
    func body(content: Content) -> some View {
        if #available(iOS 26.0, *) {
            content.glassEffect(.regular, in: .capsule)
        } else {
            content.background {
                Capsule().fill(.regularMaterial)
                    .shadow(color: .black.opacity(0.2), radius: 12, y: 4)
            }
        }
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
