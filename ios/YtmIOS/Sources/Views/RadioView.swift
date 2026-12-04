import SwiftUI

/// Radio: three views of the same station, buffer and songs heard, with a switch at the
/// top. Switching only changes what's shown; `RadioModel` keeps playing and recording.
struct RadioView: View {
    enum Page: Hashable, CaseIterable, Identifiable {
        case onAir, stations, tape
        var id: Self { self }

        var title: LocalizedStringKey {
            switch self {
            case .onAir: "On air"
            case .stations: "Stations"
            case .tape: "Tape"
            }
        }
    }

    /// The Radio tab is the one showing: each visit opens on On air.
    let isActive: Bool
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var alerts: RadioAlerts
    @State private var page: Page = .onAir

    var body: some View {
        NavigationStack {
            Group {
                switch page {
                case .onAir: RadioOnAirView()
                case .stations: RadioStationsView()
                case .tape: RadioTapeView { page = .stations }
                }
            }
            .onChange(of: alerts.opened) { page = .onAir }
            .navigationTitle("Radio")
            .navigationBarTitleDisplayMode(.inline)
            .areaRoot(titleMenu: false)
            .toolbar {
                ToolbarItem(placement: .principal) {
                    Picker("Radio", selection: $page) {
                        ForEach(Page.allCases) { Text($0.title).tag($0) }
                    }
                    .pickerStyle(.segmented)
                    .fixedSize()
                }
                if radio.currentStation != nil {
                    ToolbarItem(placement: .topBarLeading) {
                        Button { radio.stop() } label: { Image(systemName: "stop.fill") }
                            .accessibilityLabel("Stop")
                    }
                }
            }
        }
        .onChange(of: isActive) { _, active in
            if active { page = .onAir }
        }
        #if DEBUG
        .task {
            // Screenshot runs: `-YtmDemoRadioPage stations|tape` opens on that page.
            switch Demo.isOn ? Demo.radioPage : nil {
            case "stations": page = .stations
            case "tape": page = .tape
            default: break
            }
            guard ProcessInfo.processInfo.arguments.contains("--radio-adjustable-check") else { return }
            for shown in [Page.onAir, .tape] {
                page = shown
                await RadioAdjustableProbe.run(radio, page: "\(shown)")
            }
        }
        #endif
    }
}

// MARK: - Reading the radio

enum RadioFormat {
    /// Everything the buffer can hold.
    static let holdsMs: Int64 = 3 * 3_600_000

    private static let hhmm: DateFormatter = {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "HH:mm"
        return f
    }()

    static func date(_ ms: Int64) -> Date { Date(timeIntervalSince1970: Double(ms) / 1_000) }

    static func clock(_ ms: Int64) -> String { hhmm.string(from: date(ms)) }

    /// How far behind live, as "14:05" or "1:02:03".
    static func behind(_ seconds: TimeInterval) -> String {
        let s = max(0, Int(seconds))
        return s >= 3600 ? String(format: "%d:%02d:%02d", s / 3600, s / 60 % 60, s % 60) : String(format: "%d:%02d", s / 60, s % 60)
    }

    /// A length of the buffer, as "1 h 47 min".
    static func length(_ ms: Int64) -> String {
        let m = Int(max(0, ms) / 60_000)
        if m == 0 { return String(localized: "\(Int(max(0, ms) / 1000)) s") }
        return m >= 60 ? String(localized: "\(m / 60) h \(m % 60) min") : String(localized: "\(m) min")
    }

    /// When a song aired: today's as a time, older ones with their day.
    static func aired(_ ms: Int64) -> String {
        let d = date(ms)
        return Calendar.current.isDateInToday(d) ? clock(ms) : d.formatted(.dateTime.weekday(.abbreviated)) + " " + clock(ms)
    }

    /// When a followed show is next on: "Today, 07:00", "Mon 7 Dec, 07:00".
    static func day(_ ms: Int64) -> String {
        let d = date(ms)
        let day = Calendar.current.isDateInToday(d) ? String(localized: "Today")
            : Calendar.current.isDateInTomorrow(d) ? String(localized: "Tomorrow")
            : d.formatted(.dateTime.weekday(.abbreviated).day().month(.abbreviated))
        return day + ", " + clock(ms)
    }

    /// "Show with Hosts", or the show.
    static func title(_ show: RadioShow) -> String {
        guard let hosts = show.hosts else { return show.title }
        return String(localized: "\(show.title) with \(hosts)")
    }

    /// A show's hours, "10:00–13:00".
    static func hours(_ show: RadioShow) -> String {
        "\(clock(show.start_ms))–\(clock(show.end_ms))"
    }

    /// A show's hours and, while it's still on, until when: "10:00–13:00 · until 13:00".
    static func when(_ show: RadioShow, now: Int64 = RadioRing.now) -> String {
        guard show.end_ms > now else { return hours(show) }
        return "\(hours(show)) · " + String(localized: "until \(clock(show.end_ms))")
    }

    /// When the day after the one `date` falls on begins: its local midnight, on the
    /// calendar, so a day the clocks change on is as long as it is (23 or 25 hours in
    /// London), not a fixed 24. The Rust `day_end_ms`.
    static func dayEnd(after date: Date, calendar: Calendar = .current) -> Date {
        let start = calendar.startOfDay(for: date)
        return calendar.date(byAdding: .day, value: 1, to: start).map { calendar.startOfDay(for: $0) } ?? start.addingTimeInterval(86_400)
    }

    /// What's left of today, its days `calendar`'s, ending at its local midnight: the show
    /// on and those after it, at most `most`; and while fewer than `least` of today's are
    /// left, the first of tomorrow's (starting by the midnight after) to make them up,
    /// apart, as they're not today's. The Rust `Lineup::rest_of_day`.
    static func restOfDay(_ lineup: [RadioShow], now: Int64, calendar: Calendar = .current, most: Int = 6, least: Int = 3) -> (today: [RadioShow], tomorrow: [RadioShow]) {
        let ms = { (d: Date) in Int64(d.timeIntervalSince1970 * 1_000) }
        let todayEnd = dayEnd(after: date(now), calendar: calendar)
        let (end, after) = (ms(todayEnd), ms(dayEnd(after: todayEnd, calendar: calendar)))
        let today = Array(lineup.filter { $0.end_ms > now && $0.start_ms < end }.prefix(most))
        let tomorrow = Array(lineup.filter { $0.start_ms >= end && $0.start_ms < after }.prefix(max(0, least - today.count)))
        return (today, tomorrow)
    }

    #if DEBUG
    /// Today ends at London's midnight on the days the clocks change, as on any other (a
    /// 23-hour day in March, a 25-hour one in October), and tomorrow's shows are apart, and
    /// only tomorrow's: the day after's aren't.
    static func scheduleDayProbe() -> Bool {
        var london = Calendar(identifier: .gregorian)
        guard let zone = TimeZone(identifier: "Europe/London") else { return false }
        london.timeZone = zone
        let iso = ISO8601DateFormatter()
        func at(_ s: String) -> Date { iso.date(from: s) ?? .distantPast }
        func end(_ s: String) -> Date { dayEnd(after: at(s), calendar: london) }
        let ends = [
            ("2026-12-04T10:45:00Z", "2026-12-05T00:00:00Z"), ("2026-07-04T23:30:00Z", "2026-07-05T23:00:00Z"),
            ("2026-03-29T00:30:00Z", "2026-03-29T23:00:00Z"), ("2026-03-29T20:00:00Z", "2026-03-29T23:00:00Z"),
            ("2026-10-24T23:30:00Z", "2026-10-26T00:00:00Z"), ("2026-10-25T22:30:00Z", "2026-10-26T00:00:00Z"),
        ].allSatisfy { end($0.0) == at($0.1) }
        let h: Int64 = 3_600_000
        let ms = { (d: Date) in Int64(d.timeIntervalSince1970 * 1_000) }
        let base = ms(at("2026-10-25T18:00:00Z"))
        let lineup = (0..<6).map { i in
            RadioShow(title: "S\(i)", hosts: nil, start_ms: base + Int64(i) * 2 * h, end_ms: base + Int64(i + 1) * 2 * h, about: nil, image: nil)
        }
        let late = restOfDay(lineup, now: base + 3 * h, calendar: london)
        let early = restOfDay(lineup, now: base + h, calendar: london)
        // Nothing on the 26th, and shows again on the 27th: no Tomorrow at all.
        let after = ms(at("2026-10-27T09:00:00Z"))
        let gap = restOfDay([lineup[2], RadioShow(title: "Later", hosts: nil, start_ms: after, end_ms: after + h, about: nil, image: nil)], now: base + 5 * h, calendar: london)
        return ends && late.today.map(\.title) == ["S1", "S2"] && late.tomorrow.map(\.title) == ["S3"]
            && early.today.map(\.title) == ["S0", "S1", "S2"] && early.tomorrow.isEmpty
            && gap.today.map(\.title) == ["S2"] && gap.tomorrow.isEmpty
    }
    #endif

    /// Stations put placeholders in their stream titles ("-", "Now Playing info goes here").
    static func worthShowing(_ title: String?) -> String? {
        guard let title, title.contains(where: { $0.isLetter || $0.isNumber }),
              !title.lowercased().contains("info goes here") else { return nil }
        return title
    }
}

extension RadioModel {
    /// What's on, as the station says, or how the stream is doing.
    var onAirLine: String? {
        if let streamProblem { return streamProblem }
        if health == .connecting { return String(localized: "Connecting…") }
        // The Mac's bar: the song heard, else the show, else what the station says.
        if let song = heardSong { return "\(song.title) · \(song.artist)" }
        return heardShow.map(RadioFormat.title) ?? RadioFormat.worthShowing(nowPlaying)
    }

    /// Why the station isn't playing: its stream failed, dropped or ended.
    var streamProblem: String? {
        switch health {
        case .reconnecting: String(localized: "The stream dropped. Reconnecting…")
        case .failed(let why): String(localized: "Couldn't play this station: \(why)")
        case .ended: String(localized: "The radio stream ended.")
        case .idle, .connecting, .ready: nil
        }
    }

    /// The transport's middle button: Retry once the stream has given up with nothing left
    /// to play, else play or pause.
    var playPauseIcon: String { needsRetry ? "arrow.clockwise" : isPaused ? "play.fill" : "pause.fill" }
    var playPauseLabel: LocalizedStringResource { needsRetry ? "Retry" : isPaused ? "Play" : "Pause" }

    /// The song "What's this song?" found last.
    var identified: RadioCapture? {
        guard case .saved(let found) = captureState else { return nil }
        return captures.first { $0.id == found.id } ?? found
    }

    var isAsking: Bool {
        switch captureState {
        case .listening, .identifying, .matching: true
        default: false
        }
    }

    /// What "What's this song?" is doing or ran into, when there's something to say.
    var captureStatus: String? {
        switch captureState {
        case .identifying: String(localized: "Identifying the song…")
        case .matching: String(localized: "Looking for a match on YouTube Music…")
        case .noMatch: String(localized: "No song was recognized.")
        case .failed(let why): why
        default: nil
        }
    }

    /// Songs heard on the station that's on, in what it holds: the marks on its rewind.
    var pins: [RadioCapture] {
        guard let station = currentStation, let range = bufferRange else { return [] }
        return captures.filter { $0.station == station.name && range.contains($0.heard_at_ms) }
    }

    /// The radio is what the mini player and Now Playing show: a station is on, and it has
    /// playback or there's no song to show instead. A song played over it takes them over.
    func isThePlayer(over player: DjAudioEngine) -> Bool {
        currentStation != nil && (ownsPlayback || player.currentTrack == nil)
    }

    /// A station's tile was pressed: tune in, or pause and carry on if it's the one on.
    func pick(_ station: RadioStation) {
        guard currentStation?.url == station.url else { return tune(station) }
        playPause()
    }
}

extension RadioCapture {
    /// The song YouTube Music matched, saved in the desktop app's track shape.
    var song: TrackInputDTO? {
        struct Name: Decodable { let name: String }
        struct Credit: Decodable { let name: String; let id: String? }
        struct Thumb: Decodable { let url: String }
        struct Track: Decodable {
            let id: String
            let title: String
            let artists: [Credit]?
            let album: Name?
            let duration: UInt32?
            let thumbs: [Thumb]?
        }
        guard let json = track_json, let t = try? JSONDecoder().decode(Track.self, from: Data(json.utf8)), !t.id.isEmpty else { return nil }
        let artist = t.artists?.map(\.name).joined(separator: ", ")
        return TrackInputDTO(video_id: t.id, title: t.title, artist: artist?.isEmpty == false ? artist! : self.artist,
                             album: t.album?.name, duration_secs: t.duration, art_url: t.thumbs?.last?.url, is_upload: false,
                             artist_id: t.artists?.first?.id, first_artist: t.artists?.first?.name)
    }

    /// Where "Go back" starts: a little before it was heard, since the song had begun.
    var goBackPoint: Int64 { heard_at_ms - 30_000 }

    var searchQuery: String { "\(title) \(artist)" }
}

// MARK: - What a song heard can do

private struct SearchForKey: EnvironmentKey {
    static let defaultValue: @MainActor (String) -> Void = { _ in }
}

extension EnvironmentValues {
    /// Opens Search on `query`.
    var searchFor: @MainActor (String) -> Void {
        get { self[SearchForKey.self] }
        set { self[SearchForKey.self] = newValue }
    }
}

/// Playing, liking and finding songs heard, through the app's own player and like path.
/// A view holding one updates with the radio, the player and the library.
@MainActor
struct RadioSongs: DynamicProperty {
    @EnvironmentObject var radio: RadioModel
    @EnvironmentObject var player: DjAudioEngine
    @EnvironmentObject var store: YtmCoreStore
    @EnvironmentObject var client: YTMClient
    @Environment(\.searchFor) var searchFor

    func isPlaying(_ song: TrackInputDTO) -> Bool {
        player.isPlaying && player.currentTrack?.video_id == song.video_id
    }

    /// Plays a capture's song, pausing the station first. On the song playing, pauses it in
    /// place; the same song loaded and paused resumes in place, and one whose load failed
    /// loads again.
    func toggle(_ song: TrackInputDTO) {
        if isPlaying(song) { return player.pause() }
        radio.pause()
        if player.currentTrack?.video_id == song.video_id {
            player.resume()
            return
        }
        if store.tracks.first(where: { $0.video_id == song.video_id }) == nil { store.upsertTrack(song) }
        guard let rec = store.tracks.first(where: { $0.video_id == song.video_id }) else { return }
        player.playList([rec], startAt: 0, context: String(localized: "Radio"))
    }

    /// The capture's main action: its song, or Search for one YouTube Music didn't match.
    func open(_ capture: RadioCapture) {
        if let song = capture.song { toggle(song) } else { searchFor(capture.searchQuery) }
    }

    /// Hearts show only signed in, as everywhere else in the app.
    var canLike: Bool { client.isSignedIn }

    func isLiked(_ song: TrackInputDTO) -> Bool {
        store.tracks.first { $0.video_id == song.video_id }?.liked_at != nil
    }

    func toggleLike(_ song: TrackInputDTO) {
        let liked = isLiked(song)
        Task { await client.setLiked(song, !liked, store: store) }
    }

    /// The point to go back to for `capture`, while the station on still holds it.
    func backPoint(_ capture: RadioCapture) -> Int64? {
        guard radio.currentStation?.name == capture.station, let range = radio.bufferRange else { return nil }
        let back = max(range.lowerBound, capture.goBackPoint)
        return range.contains(capture.heard_at_ms) ? back : nil
    }

    func goBack(_ capture: RadioCapture) {
        if let at = backPoint(capture) { radio.seek(to: at) }
    }
}

/// A song heard's long-press menu: the app's song menu, then going back to it, Search
/// and Remove.
struct CaptureMenu: View {
    let capture: RadioCapture
    private var songs = RadioSongs()

    init(capture: RadioCapture) { self.capture = capture }

    var body: some View {
        if let song = capture.song {
            SongMenuItems(track: song)
        }
        Section {
            if songs.backPoint(capture) != nil {
                Button { songs.goBack(capture) } label: { Label("Go back", systemImage: "clock.arrow.circlepath") }
            }
            Button { songs.searchFor(capture.searchQuery) } label: { Label("Search", systemImage: "magnifyingglass") }
            Button(role: .destructive) { try? songs.radio.removeCapture(capture) } label: { Label("Remove", systemImage: "xmark") }
        }
    }
}

// MARK: - Shared pieces

/// A station's art, at any size, a badge's to Now Playing's: its logo, once that has loaded
/// and proved big enough (see `RadioLogos`), else its short name on a tile, in pink while
/// it's the one on. Every station's art is drawn by this, so `logo` is always given.
struct StationTile: View {
    let name: String
    let logo: String?
    var on = false
    var size: CGFloat = 64

    /// The logo shown, with the address it came from; `failed` once it can't be.
    @State private var loaded: (url: String, image: UIImage)?
    @State private var failed: String?

    /// The short mark drawn on its tile: "Rinse", "NTS 1", "6 Music".
    static func mark(_ name: String) -> String {
        var n = name
        if n.hasPrefix("BBC Radio ") { n.removeFirst(10) }
        if n.hasSuffix(" FM") { n.removeLast(3) }
        if n.hasSuffix(" Radio") { n.removeLast(6) }
        return n
    }

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: size * 0.16, style: .continuous)
        Group {
            if let logo, let image = loaded?.url == logo ? loaded?.image : RadioLogos.cached(logo) {
                logoTile(image, shape: shape)
            } else if let logo, failed != logo {
                // Still loading: the tile, without a name that would flash before the logo.
                shape.fill(Color.primary.opacity(0.09)).frame(width: size, height: size)
            } else {
                nameTile(shape)
            }
        }
        .task(id: logo) { await load() }
    }

    private func nameTile(_ shape: RoundedRectangle) -> some View {
        shape
            .fill(on ? Color.pink : Color.primary.opacity(0.09))
            .frame(width: size, height: size)
            .overlay {
                Text(verbatim: Self.mark(name))
                    .font(.system(size: size * 0.26, weight: .heavy))
                    .minimumScaleFactor(0.4)
                    .lineLimit(1)
                    .padding(.horizontal, size * 0.1)
                    .foregroundStyle(on ? Color.black : .primary)
            }
    }

    /// On white, what logos are made to sit on, so a dark one with see-through parts still
    /// shows in Dark: a square one to the tile's edges, any other whole and centred.
    private func logoTile(_ image: UIImage, shape: RoundedRectangle) -> some View {
        let square = abs(image.size.width / max(image.size.height, 1) - 1) < 0.04
        return shape.fill(.white)
            .frame(width: size, height: size)
            .overlay {
                if square {
                    Image(uiImage: image).resizable().interpolation(.high).scaledToFill()
                } else {
                    Image(uiImage: image).resizable().interpolation(.high).scaledToFit().padding(size * 0.12)
                }
            }
            .clipShape(shape)
            // Its edge, so a white logo doesn't melt into a light page.
            .overlay { shape.strokeBorder(Color.black.opacity(0.08), lineWidth: 1) }
    }

    private func load() async {
        guard let logo else { return }
        let image = await RadioLogos.image(logo)
        guard !Task.isCancelled else { return }
        if let image { loaded = (logo, image) } else { failed = logo }
    }
}

/// The art for the station on: the picture of the show being heard over the station's own
/// art (its tile), which shows while the picture loads and if it can't be had.
struct StationArt: View {
    let name: String
    /// The station's logo, for its tile (see `StationTile`).
    let logo: String?
    var image: String?
    var size: CGFloat
    var on = true
    /// Told the picture's address once it's there to see, and nil if it can't be had: the
    /// station's own goes beside it only then.
    var shown: ((String?) -> Void)? = nil

    var body: some View {
        StationTile(name: name, logo: logo, on: on, size: size)
            .overlay {
                if let image, let url = URL(string: image) {
                    ShowPicture(url: url) { shown?($0 ? image : nil) }
                        .clipShape(RoundedRectangle(cornerRadius: size * 0.16, style: .continuous))
                }
            }
    }
}

/// A show's picture once it has loaded (through the covers' loader): nothing until then,
/// or if it can't be had.
struct ShowPicture: View {
    let url: URL
    /// Told whether it loaded.
    var loadedOrFailed: ((Bool) -> Void)? = nil
    @State private var loaded: (url: URL, image: UIImage)?

    var body: some View {
        ZStack {
            if let loaded, loaded.url == url {
                Image(uiImage: loaded.image).resizable().scaledToFill().transition(.opacity)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task(id: url) {
            if let hit = ArtworkLoader.shared.cached(url) {
                loaded = (url, hit)
                loadedOrFailed?(true)
                return
            }
            let image = await ArtworkLoader.shared.image(url)
            guard !Task.isCancelled else { return }
            guard let image else {
                loadedOrFailed?(false)
                return
            }
            withAnimation(.easeOut(duration: 0.2)) { loaded = (url, image) }
            loadedOrFailed?(true)
        }
    }
}

struct CaptureCover: View {
    let capture: RadioCapture
    var size: CGFloat = 44

    var body: some View {
        ArtworkView(url: capture.song?.art_url, placeholder: "music.note", size: size, corner: size * 0.14)
    }
}

/// A song heard's artist line: unmatched or closest-match songs say so.
func captureByline(_ capture: RadioCapture, station: Bool) -> Text {
    if capture.song == nil { return Text("\(capture.artist) · not on YouTube Music") }
    if !capture.sure { return Text("\(capture.artist) · closest YouTube Music match") }
    return station ? Text(verbatim: "\(capture.artist) · \(capture.station)") : Text(verbatim: capture.artist)
}

/// A song heard: its time, cover, title and artist, and play (or Search) and like.
struct CaptureRow: View {
    let capture: RadioCapture
    var highlighted = false
    private var songs = RadioSongs()

    init(capture: RadioCapture, highlighted: Bool = false) {
        self.capture = capture
        self.highlighted = highlighted
    }

    var body: some View {
        HStack(spacing: 12) {
            Text(verbatim: RadioFormat.aired(capture.heard_at_ms))
                .font(.footnote.weight(.semibold).monospacedDigit())
                .foregroundStyle(.secondary)
                .lineLimit(2)
                .frame(width: 46, alignment: .leading)
            CaptureCover(capture: capture)
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: capture.title).font(.subheadline.weight(.semibold)).lineLimit(1)
                captureByline(capture, station: true)
                    .font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
            Spacer(minLength: 4)
            if let song = capture.song {
                if songs.canLike {
                    let liked = songs.isLiked(song)
                    Button { songs.toggleLike(song) } label: {
                        Image(systemName: liked ? "heart.fill" : "heart")
                            .foregroundStyle(liked ? Color.pink : .secondary)
                            .frame(width: 32, height: 32)
                    }
                    .accessibilityLabel(liked ? "Remove from Liked Music" : "Like")
                }
                Button { songs.toggle(song) } label: {
                    Image(systemName: songs.isPlaying(song) ? "pause.fill" : "play.fill")
                        .font(.callout)
                        .frame(width: 32, height: 32)
                }
                .accessibilityLabel(songs.isPlaying(song) ? "Pause" : "Play")
            } else {
                Button { songs.open(capture) } label: {
                    Image(systemName: "magnifyingglass").font(.callout).foregroundStyle(.secondary).frame(width: 32, height: 32)
                }
                .accessibilityLabel("Search")
            }
        }
        .buttonStyle(.plain)
        .padding(.vertical, 6)
        .padding(.horizontal, 8)
        .background(highlighted ? Color.primary.opacity(0.07) : .clear, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .contentShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        .onTapGesture { songs.open(capture) }
        .contextMenu { CaptureMenu(capture: capture) }
    }
}

/// Songs heard, newest first, or what to do to hear some.
struct CaptureList: View {
    @EnvironmentObject private var radio: RadioModel

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Heard on the radio").font(.title3.bold())
            if radio.captures.isEmpty {
                Text("Nothing heard yet. Play a station and turn on What's this song?")
                    .font(.subheadline).foregroundStyle(.secondary)
            } else {
                LazyVStack(spacing: 2) {
                    ForEach(radio.captures) { CaptureRow(capture: $0, highlighted: $0.id == radio.identified?.id) }
                }
            }
        }
    }
}

/// "What's this song?": the one capture switch. On, it's filled and says it's identifying
/// songs, its sign moving while it listens; it names each song as it comes on.
struct WhatsThisButton: View {
    @EnvironmentObject private var radio: RadioModel
    var compact = false

    var body: some View {
        let on = radio.capturing
        Button {
            radio.setCapturing(!on)
        } label: {
            Label(on ? "Identifying songs" : "What's this song?", systemImage: on ? "waveform" : "shazam.logo")
                .font(.body.weight(.semibold))
                .lineLimit(1)
                .frame(maxWidth: compact ? nil : .infinity)
                .padding(.vertical, compact ? 10 : 14)
                .padding(.horizontal, compact ? 14 : 0)
                .symbolEffect(.variableColor.iterative, isActive: on && radio.isAsking)
                .contentTransition(.symbolEffect(.replace))
        }
        .buttonStyle(.plain)
        .foregroundStyle(on ? Color(.systemBackground) : .primary)
        .background(on ? AnyShapeStyle(.primary) : AnyShapeStyle(.fill.secondary), in: Capsule())
        .accessibilityAddTraits(on ? .isSelected : [])
        .accessibilityHint("Identifies each song as it comes on")
    }
}

/// Live, or how far behind it playback is.
struct BehindLabel: View {
    @EnvironmentObject private var radio: RadioModel

    var body: some View {
        if radio.needsRetry {
            EmptyView()
        } else if radio.isLive {
            Text("Live").foregroundStyle(.pink)
        } else {
            Text("\(RadioFormat.behind(radio.behindLive)) behind").foregroundStyle(.primary)
        }
    }
}

/// Adding a stream by its address, as a name and a URL.
struct AddStreamAlert: ViewModifier {
    @EnvironmentObject private var radio: RadioModel
    @Binding var isPresented: Bool
    @State private var url = ""
    @State private var name = ""
    @State private var problem: String?

    func body(content: Content) -> some View {
        content
            .alert("Add a stream", isPresented: $isPresented) {
                TextField("https://…/stream", text: $url)
                    .keyboardType(.URL)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                TextField("Name", text: $name)
                Button("Add") {
                    let address = url.trimmingCharacters(in: .whitespacesAndNewlines)
                    let named = name.trimmingCharacters(in: .whitespacesAndNewlines)
                    do {
                        try radio.addStation(name: named.isEmpty ? (URL(string: address)?.host ?? address) : named, url: address)
                    } catch {
                        problem = error.localizedDescription
                    }
                    url = ""
                    name = ""
                }
                Button("Cancel", role: .cancel) { url = ""; name = "" }
            }
            .alert("Couldn't add this stream", isPresented: Binding(get: { problem != nil }, set: { if !$0 { problem = nil } })) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(verbatim: problem ?? "")
            }
    }
}

extension View {
    /// A rewind bar for VoiceOver: where playback is, swiped up or down 30 seconds at a time
    /// within what's held.
    func rewindAccessibility(_ radio: RadioModel, at position: Int64) -> some View {
        accessibilityElement()
            .accessibilityLabel("Rewind")
            .accessibilityValue(Text(verbatim: RadioFormat.clock(position)))
            .accessibilityAdjustableAction { direction in
                switch direction {
                case .increment: radio.nudge(seconds: 30)
                case .decrement: radio.nudge(seconds: -30)
                @unknown default: break
                }
            }
    }

    func addStreamAlert(_ isPresented: Binding<Bool>) -> some View {
        modifier(AddStreamAlert(isPresented: isPresented))
    }
}

#if DEBUG
/// `--radio-adjustable-check`, with a station playing: the rewind bar on each page is an
/// adjustable element whose VoiceOver swipes move playback 30 seconds, within what's held.
@MainActor
enum RadioAdjustableProbe {
    static func run(_ radio: RadioModel, page: String) async {
        func say(_ line: String) { FileHandle.standardOutput.write(Data("RADIO_PROBE \(line)\n".utf8)) }
        func settle(_ seconds: Int = 10, _ ok: () -> Bool) async -> Bool {
            for _ in 0..<seconds * 4 where !ok() { try? await Task.sleep(for: .milliseconds(250)) }
            return ok()
        }
        // Long enough for a station to be picked and a minute and a half held.
        guard await settle(180, { radio.position != nil && (radio.bufferRange.map { $0.upperBound - $0.lowerBound > 75_000 } ?? false) }),
              let bar = await find() else { return say("FAIL \(page): no rewind bar with audio held") }
        guard bar.accessibilityTraits.contains(.adjustable) else { return say("FAIL \(page): the rewind bar isn't adjustable") }
        _ = await settle { radio.behindLive < 10 }
        let start = radio.position ?? 0
        bar.accessibilityDecrement()
        // Each step waits for playback to report it, not just the bar.
        try? await Task.sleep(for: .seconds(1))
        let back = await settle { abs((radio.position ?? 0) - (start - 30_000)) < 3_000 && radio.behindLive > 25 }
        let mid = radio.position ?? 0
        bar.accessibilityIncrement()
        try? await Task.sleep(for: .seconds(1))
        let on = await settle { (radio.position ?? 0) - mid > 25_000 && radio.behindLive < 10 }
        for _ in 0..<12 { bar.accessibilityDecrement() }
        let floor = await settle { radio.position.map { $0 - (radio.bufferRange?.lowerBound ?? 0) < 3_000 } ?? false }
        say("\(back && on && floor ? "PASS" : "FAIL") \(page): rewind bar is adjustable (value \(bar.accessibilityValue ?? "-")); "
            + "down 30 s: \(back), up 30 s: \(on), held at the oldest audio: \(floor)")
        radio.goLive()
    }

    private static func find() async -> NSObject? {
        func search(_ node: NSObject, depth: Int) -> NSObject? {
            if node.accessibilityLabel == "Rewind", node.isAccessibilityElement { return node }
            guard depth < 60 else { return nil }
            var children = (node.accessibilityElements as? [NSObject]) ?? []
            if let view = node as? UIView { children += view.subviews }
            if children.isEmpty, node.accessibilityElementCount() != NSNotFound {
                children = (0..<max(0, node.accessibilityElementCount())).compactMap { node.accessibilityElement(at: $0) as? NSObject }
            }
            for child in children { if let hit = search(child, depth: depth + 1) { return hit } }
            return nil
        }
        for _ in 0..<20 {
            let windows = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.flatMap(\.windows)
            if let hit = windows.lazy.compactMap({ search($0, depth: 0) }).first { return hit }
            try? await Task.sleep(for: .milliseconds(250))
        }
        return nil
    }
}

/// Screenshot and check runs: `-YtmRadioSample YES` saves songs heard (real songs and
/// covers, one not on YouTube Music) to the fixtures library (`Fixtures`); adding
/// `-YtmRadioSampleBroken YES` saves one more whose song won't load, to try retrying, and
/// a station whose address isn't a stream, to try a station failing.
enum RadioSample {
    static var isOn: Bool { UserDefaults.standard.bool(forKey: "YtmRadioSample") }

    private static let songs: [(String, String, String, String, Int64, Bool)] = [
        ("lXc8EHmFXOM", "Glue", "Bicep", "z1XbjaEeIeXgmAsR3HuBZa9euPyg6LfqxsXhBRTCMWnqTJ7cj8-5kkztsnlfXFHllFdF_RUZP5Kxc7ZK", 14, true),
        ("JFaNw765L2E", "10% (feat. Kali Uchis)", "KAYTRANADA", "2N3HPOLUebBuocb-Qb-yx7VxPEg20RyFmOtA7pgoHJVxIyWbIkea5P5R1N5rIhLPg0ZeBxGOb7_TBOMGOQ", 27, true),
        ("VNg3MxYKSi0", "Latch (feat. Sam Smith)", "Disclosure", "G05aLusDwl3E2LE3jVnIQ_GERNgkzhhyUDU9tViR9Ajbl_QyQcg-2ucWf_EsibIV8z3ST7Y4OoijiZL9", 41, false),
        ("Q6MhT4n9nKI", "Delilah (pull me out of this)", "Fred again.. & Delilah Montagu", "-Z36hDM3qPoz7zOQN0npbjGB1tAhuSNqmuKSGq_LmX7hzcqPOwf7HZTGfFq0dH4jevzJ5pL_GxwzfcbX", 58, true),
        ("wU26xVT_vBU", "One More Time", "Daft Punk", "_pY9BvNbeIpT2PUw_hQszOM3PZzmBRdi5uGNL8U6ZVE8AvApw7WqgMotzoGg7kk_ip8yj9VBkAJlgwv7_A", 91, true),
        ("NMRhx71bGo4", "Let It Happen", "Tame Impala", "J67cuSWAzGMlj8d9orcAZjPHsl8RWcXIXkT1d8mGmx9jmXPvXkYpFzuLnucmaqJwVMqxPlSq1GbqPeQy", 20 * 60, true),
    ]

    @MainActor
    static func seed(store: YtmCoreStore) {
        guard isOn else { return }
        let now = RadioRing.now
        let have = Set(store.radioCaptures().map(\.id))
        func track(_ id: String, _ title: String, _ artist: String, _ art: String?) -> String {
            var t: [String: Any] = ["id": id, "title": title, "artists": [["name": artist]], "thumbs": []]
            if let art { t["thumbs"] = [["url": "https://yt3.googleusercontent.com/\(art)=w120-h120-l90-rj", "width": 120, "height": 120]] }
            return String(decoding: (try? JSONSerialization.data(withJSONObject: t)) ?? Data(), as: UTF8.self)
        }
        var all = songs.map { id, title, artist, art, ago, sure in
            RadioCapture(id: "sample-\(id)", station: ago > 600 ? "NTS 1" : "Rinse FM", heard_at_ms: now - ago * 60_000,
                         title: title, artist: artist, track_json: track(id, title, artist, art), sure: sure)
        }
        all.append(RadioCapture(id: "sample-unmatched", station: "Rinse FM", heard_at_ms: now - 72 * 60_000,
                                title: "Brixton Bounce (dub)", artist: "Unknown", track_json: nil, sure: false))
        if UserDefaults.standard.bool(forKey: "YtmRadioSampleBroken") {
            all.append(RadioCapture(id: "sample-broken", station: "Rinse FM", heard_at_ms: now - 5 * 60_000,
                                    title: "Won't Load", artist: "Sample", track_json: track("zzzzzzzzzzz", "Won't Load", "Sample", nil), sure: true))
            _ = store.saveRadioStation(url: "sample:not-a-stream", name: "Broken Station")
        }
        for capture in all where !have.contains(capture.id) { _ = store.saveRadioCapture(capture) }
    }
}
#endif
