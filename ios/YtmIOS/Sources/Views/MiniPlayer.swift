import SwiftUI

/// What the player shows: a song from the queue, a radio station, or the paired Mac's
/// playback.
enum Playing: Equatable {
    /// The song, with why it can't play when it can't.
    case song(TrackRecordDTO, problem: String?)
    /// The station, with what's on or that it's connecting, or why its stream isn't playing.
    case radio(RadioStation, line: String?, problem: String?)
    /// The Mac's song or station, while the Mac is the player.
    case remote(HandoffState)

    /// The Mac while it's the player; else the radio while it has playback, or while
    /// there's no song to show instead.
    @MainActor
    static func current(_ player: DjAudioEngine, _ radio: RadioModel, _ handoff: HandoffModel) -> Playing? {
        if handoff.remoteIsThePlayer, let remote = handoff.remote {
            return .remote(remote)
        }
        if radio.isThePlayer(over: player), let station = radio.currentStation {
            let problem = radio.streamProblem
            return .radio(station, line: problem == nil ? radio.onAirLine : nil, problem: problem)
        }
        return player.currentTrack.map { .song($0, problem: player.playbackError) }
    }

    var title: String {
        switch self {
        case let .song(track, _): track.title
        case let .radio(station, line, _): line ?? station.name
        case let .remote(state): state.title
        }
    }

    var subtitle: String {
        switch self {
        case let .song(track, _): track.artist
        case let .radio(station, line, _): line == nil ? station.about : station.name
        case let .remote(state): state.playing ? String(localized: "Playing on Mac") : String(localized: "Paused on Mac")
        }
    }

    /// Why it isn't playing: shown in place of the subtitle, so a failure is never silent.
    var problem: String? {
        switch self {
        case let .song(_, problem), let .radio(_, _, problem): problem
        case .remote: nil
        }
    }
}

/// The song's cover, or the station's art: the picture of the show on, else its tile.
struct PlayingArt: View {
    @EnvironmentObject private var radio: RadioModel
    let playing: Playing
    let size: CGFloat
    let corner: CGFloat

    var body: some View {
        switch playing {
        case let .song(track, _):
            ArtworkView(url: track.art_url, placeholder: track.is_upload ? "arrow.up.circle.fill" : "music.note", size: size, corner: corner)
        case let .radio(station, _, problem):
            StationArt(name: station.name, logo: station.logo, image: problem == nil ? radio.heardShow?.image : nil, size: size)
        case let .remote(state):
            RemoteArtwork(state: state, size: size, corner: corner)
        }
    }
}

/// Play/pause and a second button, for whichever is playing: the next song, or on the
/// radio "What's this song?". A station whose stream gave up with nothing left to play
/// has Retry in place of play/pause, so one tap reconnects. The Mac's playback is paused
/// or resumed there, and moves on to its next song there.
@MainActor
struct PlayerActions {
    let toggleSymbol: String
    let toggleLabel: LocalizedStringResource
    let toggle: () -> Void
    let second: () -> Void
    let secondSymbol: String
    let secondLabel: LocalizedStringResource
    let canSecond: Bool
    /// The second button's work is under way.
    var secondBusy = false
    /// The second button is a switch, and on: "What's this song?".
    var secondOn = false

    init(_ playing: Playing, player: DjAudioEngine, radio: RadioModel, handoff: HandoffModel) {
        switch playing {
        case .song:
            toggleSymbol = player.isPlaying ? "pause.fill" : "play.fill"
            toggleLabel = player.isPlaying ? "Pause" : "Play"
            toggle = player.togglePlayPause
            second = { player.next(manual: true) }
            secondSymbol = "forward.fill"
            secondLabel = "Next"
            canSecond = true
        case .radio:
            toggleSymbol = radio.playPauseIcon
            toggleLabel = radio.playPauseLabel
            toggle = radio.playPause
            second = { radio.setCapturing(!radio.capturing) }
            secondSymbol = radio.capturing ? "waveform" : "shazam.logo"
            secondLabel = "What's this song?"
            canSecond = true
            secondOn = radio.capturing
            secondBusy = radio.capturing && radio.isAsking
        case let .remote(state):
            toggleSymbol = state.playing ? "pause.fill" : "play.fill"
            toggleLabel = state.playing ? "Pause on Mac" : "Resume on Mac"
            toggle = handoff.remoteTogglePlay
            second = { handoff.send(.next) }
            secondSymbol = "forward.fill"
            secondLabel = "Next on Mac"
            canSecond = state.track != nil
        }
    }
}

/// The player floating above the tab bar, before iOS 26.1.
struct MiniPlayer: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var handoff: HandoffModel
    let playing: Playing
    /// The art and the room above and below it.
    static let height: CGFloat = 40 + 2 * 8

    var body: some View {
        HStack(spacing: 10) {
            PlayingArt(playing: playing, size: 40, corner: 8)
            PlayerTitles(playing: playing)
            Spacer(minLength: 0)
            PlayerButtons(actions: PlayerActions(playing, player: player, radio: radio, handoff: handoff))
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background {
            Capsule().fill(.regularMaterial)
                .shadow(color: .black.opacity(0.2), radius: 12, y: 4)
        }
        .accessibilityElement(children: .contain)
        .accessibilityAddTraits(.isButton)
        .accessibilityHint("Opens Now Playing")
    }
}

/// The player in the compact bar (`BarMetrics`): art, title over artist (on the radio,
/// what's on over the station), and play/pause; on the radio "What's this song?" too. A
/// tap anywhere else opens Now Playing.
struct BarPlayer: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var handoff: HandoffModel
    let playing: Playing
    let open: () -> Void

    var body: some View {
        let isRadio = if case .radio = playing { true } else { false }
        HStack(spacing: BarMetrics.buttonsLead) {
            HStack(spacing: BarMetrics.gap) {
                PlayingArt(playing: playing, size: BarMetrics.art, corner: BarMetrics.corner)
                PlayerTitles(playing: playing, size: .bar)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isButton)
            .accessibilityHint("Opens Now Playing")
            .accessibilityAction(.default, open)
            .accessibilityShowsLargeContentViewer {
                Text(verbatim: "\(playing.title), \(playing.subtitle)")
            }
            PlayerButtons(actions: PlayerActions(playing, player: player, radio: radio, handoff: handoff),
                          size: .bar, showsSecond: isRadio)
        }
        .padding(.leading, BarMetrics.leading)
        .padding(.trailing, BarMetrics.trailing)
        .frame(maxWidth: .infinity)
        .frame(height: BarMetrics.height)
        .contentShape(.capsule)
        .onTapGesture(perform: open)
        // A swipe up opens it too.
        .simultaneousGesture(DragGesture(minimumDistance: 12).onEnded { drag in
            if drag.translation.height < -24, abs(drag.translation.width) < -drag.translation.height { open() }
        })
        // Past this two lines no longer fit the bar's height; holding the titles shows
        // them larger instead.
        .dynamicTypeSize(...BarMetrics.largestText)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Player")
    }
}

extension BarMetrics {
    /// The largest text the player follows: `largestTitleScale` and
    /// `largestSubtitleScale` are its sizes' scales.
    static let largestText = DynamicTypeSize.xLarge
}

/// How large the player is drawn: in the compact bar, compact, or a card's.
enum PlayerSize { case bar, compact, regular }

/// Title and subtitle; on the radio, Live or how far behind it.
struct PlayerTitles: View {
    let playing: Playing
    var size: PlayerSize = .compact
    @ScaledMetric(relativeTo: .subheadline) private var barTitle = BarMetrics.title
    @ScaledMetric(relativeTo: .footnote) private var barSubtitle = BarMetrics.subtitle

    private var titleFont: Font {
        switch size {
        case .bar: .system(size: barTitle, weight: .semibold)
        case .compact: .subheadline.weight(.semibold)
        case .regular: .body.weight(.semibold)
        }
    }

    private var subtitleFont: Font {
        switch size {
        case .bar: .system(size: barSubtitle)
        case .compact: .caption
        case .regular: .subheadline
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: size == .bar ? 0 : 1) {
            Text(playing.title)
                .font(titleFont)
                .lineLimit(1)
            if let problem = playing.problem {
                ProblemText(text: problem)
                    .font(subtitleFont)
                    .lineLimit(size == .regular ? 2 : 1)
            } else {
                HStack(spacing: 6) {
                    if case .radio = playing {
                        // Whole, on one line: the station or artist beside it gives way.
                        LiveMark()
                            .fixedSize()
                            .layoutPriority(1)
                    }
                    if case .remote = playing {
                        // Not this iPhone's: the devices button's color for the Mac.
                        Label(playing.subtitle, systemImage: "laptopcomputer")
                            .foregroundStyle(.pink)
                            .lineLimit(1)
                    } else {
                        Text(playing.subtitle)
                            .foregroundStyle(Color.primary.opacity(0.8))
                            .lineLimit(1)
                    }
                }
                .font(subtitleFont)
            }
        }
    }
}

/// Why the song or station can't play, after a warning sign.
struct ProblemText: View {
    let text: String

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 4) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(.orange)
                .accessibilityHidden(true)
            Text(verbatim: text).foregroundStyle(.primary)
        }
        .accessibilityElement(children: .combine)
    }
}

/// Paused; a red dot and "Live" at the live edge; how far behind it otherwise. Nothing
/// before the stream has any audio held, or once it has given up and played out.
struct LiveMark: View {
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var radioClock: RadioClock

    var body: some View {
        if radio.needsRetry {
            EmptyView()
        } else if radio.isPaused {
            Text("Paused").foregroundStyle(.secondary)
        } else if !radio.hasBuffer {
            EmptyView()
        } else if radio.isLive {
            HStack(spacing: 3) {
                Circle().fill(.red).frame(width: 6, height: 6)
                Text("Live").fontWeight(.semibold).foregroundStyle(.red)
            }
        } else {
            Text(verbatim: "−" + PlayerProgress.time(radioClock.behindLive))
                .monospacedDigit()
                .foregroundStyle(.secondary)
        }
    }
}

/// Play/pause and the second button, as plain symbols.
struct PlayerButtons: View {
    let actions: PlayerActions
    var size: PlayerSize = .compact
    /// Without it, play/pause alone.
    var showsSecond = true

    var body: some View {
        HStack(spacing: size == .regular ? 10 : size == .bar ? 0 : 4) {
            Button(action: actions.toggle) {
                Image(systemName: actions.toggleSymbol)
                    .font(size == .regular ? .title2 : .title3)
                    .contentTransition(.symbolEffect(.replace))
                    .frame(width: size == .bar ? BarMetrics.playWidth : 40,
                           height: size == .bar ? 44 : 40)
                    .contentShape(Rectangle())
            }
            .accessibilityLabel(String(localized: actions.toggleLabel))
            .accessibilityShowsLargeContentViewer()
            if showsSecond { second }
        }
        .buttonStyle(.plain)
        .foregroundStyle(.primary)
    }

    private var second: some View {
        // In the bar, a circle with nothing around it, so the titles keep the room.
        let circle: CGFloat = size == .bar ? BarMetrics.second : 32
        let frame: CGFloat = size == .bar ? BarMetrics.second : 40
        return Button(action: actions.second) {
            Image(systemName: actions.secondSymbol)
                .font(size == .regular ? .title3 : .body)
                .symbolEffect(.variableColor.iterative, isActive: actions.secondBusy)
                .contentTransition(.symbolEffect(.replace))
                .foregroundStyle(actions.secondOn ? Color(.systemBackground) : .primary)
                // On, filled, as "What's this song?" is on the Radio screen.
                .background {
                    if actions.secondOn { Circle().fill(.primary).frame(width: circle, height: circle) }
                }
                .frame(width: frame, height: size == .bar ? 44 : frame)
                .contentShape(Rectangle())
        }
        .disabled(!actions.canSecond)
        .accessibilityLabel(String(localized: actions.secondLabel))
        .accessibilityAddTraits(actions.secondOn ? .isSelected : [])
        .accessibilityShowsLargeContentViewer()
    }
}

// MARK: - Card: a card that shrinks to a pill

/// The card layout's player: a card with the song's progress at the top of a list, a pill once
/// the list scrolls.
@available(iOS 26.0, *)
struct PlayerCard: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var handoff: HandoffModel
    let playing: Playing
    let expanded: Bool
    let space: Namespace.ID
    let open: () -> Void

    var body: some View {
        let actions = PlayerActions(playing, player: player, radio: radio, handoff: handoff)
        VStack(spacing: 10) {
            HStack(spacing: 12) {
                PlayingArt(playing: playing, size: expanded ? 52 : 38, corner: expanded ? 10 : 8)
                PlayerTitles(playing: playing, size: expanded ? .regular : .compact)
                Spacer(minLength: 0)
                PlayerButtons(actions: actions, size: expanded ? .regular : .compact)
            }
            if expanded {
                PlayerProgress(playing: playing)
                    .transition(.opacity.combined(with: .move(edge: .bottom)))
            }
        }
        .padding(.leading, expanded ? 12 : 8)
        .padding(.trailing, 14)
        .padding(.top, expanded ? 12 : 7)
        .padding(.bottom, expanded ? 12 : 7)
        .contentShape(.rect(cornerRadius: 30))
        .onTapGesture(perform: open)
        // Inside its glass, as the compact bar's player is.
        .nowPlayingSource(in: space, corner: expanded ? 26 : 30)
        .glassEffect(.regular.interactive(), in: .rect(cornerRadius: expanded ? 26 : 30))
        .accessibilityElement(children: .contain)
        .accessibilityHint("Opens Now Playing")
    }
}

/// A thin progress line with times; on the radio, how far behind live; the Mac's, where
/// it is there.
struct PlayerProgress: View {
    @EnvironmentObject private var clock: PlaybackClock
    @EnvironmentObject private var radioClock: RadioClock
    @EnvironmentObject private var handoff: HandoffModel
    let playing: Playing

    var body: some View {
        switch playing {
        case .song:
            Self.line(position: clock.positionSecs, duration: clock.durationSecs)
        case .radio:
            let held = radioClock.bufferRange.map { Double($0.upperBound - $0.lowerBound) / 1000 } ?? 0
            // Drawn steadied (full while live), gliding between readings; a seek, going live
            // or a new station goes there at once.
            let drawn = radioClock.shown
            HStack(spacing: 10) {
                Text(verbatim: held > 0 ? "−" + Self.time(held) : "")
                CometProgress(fraction: drawn.map { $0.ratio($0.position) } ?? 0)
                    .animation(drawn?.jumped == false ? .linear(duration: 0.25) : nil, value: drawn)
                LiveMark()
            }
            .font(.caption2.monospacedDigit())
            .foregroundStyle(.secondary)
        case let .remote(state):
            if state.track != nil {
                TimelineView(.periodic(from: .now, by: 0.5)) { context in
                    Self.line(position: Double(handoff.remotePosition(at: context.date)) / 1_000,
                              duration: Double(state.duration_ms) / 1_000)
                }
            } else {
                Text(verbatim: state.radioMark ?? state.subtitle)
                    .font(.caption2.monospacedDigit())
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    /// Elapsed, the bar and what's left; until the length is known, only the time elapsed.
    private static func line(position: Double, duration: Double) -> some View {
        HStack(spacing: 10) {
            if duration > 0 {
                let position = min(max(0, position), duration)
                Text(time(position))
                CometProgress(fraction: position / duration)
                Text("−" + time(duration - position))
            } else {
                Text(time(position))
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .font(.caption2.monospacedDigit())
        .foregroundStyle(.secondary)
    }

    static func time(_ secs: Double) -> String {
        let total = max(0, Int(secs.rounded(.down)))
        return total >= 3600
            ? String(format: "%d:%02d:%02d", total / 3600, total / 60 % 60, total % 60)
            : String(format: "%d:%02d", total / 60, total % 60)
    }
}

// MARK: - Now Playing out of the player

enum NowPlayingTransition {
    static let id = "nowPlaying"
}

extension View {
    /// The player Now Playing grows out of and shrinks back into, in the player's own
    /// shape, nothing drawn behind it.
    @ViewBuilder
    func nowPlayingSource(in space: Namespace.ID, corner: CGFloat) -> some View {
        if #available(iOS 18.0, *) {
            matchedTransitionSource(id: NowPlayingTransition.id, in: space) {
                $0.clipShape(RoundedRectangle(cornerRadius: corner, style: .continuous)).background(.clear)
            }
        } else {
            self
        }
    }

    /// Now Playing, growing out of the player and dragged down back into it. Before iOS 18,
    /// a sheet, which drags down too.
    @ViewBuilder
    func nowPlaying(isPresented: Binding<Bool>, from space: Namespace.ID) -> some View {
        if #available(iOS 18.0, *) {
            fullScreenCover(isPresented: isPresented) {
                NowPlayingView()
                    .navigationTransition(.zoom(sourceID: NowPlayingTransition.id, in: space))
            }
        } else {
            sheet(isPresented: isPresented) {
                NowPlayingView()
            }
        }
    }
}
