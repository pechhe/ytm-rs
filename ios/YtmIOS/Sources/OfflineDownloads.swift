import Foundation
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
        loadIndex()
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
            let streamURL = try await client.streamURL(videoId: track.video_id)
            let (tempURL, response) = try await URLSession.shared.download(from: streamURL)
            if let http = response as? HTTPURLResponse, !(200..<300).contains(http.statusCode) {
                try? FileManager.default.removeItem(at: tempURL)
                return false
            }
            let mime = (response.mimeType ?? "").lowercased()
            let ext: String = mime.contains("webm") ? "webm" : (mime.contains("mpeg") ? "mp3" : "m4a")
            let safeId = track.video_id.replacingOccurrences(of: "/", with: "_")
            let filename = "\(safeId).\(ext)"
            let dest = dir.appendingPathComponent(filename)
            try? FileManager.default.removeItem(at: dest)
            try FileManager.default.moveItem(at: tempURL, to: dest)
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
            return true
        } catch {
            return false
        }
    }

    private func loadIndex() {
        guard let data = try? Data(contentsOf: indexURL),
              let idx = try? JSONDecoder().decode(DownloadsIndex.self, from: data)
        else { return }
        var liveTracks: [String: DownloadedTrackMeta] = [:]
        for (vid, meta) in idx.tracks {
            if FileManager.default.fileExists(atPath: dir.appendingPathComponent(meta.filename).path) {
                liveTracks[vid] = meta
            }
        }
        tracks = liveTracks
        collections = idx.collections
        downloadedIds = Set(liveTracks.keys)
        recomputeTotalBytes()
    }

    private func recomputeTotalBytes() {
        totalBytes = tracks.values.reduce(0) { $0 + $1.byteSize }
    }

    private func saveIndex() {
        let idx = DownloadsIndex(tracks: tracks, collections: collections)
        if let data = try? JSONEncoder().encode(idx) {
            try? data.write(to: indexURL, options: .atomic)
        }
    }
}

/// Crisp Spotify-style green downloaded circle badge.
struct DownloadedBadge: View {
    var size: CGFloat = 13

    var body: some View {
        Image(systemName: "arrow.down.circle.fill")
            .font(.system(size: size, weight: .semibold))
            .foregroundStyle(Color(red: 30 / 255, green: 215 / 255, blue: 96 / 255))
            .accessibilityLabel("Downloaded")
    }
}
