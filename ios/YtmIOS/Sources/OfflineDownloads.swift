import AVFoundation
import Foundation
import Network
import SwiftUI

/// One downloaded audio track stored locally on the iPhone for offline playback.
public struct DownloadedTrackMeta: Codable, Hashable, Identifiable {
    public var id: String { videoId }
    public let videoId: String
    public let filename: String
    public let title: String
    public let artist: String
    public let album: String?
    public let artURL: String?
    public let durationSecs: UInt32?
    public let byteSize: Int64
    public let downloadedAt: Int64
}

/// A saved playlist or album kept downloaded on the device.
public struct DownloadedCollectionMeta: Codable, Hashable, Identifiable {
    public var id: String
    public let title: String
    public let kind: String // "playlist" or "album"
    public let artURL: String?
    public var trackIds: [String]
    public let updatedAt: Int64
}

private struct DownloadsIndex: Codable {
    var tracks: [String: DownloadedTrackMeta] = [:]
    var collections: [String: DownloadedCollectionMeta] = [:]
}

/// A quality-selected rendition can be advertised but unavailable or undecodable.
/// Only retry media failures; cancellation and local file errors must propagate.
@MainActor
func downloadPlayableAudio(
    preferred: URL,
    fallback: () async throws -> URL,
    save: (URL) async throws -> Bool
) async throws -> Bool {
    try Task.checkCancellation()
    do {
        if try await save(preferred) { return true }
    } catch let error as AVError {
        switch error.code {
        case .fileFormatNotRecognized, .fileFailedToParse, .decodeFailed, .decoderNotFound,
             .failedToParse, .formatUnsupported, .noLongerPlayable: break
        default: throw error
        }
    } catch let error as URLError {
        switch error.code {
        case .badServerResponse, .cannotDecodeContentData, .cannotDecodeRawData,
             .cannotParseResponse, .resourceUnavailable, .timedOut, .networkConnectionLost: break
        default: throw error
        }
    }
    try Task.checkCancellation()
    let alternate = try await fallback()
    try Task.checkCancellation()
    guard alternate != preferred else { return false }
    return try await save(alternate)
}

#if os(iOS)
/// Native iOS Offline Download Manager: downloads YouTube Music audio files to
/// Application Support/ytm-rs/downloads so songs, playlists, and albums play cleanly offline.
@MainActor
public final class OfflineDownloadManager: ObservableObject {
    public static let shared = OfflineDownloadManager()

    @Published public private(set) var downloadedIds: Set<String> = []
    @Published public private(set) var tracks: [String: DownloadedTrackMeta] = [:]
    @Published public private(set) var collections: [String: DownloadedCollectionMeta] = [:]
    @Published public private(set) var activeTrackIds: Set<String> = []
    @Published public private(set) var collectionProgress: [String: (done: Int, total: Int)] = [:]
    @Published public private(set) var totalBytes: Int64 = 0
    @Published public var autoDownloadListenLater: Bool = UserDefaults.standard.bool(forKey: "autoDownloadListenLater") {
        didSet { UserDefaults.standard.set(autoDownloadListenLater, forKey: "autoDownloadListenLater") }
    }

    let artwork: OfflineArtwork
    private let pathMonitor = NWPathMonitor()
    private var artworkRevision = 0
    private let dir: URL
    private let indexURL: URL
    private var activeTasks: [String: Task<Void, Never>] = [:]
    private var collectionTasks: [String: Task<Void, Never>] = [:]

    private init() {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first!
            .appendingPathComponent("ytm-rs", isDirectory: true)
            .appendingPathComponent("downloads", isDirectory: true)
        try? FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        self.dir = base
        self.indexURL = base.appendingPathComponent("downloads.json")
        artwork = OfflineArtwork(directory: base.appendingPathComponent("artwork", isDirectory: true))
        loadIndex()
        syncArtwork()
        pathMonitor.pathUpdateHandler = { [artwork] path in
            let online = path.status == .satisfied
            Task { await artwork.setOnline(online) }
        }
        pathMonitor.start(queue: DispatchQueue(label: "ytm.downloads.artwork"))
    }

    public func isDownloaded(_ videoId: String) -> Bool {
        downloadedIds.contains(videoId)
    }

    public func isDownloading(_ videoId: String) -> Bool {
        activeTrackIds.contains(videoId)
    }

    public func isCollectionDownloaded(_ collectionId: String) -> Bool {
        guard let col = collections[collectionId], !col.trackIds.isEmpty else { return false }
        return col.trackIds.allSatisfy { downloadedIds.contains($0) }
    }

    public func isCollectionDownloading(_ collectionId: String) -> Bool {
        collectionProgress[collectionId] != nil
    }

    /// Returns the local `file://` URL if this track is downloaded and present on disk.
    public func localFileURL(for videoId: String) -> URL? {
        guard let meta = tracks[videoId] else { return nil }
        let file = dir.appendingPathComponent(meta.filename)
        guard FileManager.default.fileExists(atPath: file.path) else {
            return nil
        }
        return file
    }

    public func download(track: TrackInputDTO, client: YTMClient) {
        guard !track.video_id.hasPrefix("file://"),
              !isDownloaded(track.video_id),
              activeTasks[track.video_id] == nil
        else { return }
        activeTrackIds.insert(track.video_id)
        let task = Task { [weak self] in
            guard let self else { return }
            _ = await self.performSingleDownload(track: track, client: client)
            self.activeTasks[track.video_id] = nil
            self.activeTrackIds.remove(track.video_id)
        }
        activeTasks[track.video_id] = task
    }

    public func downloadCollection(
        id: String,
        title: String,
        kind: String,
        artURL: String?,
        tracks list: [TrackInputDTO],
        client: YTMClient
    ) {
        let downloadable = list.filter { !$0.video_id.hasPrefix("file://") }
        guard !downloadable.isEmpty else { return }
        collectionTasks[id]?.cancel()

        collections[id] = DownloadedCollectionMeta(
            id: id,
            title: title,
            kind: kind,
            artURL: artURL,
            trackIds: downloadable.map(\.video_id),
            updatedAt: Int64(Date().timeIntervalSince1970)
        )
        saveIndex()

        let alreadyDone = downloadable.filter { downloadedIds.contains($0.video_id) }.count
        collectionProgress[id] = (done: alreadyDone, total: downloadable.count)

        let task = Task { [weak self] in
            guard let self else { return }
            defer {
                self.collectionProgress[id] = nil
                self.collectionTasks[id] = nil
            }
            var done = alreadyDone
            for item in downloadable {
                if Task.isCancelled { return }
                if self.isDownloaded(item.video_id) { continue }
                self.activeTrackIds.insert(item.video_id)
                let ok = await self.performSingleDownload(track: item, client: client)
                self.activeTrackIds.remove(item.video_id)
                if ok {
                    done += 1
                    self.collectionProgress[id] = (done: done, total: downloadable.count)
                }
            }
        }
        collectionTasks[id] = task
    }

    /// Keep all unlistened tracks in Listen Later downloaded when auto-download is enabled.
    public func syncListenLaterAutoDownload(items: [ListenLaterItemDTO], client: YTMClient) {
        guard autoDownloadListenLater else { return }
        let tracks: [TrackInputDTO] = items
            .filter { !$0.isListened }
            .flatMap { item -> [TrackInputDTO] in
                switch item.kind {
                case .song:
                    return [item.toTrackInput()]
                case .album:
                    return item.tracks.filter { !$0.isListened }.map { $0.toTrackInput(album: item) }
                }
            }
        guard !tracks.isEmpty else { return }
        let missing = tracks.filter { !downloadedIds.contains($0.video_id) && !activeTrackIds.contains($0.video_id) }
        guard !missing.isEmpty else { return }
        downloadCollection(
            id: "listen-later",
            title: "Listen Later",
            kind: "playlist",
            artURL: tracks.first?.art_url,
            tracks: tracks,
            client: client
        )
    }

    public func cancelCollection(_ id: String) {
        collectionTasks[id]?.cancel()
        collectionTasks[id] = nil
        collectionProgress[id] = nil
    }

    public func removeDownload(videoId: String) {
        activeTasks[videoId]?.cancel()
        activeTasks[videoId] = nil
        activeTrackIds.remove(videoId)
        if let meta = tracks.removeValue(forKey: videoId) {
            try? FileManager.default.removeItem(at: dir.appendingPathComponent(meta.filename))
        }
        downloadedIds.remove(videoId)
        recomputeTotalBytes()
        saveIndex()
    }

    public func removeCollection(_ id: String) {
        cancelCollection(id)
        guard let removed = collections.removeValue(forKey: id) else { return }
        // Only delete audio files not referenced by any other downloaded collection.
        let stillNeeded = Set(collections.values.flatMap(\.trackIds))
        for vid in removed.trackIds where !stillNeeded.contains(vid) {
            if let meta = tracks.removeValue(forKey: vid) {
                try? FileManager.default.removeItem(at: dir.appendingPathComponent(meta.filename))
            }
            downloadedIds.remove(vid)
        }
        recomputeTotalBytes()
        saveIndex()
    }

    public func clearAllDownloads() {
        for (_, t) in activeTasks { t.cancel() }
        for (_, t) in collectionTasks { t.cancel() }
        activeTasks.removeAll()
        collectionTasks.removeAll()
        activeTrackIds.removeAll()
        collectionProgress.removeAll()
        for (_, meta) in tracks {
            try? FileManager.default.removeItem(at: dir.appendingPathComponent(meta.filename))
        }
        tracks.removeAll()
        collections.removeAll()
        downloadedIds.removeAll()
        totalBytes = 0
        saveIndex()
    }

    public var formattedStorageSize: String {
        ByteCountFormatter.string(fromByteCount: totalBytes, countStyle: .file)
    }

    private func performSingleDownload(track: TrackInputDTO, client: YTMClient) async -> Bool {
        do {
            let preferred = try await client.downloadURL(videoId: track.video_id, quality: DownloadQuality.current)
            return try await downloadPlayableAudio(preferred: preferred, fallback: {
                try await client.streamURL(videoId: track.video_id)
            }) { url in
                try await self.saveDownload(track: track, streamURL: url)
            }
        } catch {
            return false
        }
    }

    private func saveDownload(track: TrackInputDTO, streamURL: URL) async throws -> Bool {
        let (data, response) = try await URLSession.shared.data(from: streamURL)
        if let http = response as? HTTPURLResponse, !(200..<300).contains(http.statusCode) {
            return false
        }
        let mime = (response.mimeType ?? "").lowercased()
        let isM3U8 = mime.contains("mpegurl")
            || streamURL.absoluteString.lowercased().contains(".m3u8")
            || data.starts(with: Data("#EXTM3U".utf8))

        let safeId = track.video_id.replacingOccurrences(of: "/", with: "_")
        let audio: Data
        let ext: String
        if isM3U8 {
            guard let playlistText = String(data: data, encoding: .utf8) else { return false }
            (audio, ext) = try await downloadHlsAudio(manifest: playlistText, baseURL: streamURL)
        } else {
            guard !mime.contains("webm") else { return false }
            audio = data
            ext = mime.contains("mpeg") ? "mp3" : "m4a"
        }
        guard audio.count >= 16_384 else { return false }
        try Task.checkCancellation()
        let filename = "\(safeId).\(ext)"
        let dest = dir.appendingPathComponent(filename)
        try audio.write(to: dest, options: .atomic)

        var saved = false
        defer { if !saved { try? FileManager.default.removeItem(at: dest) } }
        let playable = try await AVURLAsset(url: dest).load(.isPlayable)
        try Task.checkCancellation()
        guard playable else { return false }

        let size = (try? FileManager.default.attributesOfItem(atPath: dest.path)[.size] as? Int64) ?? 0
        let meta = DownloadedTrackMeta(
            videoId: track.video_id,
            filename: filename,
            title: track.title,
            artist: track.artist,
            album: track.album,
            artURL: track.art_url,
            durationSecs: track.duration_secs,
            byteSize: size,
            downloadedAt: Int64(Date().timeIntervalSince1970)
        )
        tracks[track.video_id] = meta
        downloadedIds.insert(track.video_id)
        recomputeTotalBytes()
        saveIndex()
        saved = true
        return true
    }

    private func loadIndex() {
        guard let data = try? Data(contentsOf: indexURL),
              let idx = try? JSONDecoder().decode(DownloadsIndex.self, from: data)
        else { return }
        var liveTracks: [String: DownloadedTrackMeta] = [:]
        var purgedAny = false
        for (vid, meta) in idx.tracks {
            let fileURL = dir.appendingPathComponent(meta.filename)
            guard FileManager.default.fileExists(atPath: fileURL.path) else { continue }
            let size = (try? FileManager.default.attributesOfItem(atPath: fileURL.path)[.size] as? Int64) ?? 0
            let header = (try? FileHandle(forReadingFrom: fileURL).read(upToCount: 16)) ?? Data()
            let looksBroken = size < 16_384 || header.starts(with: Data("#EXTM3U".utf8)) || meta.filename.hasSuffix(".webm") || meta.filename.hasSuffix(".ts")
            if looksBroken {
                try? FileManager.default.removeItem(at: fileURL)
                purgedAny = true
            } else {
                liveTracks[vid] = meta
            }
        }
        tracks = liveTracks
        collections = idx.collections.filter { _, col in
            !col.trackIds.isEmpty && col.trackIds.allSatisfy { liveTracks[$0] != nil }
        }
        downloadedIds = Set(liveTracks.keys)
        recomputeTotalBytes()
        if purgedAny { saveIndex() }
    }

    private func downloadHlsAudio(manifest: String, baseURL: URL) async throws -> (Data, String) {
        var mediaText = manifest
        var mediaBase = baseURL

        if mediaText.contains("#EXT-X-STREAM-INF") || mediaText.contains("#EXT-X-MEDIA:") {
            var nextURL: URL?
            for line in mediaText.components(separatedBy: .newlines) {
                let t = line.trimmingCharacters(in: .whitespacesAndNewlines)
                if t.hasPrefix("#EXT-X-MEDIA:"), t.contains("TYPE=AUDIO"),
                   let range = t.range(of: "URI=\"") {
                    let rest = t[range.upperBound...]
                    if let end = rest.firstIndex(of: "\"") {
                        nextURL = URL(string: String(rest[..<end]), relativeTo: mediaBase)?.absoluteURL
                        break
                    }
                }
            }
            if nextURL == nil {
                for line in mediaText.components(separatedBy: .newlines) {
                    let t = line.trimmingCharacters(in: .whitespacesAndNewlines)
                    if !t.isEmpty && !t.hasPrefix("#") {
                        nextURL = URL(string: t, relativeTo: mediaBase)?.absoluteURL
                        break
                    }
                }
            }
            guard let resolved = nextURL else { return (Data(), "m4a") }
            let (subData, _) = try await URLSession.shared.data(from: resolved)
            guard let subText = String(data: subData, encoding: .utf8) else { return (Data(), "m4a") }
            mediaText = subText
            mediaBase = resolved
        }

        var segmentURLs: [URL] = []
        var isFmp4 = false
        for line in mediaText.components(separatedBy: .newlines) {
            let t = line.trimmingCharacters(in: .whitespacesAndNewlines)
            if t.hasPrefix("#EXT-X-MAP:"), let range = t.range(of: "URI=\"") {
                let rest = t[range.upperBound...]
                if let end = rest.firstIndex(of: "\""),
                   let initURL = URL(string: String(rest[..<end]), relativeTo: mediaBase)?.absoluteURL {
                    isFmp4 = true
                    segmentURLs.append(initURL)
                }
            } else if !t.isEmpty && !t.hasPrefix("#") {
                if let segURL = URL(string: t, relativeTo: mediaBase)?.absoluteURL {
                    segmentURLs.append(segURL)
                }
            }
        }
        guard !segmentURLs.isEmpty else { return (Data(), "m4a") }

        // Download segments concurrently in batches of 6 for fast offline downloads.
        var chunks = Array<Data?>(repeating: nil, count: segmentURLs.count)
        let batchSize = 6
        for start in stride(from: 0, to: segmentURLs.count, by: batchSize) {
            try Task.checkCancellation()
            let end = min(start + batchSize, segmentURLs.count)
            try await withThrowingTaskGroup(of: (Int, Data?).self) { group in
                for idx in start..<end {
                    let url = segmentURLs[idx]
                    group.addTask {
                        let (segData, segResp) = try await URLSession.shared.data(from: url)
                        if let http = segResp as? HTTPURLResponse, !(200..<300).contains(http.statusCode) {
                            return (idx, nil)
                        }
                        return (idx, segData)
                    }
                }
                for try await (idx, data) in group {
                    chunks[idx] = data
                }
            }
        }

        var combined = Data()
        var isAdtsAac = false
        for maybe in chunks {
            guard let raw = maybe, !raw.isEmpty else { return (Data(), "aac") }
            // YouTube HLS itag 234 uses Apple Packed Audio: leading ID3v2 timestamp tag + raw ADTS AAC frames.
            // Stripping the ID3 header yields clean native ADTS .aac playable by AVPlayer & AVURLAsset.
            let stripped = Self.stripLeadingID3(raw)
            if !isFmp4 && stripped.count >= 2 && stripped[stripped.startIndex] == 0xFF && (stripped[stripped.startIndex + 1] & 0xF0) == 0xF0 {
                isAdtsAac = true
                combined.append(stripped)
            } else {
                combined.append(raw)
            }
        }
        let ext: String
        if isFmp4 {
            ext = "m4a"
        } else if isAdtsAac {
            ext = "aac"
        } else {
            ext = "m4a"
        }
        return (combined, ext)
    }

    private static func stripLeadingID3(_ data: Data) -> Data {
        guard data.count >= 10,
              data[data.startIndex] == 0x49,     // 'I'
              data[data.startIndex + 1] == 0x44, // 'D'
              data[data.startIndex + 2] == 0x33  // '3'
        else { return data }
        let b6 = Int(data[data.startIndex + 6] & 0x7F)
        let b7 = Int(data[data.startIndex + 7] & 0x7F)
        let b8 = Int(data[data.startIndex + 8] & 0x7F)
        let b9 = Int(data[data.startIndex + 9] & 0x7F)
        let tagSize = (b6 << 21) | (b7 << 14) | (b8 << 7) | b9
        let offset = 10 + tagSize
        guard offset < data.count else { return data }
        return data.subdata(in: (data.startIndex + offset)..<data.endIndex)
    }

    private func recomputeTotalBytes() {
        totalBytes = tracks.values.reduce(0) { $0 + $1.byteSize }
    }

    private func syncArtwork() {
        artworkRevision += 1
        let addresses = tracks.values.map(\.artURL) + collections.values.map(\.artURL)
        Task(priority: .utility) { [artwork, artworkRevision] in
            await artwork.sync(addresses, revision: artworkRevision)
        }
    }

    private func saveIndex() {
        syncArtwork()
        let idx = DownloadsIndex(tracks: tracks, collections: collections)
        if let data = try? JSONEncoder().encode(idx) {
            try? data.write(to: indexURL, options: .atomic)
        }
    }
}

/// Crisp Spotify-style green downloaded circle badge.
struct DownloadedBadge: View {
    var size: CGFloat = 13

    // The vivid green for dark artwork washes out on the light canvas.
    static let green = Color(uiColor: UIColor { traits in
        traits.userInterfaceStyle == .dark
            ? UIColor(red: 30 / 255, green: 215 / 255, blue: 96 / 255, alpha: 1)
            : UIColor(red: 0.0, green: 0.36, blue: 0.17, alpha: 1)
    })

    var body: some View {
        Image(systemName: "arrow.down.circle.fill")
            .font(.system(size: size, weight: .semibold))
            .foregroundStyle(Self.green)
            .accessibilityLabel("Downloaded")
    }
}
#endif
