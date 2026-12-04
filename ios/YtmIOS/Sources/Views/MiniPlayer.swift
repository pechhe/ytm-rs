import SwiftUI

/// What the player shows: a song from the queue, or a radio station.
enum Playing: Equatable {
    /// The song, with why it can't play when it can't.
    case song(TrackRecordDTO, problem: String?)
    /// The station, with what's on or that it's connecting, or why its stream isn't playing.
    case radio(RadioStation, line: String?, problem: String?)

    /// The radio while it has playback, or while there's no song to show instead.
    @MainActor
    static func current(_ player: DjAudioEngine, _ radio: RadioModel) -> Playing? {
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
        }
    }

    var subtitle: String {
        switch self {
        case let .song(track, _): track.artist
        case let .radio(station, line, _): line == nil ? station.about : station.name
        }
    }

    /// Why it isn't playing: shown in place of the subtitle, so a failure is never silent.
    var problem: String? {
        switch self {
        case let .song(_, problem), let .radio(_, _, problem): problem
        }
    }
}

/// The song's cover, or the station's tile.
struct PlayingArt: View {
    let playing: Playing
    let size: CGFloat
    let corner: CGFloat

    var body: some View {
        switch playing {
        case let .song(track, _):
            ArtworkView(url: track.art_url, placeholder: track.is_upload ? "arrow.up.circle.fill" : "music.note", size: size, corner: corner)
        case let .radio(station, _, _):
            StationTile(name: station.name, on: true, size: size)
        }
    }
}

/// Play/pause and a second button, for whichever is playing: the next song, or on the
/// radio "What's this song?". A station whose stream gave up with nothing left to play
/// has Retry in place of play/pause, so one tap reconnects.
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

    init(_ playing: Playing, player: DjAudioEngine, radio: RadioModel) {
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
            second = radio.identify
            secondSymbol = "shazam.logo"
            secondLabel = "What's this song?"
            canSecond = !radio.isAsking && radio.bufferRange != nil
            secondBusy = radio.isAsking
        }
    }
}

/// The compact player: in the tab bar's accessory, or floating above older tab bars.
struct MiniPlayer: View {
    enum Layout { case accessory, floating }

    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    let playing: Playing
    let layout: Layout

    var body: some View {
        let actions = PlayerActions(playing, player: player, radio: radio)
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
            // Too narrow for the reason: its sign, which VoiceOver reads it as.
            HStack(spacing: 4) {
                if let problem = playing.problem { ProblemMark(spoken: problem) }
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
                    Text(playing.subtitle)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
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

    var body: some View {
        HStack(spacing: size == .compact ? 4 : 10) {
            Button(action: actions.toggle) {
                Image(systemName: actions.toggleSymbol)
                    .font(size == .compact ? .title3 : .title2)
                    .contentTransition(.symbolEffect(.replace))
                    .frame(width: 40, height: 40)
            }
            .accessibilityLabel(String(localized: actions.toggleLabel))
            Button(action: actions.second) {
                Image(systemName: actions.secondSymbol)
                    .font(size == .compact ? .body : .title3)
                    .symbolEffect(.variableColor.iterative, isActive: actions.secondBusy)
                    .frame(width: 40, height: 40)
            }
            .disabled(!actions.canSecond)
            .accessibilityLabel(String(localized: actions.secondLabel))
        }
        .buttonStyle(.plain)
        .foregroundStyle(.primary)
    }
}

// MARK: - B: the whole bottom bar

/// Layout B's bottom bar: the player, full width, even when nothing is playing.
@available(iOS 26.0, *)
struct PlayerBar: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    let playing: Playing?
    let open: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            if let playing {
                PlayingArt(playing: playing, size: 44, corner: 10)
                PlayerTitles(playing: playing, compact: false)
                Spacer(minLength: 0)
                PlayerButtons(actions: PlayerActions(playing, player: player, radio: radio), size: .regular)
            } else {
                ArtworkView(url: nil, placeholder: "music.note", size: 44, corner: 10)
                Text("Not Playing")
                    .font(.body.weight(.semibold))
                    .foregroundStyle(.secondary)
                Spacer(minLength: 0)
            }
        }
        .padding(.leading, 10)
        .padding(.trailing, 14)
        .padding(.vertical, 10)
        .contentShape(Capsule())
        .onTapGesture { if playing != nil { open() } }
        .glassEffect(.regular.interactive(), in: .capsule)
        .accessibilityElement(children: .contain)
        .accessibilityHint(playing == nil ? "" : String(localized: "Opens Now Playing"))
    }
}

// MARK: - C: a card that shrinks to a pill

/// Layout C's player: a card with the song's progress at the top of a list, a pill once
/// the list scrolls.
@available(iOS 26.0, *)
struct PlayerCard: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    let playing: Playing
    let expanded: Bool
    let open: () -> Void

    var body: some View {
        let actions = PlayerActions(playing, player: player, radio: radio)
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

/// A thin progress line with times; on the radio, how far behind live.
struct PlayerProgress: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    let playing: Playing

    var body: some View {
        switch playing {
        case .song:
            let duration = max(1, player.durationSecs)
            let position = min(player.positionSecs, duration)
            HStack(spacing: 10) {
                Text(Self.time(position))
                ProgressView(value: position, total: duration)
                    .tint(.primary)
                Text("−" + Self.time(duration - position))
            }
            .font(.caption2.monospacedDigit())
            .foregroundStyle(.secondary)
        case .radio:
            let held = radio.bufferRange.map { Double($0.upperBound - $0.lowerBound) / 1000 } ?? 0
            HStack(spacing: 10) {
                Text(verbatim: held > 0 ? "−" + Self.time(held) : "")
                ProgressView(value: max(0, held - radio.behindLive), total: max(1, held))
                    .tint(.primary)
                LiveMark()
            }
            .font(.caption2.monospacedDigit())
            .foregroundStyle(.secondary)
        }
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
