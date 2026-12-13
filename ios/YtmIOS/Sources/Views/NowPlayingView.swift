import AVKit
import Combine
import MediaPlayer
import SwiftUI

/// The playing song, full screen: its cover over a gradient of the cover's own colour,
/// the transport, and the DJ and queue buttons. Sized to fit without scrolling. It zooms
/// out of the player, and a drag down takes it back in. Queue puts the queue in the cover's
/// place, the song's title, seek bar and controls staying where they are. While the radio
/// is the player, it's the station's instead, and while the Mac is, the Mac's.
struct NowPlayingView: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var handoff: HandoffModel
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private static let defaultBackdrop = UIColor(red: 0.28, green: 0.2, blue: 0.24, alpha: 1)
    /// The cover's colour once worked out; the last song's until the next one's is.
    @State private var worked: UIColor?
    @State private var showMenu = false
    @State private var showDj = false
    /// The show's picture on the radio, once it's there to see.
    @State private var pictured: String?
    /// The queue in the cover's place.
    @State private var showQueue = false
    /// Where the top bar ends and the title begins, in `contentSpace`: the queue goes between.
    @State private var barBottom: CGFloat = 0
    @State private var titleTop: CGFloat = 0
    @State private var showComments = false
    @State private var dismissDragY: CGFloat = 0
    /// The artist page open over Now Playing, and one picked from the song menu or the
    /// queue's, opened once that sheet has gone (one sheet at a time).
    @State private var artistRoute: ArtistRoute?
    @State private var pendingArtist: ArtistRoute?

    var body: some View {
        Group {
            // Only one player's controls at a time: the Mac's replaces this iPhone's
            // rather than covering it, so nothing under it can be tapped or read out.
            if handoff.remoteIsThePlayer {
                RemoteNowPlaying()
            } else {
                local
            }
        }

        .devicePicker()
        .offset(y: dismissDragY)
        // With the queue showing, a drag down on it scrolls back through History: only the
        // rest of the screen takes Now Playing back in (`content`).
        .simultaneousGesture(dismissDrag, including: queueShowing ? .subviews : .all)
        .interactiveDismissDisabled(queueShowing)
        .environment(\.colorScheme, .dark)
        .task(id: player.currentTrack?.art_url) {
            let art = player.currentTrack?.art_url
            let color = await Artwork.url(art, px: Artwork.nowPlayingPx).asyncFlatMap { await ArtworkLoader.shared.backdropColor($0) }
            // A colour worked out after the song changed is the last song's.
            guard !Task.isCancelled, player.currentTrack?.art_url == art else { return }
            withAnimation(.easeInOut(duration: 1.05)) {
                worked = color ?? Self.defaultBackdrop
            }
        }
        .sheet(isPresented: $showMenu, onDismiss: openPendingArtist) {
            if let item = player.currentItem {
                // The same menu as the song's row: from its playlist, it can come out of it.
                SongActionSheet(track: item.track.toInput(), origin: item.origin)
                    .presentationDetents([.height(500), .large])
                    .environment(\.openArtist) { route in
                        pendingArtist = route
                        showMenu = false
                    }
            }
        }
        .sheet(isPresented: $showDj) {
            DjSheet()
                .environment(\.openArtist, nil)
        }
        .sheet(isPresented: $showComments) {
            if let track = player.currentTrack {
                CommentsSheet(videoId: track.video_id, songTitle: store.displayTitle(for: track.toInput()))
                    .presentationDetents([.medium, .large])
            }
        }
        .artistPages($artistRoute)
        .songNotices()
        #if DEBUG
        .onAppear {
            switch Demo.panel {
            case "menu": showMenu = true
            case "dj": showDj = true
            case "queue": showQueue = true
            default: break
            }
        }
        #endif
    }

    /// The queue is up, over this iPhone's song.
    private var queueShowing: Bool {
        showQueue && !handoff.remoteIsThePlayer && !radio.isThePlayer(over: player) && player.currentTrack != nil
    }

    /// A clear drag down takes Now Playing back in; a short one springs back.
    private var dismissDrag: some Gesture {
        DragGesture(minimumDistance: 24)
            .onChanged { value in
                // Only respond to clear downward drags (never hijack horizontal seek drags).
                guard value.translation.height > 12,
                      abs(value.translation.height) > abs(value.translation.width) * 1.4
                else { return }
                dismissDragY = value.translation.height
            }
            .onEnded { value in
                let dy = value.translation.height
                let pred = value.predictedEndTranslation.height
                let isDown = dy > 0 && abs(dy) > abs(value.translation.width) * 1.3
                if isDown && (dy > 90 || pred > 180) {
                    Haptics.medium()
                    dismiss()
                } else {
                    withAnimation(.spring(response: 0.25, dampingFraction: 0.85)) {
                        dismissDragY = 0
                    }
                }
            }
    }

    private func toggleQueue() {
        Haptics.selection()
        withAnimation(.smooth(duration: 0.32)) { showQueue.toggle() }
    }

    /// The cover's colour, there from the first frame: fetched while the song was in the
    /// player (`NowPlayingPrefetch`), or the colour of the cover the player shows.
    private var backdrop: UIColor {
        worked
            ?? Artwork.url(player.currentTrack?.art_url, px: Artwork.nowPlayingPx).flatMap { ArtworkLoader.shared.backdropColorNow($0) }
            ?? Self.defaultBackdrop
    }

    /// This iPhone's player: its song, its station or nothing.
    private var local: some View {
        let backdrop = backdrop
        let activeColor = Color(uiColor: radio.isThePlayer(over: player) ? Self.radioBackdrop : backdrop)
        return ZStack {
            AmbientGradientCanvas(color: activeColor, intensity: 0.72, fullBleed: true)
                .animation(.easeInOut(duration: 1.05), value: activeColor)
                .ignoresSafeArea()

            if radio.isThePlayer(over: player), let station = radio.currentStation {
                radioContent(station)
            } else if let track = player.currentTrack {
                content(track)
            } else {
                VStack {
                    topBar(context: String(localized: "Now Playing"))
                    Spacer()
                    Text("Nothing playing").foregroundStyle(.secondary)
                    Spacer()
                }
                .padding(.horizontal, 20)
            }
        }
        .animation(.easeInOut(duration: 0.8), value: backdrop.description)
        .foregroundStyle(.white)
    }

    /// The cover's colour at the top, darkening to near black at the bottom.
    static func gradient(_ color: UIColor) -> some View {
        var h: CGFloat = 0, s: CGFloat = 0, b: CGFloat = 0
        color.getHue(&h, saturation: &s, brightness: &b, alpha: nil)
        let mid = Color(hue: h, saturation: s, brightness: b * 0.5)
        return LinearGradient(
            stops: [
                .init(color: Color(color), location: 0),
                .init(color: mid, location: 0.55),
                .init(color: Color(white: 0.05), location: 1),
            ],
            startPoint: .top,
            endPoint: .bottom
        )
    }

    /// The cover takes what height the rest leaves it, as wide as the screen at most. A
    /// taller screen's height to spare is shared out between the gaps, the cover's up to a
    /// cap so it stays near the top, and the rest below it. The queue covers the cover's
    /// place and the gaps around it, the cover kept there unseen, so the title and controls
    /// are laid out the same either way and never move.
    private func content(_ track: TrackRecordDTO) -> some View {
        VStack(spacing: 0) {
            VStack(spacing: 0) {
                topBar(context: player.contextName ?? track.album ?? String(localized: "Now Playing"))
                    .onGeometryChange(for: CGFloat.self) { $0.frame(in: .named(Self.contentSpace)).maxY } action: { barBottom = $0 }
                gap(min: 8, max: 36)
                cover(track)
                    .opacity(showQueue ? 0 : 1)
                    .scaleEffect(showQueue ? 0.92 : 1)
                    .allowsHitTesting(!showQueue)
                    .accessibilityHidden(showQueue)
                    .layoutPriority(1)
            }
            .layoutPriority(1)

            gap(min: 16, max: .infinity)
            titleRow(track)
                .onGeometryChange(for: CGFloat.self) { $0.frame(in: .named(Self.contentSpace)).minY } action: { titleTop = $0 }
            gap(min: 2, max: 18)
            Scrubber()
            gap(min: 6, max: 25)
            transport
            gap(min: 6, max: 28)
            bottomRow
                .padding(.bottom, 8)
        }
        .padding(.horizontal, 24)
        .simultaneousGesture(dismissDrag, including: showQueue ? .all : .subviews)
        .coordinateSpace(.named(Self.contentSpace))
        // Over the cover's place, from under the top bar to just above the title; edge to
        // edge, so its rows swipe as any list's do.
        .overlay(alignment: .top) {
            if showQueue {
                NowPlayingQueue()
                    .frame(height: max(0, titleTop - barBottom - 12))
                    .padding(.top, barBottom + 2)
                    .transition(.opacity)
            }
        }
    }

    private static let contentSpace = "NowPlayingContent"

    static let radioBackdrop = UIColor(red: 0.45, green: 0.08, blue: 0.2, alpha: 1)

    /// The radio's: the station's tile for a cover, what's on, the rewind bar over what's
    /// held, the transport and "What's this song?" with its answer.
    private func radioContent(_ station: RadioStation) -> some View {
        VStack(spacing: 0) {
            VStack(spacing: 0) {
                topBar(context: String(localized: "Radio"), menu: false)
                gap(min: 8, max: 36)
                GeometryReader { g in
                    StationArt(name: station.name, logo: station.logo, image: radio.streamProblem == nil ? radio.heardShow?.image : nil, size: min(g.size.width, g.size.height)) { pictured = $0 }
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
                .aspectRatio(1, contentMode: .fit)
                .shadow(color: .black.opacity(0.35), radius: 18, y: 10)
                .frame(maxWidth: .infinity)
                .layoutPriority(1)
            }
            .layoutPriority(1)

            gap(min: 16, max: .infinity)
            VStack(alignment: .leading, spacing: 2) {
                let line = radio.streamProblem == nil ? radio.onAirLine : nil
                Text(verbatim: line ?? station.name)
                    .font(.title2.bold())
                    .lineLimit(1)
                    .minimumScaleFactor(0.75)
                if let problem = radio.streamProblem {
                    ProblemText(text: problem).font(.subheadline).lineLimit(2).fixedSize(horizontal: false, vertical: true)
                } else {
                    HStack(spacing: 7) {
                        // The show's picture in the station's place: the station's own beside its
                        // name, once the picture is there to see.
                        if line != nil, let image = radio.heardShow?.image, pictured == image {
                            StationTile(name: station.name, logo: station.logo, on: true, size: 20)
                        }
                        Text(verbatim: line == nil ? station.about : station.name)
                            .font(.body)
                            .foregroundStyle(.white.opacity(0.7))
                            .lineLimit(1)
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            gap(min: 14, max: 36)
            RewindBar()
            gap(min: 8, max: 32)
            RadioTransport()
            gap(min: 6, max: 28)
            VStack(spacing: 10) {
                WhatsThisButton()
                if let found = radio.identified, !radio.isAsking {
                    ResultCard(capture: found)
                } else if let status = radio.captureStatus {
                    Text(verbatim: status).font(.subheadline).foregroundStyle(.secondary)
                }
            }
            .padding(.bottom, 8)
        }
        .padding(.horizontal, 24)
    }

    private func gap(min: CGFloat, max: CGFloat) -> some View {
        Spacer(minLength: min).frame(maxHeight: max)
    }

    private func topBar(context: String, menu: Bool = true) -> some View {
        HStack {
            Button { dismiss() } label: {
                Image(systemName: "chevron.down").font(.title3.weight(.semibold)).frame(width: 44, height: 44)
            }
            .accessibilityLabel("Close")
            Spacer()
            Text(context)
                .font(.subheadline.weight(.semibold))
                .lineLimit(1)
            Spacer()
            Button { showMenu = true } label: {
                Image(systemName: "ellipsis").font(.title3.weight(.semibold)).frame(width: 44, height: 44)
            }
            .accessibilityLabel("Song menu")
            .opacity(menu ? 1 : 0)
            .disabled(!menu)
            .overlay { if !menu { HandoffDevicesButton() } }
        }
        .padding(.horizontal, -12)
        .frame(height: 44)
    }

    /// The cover, as big a square as the screen leaves room for: it's laid out before the
    /// gaps, which then share what's left.
    private func cover(_ track: TrackRecordDTO) -> some View {
        Color.clear
            .aspectRatio(1, contentMode: .fit)
            .overlay {
                GeometryReader { geometry in
                    let side = geometry.size.width
                    TrackGlide(track: track, backwards: player.movedBack, stride: side * 1.12, fades: false) { song in
                        ArtworkImage(url: Artwork.url(song.art_url, px: Artwork.nowPlayingPx),
                                     placeholder: song.is_upload ? "arrow.up.circle.fill" : "music.note")
                            .frame(width: side, height: side)
                            .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                            .shadow(color: .black.opacity(0.35), radius: 18, y: 10)
                    }
                }
            }
            .frame(maxWidth: .infinity)
            .layoutPriority(1)
    }

    private func openPendingArtist() {
        if let route = pendingArtist {
            pendingArtist = nil
            artistRoute = route
        }
    }

    private func titleRow(_ track: TrackRecordDTO) -> some View {
        let rec = store.tracksById[track.video_id]
        let liked = rec?.liked_at != nil
        let loved = rec?.loved_at != nil
        let input = track.toInput()
        return HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                // Reserve both lines even for a short, empty or scaled-down title.
                VStack(spacing: 2) {
                    Text(verbatim: " ").font(.title2.bold())
                    Text(verbatim: " ").font(.body)
                }
                .hidden()
                .frame(maxWidth: .infinity)
                .overlay {
                    TrackGlide(track: track, backwards: player.movedBack, stride: 12, fades: true) { song in
                        HStack(spacing: 12) {
                            // With the queue in its place, the cover beside the title, small.
                            if showQueue {
                                ArtworkImage(url: Artwork.url(song.art_url, px: Artwork.nowPlayingPx),
                                             placeholder: song.is_upload ? "arrow.up.circle.fill" : "music.note")
                                    .frame(width: 48, height: 48)
                                    .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                                    .shadow(color: .black.opacity(0.3), radius: 6, y: 3)
                                    .transition(.opacity.combined(with: .scale(scale: 0.7, anchor: .leading)))
                                    .accessibilityHidden(true)
                            }
                            VStack(alignment: .leading, spacing: 2) {
                                Text(song.title)
                                    .font(.title2.bold())
                                    .lineLimit(1)
                                    .minimumScaleFactor(0.75)
                                Button {
                                    Haptics.tap()
                                    artistRoute = ArtistRoute.of(song.toInput())
                                } label: {
                                    Text(song.artist)
                                        .font(.body)
                                        .foregroundStyle(.white.opacity(0.7))
                                        .lineLimit(1)
                                }
                                .buttonStyle(.plain)
                                .disabled(ArtistRoute.of(song.toInput()) == nil)
                                .accessibilityHint("Opens the artist's page")
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                }
                if let problem = player.playbackError {
                    ProblemText(text: problem)
                        .font(.subheadline)
                        .lineLimit(2)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.top, 4)
                }
            }
            Spacer(minLength: 0)
            if client.isSignedIn, !track.video_id.hasPrefix("file://") {
                ZStack(alignment: .topTrailing) {
                    Image(systemName: (liked || loved) ? "heart.fill" : "heart")
                        .font(.title2)
                        .foregroundStyle(loved ? Color(red: 1.0, green: 0.32, blue: 0.68) : (liked ? Color.red : .white))
                        .symbolEffect(.bounce, value: loved ? 2 : (liked ? 1 : 0))
                    if loved {
                        Image(systemName: "sparkle")
                            .font(.system(size: 10, weight: .bold))
                            .foregroundStyle(.yellow)
                            .offset(x: 5, y: -4)
                    }
                }
                .frame(width: 44, height: 44)
                .contentShape(Rectangle())
                .onTapGesture {
                    // Instant 3-state cycle: Unliked -> Liked -> Loved -> Unliked
                    if !liked && !loved {
                        Haptics.medium()
                        Task { await client.setLiked(input, true, store: store) }
                    } else if liked && !loved {
                        Haptics.success()
                        store.setLoved(input, loved: true)
                    } else {
                        Haptics.tap()
                        store.setLoved(input, loved: false)
                        Task { await client.setLiked(input, false, store: store) }
                    }
                }
                .onLongPressGesture(minimumDuration: 0.35) {
                    // Long-press immediately Loves (and likes) the track!
                    Haptics.success()
                    store.setLoved(input, loved: true)
                    if !liked {
                        Task { await client.setLiked(input, true, store: store) }
                    }
                }
                .padding(.trailing, -8)
                .accessibilityLabel(loved ? "Loved (tap to unlike)" : (liked ? "Liked (tap to love)" : "Like"))
            }
        }
    }

    private var transport: some View {
        HStack(spacing: 0) {
            Button {
                Haptics.selection()
                player.toggleShuffle()
            } label: {
                ZStack(alignment: .topTrailing) {
                    Image(systemName: "shuffle")
                    if player.shuffleMode == .smart {
                        Image(systemName: "sparkles")
                            .font(.system(size: 10, weight: .bold))
                            .offset(x: 6, y: -5)
                            .symbolEffect(.pulse, isActive: player.isLoadingSmartPicks)
                    }
                }
                .modeIndicator(player.shuffleMode != .off)
            }
            .accessibilityLabel(
                player.shuffleMode == .smart ? "Smart Shuffle on" :
                (player.shuffleMode == .normal ? "Shuffle on" : "Shuffle off")
            )
            Button {
                Haptics.tap()
                player.previous()
            } label: {
                Image(systemName: "backward.end.fill")
                    .font(.system(size: 30))
                    .frame(maxWidth: .infinity, minHeight: 58)
            }
            .accessibilityLabel("Previous")
            Button {
                Haptics.medium()
                player.togglePlayPause()
            } label: {
                FoldGlyph(progress: player.isPlaying ? 1 : 0)
                    .frame(width: 37, height: 37)
                    .foregroundStyle(Color(red: 0.13, green: 0.11, blue: 0.16))
                    .animation(reduceMotion ? nil : .easeInOut(duration: 0.142), value: player.isPlaying)
                    .frame(width: 70, height: 70)
                    .background(Color(white: 0.97), in: RoundedRectangle(cornerRadius: 25, style: .continuous))
            }
            .buttonStyle(PlayerPress(primary: true))
            .accessibilityLabel(player.isPlaying ? "Pause" : "Play")
            Button {
                Haptics.tap()
                player.next(manual: true)
            } label: {
                Image(systemName: "forward.end.fill")
                    .font(.system(size: 30))
                    .frame(maxWidth: .infinity, minHeight: 58)
            }
            .accessibilityLabel("Next")
            Button {
                Haptics.selection()
                player.cycleRepeat()
            } label: {
                Image(systemName: player.repeatMode == .one ? "repeat.1" : "repeat")
                    .modeIndicator(player.repeatMode != .off)
            }
            .accessibilityLabel(player.repeatMode == .off ? "Repeat off" : player.repeatMode == .all ? "Repeat all" : "Repeat one")
        }
        .padding(.horizontal, -10)
        .buttonStyle(PlayerPress())
    }

    private var bottomRow: some View {
        HStack(spacing: 10) {
            AudioOutput()
            HStack(spacing: 2) {
                DjButton { showDj = true }
                if let track = player.currentTrack, !track.is_upload, !track.video_id.hasPrefix("file://") {
                    Button {
                        Haptics.tap()
                        showComments = true
                    } label: {
                        Image(systemName: "bubble.left.and.bubble.right")
                            .frame(width: 44, height: 44)
                    }
                    .accessibilityLabel("Comments")
                }
                Button(action: toggleQueue) {
                    Image(systemName: "list.bullet")
                        .frame(width: 44, height: 44)
                        .background(.white.opacity(showQueue ? 0.14 : 0), in: Circle())
                }
                .accessibilityLabel("Queue")
                .accessibilityAddTraits(showQueue ? .isSelected : [])
            }
            .font(.system(size: 20, weight: .medium))
            .buttonStyle(PlayerPress())
            .padding(5)
            .background(.white.opacity(0.07), in: RoundedRectangle(cornerRadius: 24, style: .continuous))
        }
    }
}

private extension View {
    func modeIndicator(_ enabled: Bool) -> some View {
        font(.system(size: 20, weight: .semibold))
            .foregroundStyle(enabled ? Color.pink : .white)
            .frame(width: 48, height: 52)
            .overlay(alignment: .bottom) {
                if enabled {
                    Circle().fill(.pink).frame(width: 4, height: 4).padding(.bottom, 3)
                }
            }
    }
}

/// Keep native release and cancellation, but respond on touch-down.
private struct PlayerPress: ButtonStyle {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    var primary = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .contentShape(Rectangle())
            .background(.white.opacity(configuration.isPressed && !primary ? 0.12 : 0), in: Capsule())
            .brightness(configuration.isPressed && primary ? -0.1 : 0)
            .scaleEffect(configuration.isPressed && !reduceMotion ? (primary ? 0.955 : 0.91) : 1)
            .animation(configuration.isPressed || reduceMotion ? nil : .easeOut(duration: 0.125), value: configuration.isPressed)
    }
}

/// Two halves of one triangle separate into the pause bars. SwiftUI retargets
/// from the presentation value, including when a second tap reverses the first.
private struct FoldGlyph: Shape {
    var progress: CGFloat
    var animatableData: CGFloat {
        get { progress }
        set { progress = newValue }
    }

    func path(in rect: CGRect) -> Path {
        let unit = rect.width / 24
        func point(_ x: CGFloat, _ y: CGFloat, _ endX: CGFloat, _ endY: CGFloat) -> CGPoint {
            CGPoint(x: rect.minX + unit * (x + (endX - x) * progress),
                    y: rect.minY + unit * (y + (endY - y) * progress))
        }
        var shape = Path()
        shape.addLines([point(7.6, 5.2, 6.6, 5.4), point(13.3, 8.6, 9.6, 5.4),
                        point(13.3, 15.4, 9.6, 18.6), point(7.6, 18.8, 6.6, 18.6)])
        shape.closeSubpath()
        shape.addLines([point(13.3, 8.6, 14.4, 5.4), point(19, 12, 17.4, 5.4),
                        point(19, 12, 17.4, 18.6), point(13.3, 15.4, 14.4, 18.6)])
        shape.closeSubpath()
        return shape.union(shape.strokedPath(StrokeStyle(lineWidth: 2 * unit, lineJoin: .round)))
    }
}

/// iOS owns both the route and its volume. Never change the players' gains:
/// those belong to the two decks during a DJ mix.
private struct AudioOutput: View {
    @Environment(\.scenePhase) private var phase
    @State private var outputs = AVAudioSession.sharedInstance().currentRoute.outputs
    @State private var volume = AVAudioSession.sharedInstance().outputVolume
    @State private var dragging = false

    private var remote: [AVAudioSessionPortDescription] {
        outputs.filter { $0.portType != .builtInSpeaker && $0.portType != .builtInReceiver }
    }

    private var name: String {
        if let port = remote.first {
            return remote.count == 1 ? port.portName : "\(port.portName) + \(remote.count - 1)"
        }
        guard !outputs.isEmpty else { return String(localized: "Audio output") }
        return UIDevice.current.userInterfaceIdiom == .pad ? "iPad" : "iPhone"
    }

    private var subtitle: LocalizedStringKey {
        if dragging { return "Volume" }
        return remote.contains(where: { $0.portType == .airPlay }) ? "AirPlay" : "Audio output"
    }

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "airplayaudio")
                .font(.system(size: 21, weight: .medium))
                .foregroundStyle(remote.isEmpty ? Color.white : .pink)
            VStack(alignment: .leading, spacing: 1) {
                Text(verbatim: name)
                    .font(.subheadline.weight(.semibold))
                    .minimumScaleFactor(0.8)
                Text(subtitle)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Text(volume, format: .percent.precision(.fractionLength(0)))
                .font(.footnote.weight(.semibold))
                .monospacedDigit()
                .fixedSize()
        }
        .lineLimit(1)
        .dynamicTypeSize(...DynamicTypeSize.xLarge)
        .padding(.horizontal, 12)
        .frame(maxWidth: .infinity, minHeight: 54, maxHeight: 54)
        .background {
            GeometryReader { geo in
                Color.white.opacity(dragging ? 0.34 : 0.21)
                    .frame(width: geo.size.width * CGFloat(volume))
            }
            .background(.white.opacity(0.07))
            .clipShape(RoundedRectangle(cornerRadius: 24, style: .continuous))
        }
        .accessibilityHidden(true)
        .overlay {
            PickerControl(name: name, volume: $volume, dragging: $dragging, refresh: refresh)
        }
        .onAppear(perform: refresh)
        .onChange(of: phase) { _, phase in if phase == .active { refresh() } }
        .onReceive(NotificationCenter.default.publisher(for: AVAudioSession.routeChangeNotification)
            .merge(with: NotificationCenter.default.publisher(for: AVAudioSession.mediaServicesWereResetNotification))
            .receive(on: DispatchQueue.main)) { _ in refresh() }
        .onReceive(AVAudioSession.sharedInstance().publisher(for: \.outputVolume)
            .receive(on: DispatchQueue.main)) { _ in
                if !dragging { volume = AVAudioSession.sharedInstance().outputVolume }
            }
    }

    private func refresh() {
        let session = AVAudioSession.sharedInstance()
        outputs = session.currentRoute.outputs
        dragging = false
        volume = session.outputVolume
    }

    private struct PickerControl: UIViewRepresentable {
        let name: String
        @Binding var volume: Float
        @Binding var dragging: Bool
        let refresh: () -> Void

        func makeUIView(context: Context) -> Control { Control(self) }

        func updateUIView(_ view: Control, context: Context) {
            view.control = self
            // AVKit exposes its button, not the containing picker, to VoiceOver.
            let button = view.picker.subviews.first { $0 is UIButton } ?? view.picker
            button.accessibilityLabel = String(localized: "Audio output")
            button.accessibilityValue = name
            button.accessibilityIdentifier = "AudioOutput"
        }

        final class Control: UIView, AVRoutePickerViewDelegate {
            var control: PickerControl
            let picker = AVRoutePickerView()
            private let systemVolume = MPVolumeView()
            private var start: Float = 0

            init(_ control: PickerControl) {
                self.control = control
                super.init(frame: .zero)
                // Keep the real system slider mounted under the custom fill. The
                // picker gets taps; recognizing a pan cancels its button touch.
                systemVolume.alpha = 0.02
                addSubview(systemVolume)
                picker.tintColor = .clear
                picker.activeTintColor = .clear
                picker.prioritizesVideoDevices = false
                picker.delegate = self
                addSubview(picker)
                let pan = UIPanGestureRecognizer(target: self, action: #selector(slide))
                pan.maximumNumberOfTouches = 1
                addGestureRecognizer(pan)
            }

            required init?(coder: NSCoder) { nil }

            override func layoutSubviews() {
                super.layoutSubviews()
                systemVolume.frame = bounds
                picker.frame = bounds
            }

            func routePickerViewDidEndPresentingRoutes(_ routePickerView: AVRoutePickerView) {
                control.refresh()
            }

            override func gestureRecognizerShouldBegin(_ gesture: UIGestureRecognizer) -> Bool {
                guard let pan = gesture as? UIPanGestureRecognizer else { return true }
                let v = pan.velocity(in: self)
                return abs(v.x) > abs(v.y)
            }

            @objc private func slide(_ pan: UIPanGestureRecognizer) {
                if pan.state == .began {
                    start = AVAudioSession.sharedInstance().outputVolume
                    control.dragging = true
                }
                guard control.dragging else { return } // route changed mid-drag
                // MPVolumeView may have no usable slider on a fixed-volume output.
                guard let slider = systemVolume.subviews.compactMap({ $0 as? UISlider }).first,
                      slider.isEnabled, !slider.isHidden, bounds.width > 0,
                      pan.state != .cancelled && pan.state != .failed else {
                    control.refresh()
                    return
                }
                let delta = Float(pan.translation(in: self).x / bounds.width)
                let value = min(1, max(0, start + delta))
                slider.setValue(value, animated: false)
                slider.sendActions(for: .valueChanged)
                control.volume = value
                if pan.state == .ended {
                    slider.sendActions(for: .touchUpInside)
                    control.refresh()
                }
            }
        }
    }
}

/// Move one strip, not two independent transitions. Another skip can retarget the
/// strip mid-flight without separating the covers or restarting the outgoing image.
private struct TrackGlide<Content: View>: View {
    private struct Page: Identifiable {
        let id: Int
        let track: TrackRecordDTO
    }

    let track: TrackRecordDTO
    let backwards: Bool
    let stride: CGFloat
    let fades: Bool
    let content: (TrackRecordDTO) -> Content
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var pages: [Page]
    @State private var origin = 0
    @State private var position = 0
    @State private var revision = 0

    init(track: TrackRecordDTO, backwards: Bool, stride: CGFloat, fades: Bool,
         @ViewBuilder content: @escaping (TrackRecordDTO) -> Content) {
        self.track = track
        self.backwards = backwards
        self.stride = stride
        self.fades = fades
        self.content = content
        _pages = State(initialValue: [Page(id: 0, track: track)])
    }

    var body: some View {
        let step = reduceMotion ? 0 : stride
        let dissolve = fades || reduceMotion
        ZStack {
            ForEach(pages) { page in
                let current = page.id == position
                let fade: Animation = current ? .easeIn(duration: 0.16).delay(0.08) : .easeOut(duration: 0.08)
                content(page.track)
                    .animation(fades ? fade : .easeInOut(duration: 0.25)) { view in
                        view.opacity(current || !dissolve ? 1 : 0)
                    }
                    .offset(x: CGFloat(page.id - origin) * step)
                    .allowsHitTesting(current)
                    .accessibilityHidden(!current)
                    .transition(.identity)
            }
        }
        .compositingGroup()
        .offset(x: CGFloat(origin - position) * step)
        .onChange(of: track) { old, song in
            guard let last = pages.last else { return }
            if old.video_id == song.video_id {
                pages[pages.count - 1] = Page(id: last.id, track: song)
                return
            }
            // Install the incoming page at its starting offset first. Inserting it
            // inside withAnimation can put it straight at the final position.
            let target = last.id + (backwards ? -1 : 1)
            withTransaction(Transaction(animation: nil)) {
                pages.removeAll { $0.id == target }
                pages.append(Page(id: target, track: song))
                revision += 1
            }
        }
        .task(id: revision) { @MainActor [change = revision] in
            guard pages.count > 1 else { return }
            // Let the song update finish before starting the strip's animation clock.
            await Task.yield()
            guard !Task.isCancelled, revision == change, let target = pages.last?.id else { return }
            let animation: Animation = reduceMotion ? .easeInOut(duration: 0.25)
                : .timingCurve(0.25, 0.78, 0.23, 1, duration: 0.36)
            withAnimation(animation, completionCriteria: .removed) {
                position = target
            } completion: {
                guard revision == change else { return }
                // Keep the composited strip near its bounds even after many skips.
                withTransaction(Transaction(animation: nil)) {
                    pages.removeAll { $0.id != position }
                    origin = position
                }
            }
        }
    }
}

private extension Optional {
    func asyncFlatMap<T>(_ f: (Wrapped) async -> T?) async -> T? {
        guard let self else { return nil }
        return await f(self)
    }
}

/// This iPhone's song on the seek bar.
private struct Scrubber: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var clock: PlaybackClock

    var body: some View {
        SeekBar(position: clock.positionSecs, duration: clock.durationSecs) { player.seek(to: $0) }
    }
}

/// A slim seek bar with elapsed and remaining time. `seek` runs when a drag ends, or for
/// each VoiceOver adjustment. Until the length is known (a song still loading, or the
/// Mac's with none to give) there's only the empty track and the time elapsed, and no
/// seeking.
struct SeekBar: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let position: Double
    let duration: Double
    let seek: (Double) -> Void
    @State private var dragging: Double?

    var body: some View {
        let known = duration > 0
        let position = known ? min(dragging ?? position, duration) : max(0, position)
        VStack(spacing: 0) {
            GeometryReader { geo in
                let x = known ? geo.size.width * position / duration : 0
                let height: CGFloat = dragging == nil ? 5 : 7
                ZStack(alignment: .leading) {
                    Capsule().fill(.white.opacity(0.2)).frame(height: height)
                    if known {
                        Capsule().fill(.white).frame(width: max(0, x), height: height)
                        Image("SeekOrb")
                            .resizable()
                            .frame(width: 24, height: 24)
                            .shadow(color: .black.opacity(0.55), radius: 2, y: 2)
                            .scaleEffect(dragging == nil || reduceMotion ? 1 : 1.3)
                            .animation(.easeOut(duration: 0.12), value: dragging != nil)
                            .offset(x: x - 12)
                    }
                }
                .frame(maxHeight: .infinity)
                .contentShape(Rectangle())
                .gesture(
                    DragGesture(minimumDistance: 0)
                        .onChanged {
                            if dragging == nil { Haptics.selection() }
                            dragging = min(max(0, $0.location.x / geo.size.width), 1) * duration
                        }
                        .onEnded { _ in
                            if let to = dragging {
                                Haptics.soft()
                                seek(to)
                            }
                            dragging = nil
                        },
                    including: known ? .all : .none
                )
            }
            .frame(height: 44)
            HStack {
                Text(Self.time(position))
                Spacer()
                if known {
                    Text("-" + Self.time(duration - position))
                }
            }
            .font(.caption.monospacedDigit())
            .foregroundStyle(.white.opacity(0.7))
        }
        // A drag cut off by the length going away doesn't come back as a seek.
        .onChange(of: known) { _, known in if !known { dragging = nil } }
        // VoiceOver gets a standard slider: swiping up or down seeks. Without a length,
        // only where it is.
        .accessibilityRepresentation {
            if known {
                Slider(value: Binding(get: { position }, set: { seek(min(max(0, $0), duration)) }), in: 0...duration) {
                    Text("Position")
                }
                .accessibilityValue("\(Self.time(position)) of \(Self.time(duration))")
            } else {
                Text("Position")
                    .accessibilityValue(Self.time(position))
            }
        }
    }

    static func time(_ secs: Double) -> String {
        let total = max(0, Int(secs.rounded(.down)))
        return String(format: "%d:%02d", total / 60, total % 60)
    }
}

/// DJ mixing's one control: a tap turns it on or off for this session, lit while on; a
/// long press opens its settings.
struct DjButton: View {
    @EnvironmentObject private var player: DjAudioEngine
    let openSettings: () -> Void
    @GestureState private var pressed = false

    var body: some View {
        let on = player.djMixEnabled
        Image(systemName: "opticaldisc.fill")
            .font(.system(size: 22))
            .foregroundStyle(on ? Color.pink : .white)
            .frame(width: 44, height: 44)
            .background(.white.opacity(pressed ? 0.12 : 0), in: Circle())
            .contentShape(Rectangle())
            // Recognize both from touch-down. Waiting for a hold to fail
            // before starting tap recognition can lose the tap on release.
            .gesture(
                LongPressGesture(minimumDuration: 0.4)
                    .updating($pressed) { down, state, _ in state = down }
                    .simultaneously(with: TapGesture())
                    .onEnded { gesture in
                        if gesture.first == true {
                            Haptics.medium()
                            openSettings()
                        } else if gesture.second != nil {
                            Haptics.selection()
                            withAnimation(.easeInOut(duration: 0.2)) { player.djMixEnabled.toggle() }
                        }
                    }
            )
            .accessibilityElement()
            .accessibilityLabel("DJ mixing")
            .accessibilityValue(on ? "On" : "Off")
            .accessibilityAddTraits(.isButton)
            .accessibilityAction { player.djMixEnabled.toggle() }
            .accessibilityAction(named: "DJ settings", openSettings)
    }
}

/// Mix now: from the song playing into the next, at the first moment that suits both; a
/// second tap while it waits for that moment calls it off. It's under the next song, in the
/// queue and in DJ mixing's settings, so it names the song only to VoiceOver.
struct MixNowButton: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var store: YtmCoreStore

    /// Whether there's a mix to offer: DJ mixing on, and another song after this one.
    static func offered(by player: DjAudioEngine) -> Bool {
        guard player.djMixEnabled, player.repeatMode != .one, let next = player.upcomingTrack else { return false }
        return next.video_id != player.currentTrack?.video_id
    }

    var body: some View {
        let title = player.upcomingTrack.map { store.displayTitle(for: $0.toInput()) } ?? ""
        let mixing = player.isMixing
        let waiting = player.mixNowPending != nil
        Button {
            Haptics.medium()
            player.mixNow()
        } label: {
            HStack(spacing: 6) {
                Image(systemName: "opticaldisc.fill")
                    .foregroundStyle(Color.pink)
                    .symbolEffect(.pulse, isActive: mixing || waiting)
                Text(mixing ? "Mixing…" : waiting ? "Finding the moment…" : "Mix now")
                    .foregroundStyle(.primary)
                if !mixing {
                    Image(systemName: waiting ? "xmark" : "arrow.right")
                        .font(.caption2.weight(.bold))
                        .foregroundStyle(.secondary)
                }
            }
            .font(.caption.weight(.semibold))
            .lineLimit(1)
            .padding(.horizontal, 10)
            .padding(.vertical, 5)
            .background(alignment: .leading) {
                ZStack(alignment: .leading) {
                    Capsule().fill(Color.pink.opacity(0.14))
                    if mixing { MixFill() }
                }
            }
            .clipShape(Capsule())
            .overlay(Capsule().stroke(Color.pink.opacity(0.35), lineWidth: 1))
            .contentShape(Capsule())
        }
        .buttonStyle(.borderless)
        .disabled(mixing)
        .accessibilityIdentifier("MixNow")
        .accessibilityLabel(mixing ? Text("Mixing into \(title)…") : waiting ? Text("Cancel mix into \(title)") : Text("Mix into \(title)"))
    }

    /// How far the mix has gone, filling the button: alone in reading it, so the fade redraws
    /// only this.
    private struct MixFill: View {
        @EnvironmentObject private var player: DjAudioEngine

        var body: some View {
            GeometryReader { geo in
                Capsule()
                    .fill(Color.pink.opacity(0.45))
                    .frame(width: max(12, geo.size.width * player.mixProgress))
            }
        }
    }
}

/// DJ mixing's settings: the transition coming up, Mix now, and how it mixes. As tall as
/// what it holds, scrolling where that's more than the screen (large text, say).
struct DjSheet: View {
    @EnvironmentObject private var player: DjAudioEngine
    @Environment(\.dismiss) private var dismiss
    @State private var fitted: CGFloat = 400

    var body: some View {
        ScrollView {
            settings
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { fitted = $0 }
        }
        .scrollBounceBehavior(.basedOnSize)
        .presentationDetents([.height(max(240, fitted)), .large])
    }

    private var settings: some View {
        let next = player.upcomingTrack
        return VStack(alignment: .leading, spacing: 18) {
            HStack {
                Label("DJ mixing", systemImage: "opticaldisc.fill")
                    .font(.headline)
                    .foregroundStyle(player.djMixEnabled ? Color.pink : .primary)
                Spacer()
                Toggle("DJ mixing", isOn: $player.djMixEnabled)
                    .labelsHidden()
                    .tint(.pink)
            }

            VStack(alignment: .leading, spacing: 10) {
                Text("Next transition").font(.caption.weight(.semibold)).foregroundStyle(.secondary)
                if let current = player.currentTrack {
                    deck(current)
                    Image(systemName: "arrow.down")
                        .font(.caption.weight(.bold))
                        .foregroundStyle(.secondary)
                        .padding(.leading, 14)
                    if let next, player.repeatMode != .one {
                        deck(next)
                        if MixNowButton.offered(by: player) {
                            MixNowButton()
                                .padding(.leading, 50)
                        }
                    } else {
                        Text(player.repeatMode == .one ? "Repeating this song" : "Nothing after this song")
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                    }
                    if let plan = player.activeTransitionPlan {
                        Label(Self.describe(plan, preset: player.djPreset), systemImage: plan.beat_matched ? "checkmark.seal.fill" : "waveform")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    }
                } else {
                    Text("Nothing playing").font(.subheadline).foregroundStyle(.secondary)
                }
            }
            .opacity(player.djMixEnabled ? 1 : 0.5)

            Toggle(isOn: $player.djAutoMode) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Auto mode")
                        .font(.subheadline.weight(.semibold))
                    Text("Automatically picks the best transition length and tempo match for each pair.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            .tint(.pink)
            .onChange(of: player.djAutoMode) { _, _ in Haptics.selection() }

            if !player.djAutoMode {
                Picker("Transition style", selection: $player.djPreset) {
                    ForEach(DjPreset.allCases) { preset in
                        Text(preset.shortLabel).tag(preset)
                    }
                }
                .pickerStyle(.segmented)
                .onChange(of: player.djPreset) { _, _ in
                    player.recomputeTransitionPlan()
                }
            }

            Button {
                player.reorderQueueForDjMix()
            } label: {
                Label("Reorder queue for harmonic mixing", systemImage: "wand.and.stars")
                    .font(.subheadline.weight(.medium))
                    .frame(maxWidth: .infinity)
            }
            .buttonStyle(.bordered)
            .tint(.pink)
        }
        .padding(20)
    }

    private static func describe(_ plan: DjTransitionPlanDTO, preset: DjPreset) -> String {
        let secs = Int(plan.transition_ms / 1000)
        if plan.beat_matched {
            return String(localized: "Beat-matched · \(secs)s phrase")
        }
        return String(localized: "Smooth \(secs)s \(preset.shortLabel) transition")
    }

    private func deck(_ track: TrackRecordDTO) -> some View {
        HStack(spacing: 10) {
            ArtworkView(url: track.art_url, placeholder: "music.note", size: 40)
            VStack(alignment: .leading, spacing: 1) {
                Text(track.title).font(.subheadline.weight(.medium)).lineLimit(1)
                Text(track.artist).font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
            Spacer(minLength: 4)
            if let bpm = track.bpm {
                Text("\(Int(bpm.rounded())) BPM\(track.musical_key.map { " · \($0)" } ?? "")")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(.pink)
            }
        }
    }
}

/// The queue, in the cover's place in Now Playing: History, greyed, then "Next in queue"
/// (songs queued by hand) and "Next from" the list playing, as on the Mac. It opens on
/// what's next, History a scroll back up. A tap plays a song, dropping the ones before it
/// in its part; a swipe takes it out; Clear empties "Next in queue", whose songs move by
/// their handles (or VoiceOver's Move up and Move down) to change which plays first.
struct NowPlayingQueue: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient

    /// The rows' heights once drawn, kept out of the view's state so measuring a row redraws
    /// nothing; only `filler`, worked out from them, does.
    @State private var heights = RowHeights()
    /// Where the list and "Next in queue" are on screen, kept out of the view's state too.
    @State private var spots = QueueSpots()
    /// Room after what's next, so its top can be scrolled to however little follows.
    @State private var filler: CGFloat = 0
    @State private var viewport: CGFloat = 0
    /// Hidden until scrolled to what's next, so it never shows History first.
    @State private var anchored = false
    /// Where the heading opened on was last drawn, its top on screen.
    @State private var anchorTop: (key: String, top: CGFloat)?
    /// Asks for what's next to be scrolled to the top again, while it isn't yet.
    @State private var anchorRequest = 0
    @State private var drag: Reorder?
    /// Scrolls the list while a song is held by its handle near the top or bottom.
    @State private var edge = EdgeScroll()

    private static let rowInsets = EdgeInsets(top: 0, leading: 24, bottom: 0, trailing: 14)
    private static let handleWidth: CGFloat = 40
    /// What's next's rows counted one by one for `filler`; those after it, as the shortest.
    private static let counted = 24

    var body: some View {
        ScrollViewReader { proxy in
            List {
                history
                let mixPlace = mixPlace
                if !player.upNext.isEmpty {
                    queueHeading
                    ForEach(entries(shownUpNext, mix: mixPlace == .queue)) { entry in
                        switch entry {
                        case .song(let item, let i): manualRow(item, joined: i == 0 && mixPlace == .queue)
                        case .mix: mixRow
                        }
                    }
                }
                if !player.nextFrom.isEmpty {
                    fromHeading
                    ForEach(entries(player.nextFrom, mix: mixPlace == .from)) { entry in
                        switch entry {
                        case .song(let item, let i): fromRow(item, at: i, joined: i == 0 && mixPlace == .from)
                        case .mix: mixRow
                        }
                    }
                }
                if player.upNext.isEmpty && player.nextFrom.isEmpty {
                    nothingNext
                }
                Color.clear
                    .frame(height: filler)
                    .listRowInsets(EdgeInsets())
                    .listRowSeparator(.hidden)
                    .listRowBackground(Color.clear)
                    .accessibilityHidden(true)
            }
            .listStyle(.plain)
            .scrollContentBackground(.hidden)
            .environment(\.defaultMinListRowHeight, 0)
            .scrollDisabled(drag.map { $0.landing == nil } ?? false)
            .accessibilityIdentifier("NowPlayingQueue")
            .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height in
                viewport = height
                fit()
            }
            .onGeometryChange(for: CGFloat.self) { $0.frame(in: .global).minY } action: { top in
                spots.list = top
                settle()
            }
            .onChange(of: player.upNext.count + player.nextFrom.count) { _, _ in fit() }
            .onChange(of: mixPlace) { _, _ in fit() }
            // "Next in queue" changed under a song being dragged (one ended, say): the drag is
            // dropped, moving nothing.
            .onChange(of: player.upNext.map(\.id)) { _, _ in
                if drag?.landing == nil, drag != nil { cancelDrag() }
            }
            // "Next in queue" emptied (Clear, its last song swiped away or played) while its
            // heading showed: what's next after it comes up to the top in its place, rather
            // than the list keeping some other row's place and History coming into view.
            .onChange(of: player.upNext.isEmpty) { _, empty in
                guard empty, anchored, let top = spots.queueHeading.map({ $0 - spots.list }) else { return }
                spots.queueHeading = nil
                guard top > -(heights["queue"] ?? 44), top < viewport else { return }
                withAnimation(.snappy(duration: 0.25)) { proxy.scrollTo(anchorId, anchor: .top) }
            }
            // Opened, it's at the top of what's next: "Next in queue", or with none, "Next from".
            // Asked again as the room under it grows and wherever its heading turns out to be,
            // until the heading is at the top (`reached`), and only then shown.
            .onChange(of: viewport > 0, initial: true) { _, ready in
                guard ready && !anchored else { return }
                proxy.scrollTo(anchorId, anchor: .top)
                settle()
            }
            .onChange(of: filler) { _, _ in
                if viewport > 0 && !anchored { proxy.scrollTo(anchorId, anchor: .top) }
            }
            .onChange(of: anchorRequest) { _, _ in
                if !anchored { proxy.scrollTo(anchorId, anchor: .top) }
            }
            .onDisappear { cancelDrag() }
            // Shown anyway should its heading never come to the top, rather than stay hidden.
            .task {
                try? await Task.sleep(for: .milliseconds(750))
                if !Task.isCancelled { reveal() }
            }
        }
        .opacity(anchored ? 1 : 0)
        .overlay(alignment: .topLeading) { lifted }
        .mask {
            VStack(spacing: 0) {
                LinearGradient(colors: [.clear, .black], startPoint: .top, endPoint: .bottom).frame(height: 10)
                Color.black
                LinearGradient(colors: [.black, .clear], startPoint: .top, endPoint: .bottom).frame(height: 22)
            }
        }
        // History's swipes are confirmed here, over the queue's foot.
        .queueConfirmations()
    }

    private var anchorId: String {
        !player.upNext.isEmpty ? "queue" : !player.nextFrom.isEmpty ? "from" : "nothing"
    }

    /// A heading drawn with its top `top` on screen.
    private func reached(_ key: String, top: CGFloat) {
        if key == "queue" { spots.queueHeading = top }
        guard !anchored, key == anchorId else { return }
        anchorTop = (key, top)
        settle()
    }

    /// The heading opened on, at the top, shows the list; anywhere else, it's scrolled to again.
    private func settle() {
        guard !anchored, viewport > 0, let anchorTop, anchorTop.key == anchorId else { return }
        if abs(anchorTop.top - spots.list) <= 1 {
            reveal()
        } else {
            anchorRequest &+= 1
        }
    }

    private func reveal() {
        guard !anchored else { return }
        withAnimation(.easeOut(duration: 0.18)) { anchored = true }
    }

    // MARK: History

    private struct Past: Identifiable {
        let id: String
        let item: QueueItem
    }

    /// Songs played before: the library's (synced from other devices too), then this
    /// session's, the latest last, just above what's next. Ids stay the same from one redraw
    /// to the next, so reading History keeps its place.
    private var past: [Past] {
        let session = Array(player.history.suffix(10))
        var seen = Set(session.map(\.track.video_id))
        if let current = player.currentTrack?.video_id { seen.insert(current) }
        var synced: [Past] = []
        var fromLibrary = true
        #if DEBUG
        if Demo.isOn && Demo.queueHistory { fromLibrary = false }
        #endif
        if fromLibrary {
            for event in store.recentHistory where synced.count < 10 {
                guard seen.insert(event.video_id).inserted else { continue }
                let record = store.tracksById[event.video_id] ?? TrackRecordDTO(queued: event.toTrackInput())
                synced.append(Past(id: "synced-\(event.id)", item: QueueItem(record)))
            }
        }
        var ids = Set<String>()
        return (synced.reversed() + session.map { Past(id: $0.id.uuidString, item: $0) }).filter { ids.insert($0.id).inserted }
    }

    @ViewBuilder private var history: some View {
        let past = past
        if !past.isEmpty {
            Text("History")
                .font(.headline)
                .foregroundStyle(.white.opacity(0.5))
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.top, 6)
                .padding(.bottom, 4)
                .accessibilityAddTraits(.isHeader)
                .heading()
            ForEach(past) { entry in
                SongRow(track: entry.item.track, origin: entry.item.origin)
                    .opacity(0.5)
                    .padding(.vertical, 5)
                    .songRowActions(entry.item.track.toInput(), from: entry.item.origin) {
                        Haptics.tap()
                        player.playList([entry.item], startAt: 0, context: .named("History"))
                        return nil
                    }
                    .row()
            }
        }
    }

    // MARK: What's next

    private var queueHeading: some View {
        HStack(alignment: .firstTextBaseline) {
            Text("Next in queue")
                .font(.title3.bold())
                .accessibilityAddTraits(.isHeader)
            Spacer()
            Button("Clear") {
                Haptics.tap()
                // The room under what's next grows as the songs go, so the list doesn't
                // jump back: "Next from" comes up to where "Next in queue" was.
                withAnimation(.snappy(duration: 0.25)) {
                    player.clearManual()
                    fit()
                }
            }
            .font(.body)
            .foregroundStyle(.white.opacity(0.85))
            .buttonStyle(.borderless)
        }
        .padding(.top, 12)
        .padding(.bottom, 4)
        .measured("queue", in: heights, then: fit)
        .onGeometryChange(for: CGFloat.self) { $0.frame(in: .global).minY } action: { reached("queue", top: $0) }
        .background { ScrollViewFinder { [edge] list in edge.view = list }.accessibilityHidden(true) }
        .id("queue")
        .heading()
    }

    /// The cover of the playlist playing, where the library has it; none otherwise, rather
    /// than a song's.
    private var contextArt: String? {
        guard let id = player.contextPlaylistId else { return nil }
        return client.playlists.first { $0.id == id }?.artURL
    }

    /// "Next from", then the list's name under it, read as one: "Next from: <name>".
    @ViewBuilder private var fromHeading: some View {
        Group {
            if let name = player.contextName {
                HStack(spacing: 10) {
                    if let art = contextArt {
                        ArtworkView(url: art, placeholder: "music.note", size: 36, corner: 5)
                    }
                    VStack(alignment: .leading, spacing: 1) {
                        Text("Next from")
                            .font(.caption.weight(.medium))
                            .foregroundStyle(.white.opacity(0.6))
                        Text(verbatim: name)
                            .font(.headline)
                            .lineLimit(1)
                    }
                    Spacer(minLength: 0)
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(Text("Next from: \(name)"))
            } else {
                Text("Next up")
                    .font(.title3.bold())
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .accessibilityAddTraits([.isHeader, .isStaticText])
        .padding(.top, 16)
        .padding(.bottom, 6)
        .measured("from", in: heights, then: fit)
        .onGeometryChange(for: CGFloat.self) { $0.frame(in: .global).minY } action: { reached("from", top: $0) }
        .id("from")
        .heading()
    }

    private var nothingNext: some View {
        VStack(spacing: 4) {
            Text("Nothing up next")
                .font(.headline)
            Text("Play next and Add to queue put songs here.")
                .font(.subheadline)
                .foregroundStyle(.white.opacity(0.6))
                .multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 28)
        .accessibilityElement(children: .combine)
        .measured("nothing", in: heights, then: fit)
        .onGeometryChange(for: CGFloat.self) { $0.frame(in: .global).minY } action: { reached("nothing", top: $0) }
        .id("nothing")
        .heading()
    }

    /// A song queued by hand, with its handle at the trailing edge. While it's dragged, the
    /// row keeps its place empty and the song follows the finger over the list (`lifted`).
    private func manualRow(_ item: QueueItem, joined: Bool) -> some View {
        let song = item.track.toInput()
        return face(item)
            .songRowActions(song, from: item.origin, remove: {
                player.unqueue(item.id)
                fit()
            }) {
                if let i = player.upNext.firstIndex(where: { $0.id == item.id }) { player.jump(toQueued: i) }
                return nil
            }
            .overlay(alignment: .trailing) { handle(item, title: store.displayTitle(for: song)) }
            .opacity(drag?.id == item.id ? 0 : 1)
            .measured(item.id.uuidString, in: heights, then: fit)
            .row()
            .listRowSeparator(joined ? .hidden : .automatic, edges: .bottom)
    }

    /// A manual row's song and the room its handle takes.
    private func face(_ item: QueueItem) -> some View {
        SongRow(track: item.track, origin: item.origin)
            .padding(.vertical, 5)
            .padding(.trailing, Self.handleWidth - 10)
    }

    private var grip: some View {
        Image(systemName: "line.3.horizontal")
            .font(.body.weight(.semibold))
            .foregroundStyle(.white.opacity(0.6))
            .frame(width: Self.handleWidth)
            .frame(maxHeight: .infinity)
            .contentShape(Rectangle())
    }

    private func handle(_ item: QueueItem, title: String) -> some View {
        let index = player.upNext.firstIndex { $0.id == item.id }
        return grip
            .reorderDrag(list: { [spots] in spots.list }) { phase, y, grab in reorder(item, phase, y: y, grab: grab) }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(Text("Reorder \(title)"))
            .accessibilityIdentifier("Reorder \(title)")
            .accessibilityHint(Text("Drag to change when it plays."))
            .accessibilityActions {
                if let index, index > 0 {
                    Button("Move up") { player.move(queued: index, to: index - 1) }
                }
                if let index, index < player.upNext.count - 1 {
                    Button("Move down") { player.move(queued: index, to: index + 1) }
                }
            }
    }

    private func fromRow(_ item: QueueItem, at index: Int, joined: Bool) -> some View {
        HStack(spacing: 6) {
            SongRow(track: item.track, origin: item.origin)
            if player.isSmartPick(item.track.video_id) {
                Image(systemName: "sparkles")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.pink)
                    .accessibilityLabel("Smart Shuffle pick")
            }
        }
        .padding(.vertical, 5)
        .songRowActions(item.track.toInput(), from: item.origin, remove: {
            if let i = player.nextFrom.firstIndex(where: { $0.id == item.id }) { player.remove(nextFrom: i) }
        }) {
            if let i = player.nextFrom.firstIndex(where: { $0.id == item.id }) { player.jump(toNextFrom: i) }
            return nil
        }
        .measured(item.id.uuidString, in: heights, then: index < Self.counted ? fit : nil)
        .row()
        .listRowSeparator(joined ? .hidden : .automatic, edges: .bottom)
    }

    // MARK: Mix now

    /// The part whose first song is what plays next, Mix now under it, while there's a mix
    /// to offer: "Next in queue" when it has songs, otherwise "Next from". None when what's
    /// next isn't shown first (repeating the list from its start, say).
    private enum MixPlace { case queue, from }

    private var mixPlace: MixPlace? {
        guard MixNowButton.offered(by: player), let next = player.upcomingTrack?.video_id else { return nil }
        if let first = player.upNext.first { return first.track.video_id == next ? .queue : nil }
        return player.nextFrom.first?.track.video_id == next ? .from : nil
    }

    /// A part's rows: its songs, and Mix now as a row of its own under the first, so a song
    /// dragged into first place keeps its row (and its handle's touch).
    private enum Entry: Identifiable {
        case song(QueueItem, Int)
        case mix

        var id: AnyHashable {
            switch self {
            case .song(let item, _): item.id
            case .mix: "mix"
            }
        }
    }

    private func entries(_ items: [QueueItem], mix: Bool) -> [Entry] {
        var entries = items.enumerated().map { Entry.song($0.element, $0.offset) }
        if mix, !entries.isEmpty { entries.insert(.mix, at: 1) }
        return entries
    }

    /// Mix now, under the next song's title, past its cover.
    private var mixRow: some View {
        MixNowButton()
            .padding(.leading, 53)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.bottom, 8)
            .measured("mix", in: heights, then: fit)
            .row()
            .listRowSeparator(.hidden, edges: .top)
    }

    /// Mix now's row's height in "Next in queue", after its first song, while it's there.
    private var mixGap: CGFloat {
        mixPlace == .queue ? heights["mix"] ?? 0 : 0
    }

    /// What's next's height, row by row as far as `counted` (headings too), the rest as the
    /// shortest row; the room under it is what the list's height leaves.
    private func fit() {
        var keys: [String] = []
        var rows = 0
        let mixPlace = mixPlace
        if !player.upNext.isEmpty {
            keys.append("queue")
            keys += player.upNext.map(\.id.uuidString)
            rows += player.upNext.count
            if mixPlace == .queue { keys.append("mix") }
        }
        if !player.nextFrom.isEmpty {
            keys.append("from")
            keys += player.nextFrom.prefix(Self.counted).map(\.id.uuidString)
            rows += player.nextFrom.count
            if mixPlace == .from { keys.append("mix") }
        }
        if keys.isEmpty { keys = ["nothing"] }
        var total: CGFloat = 0
        var shortest: CGFloat?
        var counted = 0
        for key in keys {
            guard let height = heights[key] else { continue }
            total += height
            if !["queue", "from", "nothing", "mix"].contains(key) {
                counted += 1
                shortest = min(shortest ?? height, height)
            }
        }
        // Rows not yet drawn count as the shortest drawn, or nothing before any is: the
        // room comes out too large rather than too small, so the top can always be reached.
        total += CGFloat(rows - counted) * (shortest ?? 0)
        let room = max(0, viewport - total)
        if abs(room - filler) > 0.5 { filler = room }
    }

    // MARK: Reordering

    /// A song queued by hand being dragged by its handle; heights down the list as on screen.
    private struct Reorder {
        let id: QueueItem.ID
        let height: CGFloat
        let startY: CGFloat
        /// Its row's top when it was picked up.
        let rowTop: CGFloat
        /// How far it can go up (negative) and down, staying within "Next in queue".
        let reach: ClosedRange<CGFloat>
        /// "Next in queue"'s first row's top, and its rows' height.
        let sectionTop: CGFloat
        let span: CGFloat
        /// Mix now's row under the first song, which stays there as songs move.
        let gap: CGFloat
        var y: CGFloat
        /// How far the list has scrolled under it since (`EdgeScroll`).
        var scrolled: CGFloat = 0
        /// "Next in queue" when it was picked up: changed since, letting go moves nothing.
        let order: [QueueItem.ID]
        /// Its place in "Next in queue" were it let go now.
        var to: Int
        /// Let go, the top of the row it's settling into.
        var landing: CGFloat?

        /// How far it has gone down the list, scrolling too, staying within "Next in queue".
        var shift: CGFloat { min(max(y - startY + scrolled, reach.lowerBound), reach.upperBound) }
        /// Its top on screen.
        var top: CGFloat { landing ?? rowTop + shift - scrolled }
    }

    /// "Next in queue" as it's drawn: the song being dragged in the place it would go.
    private var shownUpNext: [QueueItem] {
        var items = player.upNext
        guard let drag, let i = items.firstIndex(where: { $0.id == drag.id }) else { return items }
        let moving = items.remove(at: i)
        items.insert(moving, at: min(drag.to, items.count))
        return items
    }

    private func height(of item: QueueItem) -> CGFloat {
        heights[item.id.uuidString] ?? 58
    }

    private func reorder(_ item: QueueItem, _ phase: ReorderPhase, y: CGFloat, grab: CGFloat?) {
        switch phase {
        case .began:
            guard drag?.landing != nil || drag == nil,
                  let from = player.upNext.firstIndex(where: { $0.id == item.id }) else { return }
            let sizes = player.upNext.map(height(of:))
            let gap = mixGap
            let above = Self.tops(sizes, gap: gap)[from]
            let height = sizes[from]
            let rowTop = y - min(max(grab ?? height / 2, 0), height)
            let span = sizes.reduce(0, +) + gap
            // Its top in last place: under the rest, and Mix now's row should any be above.
            let last = span - height - (sizes.count > 1 ? 0 : gap)
            Haptics.soft()
            drag = Reorder(id: item.id, height: height, startY: y, rowTop: rowTop,
                           reach: -above...(last - above),
                           sectionTop: rowTop - above, span: span, gap: gap, y: y,
                           order: player.upNext.map(\.id), to: from)
            edge.step = { delta in scrolled(by: delta) }
        case .moved:
            guard var moving = drag, moving.id == item.id, moving.landing == nil else { return }
            moving.y = y
            drag = moving
            retarget(moving)
            edge.run(edgeSpeed(moving))
        case .ended:
            guard let moving = drag, moving.id == item.id, moving.landing == nil else { return }
            stopScrolling()
            guard player.upNext.map(\.id) == moving.order else { return cancelDrag() }
            if let from = player.upNext.firstIndex(where: { $0.id == moving.id }), from != moving.to {
                player.move(queued: from, to: moving.to)
                Haptics.soft()
            }
            // Into its row's place, then the row shows it again.
            let before = player.upNext.prefix { $0.id != moving.id }
            let landing = moving.sectionTop - moving.scrolled + before.map(height(of:)).reduce(0, +)
                + (before.isEmpty ? 0 : moving.gap)
            withAnimation(.snappy(duration: 0.2)) {
                drag?.landing = landing
            } completion: {
                if drag?.id == moving.id, drag?.landing != nil { drag = nil }
            }
        }
    }

    /// The drag over: the list stops scrolling for it, and lets go of what it held.
    private func stopScrolling() {
        edge.stop()
        edge.step = nil
    }

    /// The drag dropped where it was picked up, moving nothing.
    private func cancelDrag() {
        stopScrolling()
        drag = nil
    }

    /// The place the dragged song would go now, shown by the rows making room for it.
    private func retarget(_ moving: Reorder) {
        let to = place(of: moving)
        if to != moving.to {
            Haptics.selection()
            withAnimation(.snappy(duration: 0.22)) { drag?.to = to }
        }
    }

    /// The list scrolled `delta` under the song held near its edge: the song stays under
    /// the finger, so it has gone that much further through "Next in queue".
    private func scrolled(by delta: CGFloat) {
        guard var moving = drag, moving.landing == nil else { return stopScrolling() }
        moving.scrolled += delta
        drag = moving
        retarget(moving)
        edge.run(edgeSpeed(moving))
    }

    /// How fast the list scrolls under the song held, in points a second (up negative): held
    /// near the top or bottom, having been moved that way, faster the nearer the edge; none
    /// once the rest of "Next in queue" that way is in view or it's in its first or last place.
    private func edgeSpeed(_ moving: Reorder) -> CGFloat {
        guard moving.landing == nil, viewport > 0 else { return 0 }
        let zone = min(64, viewport / 4)
        let gone = moving.y - moving.startY + moving.scrolled
        let sectionTop = moving.sectionTop - moving.scrolled
        func speed(_ depth: CGFloat) -> CGFloat {
            let depth = min(max(depth, 0), 1)
            return 80 + 620 * depth * depth
        }
        // The list's top fades over 10 points, its bottom over 22.
        if moving.y < zone, moving.y < moving.startY - 4, gone > moving.reach.lowerBound, sectionTop < 10 {
            return -speed((zone - moving.y) / zone)
        }
        if moving.y > viewport - zone, moving.y > moving.startY + 4, gone < moving.reach.upperBound,
           sectionTop + moving.span > viewport - 22 {
            return speed((moving.y - (viewport - zone)) / zone)
        }
        return 0
    }

    /// Where the dragged song would go: past each row whose middle it has crossed, its top
    /// going up or its bottom going down.
    private func place(of moving: Reorder) -> Int {
        let items = player.upNext
        guard let from = items.firstIndex(where: { $0.id == moving.id }) else { return moving.to }
        let sizes = items.map(height(of:))
        let tops = Self.tops(sizes, gap: moving.gap)
        let top = tops[from] + moving.shift
        let bottom = top + sizes[from]
        var to = from
        var j = from - 1
        while j >= 0, top < tops[j] + sizes[j] / 2 {
            to = j
            j -= 1
        }
        j = from + 1
        while j < items.count, bottom > tops[j] + sizes[j] / 2 {
            to = j
            j += 1
        }
        return to
    }

    /// Each row's top down "Next in queue", from rows `sizes` high and Mix now's row, `gap`
    /// high, after the first.
    private static func tops(_ sizes: [CGFloat], gap: CGFloat) -> [CGFloat] {
        var tops: [CGFloat] = []
        var y: CGFloat = 0
        for size in sizes {
            tops.append(y)
            y += size
            if tops.count == 1 { y += gap }
        }
        return tops
    }

    /// The song being dragged, lifted over the list under the finger.
    @ViewBuilder private var lifted: some View {
        if let drag, let item = player.upNext.first(where: { $0.id == drag.id }) {
            face(item)
                .overlay(alignment: .trailing) { grip }
                .padding(Self.rowInsets)
                .frame(maxWidth: .infinity)
                .frame(height: drag.height)
                .background {
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .fill(.white.opacity(0.14))
                        .padding(.horizontal, 10)
                        .shadow(color: .black.opacity(0.35), radius: 14, y: 6)
                }
                .scaleEffect(drag.landing == nil ? 1.03 : 1)
                .offset(y: drag.top)
                .allowsHitTesting(false)
                .accessibilityHidden(true)
        }
    }
}

/// Heights by row, written as rows are drawn without redrawing anything.
private final class RowHeights {
    private var values: [String: CGFloat] = [:]

    subscript(key: String) -> CGFloat? {
        get { values[key] }
        set { values[key] = newValue }
    }
}

private enum ReorderPhase { case began, moved, ended }

/// Scrolls the queue's list frame by frame at the speed asked for, within its content,
/// telling `step` how far each frame went: a song held by its handle near the list's edge
/// moves on through the songs out of view without being let go.
@MainActor
private final class EdgeScroll: NSObject {
    weak var view: UIScrollView?
    var step: ((CGFloat) -> Void)?
    private var link: CADisplayLink?
    /// Points a second, up negative.
    private var speed: CGFloat = 0

    func run(_ speed: CGFloat) {
        guard speed != 0, view != nil else { return stop() }
        self.speed = speed
        guard link == nil else { return }
        let link = CADisplayLink(target: self, selector: #selector(tick(_:)))
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    func stop() {
        link?.invalidate()
        link = nil
        speed = 0
    }

    @objc private func tick(_ link: CADisplayLink) {
        guard let view, speed != 0 else { return stop() }
        let frame = min(max(link.targetTimestamp - link.timestamp, 0), 1.0 / 30)
        let inset = view.adjustedContentInset
        let lowest = -inset.top
        let highest = max(lowest, view.contentSize.height - view.bounds.height + inset.bottom)
        let from = view.contentOffset.y
        let to = min(max(from + speed * CGFloat(frame), lowest), highest)
        guard abs(to - from) > 0.01 else { return }
        view.contentOffset.y = to
        step?(to - from)
    }
}

/// Finds the list it's drawn in, for `EdgeScroll`: the collection view a SwiftUI list is.
private struct ScrollViewFinder: UIViewRepresentable {
    let found: (UIScrollView) -> Void

    func makeUIView(context: Context) -> Probe {
        let probe = Probe()
        probe.isUserInteractionEnabled = false
        probe.found = found
        return probe
    }

    func updateUIView(_ probe: Probe, context: Context) { probe.found = found }

    final class Probe: UIView {
        var found: ((UIScrollView) -> Void)?

        override func didMoveToWindow() {
            super.didMoveToWindow()
            guard window != nil else { return }
            var nearest: UIScrollView?
            var view = superview
            while let current = view {
                if let list = current as? UICollectionView {
                    found?(list)
                    return
                }
                if nearest == nil, let scroll = current as? UIScrollView { nearest = scroll }
                view = current.superview
            }
            if let nearest { found?(nearest) }
        }
    }
}

private extension View {
    /// A row of the queue: edge to edge over Now Playing's colour.
    func row() -> some View {
        listRowInsets(EdgeInsets(top: 0, leading: 24, bottom: 0, trailing: 14))
            .listRowBackground(Color.clear)
            .listRowSeparatorTint(.white.opacity(0.12))
    }

    /// A heading of the queue's: a row with no line under it.
    func heading() -> some View {
        row().listRowSeparator(.hidden)
    }

    /// Notes the row's height under `key`; `then` runs when it changes.
    func measured(_ key: String, in heights: RowHeights, then changed: (() -> Void)?) -> some View {
        onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height in
            guard heights[key] != height else { return }
            heights[key] = height
            changed?()
        }
    }

    /// The handle's drag: `track` gets each phase with the finger's height down the list (its
    /// top on screen `list`) and, as it begins, how far down the handle it is (nil where that
    /// isn't known). Heights are the screen's, not the row's: the row moves while it's dragged.
    @ViewBuilder
    func reorderDrag(list: @escaping () -> CGFloat, _ track: @escaping (ReorderPhase, CGFloat, CGFloat?) -> Void) -> some View {
        if #available(iOS 18.0, *) {
            gesture(HandlePress(list: list, track: track))
        } else {
            modifier(HandleDrag(list: list, track: track))
        }
    }
}

/// Where the queue's list and its "Next in queue" heading are on screen (global tops).
private final class QueueSpots {
    var list: CGFloat = 0
    /// While "Next in queue" is drawn.
    var queueHeading: CGFloat?
}

/// The handle's drag before iOS 18. A drag cancelled ends too: `onEnded` doesn't hear
/// that, but `dragging` going back does.
private struct HandleDrag: ViewModifier {
    let list: () -> CGFloat
    let track: (ReorderPhase, CGFloat, CGFloat?) -> Void
    @GestureState private var dragging = false

    func body(content: Content) -> some View {
        content
            .highPriorityGesture(
                DragGesture(minimumDistance: 0, coordinateSpace: .global)
                    .updating($dragging) { _, on, _ in on = true }
                    .onChanged { value in
                        track(.began, value.startLocation.y - list(), nil)
                        track(.moved, value.location.y - list(), nil)
                    }
                    .onEnded { value in track(.ended, value.location.y - list(), nil) }
            )
            .onChange(of: dragging) { _, on in
                if !on { track(.ended, 0, nil) }
            }
    }
}

/// A press on a queue row's handle, taking the touch from the moment it lands: the list
/// doesn't scroll, the row neither swipes nor plays, and its menu doesn't open, so the song
/// moves straight away under the finger.
@available(iOS 18.0, *)
private struct HandlePress: UIGestureRecognizerRepresentable {
    let list: () -> CGFloat
    let track: (ReorderPhase, CGFloat, CGFloat?) -> Void

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator { Coordinator() }

    func makeUIGestureRecognizer(context: Context) -> UILongPressGestureRecognizer {
        let press = UILongPressGestureRecognizer()
        press.minimumPressDuration = 0
        press.allowableMovement = .greatestFiniteMagnitude
        press.delegate = context.coordinator
        return press
    }

    func handleUIGestureRecognizerAction(_ press: UILongPressGestureRecognizer, context: Context) {
        let y = context.coordinator.height(of: press) ?? context.converter.location(in: .global).y - list()
        switch press.state {
        case .began: track(.began, y, context.converter.localLocation.y)
        case .changed: track(.moved, y, nil)
        case .ended, .cancelled: track(.ended, y, nil)
        default: break
        }
    }

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        private weak var list: UICollectionView?

        /// The touch's height down the list it's on, as on screen, from the list itself: the
        /// same wherever the row under it goes as the song moves.
        func height(of press: UIGestureRecognizer) -> CGFloat? {
            if list == nil {
                var view = press.view
                while let current = view, !(current is UICollectionView) { view = current.superview }
                list = view as? UICollectionView
            }
            guard let list else { return nil }
            return press.location(in: list).y - list.bounds.minY
        }

        /// Everything else on the handle (the list's scroll, the row's swipe, tap and menu,
        /// Now Playing's drag down) waits for this, which begins at once.
        func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldBeRequiredToFailBy other: UIGestureRecognizer) -> Bool {
            true
        }
    }
}
