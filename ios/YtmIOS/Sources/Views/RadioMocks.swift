#if DEBUG
import SwiftUI

/// Design options for a Radio tab, to choose one from: `-YtmRadioMock a|b|c` opens the
/// app on that option, filled with a sample station, a part-held rewind buffer and some
/// songs heard. Nothing plays. Temporary: the option chosen becomes the real tab.
enum RadioMock {
    static var option: String? { UserDefaults.standard.string(forKey: "YtmRadioMock") }

    @ViewBuilder
    static func view(_ option: String) -> some View {
        switch option {
        case "b": RadioDialMock()
        case "c": RadioTapeMock()
        default: RadioOnAirMock()
        }
    }
}

// MARK: - Sample

struct MockStation: Identifiable, Hashable {
    let name: String
    let about: String
    var id: String { name }

    /// The short mark drawn on its tile: "Rinse", "NTS 1", "6 Music".
    var mark: String {
        var n = name
        if n.hasPrefix("BBC Radio ") { n.removeFirst(10) }
        if n.hasSuffix(" FM") { n.removeLast(3) }
        if n.hasSuffix(" Radio") { n.removeLast(6) }
        return n
    }
}

struct MockCapture: Identifiable, Hashable {
    let id = UUID()
    let title: String
    let artist: String
    let station: String
    let aired: Date
    let art: String?
    var matched: Bool { art != nil }
}

/// The radio as the options show it: one station on, 1 h 47 min held, 14 min behind live.
final class RadioMockModel: ObservableObject {
    static let rinse = MockStation(name: "Rinse FM", about: "London · electronic")
    let stations = [
        rinse,
        MockStation(name: "NTS 1", about: "London · eclectic"),
        MockStation(name: "NTS 2", about: "London · eclectic"),
        MockStation(name: "BBC Radio 6 Music", about: "UK · alternative"),
        MockStation(name: "Worldwide FM", about: "London · global"),
        MockStation(name: "Kiosk Radio", about: "Brussels · your station"),
    ]
    @Published var station = rinse
    let show = "Afters with Nadia"
    let live = Date()
    let held: TimeInterval = 107 * 60
    let capacity: TimeInterval = 3 * 3600
    @Published var behind: TimeInterval = 14 * 60 + 5
    @Published var paused = false
    @Published var listening = false
    @Published var captures: [MockCapture]
    /// What "What's this song?" found last.
    @Published var result: MockCapture?

    private static func art(_ key: String) -> String {
        "https://yt3.googleusercontent.com/\(key)=w120-h120-l90-rj"
    }

    init() {
        let now = live
        let min: TimeInterval = 60
        let songs: [(String, String, TimeInterval, String?)] = [
            ("Glue", "Bicep", 14 * min + 15, "z1XbjaEeIeXgmAsR3HuBZa9euPyg6LfqxsXhBRTCMWnqTJ7cj8-5kkztsnlfXFHllFdF_RUZP5Kxc7ZK"),
            ("10% (feat. Kali Uchis)", "KAYTRANADA", 27 * min, "2N3HPOLUebBuocb-Qb-yx7VxPEg20RyFmOtA7pgoHJVxIyWbIkea5P5R1N5rIhLPg0ZeBxGOb7_TBOMGOQ"),
            ("Latch (feat. Sam Smith)", "Disclosure", 41 * min, "G05aLusDwl3E2LE3jVnIQ_GERNgkzhhyUDU9tViR9Ajbl_QyQcg-2ucWf_EsibIV8z3ST7Y4OoijiZL9"),
            ("Delilah (pull me out of this)", "Fred again.. & Delilah Montagu", 58 * min, "-Z36hDM3qPoz7zOQN0npbjGB1tAhuSNqmuKSGq_LmX7hzcqPOwf7HZTGfFq0dH4jevzJ5pL_GxwzfcbX"),
            ("Brixton Bounce (dub)", "Unknown", 72 * min, nil),
            ("One More Time", "Daft Punk", 91 * min, "_pY9BvNbeIpT2PUw_hQszOM3PZzmBRdi5uGNL8U6ZVE8AvApw7WqgMotzoGg7kk_ip8yj9VBkAJlgwv7_A"),
        ]
        captures = songs.map { title, artist, ago, art in
            MockCapture(title: title, artist: artist, station: "Rinse FM", aired: now.addingTimeInterval(-ago), art: art.map(Self.art))
        }
        captures.append(MockCapture(title: "Let It Happen", artist: "Tame Impala", station: "NTS 1", aired: now.addingTimeInterval(-20 * 3600),
                                    art: Self.art("J67cuSWAzGMlj8d9orcAZjPHsl8RWcXIXkT1d8mGmx9jmXPvXkYpFzuLnucmaqJwVMqxPlSq1GbqPeQy")))
        result = captures.first
    }

    var position: Date { live.addingTimeInterval(-behind) }
    var oldest: Date { live.addingTimeInterval(-held) }
    var isLive: Bool { behind < 8 }

    func seek(to fraction: Double) {
        // Over the three hours; not before what's held.
        behind = min(held, max(0, (1 - fraction) * capacity))
    }

    func identify() {
        listening = true
        DispatchQueue.main.asyncAfter(deadline: .now() + 2.4) { [self] in
            listening = false
            let found = MockCapture(title: "Blinding Lights", artist: "The Weeknd", station: station.name, aired: position,
                                    art: Self.art("R_cjQK3wwLPEzri1jerx-79zgzGocoKvwGU3NMONaTsaMM0Idd641pfB8r5jgfpn6I8JAoFtf9RBIcI"))
            captures.insert(found, at: 0)
            result = found
        }
    }
}

enum RadioFormat {
    private static let hhmm: DateFormatter = {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_GB")
        f.dateFormat = "HH:mm"
        return f
    }()

    static func clock(_ d: Date) -> String {
        hhmm.string(from: d)
    }

    static func behind(_ t: TimeInterval) -> String {
        let s = Int(t)
        return s >= 3600 ? String(format: "%d:%02d:%02d", s / 3600, s / 60 % 60, s % 60) : String(format: "%d:%02d", s / 60, s % 60)
    }

    static func length(_ t: TimeInterval) -> String {
        let m = Int(t) / 60
        return m >= 60 ? "\(m / 60) h \(m % 60) min" : "\(m) min"
    }

    static func aired(_ d: Date) -> String {
        Calendar.current.isDateInToday(d) ? clock(d) : d.formatted(.dateTime.weekday(.abbreviated)) + " " + clock(d)
    }
}

// MARK: - Shared pieces

/// A station's tile: its short name, in pink while it's the one on.
struct StationTile: View {
    let station: MockStation
    var on = false
    var size: CGFloat = 64

    var body: some View {
        RoundedRectangle(cornerRadius: size * 0.16, style: .continuous)
            .fill(on ? Color.pink : Color.white.opacity(0.09))
            .frame(width: size, height: size)
            .overlay {
                Text(station.mark)
                    .font(.system(size: size * 0.26, weight: .heavy))
                    .minimumScaleFactor(0.4)
                    .lineLimit(1)
                    .padding(.horizontal, size * 0.1)
                    .foregroundStyle(on ? .black : .white)
            }
    }
}

struct CaptureCover: View {
    let capture: MockCapture
    var size: CGFloat = 44

    var body: some View {
        ArtworkView(url: capture.art, placeholder: "music.note", size: size, corner: size * 0.14)
    }
}

/// A song heard: its time, cover, title and artist, and play and add.
struct CaptureRow: View {
    let capture: MockCapture
    var highlighted = false

    var body: some View {
        HStack(spacing: 12) {
            Text(RadioFormat.aired(capture.aired))
                .font(.footnote.weight(.semibold).monospacedDigit())
                .foregroundStyle(.secondary)
                .frame(width: 46, alignment: .leading)
            CaptureCover(capture: capture)
            VStack(alignment: .leading, spacing: 2) {
                Text(capture.title).font(.subheadline.weight(.semibold)).lineLimit(1)
                (capture.matched ? Text(verbatim: capture.artist) : Text("\(capture.artist) · not on YouTube Music"))
                    .font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
            Spacer(minLength: 4)
            if capture.matched {
                Image(systemName: "play.fill").font(.callout)
                Image(systemName: "plus.circle").font(.title3).foregroundStyle(.secondary)
            } else {
                Image(systemName: "magnifyingglass").font(.callout).foregroundStyle(.secondary)
            }
        }
        .padding(.vertical, 6)
        .padding(.horizontal, 8)
        .background(highlighted ? Color.white.opacity(0.07) : .clear, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }
}

/// "What's this song?": the one capture button.
struct WhatsThisButton: View {
    @ObservedObject var model: RadioMockModel
    var compact = false

    var body: some View {
        Button {
            model.identify()
        } label: {
            Label(model.listening ? "Listening…" : "What's this song?", systemImage: model.listening ? "waveform" : "shazam.logo")
                .font(.body.weight(.semibold))
                .frame(maxWidth: compact ? nil : .infinity)
                .padding(.vertical, compact ? 8 : 14)
                .padding(.horizontal, compact ? 14 : 0)
                .symbolEffect(.variableColor.iterative, isActive: model.listening)
        }
        .buttonStyle(.plain)
        .foregroundStyle(.black)
        .background(.white, in: Capsule())
        .disabled(model.listening)
    }
}

/// What "What's this song?" found, with what to do with it.
struct ResultCard: View {
    let capture: MockCapture

    var body: some View {
        HStack(spacing: 14) {
            CaptureCover(capture: capture, size: 60)
            VStack(alignment: .leading, spacing: 3) {
                Text("Heard at \(RadioFormat.clock(capture.aired)) on \(capture.station)")
                    .font(.caption).foregroundStyle(.secondary)
                Text(capture.title).font(.headline).lineLimit(1)
                Text(capture.artist).font(.subheadline).foregroundStyle(.secondary).lineLimit(1)
            }
            Spacer(minLength: 0)
            VStack(spacing: 10) {
                Image(systemName: "play.circle.fill").font(.title)
                Image(systemName: "heart").font(.body).foregroundStyle(.secondary)
            }
        }
        .padding(14)
        .background(Color.white.opacity(0.07), in: RoundedRectangle(cornerRadius: 18, style: .continuous))
    }
}

// MARK: - a, On air

/// What's on first, like Now Playing: the station's tile big, the show, then a rewind bar
/// over all three hours, and "What's this song?" as the one big button.
struct RadioOnAirMock: View {
    @StateObject private var model = RadioMockModel()

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 22) {
                    hero
                    RewindBar(model: model)
                    transport
                    WhatsThisButton(model: model)
                    if let r = model.result { ResultCard(capture: r) }
                    Text("Heard on the radio").font(.title3.bold()).padding(.top, 6)
                    VStack(spacing: 2) {
                        ForEach(model.captures.prefix(5)) { CaptureRow(capture: $0, highlighted: $0 == model.result) }
                    }
                    stations
                }
                .padding(.horizontal, 20)
                .padding(.bottom, 30)
            }
            .background(NowPlayingView.gradient(UIColor(red: 0.45, green: 0.08, blue: 0.2, alpha: 1)).ignoresSafeArea())
            .navigationTitle("Radio")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Image(systemName: "magnifyingglass")
                }
            }
        }
    }

    private var hero: some View {
        HStack(alignment: .center, spacing: 16) {
            StationTile(station: model.station, on: true, size: 112)
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    if model.isLive {
                        Circle().fill(.pink).frame(width: 7, height: 7)
                        Text("Live").foregroundStyle(.pink)
                    }
                    Text(model.station.name).foregroundStyle(.secondary)
                }
                .font(.subheadline.weight(.semibold))
                Text(model.show).font(.title.bold()).lineLimit(2)
                Text(model.station.about).font(.subheadline).foregroundStyle(.secondary)
            }
        }
        .padding(.top, 8)
    }

    private var transport: some View {
        HStack {
            Button { model.behind = min(model.held, model.behind + 30) } label: {
                Image(systemName: "gobackward.30").font(.title2)
            }
            Spacer()
            Button { model.paused.toggle() } label: {
                Image(systemName: model.paused ? "play.circle.fill" : "pause.circle.fill").font(.system(size: 56))
            }
            Spacer()
            Button { model.behind = 0 } label: {
                Label("Go live", systemImage: "forward.end.fill").font(.subheadline.weight(.semibold))
            }
            .disabled(model.isLive)
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 8)
    }

    private var stations: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("Your stations").font(.title3.bold())
                Spacer()
                Label("Add a stream", systemImage: "link").font(.subheadline).foregroundStyle(.pink)
            }
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 12) {
                    ForEach(model.stations) { s in
                        VStack(alignment: .leading, spacing: 6) {
                            StationTile(station: s, on: s == model.station, size: 84)
                            Text(s.name).font(.caption.weight(.semibold)).lineLimit(1).frame(width: 84, alignment: .leading)
                        }
                        .onTapGesture { model.station = s }
                    }
                }
            }
        }
        .padding(.top, 6)
    }
}

/// All three hours as a bar: dotted where nothing's held yet, pink to where playback is,
/// a dot for each song heard; drag to go back.
struct RewindBar: View {
    @ObservedObject var model: RadioMockModel

    var body: some View {
        VStack(spacing: 8) {
            GeometryReader { geo in
                let w = geo.size.width
                let x = { (d: Date) in w * (1 - model.live.timeIntervalSince(d) / model.capacity) }
                let heldX = x(model.oldest)
                let px = x(model.position)
                ZStack(alignment: .leading) {
                    Path { p in
                        p.move(to: CGPoint(x: 0, y: 30))
                        p.addLine(to: CGPoint(x: heldX - 6, y: 30))
                    }
                    .stroke(Color.white.opacity(0.25), style: StrokeStyle(lineWidth: 3, lineCap: .round, dash: [0.1, 8]))
                    Capsule().fill(Color.white.opacity(0.16)).frame(width: w - heldX, height: 8).offset(x: heldX, y: 9)
                    Capsule().fill(Color.pink).frame(width: max(8, px - heldX), height: 8).offset(x: heldX, y: 9)
                    ForEach(model.captures.filter { $0.aired >= model.oldest }) { c in
                        Circle().fill(Color.white.opacity(0.6)).frame(width: 5, height: 5).offset(x: x(c.aired) - 2.5, y: -3)
                    }
                    Circle().fill(.white).frame(width: 20, height: 20).overlay(Circle().fill(.pink).frame(width: 12)).offset(x: px - 10, y: 9)
                    Text(RadioFormat.clock(model.position))
                        .font(.caption2.weight(.semibold).monospacedDigit())
                        .padding(.horizontal, 7).padding(.vertical, 3)
                        .background(Color.white.opacity(0.14), in: Capsule())
                        .offset(x: min(max(0, px - 22), w - 44), y: -22)
                }
                .frame(height: 40, alignment: .center)
                .contentShape(Rectangle())
                .gesture(DragGesture(minimumDistance: 0).onChanged { model.seek(to: $0.location.x / w) })
            }
            .frame(height: 44)
            HStack {
                Text("Rewinds to \(RadioFormat.clock(model.oldest)) · \(RadioFormat.length(model.held)) held")
                Spacer()
                Text(model.isLive ? "Live" : "\(RadioFormat.behind(model.behind)) behind")
                    .foregroundStyle(model.isLive ? .pink : .primary)
                    .fontWeight(.semibold)
            }
            .font(.caption)
            .foregroundStyle(.secondary)
        }
    }
}

// MARK: - b, Dial

/// Stations first, as a grid with search at the top, songs heard as cards; what's on stays
/// in a live bar over the tab bar, with "What's this song?" in it and its answer above.
struct RadioDialMock: View {
    @StateObject private var model = RadioMockModel()
    @State private var query = ""

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 14), count: 3), spacing: 16) {
                        ForEach(model.stations) { s in
                            VStack(alignment: .leading, spacing: 6) {
                                GeometryReader { g in
                                    StationTile(station: s, on: s == model.station, size: g.size.width)
                                        .overlay(alignment: .bottomLeading) {
                                            if s == model.station {
                                                Image(systemName: "waveform").font(.caption.bold()).foregroundStyle(.black).padding(9)
                                            }
                                        }
                                }
                                .aspectRatio(1, contentMode: .fit)
                                Text(s.name).font(.caption.weight(.semibold)).lineLimit(1)
                                Text(s.about).font(.caption2).foregroundStyle(.secondary).lineLimit(1)
                            }
                            .onTapGesture { model.station = s }
                        }
                    }
                    Text("Heard on the radio").font(.title3.bold()).padding(.top, 10)
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(alignment: .top, spacing: 12) {
                            ForEach(model.captures) { c in
                                VStack(alignment: .leading, spacing: 4) {
                                    CaptureCover(capture: c, size: 128)
                                        .overlay(alignment: .bottomTrailing) {
                                            Image(systemName: c.matched ? "play.circle.fill" : "magnifyingglass.circle.fill")
                                                .font(.title).symbolRenderingMode(.palette).foregroundStyle(.black, .white).padding(6)
                                        }
                                    Text(c.title).font(.caption.weight(.semibold)).lineLimit(1)
                                    Text("\(RadioFormat.aired(c.aired)) · \(c.station)").font(.caption2).foregroundStyle(.secondary).lineLimit(1)
                                }
                                .frame(width: 128)
                            }
                        }
                    }
                }
                .padding(.horizontal, 20)
                .padding(.bottom, 150)
            }
            .navigationTitle("Radio")
            .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search 50,000 stations")
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Image(systemName: "link.badge.plus")
                }
            }
            .safeAreaInset(edge: .bottom, spacing: 0) { liveBar }
        }
    }

    private var liveBar: some View {
        VStack(spacing: 8) {
            if let r = model.result {
                HStack(spacing: 10) {
                    CaptureCover(capture: r, size: 36)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(r.title).font(.subheadline.weight(.semibold)).lineLimit(1)
                        Text("\(r.artist) · heard \(RadioFormat.clock(r.aired))").font(.caption).foregroundStyle(.secondary).lineLimit(1)
                    }
                    Spacer()
                    Image(systemName: "play.fill")
                    Image(systemName: "plus.circle").foregroundStyle(.secondary)
                }
                .padding(10)
                .background(.thinMaterial, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
            }
            VStack(spacing: 8) {
                HStack(spacing: 12) {
                    StationTile(station: model.station, on: true, size: 44)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(model.station.name).font(.subheadline.weight(.semibold))
                        Text(model.show).font(.caption).foregroundStyle(.secondary)
                    }
                    Spacer()
                    Image(systemName: model.paused ? "play.fill" : "pause.fill").font(.title3)
                        .onTapGesture { model.paused.toggle() }
                    Image(systemName: "shazam.logo").font(.title2)
                        .symbolEffect(.variableColor.iterative, isActive: model.listening)
                        .onTapGesture { model.identify() }
                }
                GeometryReader { g in
                    let f = 1 - model.behind / model.held
                    ZStack(alignment: .leading) {
                        Capsule().fill(Color.white.opacity(0.16))
                        Capsule().fill(Color.pink).frame(width: g.size.width * f)
                    }
                }
                .frame(height: 4)
                HStack {
                    Text(RadioFormat.clock(model.position))
                    Spacer()
                    Text(model.isLive ? "Live" : "\(RadioFormat.behind(model.behind)) behind · Go live")
                        .foregroundStyle(model.isLive ? .pink : .secondary)
                        .onTapGesture { model.behind = 0 }
                }
                .font(.caption2.weight(.semibold).monospacedDigit())
                .foregroundStyle(.secondary)
            }
            .padding(12)
            .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
            .shadow(color: .black.opacity(0.35), radius: 10, y: 4)
        }
        .padding(.horizontal, 12)
        .padding(.bottom, 6)
    }
}

// MARK: - c, Tape

/// The three-hour buffer is the screen, running down from live at the top: songs heard are
/// pinned on it by their covers where they aired, playback is a line across to drag, and
/// "What's this song?" sits with the transport at the bottom.
struct RadioTapeMock: View {
    @StateObject private var model = RadioMockModel()
    private let hourHeight: CGFloat = 300

    var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                chips
                header
                ScrollView {
                    tape.padding(.horizontal, 16).padding(.vertical, 18)
                }
                .scrollIndicators(.hidden)
                controls
            }
            .navigationTitle("Radio")
            .navigationBarTitleDisplayMode(.inline)
        }
    }

    private var chips: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(model.stations) { s in
                    Text(s.name)
                        .font(.subheadline.weight(.semibold))
                        .padding(.horizontal, 14).padding(.vertical, 8)
                        .foregroundStyle(s == model.station ? .black : .white)
                        .background(s == model.station ? Color.white : Color.white.opacity(0.1), in: Capsule())
                        .onTapGesture { model.station = s }
                }
                Label("Find", systemImage: "magnifyingglass")
                    .font(.subheadline.weight(.semibold))
                    .padding(.horizontal, 14).padding(.vertical, 8)
                    .overlay(Capsule().stroke(Color.white.opacity(0.25)))
            }
            .padding(.horizontal, 16)
        }
        .padding(.vertical, 6)
    }

    private var header: some View {
        HStack(spacing: 12) {
            StationTile(station: model.station, on: true, size: 48)
            VStack(alignment: .leading, spacing: 2) {
                Text(model.station.name).font(.headline)
                Text(model.show).font(.subheadline).foregroundStyle(.secondary)
            }
            Spacer()
            VStack(alignment: .trailing, spacing: 2) {
                Text(model.isLive ? "Live" : "\(RadioFormat.behind(model.behind)) behind")
                    .font(.subheadline.weight(.semibold).monospacedDigit())
                    .foregroundStyle(model.isLive ? .pink : .primary)
                Text("\(RadioFormat.length(model.held)) held").font(.caption).foregroundStyle(.secondary)
            }
        }
        .padding(.horizontal, 16)
        .padding(.bottom, 6)
    }

    /// Live at the top; each minute down is a minute back.
    private var tape: some View {
        let height = hourHeight * 3
        let y = { (d: Date) in CGFloat(model.live.timeIntervalSince(d) / 3600) * hourHeight }
        let heldBottom = y(model.oldest)
        let py = y(model.position)
        return ZStack(alignment: .topLeading) {
            // The clock down the left: a time every half hour.
            ForEach(0..<7) { i in
                let t = model.live.addingTimeInterval(-Double(i) * 1800)
                Text(i == 0 ? "Live" : RadioFormat.clock(t))
                    .font(.caption2.weight(i == 0 ? .bold : .regular).monospacedDigit())
                    .foregroundStyle(i == 0 ? .pink : .secondary)
                    .frame(width: 40, alignment: .leading)
                    .offset(y: CGFloat(i) * hourHeight / 2 - 6)
            }
            // The band: held, then not recorded yet.
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .fill(Color.white.opacity(0.10))
                .frame(width: 28, height: heldBottom)
                .offset(x: 50)
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .fill(Color.pink.opacity(0.28))
                .frame(width: 28, height: py)
                .offset(x: 50)
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .strokeBorder(Color.white.opacity(0.12), style: StrokeStyle(lineWidth: 1, dash: [4, 4]))
                .frame(width: 28, height: height - heldBottom - 4)
                .offset(x: 50, y: heldBottom + 4)
            Text("Not recorded yet")
                .font(.caption).foregroundStyle(.secondary)
                .offset(x: 96, y: heldBottom + 40)
            // Pins: each song heard, by its cover, at the moment it aired.
            ForEach(model.captures.filter { $0.aired >= model.oldest }) { c in
                let cy = y(c.aired)
                HStack(spacing: 0) {
                    Rectangle().fill(Color.white.opacity(c == model.result ? 0.9 : 0.35)).frame(width: 22, height: 1.5)
                    HStack(spacing: 10) {
                        CaptureCover(capture: c, size: 44)
                            .overlay(RoundedRectangle(cornerRadius: 6).stroke(.white, lineWidth: c == model.result ? 2 : 0))
                        VStack(alignment: .leading, spacing: 1) {
                            Text(c.title).font(.subheadline.weight(.semibold)).lineLimit(1)
                            Text("\(c.artist) · \(RadioFormat.clock(c.aired))").font(.caption).foregroundStyle(.secondary).lineLimit(1)
                        }
                        Spacer(minLength: 0)
                        Image(systemName: c.matched ? "play.fill" : "magnifyingglass").font(.callout)
                    }
                    .padding(8)
                    .background(c == model.result ? Color.white.opacity(0.1) : .clear, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                }
                .offset(x: 78, y: cy - 30)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            // Playback: a line across, its time on it.
            HStack(spacing: 6) {
                Rectangle().fill(.white).frame(height: 2)
                Text(RadioFormat.clock(model.position))
                    .font(.caption.weight(.bold).monospacedDigit())
                    .foregroundStyle(.black)
                    .padding(.horizontal, 8).padding(.vertical, 3)
                    .background(.white, in: Capsule())
            }
            .frame(width: 128)
            .offset(x: 0, y: py - 10)
            .offset(x: -0)
            .gesture(DragGesture().onChanged { v in
                model.behind = min(model.held, max(0, Double((py + v.translation.height) / hourHeight) * 3600))
            })
        }
        .frame(height: height, alignment: .topLeading)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var controls: some View {
        VStack(spacing: 12) {
            HStack(spacing: 28) {
                Button { model.behind = min(model.held, model.behind + 30) } label: { Image(systemName: "gobackward.30").font(.title2) }
                Button { model.paused.toggle() } label: {
                    Image(systemName: model.paused ? "play.circle.fill" : "pause.circle.fill").font(.system(size: 48))
                }
                Button { model.behind = 0 } label: { Image(systemName: "forward.end.fill").font(.title2) }
                    .disabled(model.isLive)
                WhatsThisButton(model: model, compact: true)
            }
            .buttonStyle(.plain)
        }
        .padding(.vertical, 12)
        .frame(maxWidth: .infinity)
        .background(.ultraThinMaterial)
    }
}
#endif
