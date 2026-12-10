import SwiftUI

/// Stations: a grid of them with search at the top, songs heard as cards below. What's on
/// is in the mini player.
struct RadioStationsView: View {
    @EnvironmentObject private var radio: RadioModel
    @State private var query = ""
    @State private var searching = false
    @State private var found: [RadioStation]?
    @State private var searchProblem: String?
    /// The search under way: a later one, or clearing the field, supersedes it.
    @State private var searchTask: Task<Void, Never>?
    @State private var addingStream = false

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 14) {
                results
                Text("Your stations").font(.title3.bold())
                LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 14), count: 3), spacing: 16) {
                    ForEach(radio.listed) { StationCell(station: $0) }
                }
                FollowingList().padding(.top, 10)
                Text("Heard on the radio").font(.title3.bold()).padding(.top, 10)
                if radio.captures.isEmpty {
                    Text("Nothing heard yet. Play a station and turn on What's this song?")
                        .font(.subheadline).foregroundStyle(.secondary)
                } else {
                    ScrollView(.horizontal, showsIndicators: false) {
                        LazyHStack(alignment: .top, spacing: 12) {
                            ForEach(radio.captures) { CaptureCard(capture: $0) }
                        }
                    }
                }
            }
            .padding(.horizontal, 20)
            .padding(.bottom, 24)
        }
        .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search 50,000 stations")
        .onSubmit(of: .search) { search() }
        .onChange(of: query) { _, q in
            if q.isEmpty {
                searchTask?.cancel()
                searchTask = nil
                searching = false
                found = nil
                searchProblem = nil
            }
        }
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button { addingStream = true } label: { Image(systemName: "link.badge.plus") }
                    .accessibilityLabel("Add a stream")
            }
        }
        .addStreamAlert($addingStream)
        // What's on each station, for its row, while they're shown.
        .task {
            while !Task.isCancelled {
                radio.wantShows(radio.stations.map(\.url))
                do { try await Task.sleep(for: .seconds(30)) } catch { return }
            }
        }
    }

    private func search() {
        let q = query
        searchTask?.cancel()
        searching = true
        searchProblem = nil
        searchTask = Task {
            let stations: [RadioStation]?
            var problem: String?
            do { stations = try await radio.searchStations(q) } catch {
                stations = nil
                problem = String(localized: "Couldn't search for stations: \(error.localizedDescription)")
            }
            // Superseded: the newer search, or the cleared field, has the spinner now.
            guard !Task.isCancelled else { return }
            searching = false
            searchTask = nil
            guard q == query else { return }
            found = stations
            searchProblem = problem
        }
    }

    @ViewBuilder private var results: some View {
        if searching {
            ProgressView().frame(maxWidth: .infinity)
        } else if let searchProblem {
            Text(verbatim: searchProblem).font(.subheadline).foregroundStyle(.secondary)
        } else if let found {
            Text("Stations found").font(.title3.bold())
            if found.isEmpty {
                Text("No stations found.").font(.subheadline).foregroundStyle(.secondary)
            }
            VStack(spacing: 2) {
                ForEach(found.prefix(25)) { s in
                    let on = s.url == radio.currentStation?.url
                    let saved = radio.stations.contains { $0.url == s.url }
                    HStack(spacing: 12) {
                        StationTile(name: s.name, logo: s.logo, on: on, size: 44)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(verbatim: s.name).font(.subheadline.weight(.semibold)).lineLimit(1)
                            Text(verbatim: s.about).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                        }
                        Spacer(minLength: 4)
                        if !saved {
                            Button { _ = try? radio.addStation(name: s.name, url: s.url) } label: {
                                Image(systemName: "plus.circle").font(.title3).frame(width: 36, height: 36)
                            }
                            .buttonStyle(.plain)
                            .accessibilityLabel("Save station")
                        }
                    }
                    .padding(.vertical, 4)
                    .contentShape(Rectangle())
                    .onTapGesture { radio.pick(s) }
                }
            }
            .padding(.bottom, 10)
        }
    }
}

/// A station in a grid (Your stations, NTS's mixtapes): its tile, name and about; a tap
/// tunes in, or pauses and carries on if it's the one on. A long press removes one you
/// saved or, with `offerSave`, saves one you haven't.
struct StationCell: View {
    @EnvironmentObject private var radio: RadioModel
    let station: RadioStation
    var offerSave = false

    var body: some View {
        let on = station.url == radio.currentStation?.url
        VStack(alignment: .leading, spacing: 6) {
            GeometryReader { g in
                StationTile(name: station.name, logo: station.logo, on: on, size: g.size.width)
                    .overlay(alignment: .bottomLeading) {
                        if on {
                            // Over a logo, on a dark disc of its own.
                            let disc = station.logo != nil
                            Image(systemName: radio.needsRetry ? "exclamationmark.triangle.fill" : radio.isPaused ? "pause.fill" : "waveform")
                                .font(.caption.bold())
                                .foregroundStyle(disc ? .white : .black)
                                .symbolEffect(.variableColor.iterative, isActive: !radio.isPaused && !radio.needsRetry)
                                .padding(disc ? 6 : 0)
                                .background { if disc { Circle().fill(.black.opacity(0.6)) } }
                                .padding(disc ? 6 : 9)
                        }
                    }
            }
            .aspectRatio(1, contentMode: .fit)
            Text(verbatim: station.name).font(.caption.weight(.semibold)).lineLimit(1)
            // What's on now, where the station has a schedule, else what it is.
            Text(verbatim: radio.showOnNow(station.url).map(RadioFormat.title) ?? station.about).font(.caption2).foregroundStyle(.secondary).lineLimit(1)
        }
        .contentShape(Rectangle())
        .onTapGesture { radio.pick(station) }
        .stationMenu(station, offerSave: offerSave)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isButton)
    }
}

/// A song heard as a card: its cover with play (or Search), title, artist, and when and
/// where it aired. A tap plays it, pausing the station; on the song playing, pauses it.
struct CaptureCard: View {
    let capture: RadioCapture
    private var songs = RadioSongs()

    init(capture: RadioCapture) { self.capture = capture }

    var body: some View {
        let song = capture.song
        let playing = song.map(songs.isPlaying) ?? false
        VStack(alignment: .leading, spacing: 3) {
            CaptureCover(capture: capture, size: 128)
                .overlay(alignment: .bottomTrailing) {
                    Button { songs.open(capture) } label: {
                        Image(systemName: song == nil ? "magnifyingglass.circle.fill" : playing ? "pause.circle.fill" : "play.circle.fill")
                            .font(.title)
                            .symbolRenderingMode(.palette)
                            .foregroundStyle(.black, .white)
                            .padding(6)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(song == nil ? "Search" : playing ? "Pause" : "Play")
                }
                .padding(.bottom, 3)
            Text(verbatim: capture.title).font(.caption.weight(.semibold)).lineLimit(1)
            captureByline(capture, station: false).font(.caption2).foregroundStyle(.secondary).lineLimit(1)
            caption.font(.caption2).foregroundStyle(.secondary).lineLimit(2)
        }
        .frame(width: 128, alignment: .leading)
        .contentShape(Rectangle())
        .onTapGesture { songs.open(capture) }
        .contextMenu { CaptureMenu(capture: capture) }
    }

    private var caption: Text {
        if songs.radio.identified?.id == capture.id {
            return Text("Just identified · \(RadioFormat.clock(capture.heard_at_ms)) · \(capture.station)")
        }
        return Text(verbatim: "\(RadioFormat.aired(capture.heard_at_ms)) · \(capture.station)")
    }
}

/// The shows followed, each with when it's next on, to unfollow; and the heads-up.
private struct FollowingList: View {
    @EnvironmentObject private var alerts: RadioAlerts

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Following").font(.title3.bold())
            if alerts.follows.isEmpty {
                Text("Follow a show from On air to get a notification when it starts.")
                    .font(.subheadline).foregroundStyle(.secondary)
            } else {
                if alerts.denied {
                    Text("Notifications are off for Peach Music. Turn them on in Settings.")
                        .font(.footnote).foregroundStyle(.secondary)
                }
                ForEach(alerts.follows) { follow in
                    HStack(spacing: 12) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(verbatim: follow.title).font(.subheadline.weight(.semibold)).lineLimit(1)
                            nextLine(follow).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                        }
                        Spacer(minLength: 0)
                        Button { alerts.unfollow(follow.id) } label: {
                            Image(systemName: "xmark").font(.footnote.weight(.semibold)).foregroundStyle(.secondary).frame(width: 36, height: 36)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(Text("Unfollow \(follow.title)"))
                    }
                    .padding(.vertical, 4).padding(.horizontal, 12)
                    .background(Color.primary.opacity(0.06), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                }
                Toggle("Also notify me 5 minutes before", isOn: $alerts.headsUp)
                    .font(.subheadline)
                    .tint(.pink)
            }
        }
    }

    private func nextLine(_ follow: RadioFollow) -> Text {
        if let next = alerts.next[follow.id], next.start_ms <= Int64(Date().timeIntervalSince1970 * 1_000) {
            return Text("On now on \(next.station_name)")
        }
        if let next = alerts.next[follow.id] {
            return Text("Next: \(RadioFormat.day(next.start_ms)) on \(next.station_name)")
        }
        return alerts.reading ? Text("Looking for its next airing") : Text("Not on in the next two weeks")
    }
}
