import SwiftUI

/// The playing song, full screen: its cover over a gradient of the cover's own colour,
/// the transport, and the DJ and queue buttons. Sized to fit without scrolling. While the
/// radio is the player, it's the station's instead.
struct NowPlayingView: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var handoff: HandoffModel
    @Environment(\.dismiss) private var dismiss

    private static let defaultBackdrop = UIColor(red: 0.28, green: 0.2, blue: 0.24, alpha: 1)
    @State private var backdrop = NowPlayingView.defaultBackdrop
    @State private var showMenu = false
    @State private var showDj = false
    @State private var showQueue = false
    @State private var pull: CGFloat = 0

    var body: some View {
        ZStack {
            Self.gradient(radio.isThePlayer(over: player) ? Self.radioBackdrop : backdrop)
                .id(radio.isThePlayer(over: player) ? "radio" : backdrop.description)
                .transition(.opacity)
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
        .accessibilityHidden(handoff.remoteIsThePlayer)
        .overlay { if handoff.remoteIsThePlayer { RemoteNowPlaying() } }
        .devicePicker()
        .offset(y: pull)
        .task(id: player.currentTrack?.art_url) {
            let art = player.currentTrack?.art_url
            let color = await Artwork.url(art, px: 600).asyncFlatMap { await ArtworkLoader.shared.backdropColor($0) }
            // A colour worked out after the song changed is the last song's.
            guard !Task.isCancelled, player.currentTrack?.art_url == art else { return }
            backdrop = color ?? Self.defaultBackdrop
        }
        .sheet(isPresented: $showMenu) {
            if let item = player.currentItem {
                // The same menu as the song's row: from its playlist, it can come out of it.
                SongActionSheet(track: item.track.toInput(), origin: item.origin)
                    .presentationDetents([.height(440), .large])
            }
        }
        .sheet(isPresented: $showDj) {
            DjSheet().presentationDetents([.height(400), .large])
        }
        .sheet(isPresented: $showQueue) {
            QueueSheet().presentationDetents([.medium, .large])
        }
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

    /// Pulling the top bar or cover down closes Now Playing.
    private var pullToClose: some Gesture {
        DragGesture(minimumDistance: 12)
            .onChanged { pull = max(0, $0.translation.height) }
            .onEnded { value in
                if value.translation.height > 140 || value.predictedEndTranslation.height > 320 {
                    dismiss()
                } else {
                    withAnimation(.spring(duration: 0.3)) { pull = 0 }
                }
            }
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
            .contentShape(Rectangle())
            .gesture(pullToClose)
            .layoutPriority(1)

            gap(min: 16, max: .infinity)
            titleRow(track)
            gap(min: 14, max: 36)
            Scrubber()
            gap(min: 8, max: 32)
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
                    StationTile(name: station.name, on: true, size: min(g.size.width, g.size.height))
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
                .aspectRatio(1, contentMode: .fit)
                .shadow(color: .black.opacity(0.35), radius: 18, y: 10)
                .frame(maxWidth: .infinity)
                .layoutPriority(1)
            }
            .contentShape(Rectangle())
            .gesture(pullToClose)
            .layoutPriority(1)

            gap(min: 16, max: .infinity)
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: radio.onAirLine ?? station.name)
                    .font(.title2.bold())
                    .lineLimit(1)
                    .minimumScaleFactor(0.75)
                Text(verbatim: radio.onAirLine == nil ? station.about : station.name)
                    .font(.body)
                    .foregroundStyle(.white.opacity(0.7))
                    .lineLimit(1)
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
        ArtworkImage(url: Artwork.url(track.art_url, px: 900), placeholder: track.is_upload ? "arrow.up.circle.fill" : "music.note")
            .aspectRatio(1, contentMode: .fit)
            .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
            .shadow(color: .black.opacity(0.35), radius: 18, y: 10)
            .frame(maxWidth: .infinity)
            .layoutPriority(1)
    }

    private func titleRow(_ track: TrackRecordDTO) -> some View {
        let liked = store.tracks.first { $0.video_id == track.video_id }?.liked_at != nil
        return HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(track.title)
                    .font(.title2.bold())
                    .lineLimit(1)
                    .minimumScaleFactor(0.75)
                Text(track.artist)
                    .font(.body)
                    .foregroundStyle(.white.opacity(0.7))
                    .lineLimit(1)
            }
            Spacer(minLength: 0)
            if client.isSignedIn, !track.video_id.hasPrefix("file://") {
                Button {
                    Task { await client.setLiked(track.toInput(), !liked, store: store) }
                } label: {
                    Image(systemName: liked ? "heart.fill" : "heart")
                        .font(.title2)
                        .foregroundStyle(liked ? Color.pink : .white)
                        .frame(width: 44, height: 44)
                }
                .padding(.trailing, -8)
                .accessibilityLabel(liked ? "Remove from Liked Music" : "Like")
            }
        }
    }

    private var transport: some View {
        HStack {
            Button { player.toggleShuffle() } label: {
                Image(systemName: "shuffle")
                    .font(.title3.weight(.semibold))
                    .foregroundStyle(player.shuffleEnabled ? Color.pink : .white)
                    .frame(width: 44, height: 44)
            }
            .accessibilityLabel(player.shuffleEnabled ? "Shuffle on" : "Shuffle off")
            Spacer()
            Button { player.previous() } label: {
                Image(systemName: "backward.end.fill").font(.title).frame(width: 52, height: 52)
            }
            .accessibilityLabel("Previous")
            Spacer()
            Button { player.togglePlayPause() } label: {
                Image(systemName: player.isPlaying ? "pause.fill" : "play.fill")
                    .font(.system(size: 30, weight: .bold))
                    .foregroundStyle(.black)
                    .frame(width: 68, height: 68)
                    .background(Circle().fill(.white))
            }
            .accessibilityLabel(player.isPlaying ? "Pause" : "Play")
            Spacer()
            Button { player.next(manual: true) } label: {
                Image(systemName: "forward.end.fill").font(.title).frame(width: 52, height: 52)
            }
            .accessibilityLabel("Next")
            Spacer()
            Button { player.cycleRepeat() } label: {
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

private extension Optional {
    func asyncFlatMap<T>(_ f: (Wrapped) async -> T?) async -> T? {
        guard let self else { return nil }
        return await f(self)
    }
}

/// This iPhone's song on the seek bar.
private struct Scrubber: View {
    @EnvironmentObject private var player: DjAudioEngine

    var body: some View {
        SeekBar(position: player.positionSecs, duration: player.durationSecs) { player.seek(to: $0) }
    }
}

/// A slim seek bar with elapsed and remaining time. `seek` runs when a drag ends, or for
/// each VoiceOver adjustment.
struct SeekBar: View {
    let position: Double
    let duration: Double
    let seek: (Double) -> Void
    @State private var dragging: Double?

    var body: some View {
        let duration = max(1, duration)
        let position = min(dragging ?? position, duration)
        VStack(spacing: 6) {
            GeometryReader { geo in
                let x = geo.size.width * position / duration
                ZStack(alignment: .leading) {
                    Capsule().fill(.white.opacity(0.25)).frame(height: 4)
                    Capsule().fill(.white).frame(width: max(0, x), height: 4)
                    Circle().fill(.white)
                        .frame(width: dragging == nil ? 12 : 16, height: dragging == nil ? 12 : 16)
                        .offset(x: x - (dragging == nil ? 6 : 8))
                }
                .frame(maxHeight: .infinity)
                .contentShape(Rectangle())
                .gesture(
                    DragGesture(minimumDistance: 0)
                        .onChanged { dragging = min(max(0, $0.location.x / geo.size.width), 1) * duration }
                        .onEnded { _ in
                            if let to = dragging { seek(to) }
                            dragging = nil
                        }
                )
            }
            .frame(height: 20)
            HStack {
                Text(Self.time(position))
                Spacer()
                Text("-" + Self.time(duration - position))
            }
            .font(.caption.monospacedDigit())
            .foregroundStyle(.white.opacity(0.7))
        }
        // VoiceOver gets a standard slider: swiping up or down seeks.
        .accessibilityRepresentation {
            Slider(value: Binding(get: { position }, set: { seek(min(max(0, $0), duration)) }), in: 0...duration) {
                Text("Position")
            }
            .accessibilityValue("\(Self.time(position)) of \(Self.time(duration))")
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
        let next = player.upcomingIndex.map { player.queue[$0].track }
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

            Picker("Transition style", selection: $player.djPreset) {
                ForEach(DjPreset.allCases) { preset in
                    Text(preset.shortLabel).tag(preset)
                }
            }
            .pickerStyle(.segmented)
            .onChange(of: player.djPreset) { _, _ in
                player.recomputeTransitionPlan()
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
        switch (plan.beat_matched, plan.harmonic_match) {
        case (true, true): return String(localized: "Beat-matched · \(secs)s phrase · Harmonic")
        case (true, false): return String(localized: "Beat-matched · \(secs)s phrase")
        default: return String(localized: "Smooth \(secs)s \(preset.shortLabel) transition")
        }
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

/// What's playing and what's next. A tap plays that song; the queue stays as it is.
struct QueueSheet: View {
    @EnvironmentObject private var player: DjAudioEngine

    var body: some View {
        NavigationStack {
            List {
                if let current = player.currentItem {
                    Section("Now playing") {
                        TrackRowView(track: current.track)
                    }
                }
                let start = (player.currentIndex ?? -1) + 1
                if start < player.queue.count {
                    Section("Next up") {
                        ForEach(Array(player.queue.enumerated().dropFirst(start)), id: \.element.id) { i, item in
                            TrackRowView(track: item.track)
                                .contentShape(Rectangle())
                                .onTapGesture { player.jump(to: i) }
                                .songContextMenu(item.track.toInput(), from: item.origin)
                        }
                    }
                }
            }
            .navigationTitle("Queue")
            .navigationBarTitleDisplayMode(.inline)
        }
    }
}
