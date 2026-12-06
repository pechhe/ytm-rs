import SwiftUI

/// Settings → Devices: the paired Mac and how it's reached, or pairing with one.
struct DevicesSettingsView: View {
    @EnvironmentObject private var handoff: HandoffModel
    @State private var confirmForget = false

    var body: some View {
        List {
            if let mac = handoff.paired {
                Section {
                    HStack(spacing: 14) {
                        Image(systemName: "laptopcomputer")
                            .font(.title2)
                            .foregroundStyle(.tint)
                            .frame(width: 36)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(verbatim: mac.name).font(.body.weight(.semibold))
                            HandoffStatusLabel(status: handoff.status)
                            if let remote = handoff.remote {
                                Text(remote.summary)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                            }
                        }
                    }
                    .padding(.vertical, 4)
                } footer: {
                    Text("See and control what your Mac is playing, and move playback between them.")
                }

                Section {
                    Button("Forget This Mac", role: .destructive) { confirmForget = true }
                        .confirmationDialog("Forget \(mac.name)?", isPresented: $confirmForget, titleVisibility: .visible) {
                            Button("Forget This Mac", role: .destructive) { handoff.forget() }
                        } message: {
                            Text("To use it again, pair with a new code from the Mac.")
                        }
                } footer: {
                    if handoff.forgetFailed {
                        Label("Couldn't forget this Mac. Try again.", systemImage: "exclamationmark.triangle.fill")
                            .foregroundStyle(.orange)
                    }
                }
            } else {
                if handoff.needsRepair {
                    Section {
                        Label {
                            VStack(alignment: .leading, spacing: 2) {
                                Text("Pair again").font(.body.weight(.semibold))
                                Text("This iPhone's pairing with your Mac can't be used anymore.")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                        } icon: {
                            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
                        }
                    }
                }
                Section {
                    NavigationLink {
                        PairMacView()
                    } label: {
                        Label("Pair with Mac", systemImage: "laptopcomputer.and.iphone")
                    }
                } footer: {
                    Text("On your Mac, open Peach Music and choose Settings → Devices → Pair iPhone to show a code.")
                }
            }
        }
        .navigationTitle("Devices")
    }
}

struct HandoffStatusLabel: View {
    let status: HandoffModel.Status

    var body: some View {
        HStack(spacing: 5) {
            switch status {
            case .wifi: Image(systemName: "wifi"); Text("On Wi-Fi")
            case .internet: Image(systemName: "globe"); Text("Via internet")
            case .offline: Image(systemName: "moon.zzz"); Text("Offline")
            }
        }
        .font(.subheadline)
        .foregroundStyle(status == .wifi ? Color.green : status == .internet ? Color.blue : Color.secondary)
        .accessibilityElement(children: .combine)
    }
}

/// Finds Macs on this network, then takes the six-digit code the Mac is showing.
struct PairMacView: View {
    private enum Phase: Equatable { case entering, pairing, wrongCode, failed, paired(String) }

    @EnvironmentObject private var handoff: HandoffModel
    @Environment(\.dismiss) private var dismiss
    @State private var browser = HandoffBrowser()
    @State private var macs: [HandoffService] = []
    @State private var chosen: HandoffService?
    @State private var code = ""
    @State private var phase = Phase.entering
    @FocusState private var codeFocused: Bool

    var body: some View {
        Form {
            if case .paired(let name) = phase {
                Section {
                    VStack(spacing: 12) {
                        Image(systemName: "checkmark.circle.fill")
                            .font(.system(size: 48))
                            .foregroundStyle(.green)
                        Text("Paired with \(name)").font(.headline)
                        Text("Its playback now shows on this iPhone.")
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 12)
                }
                Section {
                    Button("Done") { dismiss() }
                        .frame(maxWidth: .infinity)
                }
            } else {
                Section {
                    if macs.isEmpty {
                        HStack(spacing: 10) {
                            ProgressView()
                            Text("Looking for Macs on this Wi-Fi…").foregroundStyle(.secondary)
                        }
                    }
                    ForEach(macs) { mac in
                        Button {
                            chosen = mac
                            codeFocused = true
                        } label: {
                            HStack {
                                Label {
                                    Text(verbatim: mac.name)
                                } icon: {
                                    Image(systemName: "laptopcomputer")
                                }
                                .foregroundStyle(.primary)
                                Spacer()
                                if chosen == mac {
                                    Image(systemName: "checkmark").foregroundStyle(.tint)
                                }
                            }
                        }
                        .disabled(phase == .pairing)
                    }
                } header: {
                    Text("Mac")
                } footer: {
                    Text("Your Mac needs Peach Music open, on the same Wi-Fi as this iPhone.")
                }

                Section {
                    TextField("6-digit code", text: $code)
                        .keyboardType(.numberPad)
                        .textContentType(.oneTimeCode)
                        .font(.title2.monospacedDigit())
                        .focused($codeFocused)
                        .disabled(phase == .pairing)
                        .onChange(of: code) { _, new in
                            let digits = String(new.filter(\.isNumber).prefix(6))
                            if digits != new { code = digits }
                            // Typing again clears the last attempt's answer.
                            if !digits.isEmpty, phase == .wrongCode || phase == .failed { phase = .entering }
                        }
                } header: {
                    Text("Code")
                } footer: {
                    switch phase {
                    case .wrongCode:
                        Label("Code didn't match. Check the code on your Mac and try again.", systemImage: "xmark.octagon.fill")
                            .foregroundStyle(.red)
                    case .failed:
                        Label("Couldn't pair. Make sure the code is still showing on your Mac, or show a new one.", systemImage: "exclamationmark.triangle.fill")
                            .foregroundStyle(.orange)
                    default:
                        Text("Shown on your Mac in Settings → Devices → Pair iPhone.")
                    }
                }

                Section {
                    Button {
                        pair()
                    } label: {
                        HStack {
                            Spacer()
                            if phase == .pairing {
                                ProgressView()
                            } else {
                                Text("Pair")
                            }
                            Spacer()
                        }
                    }
                    .disabled(chosen == nil || code.count != 6 || phase == .pairing)
                }
            }
        }
        .navigationTitle("Pair with Mac")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear {
            browser.onChange = { found in
                macs = found
                if let chosen, !found.contains(chosen) { self.chosen = nil }
                if chosen == nil, found.count == 1 { chosen = found.first }
            }
            browser.start()
        }
        .onDisappear { browser.stop() }
    }

    private func pair() {
        guard let mac = chosen else { return }
        phase = .pairing
        codeFocused = false
        Task {
            let outcome = await HandoffPairing.run(service: mac, local: handoff.local, code: code)
            code = ""
            switch outcome {
            case let .paired(pairing, checkpoint):
                phase = await handoff.adoptPairing(pairing, checkpoint: checkpoint) ? .paired(handoff.paired?.name ?? mac.name) : .failed
            case .wrongCode:
                phase = .wrongCode
                codeFocused = true
            case .failed:
                phase = .failed
            }
        }
    }
}

extension HandoffState {
    /// What's on, in a line: the song and artist, or the station.
    var summary: String {
        if let track {
            return track.artists.isEmpty ? track.title : "\(track.title) · \(track.artists.joined(separator: ", "))"
        }
        if let radio { return String(localized: "Listening to \(radio.station_name)") }
        return String(localized: "Not playing")
    }

    var title: String { track?.title ?? radio?.station_name ?? "" }

    var subtitle: String {
        if let track { return track.artists.joined(separator: ", ") }
        return radio?.live == true && playing ? String(localized: "Live radio") : String(localized: "Radio")
    }

    /// On the radio, as the station's own bar says it: Paused while it's paused, Live at the
    /// live edge, else how far behind it, or just Radio from a sender that doesn't say.
    var radioMark: String? {
        guard let radio else { return nil }
        if !playing { return String(localized: "Paused") }
        if radio.live { return String(localized: "Live") }
        return radio.behindLive.map { "−" + PlayerProgress.time(Double($0) / 1_000) } ?? String(localized: "Radio")
    }
}
