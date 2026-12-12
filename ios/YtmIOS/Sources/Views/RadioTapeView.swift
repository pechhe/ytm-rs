import SwiftUI

/// Tape: the three hours the buffer can hold are the screen, running down from live at
/// the top. Songs heard are pinned on it by their covers where they aired, playback is a
/// line across to drag, and "What's this song?" sits over it with back 30 and go live.
/// Songs heard are listed under it, and stay listed with the radio stopped.
struct RadioTapeView: View {
    /// Opens Stations, to search for more.
    let findStations: () -> Void
    @EnvironmentObject private var radio: RadioModel

    var body: some View {
        VStack(spacing: 0) {
            chips
            if let station = radio.currentStation {
                header(station)
                controls
            }
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 26) {
                    if radio.currentStation == nil {
                        Text("Pick a station to start listening. You can rewind up to three hours once it's on.")
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                            .padding(.top, 8)
                    } else if radio.hasBuffer {
                        TapeStrip().padding(.top, 18)
                    } else if let problem = radio.streamProblem {
                        ProblemText(text: problem).font(.subheadline).padding(.top, 8)
                    } else {
                        Text(verbatim: radio.onAirLine ?? String(localized: "Connecting…"))
                            .font(.subheadline).foregroundStyle(.secondary).padding(.top, 8)
                    }
                    CaptureList()
                }
                .padding(.horizontal, 16)
                .padding(.bottom, 24)
            }
            .scrollIndicators(.hidden)
        }
    }

    private var chips: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(radio.stations) { s in
                    let on = s.url == radio.currentStation?.url
                    Button { radio.pick(s) } label: {
                        Text(verbatim: s.name)
                            .font(.subheadline.weight(.semibold))
                            .padding(.horizontal, 14).padding(.vertical, 8)
                            .foregroundStyle(on ? Color(.systemBackground) : .primary)
                            .background(on ? Color.primary : Color.primary.opacity(0.1), in: Capsule())
                    }
                    .buttonStyle(.plain)
                    .stationMenu(s)
                }
                Button(action: findStations) {
                    Label("Find stations", systemImage: "magnifyingglass")
                        .font(.subheadline.weight(.semibold))
                        .padding(.horizontal, 14).padding(.vertical, 8)
                        .overlay(Capsule().stroke(Color.primary.opacity(0.25)))
                }
                .buttonStyle(.plain)
            }
            .padding(.horizontal, 16)
        }
        .padding(.vertical, 6)
    }

    private func header(_ station: RadioStation) -> some View {
        HStack(spacing: 12) {
            StationArt(name: station.name, logo: station.logo, image: radio.streamProblem == nil ? radio.heardShow?.image : nil, size: 48)
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: station.name).font(.headline).lineLimit(1)
                if let problem = radio.streamProblem {
                    ProblemText(text: problem).font(.subheadline).lineLimit(1)
                } else {
                    Text(verbatim: radio.onAirLine ?? station.about).font(.subheadline).foregroundStyle(.secondary).lineLimit(1)
                }
            }
            Spacer()
            if radio.hasBuffer {
                TapeBufferSummary()
            }
        }
        .padding(.horizontal, 16)
        .padding(.bottom, 6)
    }

    /// Back 30 seconds, go live and "What's this song?"; play and pause are the mini
    /// player's.
    private var controls: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 18) {
                Button { radio.rewind() } label: { Image(systemName: "gobackward.30").font(.title3) }
                    .accessibilityLabel("Back 30 seconds")
                    .disabled(!radio.hasBuffer)
                Button { radio.goLive() } label: { Image(systemName: "forward.end.fill").font(.title3) }
                    .accessibilityLabel("Go live")
                    .disabled(!radio.canGoLive)
                    .opacity(radio.canGoLive ? 1 : 0.4)
                Spacer()
                WhatsThisButton(compact: true)
            }
            .buttonStyle(.plain)
            if let status = radio.captureStatus {
                Text(verbatim: status).font(.caption).foregroundStyle(.secondary)
            }
        }
        .padding(.horizontal, 16)
        .padding(.bottom, 4)
    }
}

private struct TapeBufferSummary: View {
    @EnvironmentObject private var radioClock: RadioClock

    var body: some View {
        if let range = radioClock.bufferRange {
            VStack(alignment: .trailing, spacing: 2) {
                BehindLabel().font(.subheadline.weight(.semibold).monospacedDigit())
                Text("\(RadioFormat.length(range.upperBound - range.lowerBound)) held").font(.caption).foregroundStyle(.secondary)
            }
        }
    }
}

/// Live at the top; each minute down is a minute back.
private struct TapeStrip: View {
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var radioClock: RadioClock
    private var songs = RadioSongs()
    @State private var scrub: Int64?

    private let hourHeight: CGFloat = 300
    private let bandWidth: CGFloat = 28
    private let pinHeight: CGFloat = 60
    /// The station's shows get a lane of their own between the clock and the band.
    private var showLane: Bool { !TapeShows.shown(radio.lineup, live: radioClock.bufferRange?.upperBound ?? 0).isEmpty }
    private var bandX: CGFloat { showLane ? TapeShows.x + TapeShows.width + 6 : 50 }

    var body: some View {
        if let range = radioClock.bufferRange {
            // Drawn steadied, as the rewind bar.
            let live = radioClock.shown?.live ?? range.upperBound
            let oldest = range.lowerBound
            let height = hourHeight * 3
            let lineFrom = showLane ? TapeShows.x : bandX
            // `Shown.ago`: how far before the steadied live end, so the playhead only goes up
            // the tape as it plays.
            let y = { (ms: Int64) in CGFloat(Double(radioClock.shown?.ago(ms) ?? live - ms) / 3_600_000) * hourHeight }
            let at = { (py: CGFloat) in max(oldest, min(live, live - Int64(Double(max(0, py) / hourHeight) * 3_600_000))) }
            let heldBottom = y(radioClock.shown?.from ?? oldest)
            let position = scrub ?? radioClock.shown?.position ?? radioClock.position ?? live
            let py = y(position)
            ZStack(alignment: .topLeading) {
                clock(live: live, y: y, playhead: py)
                // The band: held, playback to live, then not recorded yet.
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .fill(Color.primary.opacity(0.10))
                    .frame(width: bandWidth, height: max(4, heldBottom))
                    .offset(x: bandX)
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .fill(Color.pink.opacity(0.28))
                    .frame(width: bandWidth, height: max(4, py))
                    .offset(x: bandX)
                if height - heldBottom > 60 {
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .strokeBorder(Color.primary.opacity(0.2), style: StrokeStyle(lineWidth: 1, dash: [4, 4]))
                        .frame(width: bandWidth, height: height - heldBottom - 4)
                        .offset(x: bandX, y: heldBottom + 4)
                    Text("Not recorded yet")
                        .font(.caption).foregroundStyle(.secondary)
                        .offset(x: bandX + 46, y: max(heldBottom + 40, pinsBottom(y: y) + 20))
                }
                pins(y: y)
                // Playback: its time in the clock column, and a line across the band, to drag.
                HStack(spacing: 0) {
                    Text(verbatim: radio.isAsking ? String(localized: "Listening…") : radio.isLive ? String(localized: "Live") : RadioFormat.clock(position))
                        .font(.caption.weight(.bold).monospacedDigit())
                        .foregroundStyle(Color(.systemBackground))
                        .padding(.horizontal, 7).padding(.vertical, 3)
                        .background(.primary, in: Capsule())
                        .fixedSize()
                    Rectangle().fill(.primary).frame(width: bandX - lineFrom + bandWidth + 6, height: 2)
                }
                .frame(width: bandX + bandWidth + 6, alignment: .trailing)
                .offset(y: py - 11)
                .allowsHitTesting(false)
                // Where to drag: the clock and the band.
                Color.clear
                    .frame(width: bandX + bandWidth + 12, height: height)
                    .contentShape(Rectangle())
                    .gesture(DragGesture(minimumDistance: 0)
                        .onChanged { scrub = at($0.location.y) }
                        .onEnded { value in
                            radio.seek(to: at(value.location.y))
                            scrub = nil
                        })
                    .rewindAccessibility(radio, at: position)
                if showLane {
                    TapeShows(live: live, oldest: oldest, heard: position, bandX: bandX, bandWidth: bandWidth, y: y)
                }
            }
            .frame(height: height, alignment: .topLeading)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    /// The clock down the left: live, then every half hour on the clock; the playhead's
    /// pill covers whichever it's on.
    private func clock(live: Int64, y: @escaping (Int64) -> CGFloat, playhead: CGFloat) -> some View {
        let half: Int64 = 30 * 60_000
        let first = live / half * half
        let marks = (0..<6).map { first - Int64($0) * half }.filter { y($0) > 24 && abs(y($0) - playhead) > 16 }
        return ZStack(alignment: .topLeading) {
            if playhead > 16 {
                Text("Live")
                    .font(.caption2.weight(.bold))
                    .foregroundStyle(.pink)
                    .offset(y: -6)
            }
            ForEach(marks, id: \.self) { t in
                Text(verbatim: RadioFormat.clock(t))
                    .font(.caption2.monospacedDigit())
                    .foregroundStyle(.secondary)
                    .offset(y: y(t) - 6)
            }
        }
        .frame(width: 44, alignment: .leading)
    }

    /// Each pin's top: where its song aired, nudged down clear of the one above it (and of
    /// the top).
    private func layout(y: (Int64) -> CGFloat) -> [(RadioCapture, CGFloat, CGFloat)] {
        var below: CGFloat = -6
        return radio.pins.sorted { $0.heard_at_ms > $1.heard_at_ms }.map { c in
            let aired = y(c.heard_at_ms)
            let top = max(aired - pinHeight / 2, below + 6)
            below = top + pinHeight
            return (c, aired, top)
        }
    }

    private func pinsBottom(y: (Int64) -> CGFloat) -> CGFloat {
        (layout(y: y).last?.2 ?? -.infinity) + pinHeight
    }

    private func pins(y: @escaping (Int64) -> CGFloat) -> some View {
        let identified = radio.identified?.id
        let cardX = bandX + bandWidth + 22
        return ForEach(layout(y: y), id: \.0.id) { c, aired, top in
            let picked = c.id == identified
            Path { p in
                p.move(to: CGPoint(x: bandX + bandWidth, y: aired))
                p.addLine(to: CGPoint(x: cardX, y: top + pinHeight / 2))
            }
            .stroke(Color.primary.opacity(picked ? 0.9 : 0.35), lineWidth: 1.5)
            .allowsHitTesting(false)
            Pin(capture: c, picked: picked)
                .frame(height: pinHeight)
                .offset(x: cardX, y: top)
                .padding(.trailing, cardX)
        }
    }
}

/// The station's shows along the tape, on the same timeline: each a block, in a lane
/// between the clock and the band, from where it began to where it ended, its start
/// marked across the band too, the one heard lit. A tap goes back to its start, or as far
/// back as the tape holds. The Mac's lane under its tape.
private struct TapeShows: View {
    @EnvironmentObject private var radio: RadioModel
    let live: Int64
    let oldest: Int64
    let heard: Int64
    let bandX: CGFloat
    let bandWidth: CGFloat
    let y: (Int64) -> CGFloat

    static let x: CGFloat = 48
    static let width: CGFloat = 24

    /// The shows on in the three hours the tape covers.
    static func shown(_ lineup: [RadioShow], live: Int64) -> [RadioShow] {
        let start = live - RadioFormat.holdsMs
        return lineup.filter { $0.end_ms > start && $0.start_ms < live }
    }

    var body: some View {
        let start = live - RadioFormat.holdsMs
        ForEach(Self.shown(radio.lineup, live: live), id: \.start_ms) { show in
            let top = y(min(show.end_ms, live))
            let bottom = y(max(show.start_ms, start))
            let on = show.isOn(at: heard)
            // Nothing held of it: there's nowhere to go back to.
            let held = show.end_ms > oldest
            if show.start_ms > start {
                Rectangle().fill(Color.primary.opacity(0.28))
                    .frame(width: bandWidth - 8, height: 1)
                    .offset(x: bandX + 4, y: bottom)
                    .allowsHitTesting(false)
            }
            if bottom - top >= 8 {
                Button { radio.seek(to: max(oldest, show.start_ms)) } label: {
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(Color.primary.opacity(on ? 0.12 : 0.06))
                        .overlay {
                            if bottom - top > 44 {
                                // Along the block, read upwards from its start.
                                Text(verbatim: "\(RadioFormat.clock(show.start_ms))  \(RadioFormat.title(show))")
                                    .font(.caption2.weight(.semibold))
                                    .foregroundStyle(on ? .primary : .secondary)
                                    .lineLimit(1)
                                    .frame(width: bottom - top - 14)
                                    .fixedSize()
                                    .rotationEffect(.degrees(-90))
                            }
                        }
                }
                .buttonStyle(.plain)
                .disabled(!held)
                .frame(width: Self.width, height: bottom - top - 3)
                .offset(x: Self.x, y: top + 1.5)
                .accessibilityLabel(show.start_ms >= oldest
                    ? Text("Go back to the start of \(RadioFormat.title(show))")
                    : Text("Go back as far as the tape holds of \(RadioFormat.title(show))"))
                .accessibilityValue(Text(verbatim: RadioFormat.hours(show)))
            }
        }
    }
}

/// A song on the tape: its cover, title, artist and time. A tap goes back to it; its
/// button plays it (or searches for it).
private struct Pin: View {
    let capture: RadioCapture
    let picked: Bool
    private var songs = RadioSongs()

    init(capture: RadioCapture, picked: Bool) {
        self.capture = capture
        self.picked = picked
    }

    var body: some View {
        let song = capture.song
        let playing = song.map(songs.isPlaying) ?? false
        HStack(spacing: 10) {
            CaptureCover(capture: capture, size: 44)
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(.primary, lineWidth: picked ? 2 : 0))
            VStack(alignment: .leading, spacing: 1) {
                Text(verbatim: capture.title).font(.subheadline.weight(.semibold)).lineLimit(1)
                Text(verbatim: "\(capture.artist) · \(RadioFormat.clock(capture.heard_at_ms))").font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
            Spacer(minLength: 0)
            Button { songs.open(capture) } label: {
                Image(systemName: song == nil ? "magnifyingglass" : playing ? "pause.fill" : "play.fill")
                    .font(.callout)
                    .frame(width: 36, height: 36)
            }
            .buttonStyle(.plain)
            .accessibilityLabel(song == nil ? "Search" : playing ? "Pause" : "Play")
        }
        .padding(8)
        .background(Color.primary.opacity(picked ? 0.1 : 0.04), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .contentShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        .onTapGesture { songs.goBack(capture) }
        .contextMenu { CaptureMenu(capture: capture) }
    }
}
