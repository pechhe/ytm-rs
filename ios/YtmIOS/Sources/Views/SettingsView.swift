import SwiftUI
import UniformTypeIdentifiers

struct SettingsView: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient

    @State private var showingSignIn = false
    @State private var showingTakeoutCsv = false
    @State private var showingTakeoutJson = false
    @State private var importStatus: String?

    var body: some View {
        NavigationStack {
            List {
                Section {
                    NavigationLink { DevicesSettingsView() } label: { Label("Devices", systemImage: "laptopcomputer.and.iphone") }
                }

                Section("YouTube Music Account") {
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

                Section("Google Takeout History Import") {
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

                Section("Shared Rust Core Index (ytm-core)") {
                    LabeledContent("Indexed Tracks", value: "\(store.tracks.count)")
                    LabeledContent("Uploaded Tracks", value: "\(store.tracks.filter { $0.is_upload }.count)")
                    LabeledContent("DJ Analyzed Tracks", value: "\(store.tracks.filter { $0.bpm != nil }.count)")
                    LabeledContent("Smart Playlists", value: "\(store.smartPlaylists.count)")
                    LabeledContent("Playlist Folders", value: "\(store.folders.count)")
                }
            }
            .navigationTitle("Settings")
            .sheet(isPresented: $showingSignIn) {
                NavigationStack {
                    YTMWebAuthView { cookies in
                        client.setCookies(cookies)
                        showingSignIn = false
                        Task { await client.syncLibrary(into: store) }
                    }
                    .navigationTitle("Sign in to YouTube Music")
                    .navigationBarTitleDisplayMode(.inline)
                    .toolbar {
                        ToolbarItem(placement: .cancellationAction) {
                            Button("Cancel") { showingSignIn = false }
                        }
                    }
                }
            }
            .fileImporter(isPresented: $showingTakeoutCsv, allowedContentTypes: [.commaSeparatedText]) { result in
                guard case let .success(url) = result else { return }
                let accessed = url.startAccessingSecurityScopedResource()
                defer { if accessed { url.stopAccessingSecurityScopedResource() } }
                if let stats = store.importTakeoutLikedCSV(url: url) {
                    importStatus = "Imported \(stats.likes_imported) liked timestamps"
                }
            }
            .fileImporter(isPresented: $showingTakeoutJson, allowedContentTypes: [.json]) { result in
                guard case let .success(url) = result else { return }
                let accessed = url.startAccessingSecurityScopedResource()
                defer { if accessed { url.stopAccessingSecurityScopedResource() } }
                if let stats = store.importTakeoutWatchHistoryJSON(url: url) {
                    importStatus = "Imported \(stats.plays_imported) watch-history plays"
                }
            }
        }
    }
}
