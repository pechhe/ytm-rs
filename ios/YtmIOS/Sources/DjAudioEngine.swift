import AVFoundation
import Foundation
import MediaPlayer
import Observation
import UIKit

/// Track time, not wall time: the outgoing player is the clock for both decks.
enum DjMixTiming {
    static func launch(now: Double, cue: Double, bar: Double, end: Double) -> Double {
        let earliest = now + 0.12
        guard bar > 0 else { return earliest }
        // Loading early shouldn't move a phrase cue earlier. If preroll took too
        // long, roll forward in whole bars while there's time to do so.
        let target = cue + max(0, ceil((earliest - cue) / bar)) * bar
        return target <= end - 0.5 ? target : earliest
    }

    static func rates(ratio: Float, progress: Double, ramp: Bool) -> (outgoing: Float, incoming: Float) {
        // A normal blend holds its tempo for the first half. A wider gap needs
        // the whole blend. Both decks change together, even on a volume fade.
        let t = Float(min(1, max(0, ramp ? progress : 2 * progress - 1)))
        let k = t * t * (3 - 2 * t)
        let incoming = ratio * (1 - k) + k
        return (incoming / ratio, incoming)
    }
}

/// What happens at the end of the queue, or of a song.
public enum RepeatMode: CaseIterable {
    case off, all, one

    var next: RepeatMode {
        switch self {
        case .off: return .all
        case .all: return .one
        case .one: return .off
        }
    }
}

/// A song in the queue. Its own id tells the same song queued twice apart.
public struct QueueItem: Identifiable {
    public let id = UUID()
    public let track: TrackRecordDTO
    /// The playlist entry it was picked from, so its menu can take it out of there.
    public fileprivate(set) var origin: PlaylistOrigin?

    public init(_ track: TrackRecordDTO, from origin: PlaylistOrigin? = nil) {
        self.track = track
        self.origin = origin
    }
}

/// A song picked from a list while songs wait in "Next in queue": what it should do is
/// asked first (`DjAudioEngine.resolve(_:_:)`), as on the Mac. The row asking holds it,
/// so a question let go of (tapped away, its row gone) is forgotten with it.
public struct PendingPick: Identifiable {
    public let id = UUID()
    public let item: QueueItem
    fileprivate let items: [QueueItem]
    fileprivate let index: Int
    fileprivate let context: QueueContextDTO
}

/// The answers to a song picked with songs queued.
public enum PickChoice {
    /// At the end of "Next in queue": the answer offered first.
    case addToQueue
    /// At the top of "Next in queue", after any other Play next.
    case playNext
    /// Plays now, from its list, "Next in queue" still after it.
    case playNow
}

/// Plays the queue: the song playing, then "Next in queue" (`upNext`, songs queued by hand)
/// and "Next from" the list it's playing (`nextFrom`). Their order is the shared model's
/// (`YtmQueue`, `ytm_core::queue::Queue`), so it's the Mac's, step for step.
/// High-frequency playback clock isolated from `DjAudioEngine` so 4x/sec ticks
/// only redraw the seek bar and mini-player progress line, never scrolling lists.
@MainActor
public final class PlaybackClock: ObservableObject {
    @Published public var positionSecs: Double = 0
    @Published public var durationSecs: Double = 0
}

@MainActor
public final class DjAudioEngine: ObservableObject {
    public let clock = PlaybackClock()
    @Published public private(set) var currentItem: QueueItem?
    /// Direction of the last song change, including the lock screen's Previous.
    private(set) var movedBack = false
    /// Songs played earlier in this session, shown greyed out above Now Playing in Queue.
    @Published public private(set) var history: [QueueItem] = []
    /// "Next in queue": songs added by hand (Add to queue, Play next), in their order.
    @Published public private(set) var upNext: [QueueItem] = []
    /// "Next from": the rest of the list playing, shuffled when shuffle is on.
    @Published public private(set) var nextFrom: [QueueItem] = []
    /// The song moving on plays next: the first queued, else from the list (from its start
    /// again when repeating all).
    @Published public private(set) var upcomingTrack: TrackRecordDTO?
    @Published public var isPlaying: Bool = false
    public var positionSecs: Double {
        get { clock.positionSecs }
        set {
            if abs(clock.positionSecs - newValue) >= 0.05 || newValue == 0 {
                clock.positionSecs = newValue
            }
        }
    }
    public var durationSecs: Double {
        get { clock.durationSecs }
        set {
            if abs(clock.durationSecs - newValue) >= 0.01 || newValue == 0 {
                clock.durationSecs = newValue
            }
        }
    }
    private var lastNowPlayingTick: Date = .distantPast
    /// Suppress stale AVPlayer periodic time ticks briefly while an async seek completes (prevents scrub bounce-back).
    private var seekSuppressUntil: Date = .distantPast
    @Published public var djMixEnabled: Bool = true {
        didSet {
            guard djMixEnabled != oldValue else { return }
            if !djMixEnabled {
                scrubMixReadyAt = nil
                if isMixing { cancelActiveMix() }
            }
            recomputeTransitionPlan()
        }
    }
    /// Auto Mode (default ON): automatically picks the best transition style & length for each track pair.
    @Published public var djAutoMode: Bool = true
    @Published public var djPreset: DjPreset = .blend
    @Published public var activeTransitionPlan: DjTransitionPlanDTO?
    /// Mix now, asked for and waiting for its point: the songs it's for.
    @Published public private(set) var mixNowPending: (out: String, inn: String)?
    /// True while a dual-deck DJ transition is actively blending two songs together.
    @Published public private(set) var isMixing: Bool = false
    // Only the mixing pill reads the fade. Publishing every 30 ms through
    // the engine would invalidate every song row and the entire tab shell.
    @Observable fileprivate final class Blend {
        var progress = 0.0
    }
    private let blend = Blend()
    public private(set) var mixProgress: Double {
        get { blend.progress }
        set { blend.progress = newValue }
    }
    @Published public private(set) var playbackError: String?
    /// The list playing (a playlist's name): Now Playing's top bar, and "Next from".
    @Published public private(set) var contextName: String?
    /// The playlist playing, when it is one (Liked Music too): the queue shows its cover by it.
    @Published public private(set) var contextPlaylistId: String?
    @Published public private(set) var repeatMode: RepeatMode = .off
    /// Whether "Next from" plays in a random order ("Next in queue" keeps its own).
    public enum ShuffleMode: Int, Sendable { case off, normal, smart }
    @Published public private(set) var shuffleEnabled = false
    @Published public private(set) var shuffleMode: ShuffleMode = .off
    /// Video IDs woven into the queue by Smart Shuffle (so Queue & Now Playing can badge them, and turning Smart Shuffle off removes them).
    @Published public private(set) var smartPickIds: Set<String> = []
    @Published public private(set) var isLoadingSmartPicks: Bool = false
    private var currentContext: QueueContextDTO?
    private var smartShuffleTask: Task<Void, Never>?
    private let core = YtmQueue()
    /// Each song given to the queue, by id: the model holds what plays it; this, the rest
    /// (its library record, the playlist entry it was picked from).
    private var known: [String: QueueItem] = [:]

    private var activePlayer: AVPlayer?
    private var incomingDeck: (player: AVPlayer, videoID: String)?
    private var playbackStatusObserver: NSKeyValueObservation?
    private var timeObserver: Any?
    private var endObserver: NSObjectProtocol?
    /// The current song's cover, for the lock screen.
    private var lockScreenArt: (url: String, art: MPMediaItemArtwork)?
    private var lockScreenArtLoading: String?
    /// Each start of a song gets its own: what its player reports comes from it only while
    /// it's this. The same song twice in the queue is two plays.
    private var playToken = 0
    /// The play fading out into the next song.
    private var fadingToken: Int?
    /// Active dual-deck transition task (cancelled cleanly on scrub, skip, pause, or track switch).
    private var mixTask: Task<Void, Never>?
    /// Pre-resolved stream/file URL for the upcoming song so mixes start with zero buffering gap.
    private var prefetchedNext: (videoId: String, url: URL)?
    private var prefetchingVideoId: String?
    /// When the user scrubs late into a track (past the natural mix window), delay re-trigger slightly so the scrub settles.
    private var scrubMixReadyAt: Date?
    private var attachedToken: Int?
    /// Where play `token` starts: a song moved here from another device.
    private var startOffset: (token: Int, seconds: Double)?
    /// The start `playList(_:startAt:context:from:paused:)` is asking for.
    private var carriedStart: (seconds: Double, paused: Bool)?
    /// The play whose stream is being looked up.
    private var lookupToken: Int?
    /// Play token already credited to Listen Later.
    private var listenLaterCreditedToken: Int?
    /// A play to arrive paused: started paused, or paused before its audio arrived. The
    /// latest pause or play asked for decides, whatever it started as.
    private var heldToken: Int?
    /// The play still seeking to where it was moved from: it plays once there.
    private var seekingToken: Int?
    /// The play whose move here went wrong: its seek there, or its getting ready paused
    /// there, didn't finish.
    private var carryFailedToken: Int?
    /// The carried seek that completed, and the play proved decoded by rendering or preroll.
    private var carriedSeekToken: Int?
    private var primedToken: Int?
    private var priming: NSKeyValueObservation?
    private var seekReadyObs: NSKeyValueObservation?
    private var primeAttempt = 0

    // Real-time Rust DJ filter DSP engine for local audio files & offline playback
    private let audioEngine = AVAudioEngine()
    private let deckAFilter = DjDeckFilterHandle(sampleRate: 44_100)
    private let deckBFilter = DjDeckFilterHandle(sampleRate: 44_100)

    private weak var store: YtmCoreStore?
    private weak var client: YTMClient?
    weak var handoff: HandoffModel?

    /// What plays after the current song, in order: "Next in queue", then "Next from".
    public var upcoming: [QueueItem] { upNext + nextFrom }

    public var currentTrack: TrackRecordDTO? { currentItem?.track }

    /// Each start of a song is a new playback, a repeat of it too; seeks and pauses aren't.
    @Published public private(set) var playbackInstance = 0
    /// The current play's audio is loaded, not still being looked up.
    public var isLoaded: Bool { activePlayer != nil && attachedToken == playToken }
    /// Loaded, at any position it was moved here from, and able to play.
    public var isReady: Bool { isLoaded && seekingToken != playToken && activePlayer?.currentItem?.status == .readyToPlay }
    /// Ready, and its sound is coming out.
    public var isRendering: Bool { isReady && activePlayer?.timeControlStatus == .playing }
    /// Ready paused, with its sound decoded at where it was moved from.
    public var isPrimed: Bool { isReady && primedToken == playToken }
    /// The current play was moved here and couldn't get to where it was moved from.
    public var carryFailed: Bool { carryFailedToken == playToken }
    /// The current play's audio couldn't load.
    public var loadFailed: Bool { isLoaded && activePlayer?.currentItem?.status == .failed }
    /// Where the current play's player actually is.
    public var playerSeconds: Double? {
        guard isLoaded, let seconds = activePlayer?.currentTime().seconds, seconds.isFinite else { return nil }
        return seconds
    }

    public init() {
        PlaybackSession.shared.register(.music, .init(
            play: { [weak self] in self?.resume() }, pause: { [weak self] in self?.pause() },
            previous: { [weak self] in self?.previous() }, next: { [weak self] in self?.next(manual: true) },
            yield: { [weak self] in self?.yieldAudio() }
        ))
    }

    public func bind(store: YtmCoreStore, client: YTMClient) {
        self.store = store
        self.client = client
    }

    /// Takes the audio session for music. While the system refuses it, the player says why
    /// in words, and play asks again; once it's given, that's cleared.
    private func acquireAudio() -> Bool {
        do {
            #if DEBUG
            if Demo.audioBusy, !demoRefused {
                demoRefused = true
                throw PlaybackSession.Refused(NSError(domain: NSOSStatusErrorDomain, code: AVAudioSession.ErrorCode.insufficientPriority.rawValue))
            }
            #endif
            try PlaybackSession.shared.activate(.music)
            playbackError = nil
            return true
        } catch {
            // `PlaybackSession.Refused`, which says why in words.
            playbackError = error.localizedDescription
            return false
        }
    }

    #if DEBUG
    /// `-YtmDemoAudioBusy YES`: the first time the session is asked for, it's refused.
    private var demoRefused = false
    #endif

    /// Why the song's audio couldn't be found, for the player, after its title.
    static func problem(loading error: Error) -> String {
        if let error = error as? YTMError, let reason = error.errorDescription {
            return String(localized: "Couldn't play this song: \(reason)")
        }
        switch (error as? URLError)?.code {
        case .notConnectedToInternet?, .networkConnectionLost?, .dataNotAllowed?, .internationalRoamingOff?:
            return String(localized: "You're offline. Tap play to try again.")
        case .some:
            return String(localized: "Couldn't reach YouTube Music. Tap play to try again.")
        case nil:
            return String(localized: "Couldn't play this song. Tap play to try again.")
        }
    }

    private func yieldAudio() {
        cancelActiveMix()
        activePlayer?.pause()
        activePlayer?.volume = 1
        isPlaying = false
        // Invalidate an in-flight URL lookup, without disturbing an attached item.
        if attachedToken != playToken { playToken += 1 }
    }

    public func playList(_ tracks: [TrackRecordDTO], startAt index: Int = 0, context: QueueContextDTO) {
        playList(tracks.map { QueueItem($0) }, startAt: index, context: context)
    }

    /// Plays `items[index]` now, the rest of `items` "Next from" after "Next in queue",
    /// which stays: a list's Play and Shuffle, a radio song.
    public func playList(_ items: [QueueItem], startAt index: Int = 0, context: QueueContextDTO) {
        guard !items.isEmpty else { return }
        let clamped = min(max(0, index), items.count - 1)
        if carriedStart == nil, context.id != "handoff", let handoff, handoff.remoteIsThePlayer {
            handoff.send(.playTrack(HandoffTrack(from: items[clamped].track)))
            return
        }
        smartShuffleTask?.cancel()
        smartPickIds.removeAll()
        isLoadingSmartPicks = false
        currentContext = context
        remember(items)
        core.playNow(context, items.map { $0.track.toInput() }, at: clamped)
        if shuffleMode == .smart { shuffleMode = shuffleEnabled ? .normal : .off }
        sync(fresh: items)
        startCurrentTrack()
    }

    /// Plays `items` from `index`, `seconds` into the song, as another device was: its
    /// queue, with nothing of this one's.
    public func playList(_ items: [QueueItem], startAt index: Int, context: QueueContextDTO, from seconds: Double, paused: Bool) {
        core.clearManual()
        carriedStart = (seconds, paused)
        playList(items, startAt: index, context: context)
        carriedStart = nil
    }

    @discardableResult
    public func pick(_ tracks: [TrackRecordDTO], startAt index: Int, context: QueueContextDTO) -> PendingPick? {
        pick(tracks.map { QueueItem($0) }, startAt: index, context: context)
    }

    /// A song tapped in a list: plays it from there, unless songs wait in "Next in queue":
    /// then nothing plays, and what's returned is the question for `resolve(_:_:)`, which the
    /// row asking keeps.
    @discardableResult
    public func pick(_ items: [QueueItem], startAt index: Int, context: QueueContextDTO) -> PendingPick? {
        guard items.indices.contains(index) else { return nil }
        if items[index].track.video_id == currentTrack?.video_id {
            playList(items, startAt: index, context: context)
            return nil
        }
        remember(items)
        switch core.playFromContext(context, items.map { $0.track.toInput() }, at: index) {
        case .played:
            sync(fresh: items)
            startCurrentTrack()
        case .needsChoice:
            return PendingPick(item: items[index], items: items, index: index, context: context)
        case .refused:
            break
        }
        return nil
    }

    /// Does what was answered for `pick`, a song picked while songs were queued.
    public func resolve(_ pick: PendingPick, _ choice: PickChoice) {
        switch choice {
        case .addToQueue: addToQueue(pick.item.track, from: pick.item.origin)
        case .playNext: playNext(pick.item.track, from: pick.item.origin)
        case .playNow: playList(pick.items, startAt: pick.index, context: pick.context)
        }
    }

    /// Puts `track` at the top of "Next in queue", after any other Play next since the
    /// song changed; with nothing playing, plays it. `origin` is the playlist entry it was
    /// picked from. Returns the entry it became in "Next in queue", for `unqueue(_:)`: none
    /// when it played at once or went to another device.
    @discardableResult
    public func playNext(_ track: TrackRecordDTO, from origin: PlaylistOrigin? = nil) -> QueueItem.ID? {
        if let handoff, handoff.remoteIsThePlayer {
            handoff.send(.queueNext(HandoffTrack(from: track)))
            return nil
        }
        let item = QueueItem(track, from: origin)
        remember([item])
        let at = core.snapshot.map { min($0.play_next_cursor ?? 0, $0.manual.count) }
        core.playNext([track.toInput()])
        return queued(item, at: at, first: true)
    }

    /// Puts `track` at the end of "Next in queue"; with nothing playing, plays it. `origin`
    /// is the playlist entry it was picked from. Returns the entry it became in "Next in
    /// queue", as `playNext` does.
    @discardableResult
    public func addToQueue(_ track: TrackRecordDTO, from origin: PlaylistOrigin? = nil) -> QueueItem.ID? {
        if let handoff, handoff.remoteIsThePlayer {
            handoff.send(.queueLast(HandoffTrack(from: track)))
            return nil
        }
        let item = QueueItem(track, from: origin)
        remember([item])
        core.addToQueue([track.toInput()])
        return queued(item, at: upNext.count, first: false)
    }

    /// `item` went into "Next in queue" at `index`: it's given that place, rather than the
    /// first copy of its song, so the same song queued twice, or already in "Next from",
    /// keeps each copy its own entry.
    private func queued(_ item: QueueItem, at index: Int?, first: Bool) -> QueueItem.ID? {
        if currentItem == nil && core.next() {
            sync(fresh: [item], freshFirst: first)
            startCurrentTrack()
        } else if let index {
            sync(placed: (item, index))
            recomputeTransitionPlan()
        } else {
            sync(fresh: [item], freshFirst: first)
            recomputeTransitionPlan()
        }
        return upNext.contains { $0.id == item.id } ? item.id : nil
    }

    /// Takes the entry `id` out of "Next in queue", if it's still there: only that one,
    /// not another copy of its song. False when it's gone (played, removed or cleared).
    @discardableResult
    public func unqueue(_ id: QueueItem.ID) -> Bool {
        guard let index = upNext.firstIndex(where: { $0.id == id }) else { return false }
        core.removeManual(index)
        sync(dropping: [id])
        recomputeTransitionPlan()
        return true
    }

    /// The entry `removed` names left its playlist: the songs queued from it no longer
    /// offer to take it out.
    public func forget(_ removed: PlaylistOrigin) {
        func forget(_ item: inout QueueItem) {
            if let o = item.origin, o.playlistId == removed.playlistId, o.entry.isTaken(by: removed.entry) {
                item.origin = nil
            }
        }
        for key in known.keys { forget(&known[key]!) }
        if currentItem != nil { forget(&currentItem!) }
        for i in upNext.indices { forget(&upNext[i]) }
        for i in nextFrom.indices { forget(&nextFrom[i]) }
    }

    /// Keeps what the queue model doesn't of `items`: their records and entries.
    private func remember(_ items: [QueueItem]) {
        for item in items { known[item.track.video_id] = item }
    }

    /// Reads the queue back from the model. Each song keeps the entry it had (its id, so
    /// lists animate, and the playlist entry it's from); `fresh` are the ones just given,
    /// matched after those (before, when they went in at the top: `freshFirst`). The song
    /// playing, still playing, keeps its own whatever went in: Play next on it queues a copy.
    /// `moved`: the queue moved on (or back) to another song, even another copy of this one.
    /// `placed` went into "Next in queue" at that index; `entering` is the entry now playing
    /// (picked from what's next); `dropping` just left. `arranged` is "Next in queue" as it
    /// was just reordered: each entry keeps its own place, even beside another copy of its song.
    private func sync(fresh: [QueueItem] = [], freshFirst: Bool = false, moved: Bool = false, backwards: Bool = false,
                      placed: (item: QueueItem, index: Int)? = nil, entering: QueueItem? = nil,
                      dropping: Set<QueueItem.ID> = [], arranged: [QueueItem]? = nil) {
        guard let snapshot = core.snapshot else { return }
        let kept = arranged.flatMap { $0.map(\.track.video_id) == snapshot.manual.map(\.video_id) ? $0 : nil }
        let keptIds = Set((kept ?? []).map(\.id))
        let stays = moved ? nil : currentItem.flatMap { $0.track.video_id == snapshot.current?.video_id ? $0 : nil }
        // The song moving out of playing goes last, going forwards: a queued copy of it moving
        // in takes the copy's own entry, not the one playing before. Going back, it's put at
        // the top of what's next, so it goes first.
        let leaving = stays == nil ? [currentItem].compactMap { $0 } : []
        let held = (backwards ? leaving + upNext + nextFrom : upNext + nextFrom + leaving)
            .filter { !dropping.contains($0.id) && $0.id != entering?.id && !keptIds.contains($0.id) }
        var pool = Dictionary(grouping: freshFirst ? fresh + held : held + fresh, by: \.track.video_id)
        func item(_ track: TrackInputDTO) -> QueueItem {
            if let first = pool[track.video_id]?.first {
                pool[track.video_id]?.removeFirst()
                return first
            }
            return QueueItem(record(track), from: known[track.video_id]?.origin)
        }
        let prevItem = currentItem
        if stays == nil { movedBack = backwards }
        currentItem = stays ?? entering.flatMap { $0.track.video_id == snapshot.current?.video_id ? $0 : nil }
            ?? snapshot.current.map(item)
        if let prevItem, prevItem.track.video_id != currentItem?.track.video_id,
           history.last?.track.video_id != prevItem.track.video_id {
            history.append(prevItem)
            if history.count > 50 { history.removeFirst(history.count - 50) }
        }
        upNext = kept ?? snapshot.manual.enumerated().map { i, track in
            if let placed, placed.index == i, placed.item.track.video_id == track.video_id { return placed.item }
            return item(track)
        }
        nextFrom = snapshot.auto.map(item)
        contextName = snapshot.context_name.flatMap { $0.isEmpty ? nil : $0 }
        contextPlaylistId = snapshot.context.flatMap { ["playlist", "liked"].contains($0.kind) ? $0.id : nil }
        shuffleEnabled = snapshot.shuffle
        upcomingTrack = core.peekNext.map(record)
    }

    /// The library's record of a song the model holds.
    private func record(_ track: TrackInputDTO) -> TrackRecordDTO {
        known[track.video_id]?.track ?? store?.tracks.first { $0.video_id == track.video_id } ?? TrackRecordDTO(queued: track)
    }

    #if DEBUG
    /// Screenshot runs: `items` from `context` with the one at `index` showing, `queued` in
    /// "Next in queue", nothing playing; `history` as the songs played before it, oldest first.
    public func showDemoQueue(_ items: [QueueItem], at index: Int, context: QueueContextDTO, queued: [QueueItem] = [],
                              history: [QueueItem] = []) {
        guard !items.isEmpty else { return }
        remember(items + queued)
        core.playNow(context, items.map { $0.track.toInput() }, at: min(max(0, index), items.count - 1))
        core.addToQueue(queued.map { $0.track.toInput() })
        sync(fresh: items + queued)
        self.history = history
        durationSecs = Double(currentTrack?.duration_secs ?? 200)
        positionSecs = 83
        recomputeTransitionPlan()
    }

    /// Screenshot runs: starts the song showing.
    public func startDemoSong() {
        startCurrentTrack()
    }
    #endif

    /// Empties "Next in queue"; the song playing and "Next from" stay.
    public func clearManual() {
        core.clearManual()
        sync()
        recomputeTransitionPlan()
    }

    /// Takes the song at `index` out of "Next in queue": that entry, so another copy of its
    /// song keeps its own.
    public func remove(queued index: Int) {
        guard upNext.indices.contains(index) else { return }
        unqueue(upNext[index].id)
    }

    /// Moves the song at `from` in "Next in queue" to `to`, its place once moved, so it plays
    /// in that turn: that entry, so another copy of its song keeps its own place (and Undo of
    /// a swipe still takes out the entry it made).
    public func move(queued from: Int, to: Int) {
        guard upNext.indices.contains(from), upNext.indices.contains(to), from != to else { return }
        var order = upNext
        order.insert(order.remove(at: from), at: to)
        guard core.moveManual(from, to) else { return }
        sync(arranged: order)
        recomputeTransitionPlan()
    }

    /// Takes the song at `index` out of "Next from".
    public func remove(nextFrom index: Int) {
        guard nextFrom.indices.contains(index) else { return }
        core.removeAuto(index)
        sync()
        recomputeTransitionPlan()
    }

    /// Plays the song at `index` in "Next in queue", the ones before it dropped.
    public func jump(toQueued index: Int) {
        guard upNext.indices.contains(index) else { return }
        let (entering, skipped) = (upNext[index], Set(upNext[..<index].map(\.id)))
        guard core.jumpToManual(index) else { return }
        sync(moved: true, entering: entering, dropping: skipped)
        startCurrentTrack()
    }

    /// Plays the song at `index` in "Next from", the ones before it dropped; "Next in
    /// queue" stays.
    public func jump(toNextFrom index: Int) {
        guard nextFrom.indices.contains(index) else { return }
        let (entering, skipped) = (nextFrom[index], Set(nextFrom[..<index].map(\.id)))
        guard core.jumpToAuto(index) else { return }
        sync(moved: true, entering: entering, dropping: skipped)
        startCurrentTrack()
    }

    public func cycleRepeat() {
        repeatMode = repeatMode.next
        let mode: UInt8 = switch repeatMode {
        case .off: 0
        case .all: 1
        case .one: 2
        }
        core.setRepeat(mode)
        // Repeat changes what we'll play next, not the queue's contents.
        upcomingTrack = core.peekNext.map(record)
        recomputeTransitionPlan()
    }

    /// Shuffle only reorders Next from (or drops unplayed recommendations).
    /// Match duplicates in queue order, retaining each entry's ID and origin.
    private func setShuffle(_ enabled: Bool) {
        core.setShuffle(enabled)
        defer { recomputeTransitionPlan() }
        guard let ids = core.autoIDs else { return sync() }
        var pool = Dictionary(grouping: nextFrom.indices.reversed()) { nextFrom[$0].track.video_id }
        var ordered: [QueueItem] = []
        ordered.reserveCapacity(ids.count)
        for id in ids {
            guard let index = pool[id]?.popLast() else { return sync() }
            ordered.append(nextFrom[index])
        }
        nextFrom = ordered
        shuffleEnabled = enabled
        upcomingTrack = core.peekNext.map(record)
    }

    /// Spotify-style 3-state Shuffle cycle: Off -> Shuffle -> Smart Shuffle (YTM recommendations) -> Off.
    public func toggleShuffle() {
        switch shuffleMode {
        case .off:
            shuffleMode = .normal
            setShuffle(true)
        case .normal:
            shuffleMode = .smart
            if !shuffleEnabled { setShuffle(true) }
            client?.notice = "Smart Shuffle on — mixing in YouTube Music picks"
            weaveSmartShufflePicks()
        case .smart:
            smartShuffleTask?.cancel()
            isLoadingSmartPicks = false
            removeUnplayedSmartPicks()
            smartPickIds.removeAll()
            shuffleMode = .off
            setShuffle(false)
        }
    }

    public func isSmartPick(_ videoId: String) -> Bool {
        smartPickIds.contains(videoId)
    }

    private func removeUnplayedSmartPicks() {
        guard !smartPickIds.isEmpty else { return }
        for idx in nextFrom.indices.reversed() {
            if smartPickIds.contains(nextFrom[idx].track.video_id) {
                core.removeAuto(idx)
            }
        }
    }

    private func weaveSmartShufflePicks() {
        guard let client else { return }
        smartShuffleTask?.cancel()
        let playlistId = currentContext?.kind == .playlist ? currentContext?.id : nil
        let existingTracks = ([currentTrack].compactMap { $0 }) + upNext.map(\.track) + nextFrom.map(\.track)
        guard !existingTracks.isEmpty else { return }
        let excludingIds = Set(existingTracks.map(\.video_id))
        let excludingKeys = Set(existingTracks.map { "\($0.title.lowercased().trimmingCharacters(in: .whitespaces))|\($0.artist.lowercased().trimmingCharacters(in: .whitespaces))" })
        let token = playToken
        isLoadingSmartPicks = true

        smartShuffleTask = Task { [weak self] in
            guard let self else { return }
            let picks = await client.smartShufflePicks(
                seeds: existingTracks,
                playlistId: playlistId,
                excluding: excludingIds,
                excludingKeys: excludingKeys
            )
            guard !Task.isCancelled, self.shuffleMode == .smart else {
                self.isLoadingSmartPicks = false
                return
            }
            self.isLoadingSmartPicks = false
            guard !picks.isEmpty else { return }

            let freshItems = picks.map { QueueItem(TrackRecordDTO(queued: $0)) }
            self.remember(freshItems)

            let beforeCount = self.nextFrom.count
            let ctxId = self.currentContext?.id ?? ""
            guard self.core.appendToContext(ctxId, picks) else { return }
            self.sync(fresh: freshItems)
            let afterCount = self.nextFrom.count
            let addedCount = afterCount - beforeCount
            guard addedCount > 0 else { return }

            for p in picks { self.smartPickIds.insert(p.video_id) }

            // Interleave 1 Smart Shuffle pick after every 3 playlist tracks (Spotify 1:3 cadence)!
            var order: [Int] = []
            order.reserveCapacity(afterCount)
            var origIdx = 0
            var pickIdx = beforeCount
            var streak = 0
            while origIdx < beforeCount || pickIdx < afterCount {
                if streak >= 3 && pickIdx < afterCount {
                    order.append(pickIdx)
                    pickIdx += 1
                    streak = 0
                } else if origIdx < beforeCount {
                    order.append(origIdx)
                    origIdx += 1
                    streak += 1
                } else if pickIdx < afterCount {
                    order.append(pickIdx)
                    pickIdx += 1
                }
            }
            if order.count == afterCount {
                _ = self.core.reorderAuto(order)
                self.sync()
                if token == self.playToken {
                    self.recomputeTransitionPlan()
                }
            }
        }
    }

    public func togglePlayPause() {
        if isPlaying {
            pause()
        } else {
            resume()
        }
    }

    /// Holds: a fade into the next song stops (so it can't move on by itself), and a song
    /// still loading arrives paused.
    public func pause() {
        cancelActiveMix()
        fadingToken = nil
        // Capture rendering before AVPlayer switches to paused. If it hasn't rendered
        // yet but reached the carried position, preroll there instead.
        let needsPrime = isPlaying && carriedSeekToken == playToken && !carryFailed && !isPrimed
        if needsPrime && isRendering { primedToken = playToken }
        activePlayer?.pause()
        activePlayer?.volume = 1
        if attachedToken != playToken { heldToken = playToken }
        isPlaying = false
        if needsPrime, !isPrimed, let activePlayer { prime(activePlayer, token: playToken) }
        updateNowPlayingInfo()
    }

    public func resume() {
        guard currentTrack != nil, acquireAudio() else { return }
        if attachedToken != playToken || activePlayer == nil {
            if lookupToken == playToken {
                // Still loading: it plays when it arrives.
                heldToken = nil
                isPlaying = true
                updateNowPlayingInfo()
            } else {
                startCurrentTrack()
            }
            return
        }
        isPlaying = true
        // Ignore results from the paused attempt if another pause starts a new preroll.
        primeAttempt += 1
        priming = nil
        activePlayer?.cancelPendingPrerolls()
        // Mid-way to a carried-over start, it plays once there.
        if seekingToken != playToken { activePlayer?.play() }
        updateNowPlayingInfo()
    }

    public func seek(to seconds: Double) {
        if carriedSeekToken == playToken || seekingToken == playToken {
            // A different seek can't establish readiness at the carried position.
            carryFailedToken = playToken
            primeAttempt += 1
            priming = nil
            activePlayer?.cancelPendingPrerolls()
        }
        let clamped = max(0, seconds)
        // Scrubbing cancels any in-progress dual-deck overlap cleanly and re-arms the upcoming mix.
        if isMixing || fadingToken != nil {
            cancelActiveMix()
        }
        // Mix now was for where the song was.
        if mixNowPending != nil {
            mixNowPending = nil
            recomputeTransitionPlan()
        }
        if durationSecs > 0 {
            let remaining = durationSecs - clamped
            let naturalWindow = autoMixDurationSecs(out: currentTrack, inn: upcomingTrack)
            if remaining < naturalWindow && remaining >= 3.5 {
                // Scrubbed past the natural mix-out point: give 1s to settle, then run a shortened smooth mix!
                scrubMixReadyAt = Date().addingTimeInterval(1.0)
            } else {
                scrubMixReadyAt = nil
            }
        }
        seekSuppressUntil = Date().addingTimeInterval(0.75)
        clock.positionSecs = clamped
        let target = CMTime(seconds: clamped, preferredTimescale: 600)
        let tol = CMTime(seconds: 0.15, preferredTimescale: 600)
        activePlayer?.seek(to: target, toleranceBefore: tol, toleranceAfter: tol) { [weak self] finished in
            Task { @MainActor [weak self] in
                guard let self, finished else { return }
                self.seekSuppressUntil = .distantPast
            }
        }
        updateNowPlayingInfo()
    }

    public func next(manual: Bool = true) {
        guard currentItem != nil else { return }
        cancelActiveMix()
        if manual, let cur = currentTrack, positionSecs >= 2, durationSecs > 0, positionSecs < durationSecs * 0.5 {
            store?.recordSkip(cur.toInput())
        }
        if core.next() {
            sync(moved: true)
            startCurrentTrack()
        } else {
            pause()
        }
    }

    /// Play `token` reached its end, or faded out: again when repeating it, else the
    /// next. One the queue has moved on from by then is left alone.
    private func playEnded(_ token: Int) {
        guard token == playToken, PlaybackSession.shared.owner == .music else { return }
        // The real end outranks the fade clock. A rounded duration or a late
        // preroll can leave that clock stopped before the mix completes.
        if fadingToken == token, let deck = incomingDeck,
           deck.player.timeControlStatus == .playing, deck.videoID == upcomingTrack?.video_id,
           repeatMode != .one {
            mixTask?.cancel()
            promoteIncomingDeck(incoming: deck.player, outgoing: activePlayer, oldToken: token)
            return
        }
        // Still preparing? Advance normally instead of waiting on a silent deck.
        creditListenLaterIfNeeded(token: token, finished: true)
        if repeatMode == .one {
            // Playing it again is a new playback.
            playbackInstance += 1
            fadingToken = nil
            activePlayer?.volume = 1
            seek(to: 0)
            resume()
        } else {
            next(manual: false)
        }
    }

    /// Back to the start of the song, or within its first seconds, to the one before.
    public func previous() {
        guard currentItem != nil else { return }
        if positionSecs > 3 {
            seek(to: 0)
            return
        }
        if core.previous() {
            sync(moved: true, backwards: true)
            startCurrentTrack()
        }
    }

    /// Puts "Next from" in a harmonic order for mixing; "Next in queue" stays as queued.
    public func reorderQueueForDjMix() {
        guard let store, let current = currentTrack, nextFrom.count >= 2 else { return }
        let ordered = store.orderForDjMix([current] + nextFrom.map(\.track)).filter { $0.video_id != current.video_id }
        // Back to positions in "Next from"; any the order left out go last.
        var waiting = Dictionary(grouping: nextFrom.indices, by: { nextFrom[$0].track.video_id })
        var order: [Int] = []
        for track in ordered {
            if let i = waiting[track.video_id]?.first {
                waiting[track.video_id]?.removeFirst()
                order.append(i)
            }
        }
        let placed = Set(order)
        order += nextFrom.indices.filter { !placed.contains($0) }
        guard core.reorderAuto(order) else { return }
        sync()
        recomputeTransitionPlan()
    }

    /// The next song mixes in: there is one, and it isn't this song again.
    private var mixesIntoNext: Bool {
        guard let current = currentTrack, let upcoming = upcomingTrack, repeatMode != .one else { return false }
        return upcoming.video_id != current.video_id
    }

    public func recomputeTransitionPlan() {
        guard djMixEnabled, let store, mixesIntoNext, let current = currentTrack, let upcoming = upcomingTrack else {
            activeTransitionPlan = nil
            mixNowPending = nil
            return
        }
        // Mix now's plan stands while it's for these two songs.
        if let pending = mixNowPending {
            if pending.out == current.video_id, pending.inn == upcoming.video_id, activeTransitionPlan != nil { return }
            mixNowPending = nil
        }
        // Always use Rust ytm-core's v3 candidate-search Auto optimizer when DJ mix is enabled.
        activeTransitionPlan = store.planDjTransition(
            outgoingId: current.video_id,
            incomingId: upcoming.video_id,
            preset: .auto,
            baseCrossfadeMs: 8_000
        )
    }

    /// Stream an ENTIRE local audio file in 65,536-frame chunks (~2 MB peak RAM) into Rust ytm-core's
    /// v3 DJ analyzer so iPhone gets complete phrase boundaries, outro/intro cues, per-bar chroma, and kick grids.
    public func analyzeLocalFile(url: URL, videoId: String) {
        guard let store else { return }
        Task.detached(priority: .utility) {
            guard let file = try? AVAudioFile(forReading: url) else { return }
            let format = file.processingFormat
            let rate = UInt32(format.sampleRate)
            guard rate >= 8_000, file.length > Int64(rate * 8) else { return }
            let chunkFrames: AVAudioFrameCount = 65_536
            guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: chunkFrames),
                  let analyzer = store.beginStreamingAnalysis(sampleRate: rate, expectedSamples: Int(file.length))
            else { return }

            let chCount = max(1, Int(format.channelCount))
            var mono = [Float](repeating: 0, count: Int(chunkFrames))
            while file.framePosition < file.length {
                buffer.frameLength = 0
                do {
                    try file.read(into: buffer, frameCount: chunkFrames)
                } catch {
                    break
                }
                let frames = Int(buffer.frameLength)
                if frames == 0 { break }
                guard let chData = buffer.floatChannelData else { break }
                if chCount == 1 {
                    let src = chData[0]
                    for i in 0..<frames { mono[i] = src[i] }
                } else {
                    let inv = 1.0 / Float(chCount)
                    for i in 0..<frames {
                        var sum: Float = 0
                        for c in 0..<chCount { sum += chData[c][i] }
                        mono[i] = sum * inv
                    }
                }
                store.pushStreamingAnalysis(analyzer, monoSamples: mono, count: frames)
            }
            _ = await store.finalizeStreamingAnalysis(analyzer: analyzer, videoId: videoId)
            await MainActor.run { [weak self] in
                self?.recomputeTransitionPlan()
            }
        }
    }

    private func startCurrentTrack() {
        guard let track = currentTrack else { return }
        guard acquireAudio() else {
            // The song picked shows, paused, with why; play starts it then. What played
            // before stops, and its reports no longer count.
            fadingToken = nil
            activePlayer?.pause()
            playToken += 1
            isPlaying = false
            positionSecs = 0
            durationSecs = Double(track.duration_secs ?? 0)
            return
        }
        cancelActiveMix()
        playToken += 1
        playbackInstance += 1
        let token = playToken
        fadingToken = nil
        scrubMixReadyAt = nil
        playbackError = nil
        heldToken = carriedStart?.paused == true ? token : nil
        seekingToken = nil
        priming = nil
        startOffset = carriedStart.map { (token, $0.seconds) }
        carriedStart = nil
        store?.recordPlay(track.toInput())
        recomputeTransitionPlan()
        positionSecs = startOffset?.seconds ?? 0
        durationSecs = Double(track.duration_secs ?? 0)
        isPlaying = heldToken != token
        updateNowPlayingInfo()

        if let obs = timeObserver {
            activePlayer?.removeTimeObserver(obs)
            timeObserver = nil
        }
        if let obs = endObserver {
            NotificationCenter.default.removeObserver(obs)
            endObserver = nil
        }

        // Support local imported files (file:// in video_id) and offline downloaded audio files first.
        if track.video_id.hasPrefix("file://"), let fileURL = URL(string: track.video_id) {
            if track.bpm == nil {
                analyzeLocalFile(url: fileURL, videoId: track.video_id)
            }
            attachAndPlay(url: fileURL, token: token)
            return
        }
        if let offlineURL = OfflineDownloadManager.shared.localFileURL(for: track.video_id) {
            let size = (try? FileManager.default.attributesOfItem(atPath: offlineURL.path)[.size] as? Int64) ?? 0
            if size >= 16_384 {
                playbackError = nil
                attachAndPlay(url: offlineURL, token: token)
                return
            } else {
                OfflineDownloadManager.shared.removeDownload(videoId: track.video_id)
            }
        }

        lookupToken = token
        Task {
            guard let client else { return }
            do {
                let streamURL = try await client.streamURL(videoId: track.video_id)
                guard token == playToken else { return }
                playbackError = nil
                attachAndPlay(url: streamURL, token: token)
            } catch {
                guard token == playToken else { return }
                lookupToken = nil
                // Shown under the song's title, which it needn't repeat.
                playbackError = Self.problem(loading: error)
                isPlaying = false
                updateNowPlayingInfo()
            }
        }
    }

    private func attachAndPlay(url: URL, token: Int) {
        let item: AVPlayerItem
        if url.isFileURL {
            item = AVPlayerItem(url: url)
        } else {
            let asset = AVURLAsset(url: url, options: [
                "AVURLAssetHTTPHeaderFieldsKey": [
                    "User-Agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36"
                ]
            ])
            item = AVPlayerItem(asset: asset)
        }
        let player = AVPlayer(playerItem: item)
        activePlayer?.pause()
        activePlayer = player
        attachedToken = token
        lookupToken = nil
        let start = startOffset?.token == token ? startOffset : nil
        startOffset = nil
        // Whatever was asked last, a Resume while it loaded included.
        let held = heldToken == token
        heldToken = nil
        isPlaying = !held
        seekReadyObs = nil
        if let start {
            // Wait until AVPlayerItem reaches .readyToPlay before seeking so remote HTTPS streams
            // never fail with finished=false on unloaded headers; use a 2s tolerance for fast seeks.
            seekingToken = token
            positionSecs = start.seconds
            let performCarriedSeek = { [weak self, weak player] in
                guard let self, let player, token == self.playToken, self.seekingToken == token else { return }
                let target = CMTime(seconds: max(0, start.seconds), preferredTimescale: 600)
                let tol = CMTime(seconds: 2.0, preferredTimescale: 600)
                player.seek(to: target, toleranceBefore: tol, toleranceAfter: tol) { [weak self] finished in
                    Task { @MainActor [weak self] in
                        guard let self, token == self.playToken else { return }
                        self.seekingToken = nil
                        let at = player.currentTime().seconds
                        if !finished || !at.isFinite || abs(at - start.seconds) > 5 {
                            self.carryFailedToken = token
                            self.isPlaying = false
                        } else if !self.carryFailed {
                            self.carriedSeekToken = token
                            if self.isPlaying { player.play() }
                            else { self.prime(player, token: token) }
                        }
                        self.updateNowPlayingInfo()
                    }
                }
            }
            if item.status == .readyToPlay {
                performCarriedSeek()
            } else {
                seekReadyObs = item.observe(\.status, options: [.new]) { [weak self] observed, _ in
                    Task { @MainActor [weak self] in
                        guard let self, token == self.playToken else { return }
                        switch observed.status {
                        case .readyToPlay:
                            self.seekReadyObs = nil
                            performCarriedSeek()
                        case .failed:
                            self.seekReadyObs = nil
                            self.seekingToken = nil
                            self.carryFailedToken = token
                            self.isPlaying = false
                        default:
                            break
                        }
                    }
                }
            }
        } else if !held {
            player.play()
        }
        observePlayback(player, token: token)
    }

    private func observePlayback(_ player: AVPlayer, token: Int) {
        guard let item = player.currentItem else { return }
        updateNowPlayingInfo()
        endObserver = NotificationCenter.default.addObserver(forName: .AVPlayerItemDidPlayToEndTime, object: item, queue: .main) { [weak self] _ in
            Task { @MainActor [weak self] in self?.playEnded(token) }
        }
        // Don't let iOS extrapolate a running clock while the player is waiting.
        playbackStatusObserver = player.observe(\.timeControlStatus, options: [.new]) { [weak self] _, _ in
            Task { @MainActor [weak self] in
                guard let self, token == self.playToken else { return }
                self.updateNowPlayingInfo()
            }
        }

        let interval = CMTime(seconds: 0.25, preferredTimescale: 600)
        timeObserver = player.addPeriodicTimeObserver(forInterval: interval, queue: .main) { [weak self] time in
            Task { @MainActor [weak self] in
                // Not mid-way to a carried-over start or user scrub seek.
                guard let self, token == self.playToken, self.seekingToken != token, Date() >= self.seekSuppressUntil else { return }
                self.positionSecs = time.seconds.isFinite ? time.seconds : 0
                if let dur = player.currentItem?.duration.seconds, dur.isFinite, dur > 0 {
                    self.durationSecs = dur
                    self.checkDjTransition(remaining: dur - self.positionSecs, token: token)
                }
                if self.isPlaying {
                    self.creditListenLaterIfNeeded(token: token, finished: false)
                }
                let now = Date()
                if now.timeIntervalSince(self.lastNowPlayingTick) >= 5.0 {
                    self.updateNowPlayingInfo()
                }
            }
        }
    }

    /// Gets play `token`, paused where it was moved to, ready to sound at once: its audio
    /// there decoded, not just the item loaded.
    private func prime(_ player: AVPlayer, token: Int) {
        primeAttempt += 1
        let attempt = primeAttempt
        priming = player.currentItem?.observe(\.status, options: [.initial, .new]) { [weak self] item, _ in
            Task { @MainActor [weak self] in
                guard let self, token == self.playToken, attempt == self.primeAttempt,
                      self.priming != nil, item.status != .unknown else { return }
                self.priming = nil
                guard item.status == .readyToPlay else { return }
                // Played meanwhile: playing is its own proof.
                guard !self.isPlaying, player.rate == 0 else { return }
                player.preroll(atRate: 1) { [weak self] done in
                    Task { @MainActor [weak self] in
                        guard let self, token == self.playToken, attempt == self.primeAttempt else { return }
                        if done {
                            self.primedToken = token
                        } else if !self.isPlaying {
                            // Interrupted while still paused (by a seek): not there.
                            self.carryFailedToken = token
                        }
                        self.objectWillChange.send()
                    }
                }
            }
        }
    }

    private func creditListenLaterIfNeeded(token: Int, finished: Bool) {
        guard listenLaterCreditedToken != token, let track = currentTrack else { return }
        if YtmCoreStore.meetsListenThreshold(position: positionSecs, duration: durationSecs, finished: finished) {
            listenLaterCreditedToken = token
            store?.markListenLaterHeard(videoId: track.video_id)
        }
    }

    /// Stop any in-progress dual-deck overlap cleanly and restore full volume on the active deck.
    public func cancelActiveMix() {
        mixTask?.cancel()
        mixTask = nil
        incomingDeck?.player.cancelPendingPrerolls()
        incomingDeck?.player.pause()
        incomingDeck = nil
        activePlayer?.volume = 1.0
        if let player = activePlayer, player.rate > 0 { player.rate = isPlaying ? 1 : 0 }
        fadingToken = nil
        isMixing = false
        mixProgress = 0
    }

    /// Pick the cleanest mix duration (in seconds) automatically for a track pair.
    private func autoMixDurationSecs(out: TrackRecordDTO?, inn: TrackRecordDTO?) -> Double {
        if !djAutoMode {
            return djPreset == .quickCut ? 3.5 : 8.5
        }
        if let a = out?.bpm, let b = inn?.bpm, a > 40, b > 40 {
            let ratio = bestBpmRatio(outBpm: Double(a), inBpm: Double(b))
            let gap = abs(ratio - 1.0)
            if gap <= 0.08 { return 10.0 }   // Beatmatched electronic groove
            if gap <= 0.16 { return 7.5 }    // Smooth phrase blend
            return 5.5                        // Clean short crossfade
        }
        return 8.0
    }

    private func bestBpmRatio(outBpm: Double, inBpm: Double) -> Double {
        guard outBpm > 40, inBpm > 40 else { return 1.0 }
        let candidates = [outBpm / inBpm, outBpm / (inBpm * 2.0), outBpm / (inBpm * 0.5)]
        return candidates.min(by: { abs($0 - 1.0) < abs($1 - 1.0) }) ?? 1.0
    }

    /// Resolve a playable URL (offline file first, then cached prefetch, else live YTM stream).
    private func resolvePlayableURL(for track: TrackRecordDTO) async throws -> URL {
        if track.video_id.hasPrefix("file://"), let fileURL = URL(string: track.video_id) {
            return fileURL
        }
        if let offlineURL = OfflineDownloadManager.shared.localFileURL(for: track.video_id) {
            let size = (try? FileManager.default.attributesOfItem(atPath: offlineURL.path)[.size] as? Int64) ?? 0
            if size >= 16_384 { return offlineURL }
        }
        if let hit = prefetchedNext, hit.videoId == track.video_id {
            return hit.url
        }
        guard let client else { throw YTMError.unplayable("Not signed in.") }
        let url = try await client.streamURL(videoId: track.video_id)
        prefetchedNext = (track.video_id, url)
        return url
    }

    private func prefetchUpcomingIfNeeded(_ next: TrackRecordDTO) {
        if prefetchedNext?.videoId == next.video_id || prefetchingVideoId == next.video_id { return }
        if OfflineDownloadManager.shared.localFileURL(for: next.video_id) != nil { return }
        prefetchingVideoId = next.video_id
        let vid = next.video_id
        Task { [weak self] in
            guard let self, let client = self.client else { return }
            if let url = try? await client.streamURL(videoId: vid) {
                self.prefetchedNext = (vid, url)
            }
            if self.prefetchingVideoId == vid { self.prefetchingVideoId = nil }
        }
    }

    private func makePlayerItem(url: URL) -> AVPlayerItem {
        let item: AVPlayerItem
        if url.isFileURL {
            item = AVPlayerItem(url: url)
        } else {
            let asset = AVURLAsset(url: url, options: [
                "AVURLAssetHTTPHeaderFieldsKey": [
                    "User-Agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36"
                ]
            ])
            item = AVPlayerItem(asset: asset)
        }
        item.audioTimePitchAlgorithm = .spectral
        return item
    }

    /// Trigger an immediate smooth Auto DJ mix right now from the current playback position
    /// into the next queued track (when the user taps "Mix Next").
    public func mixNow() {
        guard djMixEnabled, !isMixing, mixesIntoNext,
              let current = currentTrack, let next = upcomingTrack
        else { return }
        // A second tap while it waits for its point calls it off.
        if mixNowPending != nil {
            mixNowPending = nil
            recomputeTransitionPlan()
            return
        }
        if !isPlaying { resume() }
        // The first point from a few seconds on that suits both songs (a phrase turn, the
        // next song's best way in), with the next song resolved by then.
        prefetchUpcomingIfNeeded(next)
        if let plan = store?.planDjTransitionNow(
            outgoingId: current.video_id,
            incomingId: next.video_id,
            preset: .auto,
            fromMs: (positionSecs + 3.0) * 1000.0
        ) {
            activeTransitionPlan = plan
            mixNowPending = (current.video_id, next.video_id)
            return
        }
        // Not analyzed yet: a plain blend from here.
        let remaining = durationSecs > 0 ? max(0, durationSecs - positionSecs) : 60.0
        let blendSecs = max(3.5, min(8.0, remaining - 0.4))
        beginDualDeckMix(token: playToken, nextTrack: next, durationSecs: blendSecs)
    }

    private func checkDjTransition(remaining: Double, token: Int) {
        guard djMixEnabled, isPlaying, PlaybackSession.shared.owner == .music,
              fadingToken != token, !isMixing,
              mixesIntoNext, let next = upcomingTrack
        else { return }

        // Pre-resolve the upcoming song ~26s before the outro so the dual-deck blend starts with zero gap!
        if remaining <= 26.0 {
            prefetchUpcomingIfNeeded(next)
        }

        // If user just scrubbed late into the track, wait briefly (~1s) for the scrub to settle before launching the blend.
        if let readyAt = scrubMixReadyAt {
            guard Date() >= readyAt else { return }
            scrubMixReadyAt = nil
            let shortened = max(3.0, min(autoMixDurationSecs(out: currentTrack, inn: next), remaining - 0.6))
            if remaining >= 2.2 {
                beginDualDeckMix(token: token, nextTrack: next, durationSecs: shortened)
            }
            return
        }

        // Reserve the chosen phrase. Don't let the generic end-of-song window
        // start a fade while the planned transition is still waiting.
        if let plan = activeTransitionPlan, plan.mix_out_ms > 5_000, plan.len_ms >= 2_000 {
            let leadSecs = 1.6
            let targetOutSecs = plan.launchSeconds
            if positionSecs < targetOutSecs - leadSecs && targetOutSecs < durationSecs - 0.5 { return }
            if positionSecs >= targetOutSecs - leadSecs && remaining > 1.2 {
                let dur = plan.overlaps ? min(plan.len_ms / 1000.0, max(3.0, remaining - 0.3)) : 0.4
                beginDualDeckMix(token: token, nextTrack: next, durationSecs: dur)
                return
            }
        }

        let windowSecs = autoMixDurationSecs(out: currentTrack, inn: next)
        if remaining > 0.4, remaining <= windowSecs {
            beginDualDeckMix(token: token, nextTrack: next, durationSecs: min(windowSecs, max(3.0, remaining - 0.3)))
        }
    }

    /// Real dual-deck DJ transition driven by ytm-core's Auto plan:
    /// - Zero-tolerance seek to `plan.mix_in_ms` (exact downbeat/phrase start)
    /// - Preroll + hardware-clock `setRate(_:time:atHostTime:)` launch aligned to outgoing's next downbeat
    /// - Consistent `.spectral` pitch-preserving time-stretch across all tempo ratios
    /// - Audio-clock-driven gain/tempo automation (no open-loop `Task.sleep` drift!)
    /// - Crisp downbeat cut for non-overlapping Cut/EchoOut plans (never mid-beat!)
    private func beginDualDeckMix(token: Int, nextTrack: TrackRecordDTO, durationSecs fallbackDuration: Double) {
        guard fadingToken != token, !isMixing else { return }
        fadingToken = token
        isMixing = true
        mixNowPending = nil
        mixProgress = 0
        let outgoing = activePlayer
        let outTrack = currentTrack
        let plan = activeTransitionPlan
        let overlaps = plan?.overlaps ?? true
        // Beats that aren't lined up are only crossfaded, and briefly: with no EQ here to
        // keep two kicks apart, the less they're heard together the better.
        let matched = plan?.spec.beatmatch ?? true
        let crossfades = plan?.spec.volume == "FadeOutIn" || !matched
        let planned = plan.map { max(3.0, $0.len_ms / 1000.0) } ?? fallbackDuration
        let blendDuration = overlaps ? (matched ? planned : min(planned, 7.0)) : 0.25
        let startRatio: Float = {
            if let p = plan {
                if !p.overlaps { return 1.0 }
                return Float(p.ratio)
            }
            if let a = outTrack?.bpm, let b = nextTrack.bpm, a > 40, b > 40 {
                let r = bestBpmRatio(outBpm: Double(a), inBpm: Double(b))
                if abs(r - 1.0) <= 0.08 { return Float(r) }
            }
            return 1.0
        }()
        let useTempoRamp = plan?.tempo_ramp == true

        mixTask?.cancel()
        mixTask = Task { [weak self] in
            guard let self else { return }
            do {
                let url = try await self.resolvePlayableURL(for: nextTrack)
                guard !Task.isCancelled, token == self.playToken, self.fadingToken == token else { return }

                let item = self.makePlayerItem(url: url)
                let incoming = AVPlayer(playerItem: item)
                incoming.automaticallyWaitsToMinimizeStalling = false
                incoming.volume = 0.0
                self.incomingDeck = (incoming, nextTrack.video_id)

                // Wait until item reaches .readyToPlay (bounded 3s) so zero-tolerance seek + preroll succeed.
                let readyDeadline = Date().addingTimeInterval(3.0)
                while item.status == .unknown && Date() < readyDeadline {
                    guard !Task.isCancelled, token == self.playToken, self.fadingToken == token else {
                        incoming.pause()
                        return
                    }
                    try? await Task.sleep(nanoseconds: 25_000_000)
                }

                guard item.status == .readyToPlay else { throw URLError(.cannotDecodeContentData) }

                // Zero-tolerance seek to exact planned downbeat (`mix_in_ms`).
                let cueSec: Double = {
                    if let p = plan { return max(0, p.mix_in_ms / 1000.0) }
                    if let introMs = nextTrack.intro_cue_ms, introMs > 500, introMs < 30_000 { return Double(introMs) / 1000.0 }
                    return 0.0
                }()
                let cueTime = CMTime(seconds: cueSec, preferredTimescale: 44_100)
                guard await incoming.seek(to: cueTime, toleranceBefore: .zero, toleranceAfter: .zero) else {
                    throw URLError(.cancelled)
                }

                guard !Task.isCancelled, token == self.playToken, self.fadingToken == token else {
                    incoming.pause()
                    return
                }

                // Preroll incoming decoder buffers so launch happens with minimal audio-pipeline jitter.
                let primed = await withCheckedContinuation { (cont: CheckedContinuation<Bool, Never>) in
                    incoming.preroll(atRate: startRatio) { ok in
                        cont.resume(returning: ok)
                    }
                }
                guard primed else { throw URLError(.cannotLoadFromNetwork) }

                guard !Task.isCancelled, token == self.playToken, self.fadingToken == token else {
                    incoming.pause()
                    return
                }

                let outNow = outgoing?.currentTime().seconds ?? self.positionSecs
                let targetOutSec = DjMixTiming.launch(
                    now: outNow, cue: plan?.launchSeconds ?? outNow,
                    bar: (plan?.out_beat_ms ?? 0) * 0.004, end: self.durationSecs
                )
                let delaySec = max(0.06, targetOutSec - outNow)
                let hostClock = CMClockGetHostTimeClock()
                let nowHost = CMClockGetTime(hostClock)
                let launchHost = CMTimeAdd(nowHost, CMTime(seconds: delaySec, preferredTimescale: 1_000_000))
                incoming.setRate(startRatio, time: cueTime, atHostTime: launchHost)

                // Wait cleanly until the hardware-scheduled launch instant arrives.
                if delaySec > 0.02 {
                    try? await Task.sleep(nanoseconds: UInt64(delaySec * 1_000_000_000))
                }
                // A late task wake must not move the downbeat relative to the
                // hardware-scheduled start.
                let mixStartOutSec = targetOutSec
                let effectiveDuration = max(0.20, min(blendDuration, self.durationSecs - mixStartOutSec - 0.15))

                // Read the media clock each tick so late wakes don't accumulate.
                while true {
                    // The end observer may already have promoted this deck.
                    // Cancellation owns cleanup; a late tick must not pause it.
                    guard !Task.isCancelled, token == self.playToken, self.fadingToken == token else { return }
                    let curOut = outgoing?.currentTime().seconds ?? (mixStartOutSec + effectiveDuration)
                    let elapsed = max(0.0, curOut - mixStartOutSec)
                    // The outgoing clock can stop before a late preroll finishes.
                    let ended = self.durationSecs > 0 && curOut >= self.durationSecs - 0.05
                    let p = ended ? 1.0 : min(1.0, elapsed / effectiveDuration)
                    self.mixProgress = p

                    if !overlaps || crossfades {
                        // One song down as the other comes up, at even loudness.
                        incoming.volume = max(0, min(1, Float(sin(p * .pi / 2.0))))
                        outgoing?.volume = max(0, min(1, Float(cos(p * .pi / 2.0))))
                    } else {
                        // Club overlap curve: incoming rises smoothly over first 25%, both groove, outgoing leaves over last 25%.
                        let inPhase = min(1.0, p / 0.25)
                        let outPhase = max(0.0, (p - 0.75) / 0.25)
                        let go = Float(cos(outPhase * .pi / 2.0))
                        let gi = Float(sin(inPhase * .pi / 2.0))
                        let norm = max(1.0, sqrt(go * go + gi * gi))
                        incoming.volume = max(0, min(1, gi / norm))
                        outgoing?.volume = max(0, min(1, go / norm))
                    }

                    if overlaps && startRatio != 1 {
                        let rates = DjMixTiming.rates(ratio: startRatio, progress: p, ramp: useTempoRamp)
                        if let outgoing, outgoing.rate > 0, outgoing.rate != rates.outgoing { outgoing.rate = rates.outgoing }
                        if incoming.rate > 0, incoming.rate != rates.incoming { incoming.rate = rates.incoming }
                    }

                    // A drop: the outgoing song is out over the beat before it, and the
                    // next one all there, rather than the two fading past each other.
                    if overlaps, let drop = plan?.dropPoint, let bars = plan?.spec.bars, bars > 0 {
                        let beat = 1.0 / (Double(bars) * 4.0)
                        let s = Float(max(0.0, min(1.0, (p - (drop - beat)) / beat)))
                        if s > 0 {
                            outgoing?.volume = (outgoing?.volume ?? 0) * (1 - s)
                            incoming.volume += (1 - incoming.volume) * s
                        }
                    }

                    if p >= 1.0 { break }
                    try? await Task.sleep(nanoseconds: 30_000_000)
                }

                guard !Task.isCancelled, token == self.playToken, self.fadingToken == token else { return }
                self.promoteIncomingDeck(incoming: incoming, outgoing: outgoing, oldToken: token)
            } catch {
                guard !Task.isCancelled, token == self.playToken, self.fadingToken == token else { return }
                let ended = self.durationSecs > 0 && (outgoing?.currentTime().seconds ?? 0) >= self.durationSecs - 0.05
                self.cancelActiveMix()
                if ended { self.playEnded(token) }
            }
        }
    }

    /// Seamlessly swaps the already-playing `incoming` deck into `activePlayer` and advances the queue.
    private func promoteIncomingDeck(incoming: AVPlayer, outgoing: AVPlayer?, oldToken: Int) {
        creditListenLaterIfNeeded(token: oldToken, finished: true)

        if let obs = timeObserver {
            outgoing?.removeTimeObserver(obs)
            timeObserver = nil
        }
        if let obs = endObserver {
            NotificationCenter.default.removeObserver(obs)
            endObserver = nil
        }
        outgoing?.pause()

        incoming.volume = 1.0
        incomingDeck = nil
        isMixing = false
        mixProgress = 0
        fadingToken = nil
        mixTask = nil

        guard core.next() else {
            incoming.pause()
            pause()
            return
        }
        sync(moved: true)
        playToken += 1
        playbackInstance += 1
        let newToken = playToken
        activePlayer = incoming
        attachedToken = newToken
        lookupToken = nil
        playbackError = nil
        scrubMixReadyAt = nil
        isPlaying = true

        if let track = currentTrack {
            store?.recordPlay(track.toInput())
            durationSecs = Double(track.duration_secs ?? 0)
        }
        recomputeTransitionPlan()
        if let secs = incoming.currentTime().seconds.isFinite ? incoming.currentTime().seconds : nil {
            positionSecs = max(0, secs)
        }
        observePlayback(incoming, token: newToken)
    }

    private func updateNowPlayingInfo() {
        guard PlaybackSession.shared.owner == .music, let track = currentTrack else { return }
        var info: [String: Any] = [
            MPMediaItemPropertyTitle: track.title,
            MPMediaItemPropertyArtist: track.artist,
            MPNowPlayingInfoPropertyElapsedPlaybackTime: positionSecs,
            MPMediaItemPropertyPlaybackDuration: durationSecs,
            MPNowPlayingInfoPropertyPlaybackRate: isPlaying && isRendering ? Double(activePlayer?.rate ?? 0) : 0.0,
        ]
        if !track.video_id.hasPrefix("file://") {
            info[MPNowPlayingInfoPropertyExternalContentIdentifier] = track.video_id
        }
        if let album = track.album {
            info[MPMediaItemPropertyAlbumTitle] = album
        }
        if let url = track.art_url {
            if lockScreenArt?.url == url {
                info[MPMediaItemPropertyArtwork] = lockScreenArt?.art
            } else {
                loadLockScreenArt(url)
            }
        }
        lastNowPlayingTick = Date()
        MPNowPlayingInfoCenter.default().nowPlayingInfo = info
    }

    private func loadLockScreenArt(_ url: String) {
        guard lockScreenArtLoading != url, let big = Artwork.url(url, px: 600) else { return }
        lockScreenArtLoading = url
        Task {
            let image = await ArtworkLoader.shared.image(big)
            if lockScreenArtLoading == url { lockScreenArtLoading = nil }
            guard let image, currentTrack?.art_url == url else { return }
            lockScreenArt = (url, MPMediaItemArtwork(boundsSize: image.size) { _ in image })
            updateNowPlayingInfo()
        }
    }
}
