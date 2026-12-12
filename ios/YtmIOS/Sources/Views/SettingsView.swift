import SwiftUI
import UniformTypeIdentifiers

/// Settings, as a sheet from the account button at the top of Home and Library: Apple
/// Music has no Settings tab.
struct SettingsView: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.supportsShellStyles) private var supportsShellStyles
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var welcome: WelcomeModel

    @AppStorage(DownloadQuality.key) private var downloadQuality = DownloadQuality.best
    @State private var showingSignIn = false
    @State private var showingTakeoutCsv = false
    @State private var showingTakeoutJson = false
    @State private var importStatus: String?
    /// Nothing stored is the default layout, as the shell reads it.
    @AppStorage(ShellStyle.key) private var shellStyle: String?

    var body: some View {
        NavigationStack {
            List {
                Section {
                    NavigationLink { DevicesSettingsView() } label: { Label("Devices", systemImage: "laptopcomputer.and.iphone") }
                }

                Section("Appearance") {
                    CometPreferences()
                }

                if UIDevice.current.userInterfaceIdiom == .phone {
                    Section {
                        Picker("Download Quality", selection: $downloadQuality) {
                            Text("Data saver (~48 kbps)").tag(DownloadQuality.saver)
                            Text("Standard (~128 kbps)").tag(DownloadQuality.standard)
                            Text("High (~256 kbps)").tag(DownloadQuality.high)
                            Text("Best available").tag(DownloadQuality.best)
                        }
                        .pickerStyle(.inline)
                        .labelsHidden()
                    } header: {
                        Text("Download Quality")
                    } footer: {
                        Text("New downloads use the closest available quality. Existing downloads and streaming are unchanged.")
                    }
                }

                Section("YouTube Music") {
                    if client.isSignedIn {
                        HStack {
                            Label("Signed in", systemImage: "checkmark.circle.fill")
                                .foregroundStyle(.green)
                            Spacer()
                            Button("Sign Out", role: .destructive) {
                                client.signOut()
                            }
                        }
                        Button {
                            Task { await client.syncLibrary(into: store) }
                        } label: {
                            Label(client.isSyncing ? "Syncing..." : "Sync Library & Uploads Now", systemImage: "arrow.triangle.2.circlepath")
                        }
                        if let status = client.lastStatus {
                            Text(status).font(.caption).foregroundStyle(.secondary)
                        }
                    } else {
                        Button {
                            showingSignIn = true
                        } label: {
                            Label("Sign in to YouTube Music", systemImage: "person.crop.circle.badge.plus")
                        }
                    }
                }

                MacSyncSection()

                Section("Import from Google Takeout") {
                    Button {
                        showingTakeoutCsv = true
                    } label: {
                        Label("Import Liked Videos CSV", systemImage: "doc.text")
                    }
                    Button {
                        showingTakeoutJson = true
                    } label: {
                        Label("Import Watch History JSON", systemImage: "clock.arrow.circlepath")
                    }
                    if let importStatus {
                        Text(importStatus).font(.caption).foregroundStyle(.pink)
                    }
                }

                Section("Library") {
                    LabeledContent("Songs", value: "\(store.tracks.count)")
                    LabeledContent("Uploads", value: "\(store.tracks.filter { $0.is_upload }.count)")
                    LabeledContent("Analyzed for DJ Mixing", value: "\(store.tracks.filter { $0.bpm != nil }.count)")
                    LabeledContent("Smart Playlists", value: "\(store.smartPlaylists.count)")
                    LabeledContent("Playlist Folders", value: "\(store.folders.count)")
                }

                Section {
                    Button {
                        dismiss()
                        welcome.restart()
                    } label: {
                        Label("Show Welcome Again", systemImage: "sparkles")
                    }
                } footer: {
                    Text("Sign in, pick stations and follow shows, as when the app first opened.")
                }

                if supportsShellStyles {
                    Section {
                        Picker("Layout", selection: Binding(get: { ShellStyle(stored: shellStyle) },
                                                            set: { shellStyle = $0.rawValue })) {
                            ForEach(ShellStyle.allCases) { style in
                                Text(String(localized: style.name)).tag(style)
                            }
                        }
                        .pickerStyle(.inline)
                        .labelsHidden()
                    } header: {
                        Text("Layout")
                    }
                }
            }
            .navigationTitle("Settings")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
            .sheet(isPresented: $showingSignIn) {
                YouTubeSignInSheet { showingSignIn = false }
            }
            .fileImporter(isPresented: $showingTakeoutCsv, allowedContentTypes: [.commaSeparatedText]) { result in
                guard case let .success(url) = result else { return }
                let accessed = url.startAccessingSecurityScopedResource()
                defer { if accessed { url.stopAccessingSecurityScopedResource() } }
                if let stats = store.importTakeoutLikedCSV(url: url) {
                    importStatus = String(localized: "Imported \(stats.likes_imported) liked timestamps")
                }
            }
            .fileImporter(isPresented: $showingTakeoutJson, allowedContentTypes: [.json]) { result in
                guard case let .success(url) = result else { return }
                let accessed = url.startAccessingSecurityScopedResource()
                defer { if accessed { url.stopAccessingSecurityScopedResource() } }
                if let stats = store.importTakeoutWatchHistoryJSON(url: url) {
                    importStatus = String(localized: "Imported \(stats.plays_imported) watch-history plays")
                }
            }
        }
    }
}

/// A sync snapshot: the library as JSON, as the Mac exports and imports it.
struct JsonSyncDocument: FileDocument {
    static var readableContentTypes: [UTType] { [.json] }
    var text: String

    init(text: String) { self.text = text }
    init(configuration: ReadConfiguration) throws {
        if let data = configuration.file.regularFileContents,
           let str = String(data: data, encoding: .utf8) {
            text = str
        } else {
            text = "{}"
        }
    }
    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper {
        FileWrapper(regularFileWithContents: Data(text.utf8))
    }
}

/// Sync with the Mac by hand: a snapshot of the library (smart playlists, folders, album
/// lists, likes and plays) exported to Files or iCloud Drive, or the Mac's merged in.
/// Its own view, so its file pickers aren't the Takeout imports' (one view presents one).
private struct MacSyncSection: View {
    @EnvironmentObject private var store: YtmCoreStore
    @State private var showingImporter = false
    @State private var showingExporter = false
    @State private var exportDoc: JsonSyncDocument?
    @State private var status: String?

    var body: some View {
        Section {
            Button {
                if let json = store.exportSyncSnapshotJSON() {
                    exportDoc = JsonSyncDocument(text: json)
                    showingExporter = true
                }
            } label: {
                Label("Export Sync Snapshot", systemImage: "square.and.arrow.up")
            }
            .fileExporter(isPresented: $showingExporter, document: exportDoc, contentType: .json, defaultFilename: "ytm-rs-sync.json") { result in
                if case .success = result { status = String(localized: "Exported sync snapshot") }
            }
            Button {
                showingImporter = true
            } label: {
                Label("Import Mac Sync Snapshot", systemImage: "square.and.arrow.down")
            }
            .fileImporter(isPresented: $showingImporter, allowedContentTypes: [.json], allowsMultipleSelection: false) { result in
                guard case let .success(urls) = result, let url = urls.first else { return }
                let accessed = url.startAccessingSecurityScopedResource()
                defer { if accessed { url.stopAccessingSecurityScopedResource() } }
                if let json = try? String(contentsOf: url, encoding: .utf8) {
                    let count = store.mergeSyncSnapshotJSON(json)
                    status = count >= 0 ? String(localized: "Merged \(count) songs from the Mac snapshot") : String(localized: "That file isn’t a sync snapshot")
                }
            }
            if let status {
                Text(status).font(.caption).foregroundStyle(.secondary)
            }
        } header: {
            Text("Mac Sync")
        } footer: {
            Text("Smart playlists, folders, album lists, likes and plays, through Files or iCloud Drive.")
        }
    }
}
