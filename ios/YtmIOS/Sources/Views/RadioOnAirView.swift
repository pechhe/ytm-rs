import SwiftUI

/// On air: what's on first, like Now Playing: the station's tile big, then a rewind bar
/// over all three hours with a dot for each song heard, and "What's this song?" as the one
/// big button with its answer under it. Songs heard and your stations below.
struct RadioOnAirView: View {
    @EnvironmentObject private var radio: RadioModel
    @State private var addingStream = false
    @ScaledMetric(relativeTo: .footnote) private var stationSize: CGFloat = 84
    /// The show's picture in the hero, once it's there to see.
    @State private var pictured: String?

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 22) {
                if let station = radio.currentStation {
                    hero(station)
                    if radio.hasBuffer {
                        RewindBar()
                    }
                    RadioTransport()
                    VStack(alignment: .leading, spacing: 12) {
                        WhatsThisButton()
                        if let status = radio.captureStatus {
                            Text(verbatim: status).font(.subheadline).foregroundStyle(.secondary)
                        }
                        if let found = radio.identified, !radio.isAsking {
                            ResultCard(capture: found)
                        }
                    }
                } else {
                    Text("Pick a station to start listening. You can rewind up to three hours once it's on.")
                        .font(.subheadline)
                        .foregroundStyle(Color.primary.opacity(0.76))
                        .padding(.top, 8)
                }
                if let station = radio.currentStation {
                    ShowSchedule(station: station)
                }
                CaptureList().padding(.top, 6)
                stations
            }
            .padding(.horizontal, 20)
            .padding(.bottom, 30)
        }
        .background(OnAirBackdrop().ignoresSafeArea())
        .addStreamAlert($addingStream)
    }

    private func hero(_ station: RadioStation) -> some View {
        // Failed, the station stays the title, with what went wrong under it.
        let show = radio.streamProblem == nil ? radio.heardShow : nil
        let line = show.map(RadioFormat.title) ?? RadioFormat.worthShowing(radio.nowPlaying)
        return HStack(alignment: .center, spacing: 16) {
            StationArt(name: station.name, logo: station.logo, image: show?.image, size: 112) { pictured = $0 }
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    if radio.isLive {
                        Circle().fill(.pink).frame(width: 7, height: 7)
                        Text("Live").foregroundStyle(.pink)
                    } else if radio.isPaused && !radio.needsRetry {
                        Text("Paused").foregroundStyle(.secondary)
                    }
                    if line != nil {
                        // The show's picture in the station's place: the station's own
                        // beside its name, once the picture is there to see.
                        if let image = show?.image, pictured == image {
                            StationTile(name: station.name, logo: station.logo, on: true, size: 22).padding(.leading, 2)
                        }
                        Text(verbatim: station.name).foregroundStyle(.secondary).lineLimit(1)
                    }
                }
                .font(.subheadline.weight(.semibold))
                Text(verbatim: line ?? station.name)
                    .font(.title.bold())
                    .lineLimit(2)
                    .minimumScaleFactor(0.7)
                if let problem = radio.streamProblem {
                    ProblemText(text: problem).font(.subheadline).lineLimit(2)
                } else if radio.health == .connecting {
                    Text("Connecting…").font(.subheadline).foregroundStyle(.secondary)
                } else if let show {
                    Text(verbatim: RadioFormat.when(show)).font(.subheadline).foregroundStyle(.secondary).lineLimit(1)
                    if let about = show.about {
                        Text(verbatim: about).font(.footnote).foregroundStyle(.secondary).lineLimit(1)
                    }
                    if let next = radio.nextShow {
                        Text("Next: \(RadioFormat.title(next)) at \(RadioFormat.clock(next.start_ms))")
                            .font(.footnote.weight(.semibold)).lineLimit(1)
                    }
                    FollowButton(show: show, station: station).padding(.top, 4)
                } else if !station.about.isEmpty {
                    Text(verbatim: station.about).font(.subheadline).foregroundStyle(.secondary).lineLimit(1)
                }
            }
        }
        .padding(.top, 8)
    }

    private var stations: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("Your stations").font(.title3.bold())
                Spacer()
                Button { addingStream = true } label: {
                    Label("Add a stream", systemImage: "link")
                        .font(.subheadline.weight(.semibold))
                        .frame(minHeight: 44)
                }
                .buttonStyle(.plain)
            }
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(alignment: .top, spacing: 12) {
                    ForEach(radio.listed) { s in
                        let on = s.url == radio.currentStation?.url
                        VStack(alignment: .leading, spacing: 6) {
                            StationTile(name: s.name, logo: s.logo, on: on, size: stationSize)
                            Text(verbatim: s.name).font(.footnote.weight(.semibold)).lineLimit(2).frame(width: stationSize, alignment: .leading)
                        }
                        .contentShape(Rectangle())
                        .onTapGesture { radio.pick(s) }
                        .stationMenu(s)
                    }
                }
            }
        }
        .padding(.top, 6)
    }
}

/// Today's line-up on the station on, from the show on now, each with its picture (the
/// station's own where a show has none, so every row has one, even when none has); late
/// at night, the first few of tomorrow's under it, said to be tomorrow's. Days are the
/// device's own, ending at its local midnight. The Mac's.
private struct ShowSchedule: View {
    @EnvironmentObject private var radio: RadioModel
    let station: RadioStation

    var body: some View {
        let now = RadioRing.now
        let (today, tomorrow) = RadioFormat.restOfDay(radio.lineup, now: now)
        if !today.isEmpty || !tomorrow.isEmpty {
            VStack(alignment: .leading, spacing: 10) {
                Text(today.isEmpty ? "Tomorrow on \(station.name)" : "Today on \(station.name)").font(.title3.bold())
                ForEach(today, id: \.start_ms) { row($0, now: now) }
                if !today.isEmpty && !tomorrow.isEmpty {
                    Text("Tomorrow").font(.subheadline.weight(.semibold)).foregroundStyle(.secondary).padding(.top, 4)
                }
                ForEach(tomorrow, id: \.start_ms) { row($0, now: now) }
            }
            .padding(.top, 6)
        }
    }

    private func row(_ show: RadioShow, now: Int64) -> some View {
        let on = show.isOn(at: now)
        return HStack(spacing: 12) {
            Text(verbatim: RadioFormat.clock(show.start_ms))
                .font(.subheadline.weight(.semibold).monospacedDigit())
                .foregroundStyle(on ? Color.pink : .secondary)
                .frame(width: 46, alignment: .leading)
            StationArt(name: station.name, logo: station.logo, image: show.image, size: 40, on: false)
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: RadioFormat.title(show)).font(.subheadline.weight(.semibold)).lineLimit(1)
                Text(verbatim: show.about ?? RadioFormat.hours(show)).font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
            Spacer(minLength: 0)
            if RadioAlerts.canFollow(on: station.url) {
                FollowButton(show: show, station: station, compact: true)
            }
        }
        .padding(.vertical, 6).padding(.horizontal, 8)
        .background(on ? Color.primary.opacity(0.06) : .clear, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }
}

/// Follow / Following for a show: a notification each time it starts. Compact, a bell
/// for a row of the line-up.
struct FollowButton: View {
    @EnvironmentObject private var alerts: RadioAlerts
    let show: RadioShow
    let station: RadioStation
    var compact = false

    var body: some View {
        if RadioAlerts.canFollow(on: station.url) {
            let id = alerts.followIDs([show], on: station.url).first ?? nil
            let action = {
                if let id { alerts.unfollow(id) } else { alerts.follow(show, on: station) }
            }
            Group {
                if compact {
                    Button(action: action) {
                        Image(systemName: id == nil ? "bell" : "bell.fill")
                            .font(.body)
                            .foregroundStyle(id == nil ? Color.secondary : Color.pink)
                            .frame(width: 36, height: 36)
                    }
                    .buttonStyle(.plain)
                } else if id == nil {
                    Button(action: action) { Label("Follow", systemImage: "bell").font(.subheadline.weight(.semibold)) }
                        .buttonStyle(.bordered)
                } else {
                    Button(action: action) { Label("Following", systemImage: "bell.fill").font(.subheadline.weight(.semibold)) }
                        .buttonStyle(.borderedProminent)
                }
            }
            .buttonBorderShape(.capsule)
            .controlSize(.small)
            .tint(.pink)
            .accessibilityLabel(id == nil ? Text("Follow \(show.title)") : Text("Unfollow \(show.title)"))
            .accessibilityHint(id == nil ? Text("Get a notification when it starts") : Text(verbatim: ""))
        }
    }
}

extension View {
    /// A station's long-press menu: one you added can be removed, wherever it's shown;
    /// with `offerSave`, one you haven't (an NTS mixtape, say) can be saved.
    func stationMenu(_ station: RadioStation, offerSave: Bool = false) -> some View {
        modifier(StationMenu(station: station, offerSave: offerSave))
    }
}

private struct StationMenu: ViewModifier {
    @EnvironmentObject private var radio: RadioModel
    let station: RadioStation
    let offerSave: Bool

    @ViewBuilder func body(content: Content) -> some View {
        // The copy in Your stations, if it's there: the one that can be removed.
        let saved = station.added ? station : radio.stations.first { $0.added && $0.url == station.url }
        if let saved {
            content.contextMenu {
                Button(role: .destructive) { try? radio.removeStation(saved) } label: { Label("Remove", systemImage: "xmark") }
            }
        } else if offerSave {
            content.contextMenu {
                Button { _ = try? radio.addStation(name: station.name, url: station.url) } label: {
                    Label("Save station", systemImage: "plus.circle")
                }
            }
        } else {
            content
        }
    }
}

/// Back 30 seconds, play or pause, and go live: On air's and Now Playing's.
struct RadioTransport: View {
    @EnvironmentObject private var radio: RadioModel

    var body: some View {
        HStack {
            Button { radio.rewind() } label: {
                Image(systemName: "gobackward.30").font(.title2).frame(width: 44, height: 44)
            }
            .accessibilityLabel("Back 30 seconds")
            .disabled(!radio.hasBuffer)
            Spacer()
            Button { radio.playPause() } label: {
                Image(systemName: radio.needsRetry ? "arrow.clockwise.circle.fill" : radio.isPaused ? "play.circle.fill" : "pause.circle.fill")
                    .font(.system(size: 56))
            }
            .accessibilityLabel(Text(radio.playPauseLabel))
            Spacer()
            Button { radio.goLive() } label: {
                Label("Go live", systemImage: "forward.end.fill").font(.subheadline.weight(.semibold))
            }
            .disabled(!radio.canGoLive)
            .opacity(radio.canGoLive ? 1 : 0.4)
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 8)
    }
}

/// Radio Now Playing's crimson in Dark Mode; in Light Mode a pink wash, so the page's
/// text, in the system's colours, stays legible over it.
private struct OnAirBackdrop: View {
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        if scheme == .dark {
            NowPlayingView.gradient(NowPlayingView.radioBackdrop)
        } else {
            LinearGradient(colors: [Color.pink.opacity(0.18), Color(.systemBackground)], startPoint: .top, endPoint: .center)
        }
    }
}

/// What "What's this song?" found, with what to do with it.
struct ResultCard: View {
    let capture: RadioCapture
    private var songs = RadioSongs()

    init(capture: RadioCapture) { self.capture = capture }

    var body: some View {
        HStack(spacing: 14) {
            CaptureCover(capture: capture, size: 60)
            VStack(alignment: .leading, spacing: 3) {
                Text("Heard at \(RadioFormat.clock(capture.heard_at_ms)) on \(capture.station)")
                    .font(.caption).foregroundStyle(.secondary).lineLimit(1)
                Text(verbatim: capture.title).font(.headline).lineLimit(1)
                captureByline(capture, station: false).font(.subheadline).foregroundStyle(.secondary).lineLimit(1)
            }
            Spacer(minLength: 0)
            VStack(spacing: 10) {
                if let song = capture.song {
                    Button { songs.toggle(song) } label: {
                        Image(systemName: songs.isPlaying(song) ? "pause.circle.fill" : "play.circle.fill").font(.title)
                    }
                    .accessibilityLabel(songs.isPlaying(song) ? "Pause" : "Play")
                    if songs.canLike {
                        let liked = songs.isLiked(song)
                        Button { songs.toggleLike(song) } label: {
                            Image(systemName: liked ? "heart.fill" : "heart").font(.body).foregroundStyle(liked ? Color.pink : .secondary)
                        }
                        .accessibilityLabel(liked ? "Remove from Liked Music" : "Like")
                    }
                } else {
                    Button { songs.open(capture) } label: {
                        Image(systemName: "magnifyingglass.circle.fill").font(.title)
                    }
                    .accessibilityLabel("Search")
                }
            }
            .buttonStyle(.plain)
        }
        .padding(14)
        .background(Color.primary.opacity(0.07), in: RoundedRectangle(cornerRadius: 18, style: .continuous))
        .contentShape(RoundedRectangle(cornerRadius: 18, style: .continuous))
        .contextMenu { CaptureMenu(capture: capture) }
    }
}

/// All three hours as a bar: dotted where nothing's held yet, pink to where playback is,
/// a dot for each song heard; drag or tap to go back.
struct RewindBar: View {
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var radioClock: RadioClock
    /// Where the bar is being dragged to, in ms since the epoch.
    @State private var scrub: Int64?

    var body: some View {
        if let range = radioClock.bufferRange {
            // Drawn steadied; said as read.
            let live = radioClock.shown?.live ?? range.upperBound
            let oldest = range.lowerBound
            let start = live - RadioFormat.holdsMs
            let position = scrub ?? radioClock.shown?.position ?? radioClock.position ?? live
            VStack(spacing: 8) {
                GeometryReader { geo in
                    let w = geo.size.width
                    // `Shown.ago`: three hours back from the steadied live end, so the playhead
                    // only goes forward as it plays.
                    let x = { (ms: Int64) in w * CGFloat(1 - Double(min(RadioFormat.holdsMs, max(0, radioClock.shown?.ago(ms) ?? live - ms))) / Double(RadioFormat.holdsMs)) }
                    let at = { (px: CGFloat) in max(oldest, min(live, start + Int64(Double(min(w, max(0, px)) / w) * Double(RadioFormat.holdsMs)))) }
                    let heldX = x(radioClock.shown?.from ?? oldest)
                    let px = x(position)
                    ZStack(alignment: .leading) {
                        Path { p in
                            p.move(to: CGPoint(x: 2, y: 30))
                            p.addLine(to: CGPoint(x: max(2, heldX - 6), y: 30))
                        }
                        .stroke(Color.primary.opacity(0.25), style: StrokeStyle(lineWidth: 3, lineCap: .round, dash: [0.1, 8]))
                        Capsule().fill(Color.primary.opacity(0.16)).frame(width: max(8, w - heldX), height: 8).offset(x: min(heldX, w - 8), y: 9)
                        Capsule().fill(Color.pink).frame(width: max(8, px - heldX), height: 8).offset(x: min(heldX, w - 8), y: 9)
                        ForEach(radio.pins) { c in
                            Circle().fill(Color.primary.opacity(0.6)).frame(width: 6, height: 6).offset(x: x(c.heard_at_ms) - 3, y: -4)
                        }
                        Circle().fill(.white).frame(width: 20, height: 20)
                            .overlay(Circle().fill(.pink).frame(width: 12))
                            // A light page's thumb needs an edge, as the system slider's has.
                            .shadow(color: .black.opacity(0.25), radius: 2, y: 1)
                            .offset(x: px - 10, y: 9)
                        Text(verbatim: RadioFormat.clock(position))
                            .font(.caption2.weight(.semibold).monospacedDigit())
                            .padding(.horizontal, 7).padding(.vertical, 3)
                            .background(Color.primary.opacity(0.12), in: Capsule())
                            .offset(x: min(max(0, px - 22), w - 44), y: -24)
                    }
                    .frame(height: 44, alignment: .center)
                    .contentShape(Rectangle())
                    .gesture(DragGesture(minimumDistance: 0)
                        .onChanged { scrub = at($0.location.x) }
                        .onEnded { value in
                            radio.seek(to: at(value.location.x))
                            scrub = nil
                        })
                }
                .frame(height: 44)
                .rewindAccessibility(radio, at: position)
                HStack {
                    Text("Rewinds to \(RadioFormat.clock(oldest)) · \(RadioFormat.length(live - oldest)) held")
                        .lineLimit(1)
                    Spacer()
                    BehindLabel().fontWeight(.semibold)
                }
                .font(.caption)
                .foregroundStyle(.secondary)
            }
        }
    }
}
