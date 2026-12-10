import AVFoundation
import Foundation
import MediaPlayer
import SwiftUI

// MARK: - Unified On-Demand Radio Episode Model (NTS + BBC Radio 6 Music)

public struct OnDemandEpisode: Identifiable, Hashable {
    public enum Source: String, Hashable {
        case nts
        case bbc6music
    }

    public let id: String
    public let source: Source
    public let showTitle: String
    public let episodeTitle: String
    /// Stable show key for synced RadioAlerts following (NTS show alias or BBC brand PID).
    public let showKey: String?
    public let stationURL: String
    public let stationName: String
    public let dateLabel: String
    public let synopsis: String?
    public let imageURL: String?
    public let webURL: URL?
    /// NTS SoundCloud/Mixcloud URLs or BBC version PID (`vpid`).
    public let streamHints: [String]
    public let durationSecs: Double?

    public static let ntsStationURL = "https://stream-relay-geo.ntslive.net/stream"
    public static let bbc6StationURL = "https://as-hls-uk-live.akamaized.net/pool_81827798/live/uk/bbc_6music/bbc_6music.isml/bbc_6music-audio%3d320000.norewind.m3u8"

    public func toRadioShow() -> RadioShow {
        RadioShow(
            title: showTitle,
            hosts: nil,
            start_ms: Int64(Date().timeIntervalSince1970 * 1000),
            end_ms: Int64((Date().timeIntervalSince1970 + 3600) * 1000),
            about: synopsis,
            image: imageURL,
            key: showKey
        )
    }

    public func toRadioStation() -> RadioStation {
        RadioStation(name: stationName, url: stationURL, about: "", added: false)
    }
}

// MARK: - In-App On-Demand Stream Resolver & AVPlayer

@MainActor
public final class OnDemandRadioPlayer: ObservableObject {
    public static let shared = OnDemandRadioPlayer()

    @Published public private(set) var current: OnDemandEpisode?
    @Published public private(set) var isLoading = false
    @Published public private(set) var isPlaying = false
    @Published public private(set) var positionSecs: Double = 0
    @Published public private(set) var durationSecs: Double = 0
    @Published public private(set) var errorMessage: String?

    private var player: AVPlayer?
    private var timeObserver: Any?
    private var resolveTask: Task<Void, Never>?
    private var cachedSoundCloudClientId: String?

    private init() {}

    public func play(_ episode: OnDemandEpisode, stopMusic: (() -> Void)? = nil, stopLiveRadio: (() -> Void)? = nil) {
        stopMusic?()
        stopLiveRadio?()
        resolveTask?.cancel()
        cleanupPlayer()

        current = episode
        isLoading = true
        isPlaying = false
        positionSecs = 0
        durationSecs = episode.durationSecs ?? 0
        errorMessage = nil

        resolveTask = Task { [weak self] in
            guard let self else { return }
            do {
                let url = try await self.resolveStreamURL(for: episode)
                guard !Task.isCancelled, self.current?.id == episode.id else { return }
                self.startAVPlayer(url: url, episode: episode)
            } catch {
                guard !Task.isCancelled, self.current?.id == episode.id else { return }
                self.isLoading = false
                self.isPlaying = false
                self.errorMessage = error.localizedDescription
            }
        }
    }

    public func togglePlayPause() {
        guard let player else { return }
        if isPlaying {
            player.pause()
            isPlaying = false
        } else {
            player.play()
            isPlaying = true
        }
        updateNowPlaying()
    }

    public func seek(to seconds: Double) {
        guard let player else { return }
        let clamped = max(0, durationSecs > 0 ? min(seconds, durationSecs) : seconds)
        let target = CMTime(seconds: clamped, preferredTimescale: 600)
        player.seek(to: target, toleranceBefore: .zero, toleranceAfter: .zero)
        positionSecs = clamped
        updateNowPlaying()
    }

    public func skip(by delta: Double) {
        seek(to: positionSecs + delta)
    }

    public func stop() {
        resolveTask?.cancel()
        cleanupPlayer()
        current = nil
        isLoading = false
        isPlaying = false
        positionSecs = 0
        durationSecs = 0
        errorMessage = nil
    }

    private func cleanupPlayer() {
        if let obs = timeObserver, let p = player {
            p.removeTimeObserver(obs)
        }
        timeObserver = nil
        player?.pause()
        player = nil
    }

    private func startAVPlayer(url: URL, episode: OnDemandEpisode) {
        let session = AVAudioSession.sharedInstance()
        try? session.setCategory(.playback, mode: .default)
        try? session.setActive(true)

        let item = AVPlayerItem(url: url)
        let av = AVPlayer(playerItem: item)
        self.player = av
        av.play()
        isLoading = false
        isPlaying = true

        timeObserver = av.addPeriodicTimeObserver(
            forInterval: CMTime(seconds: 0.5, preferredTimescale: 600),
            queue: .main
        ) { [weak self] time in
            Task { @MainActor [weak self] in
                guard let self else { return }
                if time.seconds.isFinite {
                    self.positionSecs = max(0, time.seconds)
                }
                if let dur = av.currentItem?.duration.seconds, dur.isFinite, dur > 0 {
                    self.durationSecs = dur
                }
            }
        }
        updateNowPlaying()
    }

    private func updateNowPlaying() {
        guard let ep = current else { return }
        var info: [String: Any] = [
            MPMediaItemPropertyTitle: ep.episodeTitle,
            MPMediaItemPropertyArtist: "\(ep.showTitle) • \(ep.stationName)",
            MPNowPlayingInfoPropertyElapsedPlaybackTime: positionSecs,
            MPNowPlayingInfoPropertyPlaybackRate: isPlaying ? 1.0 : 0.0,
        ]
        if durationSecs > 0 {
            info[MPMediaItemPropertyPlaybackDuration] = durationSecs
        }
        MPNowPlayingInfoCenter.default().nowPlayingInfo = info
    }

    // MARK: - Stream Resolution (BBC 6 Music HLS + SoundCloud v2 API)

    private func resolveStreamURL(for episode: OnDemandEpisode) async throws -> URL {
        switch episode.source {
        case .bbc6music:
            for vpid in episode.streamHints {
                if let url = await resolveBbcVpid(vpid) {
                    return url
                }
            }
            throw NSError(domain: "OnDemandRadio", code: 1, userInfo: [
                NSLocalizedDescriptionKey: "Couldn't load the BBC stream directly (UK BBC Sounds may require login). Use Open in BBC Sounds below."
            ])
        case .nts:
            for hint in episode.streamHints {
                if hint.localizedCaseInsensitiveContains("soundcloud.com"),
                   let url = await resolveSoundCloud(pageURL: hint) {
                    return url
                }
            }
            throw NSError(domain: "OnDemandRadio", code: 2, userInfo: [
                NSLocalizedDescriptionKey: "Couldn't extract a direct audio stream for this NTS episode. Tap Open in Browser to listen."
            ])
        }
    }

    /// Resolves a BBC programme version PID (`vpid`) to a 320kbps HTTPS HLS stream via BBC's public media selector.
    private func resolveBbcVpid(_ vpid: String) async -> URL? {
        let mediasets = ["audio-syndication", "apple-ipad-hls", "pc"]
        for set in mediasets {
            guard let url = URL(string: "https://open.live.bbc.co.uk/mediaselector/6/select/version/2.0/mediaset/\(set)/vpid/\(vpid)/format/json") else {
                continue
            }
            guard let (data, resp) = try? await URLSession.shared.data(from: url),
                  (resp as? HTTPURLResponse)?.statusCode == 200,
                  let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
                  let media = root["media"] as? [[String: Any]]
            else { continue }

            // Prefer highest bitrate audio + HTTPS HLS connection.
            let sortedMedia = media
                .filter { ($0["kind"] as? String) == "audio" }
                .sorted { (Int($0["bitrate"] as? String ?? "0") ?? 0) > (Int($1["bitrate"] as? String ?? "0") ?? 0) }
            for m in sortedMedia {
                guard let conns = m["connection"] as? [[String: Any]] else { continue }
                if let httpsHls = conns.first(where: { ($0["protocol"] as? String) == "https" && ($0["transferFormat"] as? String) == "hls" }),
                   let href = httpsHls["href"] as? String,
                   let stream = URL(string: href) {
                    return stream
                }
                if let anyHttps = conns.first(where: { ($0["protocol"] as? String) == "https" }),
                   let href = anyHttps["href"] as? String,
                   let stream = URL(string: href) {
                    return stream
                }
            }
        }
        return nil
    }

    /// Resolves a SoundCloud URL (used by NTS episodes) to a playable HLS/progressive audio stream URL.
    private func resolveSoundCloud(pageURL: String) async -> URL? {
        guard let clientId = await soundCloudClientId(samplePageURL: pageURL),
              let encoded = pageURL.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed),
              let resolveURL = URL(string: "https://api-v2.soundcloud.com/resolve?url=\(encoded)&client_id=\(clientId)")
        else { return nil }

        guard let (data, resp) = try? await URLSession.shared.data(from: resolveURL),
              (resp as? HTTPURLResponse)?.statusCode == 200,
              let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let media = root["media"] as? [String: Any],
              let transcodings = media["transcodings"] as? [[String: Any]]
        else { return nil }

        // Prefer HLS audio (works great with AVPlayer seeking), then progressive MP3.
        let ordered = transcodings.sorted { a, b in
            let pa = ((a["format"] as? [String: Any])?["protocol"] as? String) ?? ""
            let pb = ((b["format"] as? [String: Any])?["protocol"] as? String) ?? ""
            let score: (String) -> Int = { $0 == "hls" ? 2 : ($0 == "progressive" ? 1 : 0) }
            return score(pa) > score(pb)
        }

        for t in ordered {
            guard let tURLStr = t["url"] as? String else { continue }
            let sep = tURLStr.contains("?") ? "&" : "?"
            guard let endpoint = URL(string: "\(tURLStr)\(sep)client_id=\(clientId)"),
                  let (tData, tResp) = try? await URLSession.shared.data(from: endpoint),
                  (tResp as? HTTPURLResponse)?.statusCode == 200,
                  let tJson = try? JSONSerialization.jsonObject(with: tData) as? [String: Any],
                  let finalStr = tJson["url"] as? String,
                  let finalURL = URL(string: finalStr)
            else { continue }
            return finalURL
        }
        return nil
    }

    private func soundCloudClientId(samplePageURL: String) async -> String? {
        if let cached = cachedSoundCloudClientId { return cached }
        guard let url = URL(string: samplePageURL) else { return nil }
        var req = URLRequest(url: url, timeoutInterval: 10)
        req.setValue("Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0) AppleWebKit/605.1.15", forHTTPHeaderField: "User-Agent")
        guard let (data, _) = try? await URLSession.shared.data(for: req),
              let html = String(data: data, encoding: .utf8)
        else { return nil }

        // Find SoundCloud asset JS bundle URLs in the HTML and extract client_id="..."
        let scriptRegex = try? NSRegularExpression(pattern: #"https://a-v2\.sndcdn\.com/assets/[0-9A-Za-z\-]+\.js"#)
        let matches = scriptRegex?.matches(in: html, range: NSRange(html.startIndex..., in: html)) ?? []
        let clientRegex = try? NSRegularExpression(pattern: #"client_id:"([0-9A-Za-z]{20,40})""#)
        for m in matches.reversed().prefix(6) {
            guard let r = Range(m.range, in: html), let jsURL = URL(string: String(html[r])) else { continue }
            guard let (jsData, _) = try? await URLSession.shared.data(from: jsURL),
                  let js = String(data: jsData, encoding: .utf8),
                  let hit = clientRegex?.firstMatch(in: js, range: NSRange(js.startIndex..., in: js)),
                  let idRange = Range(hit.range(at: 1), in: js)
            else { continue }
            let id = String(js[idRange])
            cachedSoundCloudClientId = id
            return id
        }
        return nil
    }
}

// MARK: - BBC Radio 6 Music Public RMS Schedule / Episodes API

enum Bbc6MusicAPI {
    /// Fetch the last `days` days of BBC Radio 6 Music broadcasts with playable version PIDs.
    static func recentEpisodes(days: Int = 10) async -> [OnDemandEpisode] {
        let fmt = DateFormatter()
        fmt.calendar = Calendar(identifier: .gregorian)
        fmt.locale = Locale(identifier: "en_US_POSIX")
        fmt.timeZone = TimeZone(secondsFromGMT: 0)
        fmt.dateFormat = "yyyy-MM-dd"

        let displayFmt = DateFormatter()
        displayFmt.dateStyle = .medium
        displayFmt.timeStyle = .none

        let iso = ISO8601DateFormatter()
        let today = Date()

        var all: [OnDemandEpisode] = []
        var seen = Set<String>()

        await withTaskGroup(of: [OnDemandEpisode].self) { group in
            for offset in 0..<days {
                guard let day = Calendar.current.date(byAdding: .day, value: -offset, to: today) else { continue }
                let dayStr = fmt.string(from: day)
                group.addTask {
                    await fetchDay(dayStr: dayStr, iso: iso, displayFmt: displayFmt)
                }
            }
            for await chunk in group {
                for ep in chunk {
                    if seen.insert(ep.id).inserted {
                        all.append(ep)
                    }
                }
            }
        }
        // Newest broadcasts first (by reverse broadcast timestamp encoded in id or dateLabel; fetch order is sorted by start)
        return all
    }

    private static func fetchDay(dayStr: String, iso: ISO8601DateFormatter, displayFmt: DateFormatter) async -> [OnDemandEpisode] {
        guard let url = URL(string: "https://rms.api.bbc.co.uk/v2/broadcasts/schedules/bbc_6music/\(dayStr)"),
              let (data, resp) = try? await URLSession.shared.data(from: url),
              (resp as? HTTPURLResponse)?.statusCode == 200,
              let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let rows = root["data"] as? [[String: Any]]
        else { return [] }

        let now = Date()
        var out: [OnDemandEpisode] = []
        for row in rows.reversed() {
            guard let startStr = row["start"] as? String,
                  let startDate = iso.date(from: startStr),
                  startDate <= now
            else { continue }

            let titles = row["titles"] as? [String: Any]
            let primary = (titles?["primary"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            let secondary = (titles?["secondary"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines)
            let tertiary = (titles?["tertiary"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !primary.isEmpty else { continue }

            let container = row["container"] as? [String: Any]
            let showTitle = (container?["title"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines).nonEmptyTrimmed ?? primary
            let showKey = container?["id"] as? String

            let playable = row["playable_item"] as? [String: Any]
            let vpid = playable?["id"] as? String
            let urn = (row["urn"] as? String) ?? (playable?["urn"] as? String) ?? ""
            let epPid = urn.split(separator: ":").last.map(String.init) ?? (row["id"] as? String ?? UUID().uuidString)

            let epTitleParts = [secondary, tertiary].compactMap { $0?.nonEmptyTrimmed }
            let episodeTitle = epTitleParts.isEmpty ? primary : epTitleParts.joined(separator: " — ")

            let syn = row["synopses"] as? [String: Any]
            let synopsis = (syn?["medium"] as? String) ?? (syn?["short"] as? String)
            let rawImg = row["image_url"] as? String
            let imageURL = rawImg?.replacingOccurrences(of: "{recipe}", with: "640x640")
            let duration = (row["duration"] as? Double) ?? (row["duration"] as? Int).map(Double.init)

            out.append(OnDemandEpisode(
                id: "bbc6:\(epPid)",
                source: .bbc6music,
                showTitle: showTitle,
                episodeTitle: episodeTitle,
                showKey: showKey,
                stationURL: OnDemandEpisode.bbc6StationURL,
                stationName: "BBC Radio 6 Music",
                dateLabel: displayFmt.string(from: startDate),
                synopsis: synopsis,
                imageURL: imageURL,
                webURL: URL(string: "https://www.bbc.co.uk/sounds/play/\(epPid)"),
                streamHints: vpid.map { [$0] } ?? [],
                durationSecs: duration
            ))
        }
        return out
    }
}

private extension String {
    var nonEmptyTrimmed: String? { isEmpty ? nil : self }
}

// MARK: - Compact In-App On-Demand Episode Bar

struct OnDemandMiniBar: View {
    @EnvironmentObject private var onDemand: OnDemandRadioPlayer
    @Environment(\.openURL) private var openURL

    var body: some View {
        if let ep = onDemand.current {
            VStack(spacing: 8) {
                HStack(spacing: 12) {
                    ArtworkView(url: ep.imageURL, placeholder: "dot.radiowaves.left.and.right", size: 44, corner: 8)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(ep.episodeTitle)
                            .font(.subheadline.weight(.semibold))
                            .lineLimit(1)
                        Text("\(ep.showTitle) • \(ep.stationName)")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                    Spacer(minLength: 4)
                    if onDemand.isLoading {
                        ProgressView().controlSize(.small)
                    } else {
                        Button { onDemand.skip(by: -30) } label: {
                            Image(systemName: "gobackward.30").font(.subheadline)
                        }
                        Button { onDemand.togglePlayPause() } label: {
                            Image(systemName: onDemand.isPlaying ? "pause.fill" : "play.fill").font(.title3)
                        }
                        Button { onDemand.skip(by: 30) } label: {
                            Image(systemName: "goforward.30").font(.subheadline)
                        }
                    }
                    Button { onDemand.stop() } label: {
                        Image(systemName: "xmark.circle.fill")
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                    }
                }

                if onDemand.durationSecs > 0 {
                    HStack(spacing: 8) {
                        Text(Self.fmt(onDemand.positionSecs))
                            .font(.caption2.monospacedDigit())
                            .foregroundStyle(.secondary)
                        Slider(
                            value: Binding(
                                get: { onDemand.positionSecs },
                                set: { onDemand.seek(to: $0) }
                            ),
                            in: 0...max(1, onDemand.durationSecs)
                        )
                        Text(Self.fmt(onDemand.durationSecs))
                            .font(.caption2.monospacedDigit())
                            .foregroundStyle(.secondary)
                    }
                }

                if let err = onDemand.errorMessage {
                    HStack {
                        Text(err).font(.caption).foregroundStyle(.secondary)
                        Spacer()
                        if let url = ep.webURL {
                            Button("Open Web") { openURL(url) }
                                .font(.caption.weight(.semibold))
                        }
                    }
                }
            }
            .padding(12)
            .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
            .padding(.horizontal, 16)
            .padding(.top, 8)
        }
    }

    private static func fmt(_ secs: Double) -> String {
        let s = max(0, Int(secs))
        let h = s / 3600
        let m = (s % 3600) / 60
        let r = s % 60
        return h > 0 ? String(format: "%d:%02d:%02d", h, m, r) : String(format: "%d:%02d", m, r)
    }
}

// MARK: - Unified Shows Hub (Following | NTS | BBC 6 Music)

struct RadioShowsView: View {
    enum SubTab: String, CaseIterable, Identifiable {
        case following = "Following"
        case nts = "NTS"
        case bbc6 = "BBC 6 Music"
        var id: String { rawValue }
    }

    @EnvironmentObject private var alerts: RadioAlerts
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var onDemand: OnDemandRadioPlayer
    @Environment(\.openURL) private var openURL

    @State private var tab: SubTab
    @State private var bbcEpisodes: [OnDemandEpisode] = []
    @State private var bbcLoading = false
    @State private var bbcQuery = ""
    @State private var followedNtsEpisodes: [String: [NtsCard]] = [:]

    init(initialTab: SubTab? = nil) {
        if let initialTab {
            self._tab = State(initialValue: initialTab)
        } else {
            self._tab = State(initialValue: RadioAlerts.shared.follows.isEmpty ? .nts : .following)
        }
    }

    var body: some View {
        VStack(spacing: 0) {
            OnDemandMiniBar()
            HStack(spacing: 8) {
                ForEach(SubTab.allCases) { item in
                    let selected = tab == item
                    Button {
                        withAnimation(.easeInOut(duration: 0.16)) { tab = item }
                    } label: {
                        HStack(spacing: 5) {
                            Text(item.rawValue).font(.subheadline.weight(.medium))
                            if item == .following && !alerts.follows.isEmpty {
                                Text("\(alerts.follows.count)")
                                    .font(.caption2.weight(.bold))
                                    .padding(.horizontal, 6)
                                    .padding(.vertical, 1)
                                    .background(selected ? Color.white.opacity(0.25) : Color.secondary.opacity(0.2), in: Capsule())
                            }
                        }
                        .padding(.horizontal, 14)
                        .padding(.vertical, 7)
                        .background(selected ? Color.accentColor : Color.secondary.opacity(0.14), in: Capsule())
                        .foregroundStyle(selected ? .white : .primary)
                    }
                    .buttonStyle(.plain)
                }
                Spacer()
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)

            switch tab {
            case .following:
                followingBody
            case .nts:
                RadioNtsView()
            case .bbc6:
                bbc6Body
            }
        }
        .task {
            if bbcEpisodes.isEmpty {
                bbcLoading = true
                bbcEpisodes = await Bbc6MusicAPI.recentEpisodes(days: 10)
                bbcLoading = false
            }
        }
    }

    // MARK: - Following Shows Hub

    private var followingBody: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 18) {
                if alerts.follows.isEmpty {
                    ContentUnavailableView(
                        "No Followed Shows Yet",
                        systemImage: "bell.badge",
                        description: Text("Follow shows from NTS, BBC Radio 6 Music, or On Air to see all their latest episodes and upcoming airings in one place.")
                    )
                    .padding(.top, 36)
                } else {
                    ForEach(alerts.follows) { follow in
                        followedShowCard(follow)
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.bottom, 24)
        }
        .areaList()
        .task(id: alerts.follows.map(\.id)) {
            await loadFollowedNtsEpisodes()
        }
    }

    @ViewBuilder
    private func followedShowCard(_ follow: RadioFollow) -> some View {
        let matchingBbc = bbcEpisodes.filter { ep in
            (follow.key != nil && ep.showKey == follow.key)
                || ep.showTitle.localizedCaseInsensitiveContains(follow.title)
                || follow.title.localizedCaseInsensitiveContains(ep.showTitle)
        }
        let matchingNts = followedNtsEpisodes[follow.id] ?? []

        VStack(alignment: .leading, spacing: 10) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text(follow.title).font(.headline)
                    Text(follow.station_name).font(.caption).foregroundStyle(.secondary)
                    if let next = alerts.next[follow.id] {
                        Text("Next live: \(Date(timeIntervalSince1970: Double(next.start_ms) / 1000), style: .relative)")
                            .font(.caption)
                            .foregroundStyle(Color.accentColor)
                    }
                }
                Spacer()
                Button("Unfollow") {
                    alerts.unfollow(follow.id)
                }
                .font(.caption.weight(.semibold))
                .buttonStyle(.bordered)
                .controlSize(.small)
            }

            if !matchingBbc.isEmpty {
                ForEach(matchingBbc.prefix(4)) { ep in
                    episodeRow(ep, showFollowButton: false)
                }
            } else if !matchingNts.isEmpty {
                ForEach(matchingNts.prefix(4)) { card in
                    HStack(spacing: 12) {
                        ArtworkView(url: card.image, placeholder: "dot.radiowaves.left.and.right", size: 46, corner: 8)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(card.title).font(.subheadline.weight(.medium)).lineLimit(1)
                            Text(card.date ?? "NTS Episode").font(.caption).foregroundStyle(.secondary)
                        }
                        Spacer()
                        Button {
                            Task { await playNtsCard(card) }
                        } label: {
                            Image(systemName: "play.circle.fill").font(.title2)
                        }
                    }
                }
            } else if follow.station_name.localizedCaseInsensitiveContains("6 Music") && bbcLoading {
                ProgressView().controlSize(.small)
            } else {
                Text("No recent catch-up episodes cached yet.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(14)
        .background(Color.secondary.opacity(0.08), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
    }

    private func loadFollowedNtsEpisodes() async {
        for follow in alerts.follows where follow.station_name.localizedCaseInsensitiveContains("NTS") {
            if followedNtsEpisodes[follow.id] != nil { continue }
            guard let url = NtsCore.url("search", follow.title, offset: 0) else { continue }
            if let list = try? await NtsReader.shared.read(url, { NtsCore.listing($0, offset: 0) }) {
                followedNtsEpisodes[follow.id] = Array(list.cards.prefix(5))
            }
        }
    }

    private func playNtsCard(_ card: NtsCard) async {
        guard let url = NtsCore.url("episode", card.path),
              let ep = try? await NtsReader.shared.read(url, { NtsCore.episode($0) })
        else { return }
        let od = OnDemandEpisode(
            id: "nts:\(card.path)",
            source: .nts,
            showTitle: ep.title,
            episodeTitle: ep.title,
            showKey: card.path.split(separator: "/").dropFirst().first.map(String.init),
            stationURL: OnDemandEpisode.ntsStationURL,
            stationName: "NTS",
            dateLabel: ep.date ?? "",
            synopsis: ep.description,
            imageURL: ep.image,
            webURL: ep.listen.last.flatMap { URL(string: $0.url) },
            streamHints: ep.listen.map(\.url),
            durationSecs: nil
        )
        onDemand.play(od, stopMusic: { player.pause() }, stopLiveRadio: { radio.stop() })
    }

    // MARK: - BBC Radio 6 Music Browser

    private var filteredBbc: [OnDemandEpisode] {
        let q = bbcQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !q.isEmpty else { return bbcEpisodes }
        return bbcEpisodes.filter {
            $0.showTitle.localizedCaseInsensitiveContains(q)
                || $0.episodeTitle.localizedCaseInsensitiveContains(q)
                || ($0.synopsis?.localizedCaseInsensitiveContains(q) ?? false)
        }
    }

    private var bbc6Body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 14) {
                HStack(spacing: 8) {
                    Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                    TextField("Search 6 Music shows & presenters", text: $bbcQuery)
                        .textFieldStyle(.plain)
                    if !bbcQuery.isEmpty {
                        Button { bbcQuery = "" } label: {
                            Image(systemName: "xmark.circle.fill").foregroundStyle(.secondary)
                        }
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 9)
                .background(Color.secondary.opacity(0.12), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                .padding(.horizontal, 16)

                if bbcLoading && bbcEpisodes.isEmpty {
                    ProgressView("Loading BBC Radio 6 Music shows…")
                        .frame(maxWidth: .infinity)
                        .padding(.top, 36)
                } else if filteredBbc.isEmpty {
                    ContentUnavailableView("No 6 Music Shows Found", systemImage: "radio", description: Text("Try another presenter or show name."))
                        .padding(.top, 30)
                } else {
                    ForEach(filteredBbc) { ep in
                        episodeRow(ep, showFollowButton: true)
                            .padding(.horizontal, 16)
                        Divider().padding(.leading, 80)
                    }
                }
            }
            .padding(.bottom, 24)
        }
        .refreshable {
            bbcEpisodes = await Bbc6MusicAPI.recentEpisodes(days: 10)
        }
        .areaList()
    }

    @ViewBuilder
    private func episodeRow(_ ep: OnDemandEpisode, showFollowButton: Bool) -> some View {
        let followedId = alerts.follows.first(where: {
            (ep.showKey != nil && $0.key == ep.showKey)
                || $0.title.localizedCaseInsensitiveCompare(ep.showTitle) == .orderedSame
        })?.id
        let isCurrent = onDemand.current?.id == ep.id

        HStack(alignment: .top, spacing: 12) {
            ArtworkView(url: ep.imageURL, placeholder: "radio", size: 54, corner: 10)
            VStack(alignment: .leading, spacing: 3) {
                Text(ep.showTitle)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
                if ep.episodeTitle != ep.showTitle {
                    Text(ep.episodeTitle)
                        .font(.caption)
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                }
                Text(ep.dateLabel)
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                if let syn = ep.synopsis, !syn.isEmpty {
                    Text(syn)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                }
            }
            Spacer(minLength: 6)
            VStack(alignment: .trailing, spacing: 8) {
                Button {
                    if isCurrent {
                        onDemand.togglePlayPause()
                    } else {
                        onDemand.play(ep, stopMusic: { player.pause() }, stopLiveRadio: { radio.stop() })
                    }
                } label: {
                    Image(systemName: isCurrent && onDemand.isPlaying ? "pause.circle.fill" : "play.circle.fill")
                        .font(.title2)
                }
                .buttonStyle(.plain)

                if showFollowButton {
                    Button {
                        if let followedId {
                            alerts.unfollow(followedId)
                        } else {
                            alerts.follow(ep.toRadioShow(), on: ep.toRadioStation())
                        }
                    } label: {
                        Image(systemName: followedId != nil ? "bell.fill" : "bell")
                            .font(.subheadline)
                            .foregroundStyle(followedId != nil ? Color.accentColor : .secondary)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(followedId != nil ? "Unfollow \(ep.showTitle)" : "Follow \(ep.showTitle)")
                }
            }
        }
        .padding(.vertical, 4)
    }
}
