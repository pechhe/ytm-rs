import SwiftUI

/// The playing song, full screen: its cover over a gradient of the cover's own colour,
/// the transport, and the DJ and queue buttons. Sized to fit without scrolling. It zooms
/// out of the player, and a drag down takes it back in. While the radio is the player,
/// it's the station's instead, and while the Mac is, the Mac's.
struct NowPlayingView: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var handoff: HandoffModel
    @Environment(\.dismiss) private var dismiss

    private static let defaultBackdrop = UIColor(red: 0.28, green: 0.2, blue: 0.24, alpha: 1)
    /// The cover's colour once worked out; the last song's until the next one's is.
    @State private var worked: UIColor?
    @State private var showMenu = false
    @State private var showDj = false
    /// The show's picture on the radio, once it's there to see.
    @State private var pictured: String?
    @State private var showQueue = false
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
        .simultaneousGesture(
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
        )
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
            DjSheet().presentationDetents([.height(400), .large])
                .environment(\.openArtist, nil)
        }
        .sheet(isPresented: $showComments) {
            if let track = player.currentTrack {
                CommentsSheet(videoId: track.video_id, songTitle: store.displayTitle(for: track.toInput()))
                    .presentationDetents([.medium, .large])
            }
        }
        .sheet(isPresented: $showQueue, onDismiss: openPendingArtist) {
            QueueSheet().presentationDetents([.medium, .large])
                .environment(\.openArtist) { route in
                    pendingArtist = route
                    showQueue = false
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
    /// cap so it stays near the top, and the rest below it.
    private func content(_ track: TrackRecordDTO) -> some View {
        VStack(spacing: 0) {
            VStack(spacing: 0) {
                topBar(context: player.contextName ?? track.album ?? String(localized: "Now Playing"))
                gap(min: 8, max: 36)
                cover(track)
            }
            .layoutPriority(1)

            gap(min: 16, max: .infinity)
            titleRow(track)
            gap(min: 14, max: 36)
            Scrubber()
            if player.djMixEnabled && player.upcomingTrack != nil && player.repeatMode != .one {
                gap(min: 8, max: 14)
                mixNowPill
                gap(min: 8, max: 18)
            } else {
                gap(min: 8, max: 32)
            }
            transport
            gap(min: 6, max: 28)
            bottomRow
                .padding(.bottom, 8)
        }
        .padding(.horizontal, 24)
    }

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

    private var mixNowPill: some View {
        let nextTitle = player.upcomingTrack?.title ?? ""
        let waiting = player.mixNowPending != nil
        return Button {
            guard !player.isMixing else { return }
            Haptics.medium()
            player.mixNow()
        } label: {
            ZStack(alignment: .leading) {
                Capsule()
                    .fill(.white.opacity(player.isMixing ? 0.16 : 0.13))
                if player.isMixing {
                    GeometryReader { geo in
                        Capsule()
                            .fill(Color.pink.opacity(0.65))
                            .frame(width: max(20, geo.size.width * player.mixProgress))
                    }
                }
                HStack(spacing: 8) {
                    Image(systemName: "opticaldisc.fill")
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(player.isMixing ? .white : Color.pink)
                        .symbolEffect(.pulse, isActive: player.isMixing || waiting)
                    Text(player.isMixing ? "Mixing into \(nextTitle)…" : (waiting ? "Finding the moment for \(nextTitle)…" : "Mix into \(nextTitle)"))
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(.white)
                        .lineLimit(1)
                    Spacer(minLength: 0)
                    if !player.isMixing {
                        Image(systemName: waiting ? "xmark" : "arrow.right")
                            .font(.caption.weight(.bold))
                            .foregroundStyle(.white.opacity(0.75))
                    }
                }
                .padding(.horizontal, 14)
            }
            .frame(height: 36)
            .clipShape(Capsule())
            .overlay(Capsule().stroke(.white.opacity(player.isMixing ? 0.32 : 0.16), lineWidth: 1))
        }
        .buttonStyle(.plain)
        .disabled(player.isMixing)
    }

    private var transport: some View {
        HStack {
            Button {
                Haptics.selection()
                player.toggleShuffle()
            } label: {
                ZStack(alignment: .topTrailing) {
                    Image(systemName: "shuffle")
                        .font(.title3.weight(.semibold))
                        .foregroundStyle(player.shuffleMode != .off ? Color.pink : .white)
                    if player.shuffleMode == .smart {
                        Image(systemName: "sparkles")
                            .font(.system(size: 10, weight: .bold))
                            .foregroundStyle(Color.pink)
                            .offset(x: 6, y: -5)
                            .symbolEffect(.pulse, isActive: player.isLoadingSmartPicks)
                    }
                }
                .frame(width: 44, height: 44)
            }
            .accessibilityLabel(
                player.shuffleMode == .smart ? "Smart Shuffle on" :
                (player.shuffleMode == .normal ? "Shuffle on" : "Shuffle off")
            )
            Spacer()
            Button {
                Haptics.tap()
                player.previous()
            } label: {
                Image(systemName: "backward.end.fill").font(.title).frame(width: 52, height: 52)
            }
            .accessibilityLabel("Previous")
            Spacer()
            Button {
                Haptics.medium()
                player.togglePlayPause()
            } label: {
                Image(systemName: player.isPlaying ? "pause.fill" : "play.fill")
                    .font(.system(size: 30, weight: .bold))
                    .foregroundStyle(.black)
                    .frame(width: 68, height: 68)
                    .background(Circle().fill(.white))
            }
            .accessibilityLabel(player.isPlaying ? "Pause" : "Play")
            Spacer()
            Button {
                Haptics.tap()
                player.next(manual: true)
            } label: {
                Image(systemName: "forward.end.fill").font(.title).frame(width: 52, height: 52)
            }
            .accessibilityLabel("Next")
            Spacer()
            Button {
                Haptics.selection()
                player.cycleRepeat()
            } label: {
                Image(systemName: player.repeatMode == .one ? "repeat.1" : "repeat")
                    .font(.title3.weight(.semibold))
                    .foregroundStyle(player.repeatMode == .off ? .white : Color.pink)
                    .frame(width: 44, height: 44)
            }
            .accessibilityLabel(player.repeatMode == .off ? "Repeat off" : player.repeatMode == .all ? "Repeat all" : "Repeat one")
        }
        .padding(.horizontal, -10)
        .buttonStyle(.plain)
    }

    private var bottomRow: some View {
        HStack {
            DjButton { showDj = true }
            Spacer()
            if let track = player.currentTrack, !track.is_upload, !track.video_id.hasPrefix("file://") {
                Button { showComments = true } label: {
                    Image(systemName: "bubble.left.and.bubble.right")
                        .font(.title3.weight(.semibold))
                        .frame(width: 44, height: 44)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Comments")
                Spacer()
            }
            HandoffDevicesButton()
            Spacer()
            Button { showQueue = true } label: {
                Image(systemName: "list.bullet").font(.title3.weight(.semibold)).frame(width: 44, height: 44)
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Queue")
        }
        .padding(.horizontal, -10)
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
    @AppStorage(Comet.retro) private var retro = true
    let position: Double
    let duration: Double
    let seek: (Double) -> Void
    @State private var dragging: Double?

    var body: some View {
        let known = duration > 0
        let position = known ? min(dragging ?? position, duration) : max(0, position)
        VStack(spacing: 6) {
            GeometryReader { geo in
                let x = known ? geo.size.width * position / duration : 0
                ZStack(alignment: .leading) {
                    Capsule().fill(.white.opacity(0.25)).frame(height: 4)
                    if known {
                        if retro {
                            CometProgress.trails.frame(width: max(0, x))
                        } else {
                            Capsule().fill(.white).frame(width: max(0, x), height: 4)
                        }
                        Circle().fill(.white)
                            .frame(width: dragging == nil ? 12 : 16, height: dragging == nil ? 12 : 16)
                            .offset(x: x - (dragging == nil ? 6 : 8))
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
            .frame(height: 20)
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

    var body: some View {
        let on = player.djMixEnabled
        Image(systemName: "opticaldisc.fill")
            .font(.title2)
            .foregroundStyle(on ? Color.pink : .white.opacity(0.75))
            .shadow(color: on ? .pink.opacity(0.8) : .clear, radius: 8)
            .frame(width: 44, height: 44)
            .contentShape(Rectangle())
            .onTapGesture {
                withAnimation(.easeInOut(duration: 0.2)) { player.djMixEnabled.toggle() }
            }
            .onLongPressGesture(minimumDuration: 0.4) {
                UIImpactFeedbackGenerator(style: .medium).impactOccurred()
                openSettings()
            }
            .accessibilityElement()
            .accessibilityLabel("DJ mixing")
            .accessibilityValue(on ? "On" : "Off")
            .accessibilityAddTraits(.isButton)
            .accessibilityAction { player.djMixEnabled.toggle() }
            .accessibilityAction(named: "DJ settings", openSettings)
    }
}

/// DJ mixing's settings: the transition coming up, and how it mixes.
struct DjSheet: View {
    @EnvironmentObject private var player: DjAudioEngine
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let next = player.upcomingTrack
        VStack(alignment: .leading, spacing: 18) {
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
        .frame(maxHeight: .infinity, alignment: .top)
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

/// What's playing and what's next: "Next in queue" (songs queued by hand), then "Next
/// from" the list playing, as on the Mac. A tap plays that song, dropping the ones before
/// it in its part; a swipe takes it out, and Clear empties "Next in queue".
struct QueueSheet: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var store: YtmCoreStore

    private var globalHistoryItems: [QueueItem] {
        let currentId = player.currentTrack?.video_id
        var seen = Set<String>()
        if let currentId { seen.insert(currentId) }
        var out: [QueueItem] = []
        let sessionHist = Array(player.history.suffix(10))
        for item in sessionHist {
            seen.insert(item.track.video_id)
        }
        var synced: [QueueItem] = []
        for ev in store.recentHistory {
            if seen.insert(ev.video_id).inserted {
                let rec = store.tracksById[ev.video_id] ?? TrackRecordDTO(queued: ev.toTrackInput())
                synced.append(QueueItem(rec))
                if synced.count >= 10 { break }
            }
        }
        out.append(contentsOf: synced.reversed())
        out.append(contentsOf: sessionHist)
        return out
    }

    var body: some View {
        NavigationStack {
            List {
                let hist = globalHistoryItems
                if !hist.isEmpty {
                    Section("History") {
                        ForEach(hist) { item in
                            SongRow(track: item.track, origin: item.origin)
                                .opacity(0.78)
                                .listRowInsets(EdgeInsets(top: 3, leading: 16, bottom: 3, trailing: 16))
                                .listRowSeparator(.hidden)
                                .songRowActions(item.track.toInput(), from: item.origin) {
                                    Haptics.tap()
                                    player.playList([item], startAt: 0, context: .named("History"))
                                    return nil
                                }
                        }
                    }
                }
                if let current = player.currentItem {
                    Section("Now Playing") {
                        SongRow(track: current.track, origin: current.origin)
                    }
                }
                if !player.upNext.isEmpty {
                    Section {
                        ForEach(Array(player.upNext.enumerated()), id: \.element.id) { i, item in
                            SongRow(track: item.track, origin: item.origin)
                                .songRowActions(item.track.toInput(), from: item.origin, remove: { player.remove(queued: i) }) {
                                    player.jump(toQueued: i)
                                    return nil
                                }
                        }
                    } header: {
                        HStack {
                            Text("Next in queue")
                            Spacer()
                            Button("Clear") { player.clearManual() }
                                .font(.subheadline)
                                .textCase(nil)
                        }
                    }
                }
                if !player.nextFrom.isEmpty {
                    Section {
                        ForEach(Array(player.nextFrom.enumerated()), id: \.element.id) { i, item in
                            HStack(spacing: 6) {
                                SongRow(track: item.track, origin: item.origin)
                                if player.isSmartPick(item.track.video_id) {
                                    Image(systemName: "sparkles")
                                        .font(.caption.weight(.semibold))
                                        .foregroundStyle(.pink)
                                        .accessibilityLabel("Smart Shuffle pick")
                                }
                            }
                            .songRowActions(item.track.toInput(), from: item.origin, remove: { player.remove(nextFrom: i) }) {
                                player.jump(toNextFrom: i)
                                return nil
                            }
                        }
                    } header: {
                        if let name = player.contextName {
                            Text("Next from: \(name)")
                        } else {
                            Text("Next up")
                        }
                    }
                }
            }
            .listStyle(.plain)
            .headerProminence(.increased)
            .navigationTitle("Queue")
            .navigationBarTitleDisplayMode(.inline)
        }
        // History's swipes are confirmed here, over the screen the sheet covers.
        .queueConfirmations()
    }
}
