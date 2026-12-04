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

/// The compact player: in the tab bar's accessory, or floating above older tab bars.
struct MiniPlayer: View {
    enum Layout { case accessory, floating }

    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var handoff: HandoffModel
    let playing: Playing
    let layout: Layout

    var body: some View {
        let actions = PlayerActions(playing, player: player, radio: radio, handoff: handoff)
        HStack(spacing: 10) {
            PlayingArt(playing: playing, size: layout == .floating ? 40 : 30, corner: layout == .floating ? 8 : 6)
            if #available(iOS 26.0, *), layout == .accessory {
                AccessoryTitles(playing: playing)
            } else {
                PlayerTitles(playing: playing, compact: true)
            }
            Spacer(minLength: 0)
            PlayerButtons(actions: actions, size: .compact)
        }
        .padding(.leading, layout == .floating ? 12 : 10)
        .padding(.trailing, layout == .floating ? 12 : 6)
        .padding(.vertical, layout == .floating ? 8 : 0)
        // In the accessory, the whole of it: every point of it opens Now Playing.
        .frame(maxWidth: .infinity, maxHeight: layout == .accessory ? .infinity : nil)
        .background {
            if layout == .floating {
                Capsule().fill(.regularMaterial)
                    .shadow(color: .black.opacity(0.2), radius: 12, y: 4)
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityAddTraits(.isButton)
        .accessibilityHint("Opens Now Playing")
    }
}

/// In the accessory beside a minimized tab bar, the title alone.
@available(iOS 26.0, *)
private struct AccessoryTitles: View {
    @Environment(\.tabViewBottomAccessoryPlacement) private var placement
    let playing: Playing

    var body: some View {
        if placement == .inline {
            // Too narrow for the reason or the Mac's line: their signs, which VoiceOver
            // reads them as.
            HStack(spacing: 4) {
                if let problem = playing.problem { ProblemMark(spoken: problem) }
                if case .remote = playing {
                    Image(systemName: "laptopcomputer")
                        .font(.caption)
                        .foregroundStyle(.pink)
                        .accessibilityLabel(Text(verbatim: playing.subtitle))
                }
                Text(playing.title)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
            }
        } else {
            PlayerTitles(playing: playing, compact: true)
        }
    }
}

/// Title and subtitle; on the radio, Live or how far behind it.
struct PlayerTitles: View {
    let playing: Playing
    var compact = true

    var body: some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(playing.title)
                .font(compact ? .subheadline.weight(.semibold) : .body.weight(.semibold))
                .lineLimit(1)
            if let problem = playing.problem {
                ProblemText(text: problem)
                    .font(compact ? .caption : .subheadline)
                    .lineLimit(compact ? 1 : 2)
            } else {
                HStack(spacing: 6) {
                    if case .radio = playing {
                        LiveMark()
                    }
                    if case .remote = playing {
                        // Not this iPhone's: the devices button's color for the Mac.
                        Label(playing.subtitle, systemImage: "laptopcomputer")
                            .foregroundStyle(.pink)
                            .lineLimit(1)
                    } else {
                        Text(playing.subtitle)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                }
                .font(compact ? .caption : .subheadline)
            }
        }
    }
}

/// Why the song or station can't play, after a warning sign.
struct ProblemText: View {
    let text: String

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 4) {
            ProblemMark()
            Text(verbatim: text).foregroundStyle(.primary)
        }
        .accessibilityElement(children: .combine)
    }
}

/// The warning sign on a song or station that can't play; read out as `spoken` where the
/// reason isn't shown beside it.
struct ProblemMark: View {
    var spoken: String?

    var body: some View {
        Image(systemName: "exclamationmark.triangle.fill")
            .foregroundStyle(.orange)
            .accessibilityLabel(Text(verbatim: spoken ?? ""))
            .accessibilityHidden(spoken == nil)
    }
}

/// Paused; a red dot and "Live" at the live edge; how far behind it otherwise. Nothing
/// before the stream has any audio held, or once it has given up and played out.
struct LiveMark: View {
    @EnvironmentObject private var radio: RadioModel

    var body: some View {
        if radio.needsRetry {
            EmptyView()
        } else if radio.isPaused {
            Text("Paused").foregroundStyle(.secondary)
        } else if radio.bufferRange == nil {
            EmptyView()
        } else if radio.isLive {
            HStack(spacing: 3) {
                Circle().fill(.red).frame(width: 6, height: 6)
                Text("Live").fontWeight(.semibold).foregroundStyle(.red)
            }
        } else {
            Text(verbatim: "−" + PlayerProgress.time(radio.behindLive))
                .monospacedDigit()
                .foregroundStyle(.secondary)
        }
    }
}

/// Play/pause and the second button, as plain symbols.
struct PlayerButtons: View {
    enum Size { case compact, regular }
    let actions: PlayerActions
    var size: Size = .compact
    /// Without it, play/pause alone.
    var showsSecond = true

    var body: some View {
        HStack(spacing: size == .compact ? 4 : 10) {
            Button(action: actions.toggle) {
                Image(systemName: actions.toggleSymbol)
                    .font(size == .compact ? .title3 : .title2)
                    .contentTransition(.symbolEffect(.replace))
                    .frame(width: 40, height: 40)
            }
            .accessibilityLabel(String(localized: actions.toggleLabel))
            if showsSecond { second }
        }
        .buttonStyle(.plain)
        .foregroundStyle(.primary)
    }

    private var second: some View {
        Button(action: actions.second) {
            Image(systemName: actions.secondSymbol)
                .font(size == .compact ? .body : .title3)
                .symbolEffect(.variableColor.iterative, isActive: actions.secondBusy)
                .contentTransition(.symbolEffect(.replace))
                .foregroundStyle(actions.secondOn ? Color(.systemBackground) : .primary)
                // On, filled, as "What's this song?" is on the Radio screen.
                .background {
                    if actions.secondOn { Circle().fill(.primary).frame(width: 32, height: 32) }
                }
                .frame(width: 40, height: 40)
        }
        .disabled(!actions.canSecond)
        .accessibilityLabel(String(localized: actions.secondLabel))
        .accessibilityAddTraits(actions.secondOn ? .isSelected : [])
    }
}

// MARK: - The bar: areas, player and Search in one row

/// The row along the bottom, as Apple Music's minimized tab bar: a round button with the
/// area's symbol, whose menu picks another area; the player, a pill that opens Now Playing,
/// while something plays; and a round Search button. The one for where you are is pink.
/// Only the menu's button has interactive glass: the menu opens over the row, and the
/// player's or Search's interactive glass would take a tap meant for the menu item above it.
@available(iOS 26.0, *)
struct BottomBar: View {
    let area: Area
    /// The area the menu's button shows while Search is open.
    let browsed: Area
    let playing: Playing?
    let space: Namespace.ID
    let select: (Area) -> Void
    let search: () -> Void
    let open: () -> Void
    @ScaledMetric(relativeTo: .body) private var scaledHeight: CGFloat = 52
    @Namespace private var glass

    private var height: CGFloat { min(scaledHeight, 72) }

    var body: some View {
        GlassEffectContainer(spacing: 10) {
            HStack(spacing: 10) {
                areas
                if let playing {
                    BarPlayer(playing: playing, height: height, open: open)
                        .matchedTransitionSource(id: NowPlayingTransition.id, in: space)
                        .glassEffectID("player", in: glass)
                        .transition(.opacity.combined(with: .scale(scale: 0.9)))
                } else {
                    Spacer(minLength: 0)
                }
                Button(action: search) {
                    Image(systemName: Area.search.symbol)
                        .font(.title3.weight(.medium))
                        .foregroundStyle(area == .search ? AnyShapeStyle(.tint) : AnyShapeStyle(.primary))
                        .frame(width: height, height: height)
                        .contentShape(.circle)
                }
                .buttonStyle(.plain)
                .glassEffect(.regular, in: .circle)
                .glassEffectID("search", in: glass)
                .accessibilityLabel(String(localized: Area.search.title))
                .accessibilityAddTraits(area == .search ? .isSelected : [])
                .accessibilityShowsLargeContentViewer()
            }
        }
        .padding(.horizontal, 16)
        .padding(.bottom, 2)
        // Past this the row has no room left; the buttons show larger when held instead.
        .dynamicTypeSize(...DynamicTypeSize.accessibility1)
        .animation(.smooth(duration: 0.35), value: playing == nil)
    }

    /// The current area's button, and its menu of the others. In Search, none is ticked.
    private var areas: some View {
        let shown = String(localized: browsed.title)
        return Menu {
            Picker(selection: Binding(get: { area }, set: select)) {
                ForEach(Area.browsable) { area in
                    Label(String(localized: area.title), systemImage: area.symbol).tag(area)
                }
            } label: {
                Text("Areas")
            }
            .pickerStyle(.inline)
        } label: {
            Image(systemName: browsed.symbol)
                .font(.title3.weight(.medium))
                .foregroundStyle(area == .search ? AnyShapeStyle(.primary) : AnyShapeStyle(.tint))
                .contentTransition(.symbolEffect(.replace))
                .frame(width: height, height: height)
                .contentShape(.circle)
        }
        .buttonStyle(.plain)
        .glassEffect(.regular.interactive(), in: .circle)
        .glassEffectID("areas", in: glass)
        .accessibilityLabel(String(localized: "Areas, \(shown)"))
        .accessibilityShowsLargeContentViewer {
            Label(shown, systemImage: browsed.symbol)
        }
    }
}

/// The bar's player: art, title and subtitle, and play/pause; on the radio, "What's this
/// song?" beside it. A tap anywhere else opens Now Playing.
@available(iOS 26.0, *)
private struct BarPlayer: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var handoff: HandoffModel
    @Environment(\.dynamicTypeSize) private var typeSize
    let playing: Playing
    let height: CGFloat
    let open: () -> Void

    var body: some View {
        let isRadio = if case .radio = playing { true } else { false }
        HStack(spacing: 10) {
            HStack(spacing: 10) {
                // At the largest sizes the title has the room instead.
                if !typeSize.isAccessibilitySize {
                    PlayingArt(playing: playing, size: height - 16, corner: 8)
                }
                PlayerTitles(playing: playing, compact: true)
                Spacer(minLength: 0)
            }
            .contentShape(Rectangle())
            .onTapGesture(perform: open)
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isButton)
            .accessibilityHint("Opens Now Playing")
            .accessibilityAction(.default, open)
            PlayerButtons(actions: PlayerActions(playing, player: player, radio: radio, handoff: handoff),
                          size: .compact, showsSecond: isRadio)
        }
        .padding(.leading, 8)
        .padding(.trailing, 6)
        .frame(minHeight: height)
        .contentShape(.capsule)
        .onTapGesture(perform: open)
        .glassEffect(.regular, in: .capsule)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Player")
    }
}

// MARK: - C: a card that shrinks to a pill

/// Layout C's player: a card with the song's progress at the top of a list, a pill once
/// the list scrolls.
@available(iOS 26.0, *)
struct PlayerCard: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var handoff: HandoffModel
    let playing: Playing
    let expanded: Bool
    let open: () -> Void

    var body: some View {
        let actions = PlayerActions(playing, player: player, radio: radio, handoff: handoff)
        VStack(spacing: 10) {
            HStack(spacing: 12) {
                PlayingArt(playing: playing, size: expanded ? 52 : 38, corner: expanded ? 10 : 8)
                PlayerTitles(playing: playing, compact: !expanded)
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
        .glassEffect(.regular.interactive(), in: .rect(cornerRadius: expanded ? 26 : 30))
        .accessibilityElement(children: .contain)
        .accessibilityHint("Opens Now Playing")
    }
}

/// A thin progress line with times; on the radio, how far behind live; the Mac's, where
/// it is there.
struct PlayerProgress: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var handoff: HandoffModel
    let playing: Playing

    var body: some View {
        switch playing {
        case .song:
            Self.line(position: player.positionSecs, duration: player.durationSecs)
        case .radio:
            let held = radio.bufferRange.map { Double($0.upperBound - $0.lowerBound) / 1000 } ?? 0
            // Drawn steadied (full while live), gliding between readings; a seek, going live
            // or a new station goes there at once.
            let drawn = radio.shown
            HStack(spacing: 10) {
                Text(verbatim: held > 0 ? "−" + Self.time(held) : "")
                ProgressView(value: drawn.map { $0.ratio($0.position) } ?? 0)
                    .tint(.primary)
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
                    .font(.caption2)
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
                ProgressView(value: position, total: duration)
                    .tint(.primary)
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
    /// The player Now Playing zooms out of and back into.
    @ViewBuilder
    func nowPlayingSource(in space: Namespace.ID) -> some View {
        if #available(iOS 18.0, *) {
            matchedTransitionSource(id: NowPlayingTransition.id, in: space)
        } else {
            self
        }
    }

    /// Now Playing, zooming out of the player and dragged down back into it. Before iOS 18,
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
