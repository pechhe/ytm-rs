import SwiftUI

/// On air: what's on first, like Now Playing: the station's tile big, then a rewind bar
/// over all three hours with a dot for each song heard, and "What's this song?" as the one
/// big button with its answer under it. Songs heard and your stations below.
struct RadioOnAirView: View {
    @EnvironmentObject private var radio: RadioModel
    @State private var addingStream = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 22) {
                if let station = radio.currentStation {
                    hero(station)
                    if radio.bufferRange != nil {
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
                        .foregroundStyle(.secondary)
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
            StationArt(name: station.name, image: show?.image, size: 112)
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
                        // beside its name.
                        if show?.image != nil {
                            StationTile(name: station.name, on: true, size: 22).padding(.leading, 2)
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
                    Text(verbatim: RadioFormat.hours(show)).font(.subheadline).foregroundStyle(.secondary).lineLimit(1)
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
                    Label("Add a stream", systemImage: "link").font(.subheadline)
                }
                .foregroundStyle(.pink)
            }
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(alignment: .top, spacing: 12) {
                    ForEach(radio.stations) { s in
                        let on = s.url == radio.currentStation?.url
                        VStack(alignment: .leading, spacing: 6) {
                            StationTile(name: s.name, on: on, size: 84)
                            Text(verbatim: s.name).font(.caption.weight(.semibold)).lineLimit(1).frame(width: 84, alignment: .leading)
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

/// Today's line-up on the station on, from the show on now (or the next few, late at
/// night), each with its picture where the schedule has them: the Mac's.
private struct ShowSchedule: View {
    @EnvironmentObject private var radio: RadioModel
    let station: RadioStation

    /// The most shown, so what's below stays near.
    private static let rows = 6

    private var shows: [RadioShow] {
        let now = Int64(Date().timeIntervalSince1970 * 1_000)
        let midnight = Calendar.current.startOfDay(for: .now).addingTimeInterval(86_400).timeIntervalSince1970 * 1_000
        let today = radio.lineup.filter { $0.end_ms > now && Double($0.start_ms) < midnight }.prefix(Self.rows)
        return today.count >= 3 ? Array(today) : Array(radio.lineup.filter { $0.end_ms > now }.prefix(3))
    }

    var body: some View {
        let shows = shows
        if !shows.isEmpty {
            let now = Int64(Date().timeIntervalSince1970 * 1_000)
            let pictures = shows.contains { $0.image != nil }
            let followable = RadioAlerts.canFollow(on: station.url)
            VStack(alignment: .leading, spacing: 10) {
                Text("Today on \(station.name)").font(.title3.bold())
                ForEach(shows, id: \.start_ms) { show in
                    let on = show.isOn(at: now)
                    HStack(spacing: 12) {
                        Text(verbatim: RadioFormat.clock(show.start_ms))
                            .font(.subheadline.weight(.semibold).monospacedDigit())
                            .foregroundStyle(on ? Color.pink : .secondary)
                            .frame(width: 46, alignment: .leading)
                        if pictures {
                            RoundedRectangle(cornerRadius: 7, style: .continuous)
                                .fill(Color.primary.opacity(0.07))
                                .frame(width: 40, height: 40)
                                .overlay {
                                    if let url = show.image.flatMap(URL.init(string:)) {
                                        ShowPicture(url: url).clipShape(RoundedRectangle(cornerRadius: 7, style: .continuous))
                                    }
                                }
                        }
                        VStack(alignment: .leading, spacing: 2) {
                            Text(verbatim: RadioFormat.title(show)).font(.subheadline.weight(.semibold)).lineLimit(1)
                            Text(verbatim: show.about ?? RadioFormat.hours(show)).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                        }
                        Spacer(minLength: 0)
                        if followable {
                            FollowButton(show: show, station: station, compact: true)
                        }
                    }
                    .padding(.vertical, 6).padding(.horizontal, 8)
                    .background(on ? Color.primary.opacity(0.06) : .clear, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                }
            }
            .padding(.top, 6)
        }
    }
}

/// Follow / Following for a show: a notification each time it starts. Compact, a bell
/// for a row of the line-up.
private struct FollowButton: View {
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
    /// A station's long-press menu: one you added can be removed.
    @ViewBuilder
    func stationMenu(_ station: RadioStation) -> some View {
        if station.added {
            modifier(StationMenu(station: station))
        } else {
            self
        }
    }
}

private struct StationMenu: ViewModifier {
    @EnvironmentObject private var radio: RadioModel
    let station: RadioStation

    func body(content: Content) -> some View {
        content.contextMenu {
            Button(role: .destructive) { try? radio.removeStation(station) } label: { Label("Remove", systemImage: "xmark") }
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
            .disabled(radio.bufferRange == nil)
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
    /// Where the bar is being dragged to, in ms since the epoch.
    @State private var scrub: Int64?

    var body: some View {
        if let range = radio.bufferRange {
            let live = range.upperBound
            let oldest = range.lowerBound
            let start = live - RadioFormat.holdsMs
            let position = scrub ?? radio.position ?? live
            VStack(spacing: 8) {
                GeometryReader { geo in
                    let w = geo.size.width
                    let x = { (ms: Int64) in w * CGFloat(Double(min(live, max(start, ms)) - start) / Double(RadioFormat.holdsMs)) }
                    let at = { (px: CGFloat) in max(oldest, min(live, start + Int64(Double(min(w, max(0, px)) / w) * Double(RadioFormat.holdsMs)))) }
                    let heldX = x(oldest)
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
