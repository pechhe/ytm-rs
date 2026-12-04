import SwiftUI
import UniformTypeIdentifiers

/// Settings, as a sheet from Library's account button: Apple Music has no Settings tab.
struct SettingsView: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.supportsShellStyles) private var supportsShellStyles
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient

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
