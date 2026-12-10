import SwiftUI

/// Now Playing's devices button, beside the queue: lit while the Mac is the player.
struct HandoffDevicesButton: View {
    @EnvironmentObject private var handoff: HandoffModel

    var body: some View {
        if HandoffModel.playbackHandoffEnabled && handoff.paired != nil {
            Button { handoff.showPicker = true } label: {
                Image(systemName: handoff.remoteIsThePlayer ? "laptopcomputer" : "laptopcomputer.and.iphone")
                    .font(.title3.weight(.semibold))
                    .foregroundStyle(handoff.remoteIsThePlayer ? Color.pink : .white)
                    .frame(width: 44, height: 44)
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Devices")
        }
    }
}

extension View {
    /// The device picker, held where it outlasts the player it was opened from: moving
    /// playback swaps the local and remote Now Playing under it.
    func devicePicker() -> some View {
        modifier(DevicePickerPresenter())
    }
}

private struct DevicePickerPresenter: ViewModifier {
    @EnvironmentObject private var handoff: HandoffModel

    func body(content: Content) -> some View {
        content.sheet(isPresented: $handoff.showPicker) {
            DevicePickerSheet()
                .presentationDetents([.medium, .large])
                .tint(.pink)
        }
    }
}

/// This iPhone and the paired Mac, each with what it's playing, and moving playback
/// between them.
struct DevicePickerSheet: View {
    @EnvironmentObject private var handoff: HandoffModel
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            List {
                Section {
                    let here = handoff.localState
                    let hereOn = here.map { !$0.idle } ?? false
                    DeviceRow(symbol: "iphone", name: String(localized: "This iPhone"),
                              detail: here.map(\.summary) ?? String(localized: "Not playing"),
                              playing: here?.playing == true && !handoff.remoteIsThePlayer) {
                        if handoff.remoteIsThePlayer {
                            transferButton(String(localized: "Play here"), kind: .toHere, action: handoff.playHere)
                        }
                    }
                    if let mac = handoff.paired {
                        DeviceRow(symbol: "laptopcomputer", name: mac.name,
                                  detail: handoff.remote?.summary ?? statusLine,
                                  playing: handoff.remote?.playing == true) {
                            // Playing or paused, the Mac's song or station can be played or paused
                            // from here, whichever device is the player.
                            if let remote = handoff.remote, !remote.idle {
                                Button {
                                    handoff.remoteTogglePlay()
                                } label: {
                                    Image(systemName: remote.playing ? "pause.circle.fill" : "play.circle.fill")
                                        .font(.title)
                                        .symbolRenderingMode(.hierarchical)
                                }
                                .buttonStyle(.borderless)
                                .accessibilityLabel(remote.playing ? "Pause on Mac" : "Resume on Mac")
                            }
                            if hereOn, !handoff.remoteIsThePlayer, handoff.status != .offline {
                                transferButton(String(localized: "Play on Mac"), kind: .toMac, action: handoff.playOnMac)
                            }
                        }
                    }
                } footer: {
                    if let problem = handoff.problem {
                        Label(problem, systemImage: "exclamationmark.triangle.fill").foregroundStyle(.orange)
                    } else if handoff.paired != nil {
                        HandoffStatusLabel(status: handoff.status).font(.footnote)
                    }
                }
            }
            .navigationTitle("Devices")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
    }

    private var statusLine: String {
        handoff.status == .offline ? String(localized: "Offline") : String(localized: "Not playing")
    }

    @ViewBuilder
    private func transferButton(_ title: String, kind: HandoffModel.Transfer, action: @escaping () -> Void) -> some View {
        if handoff.transfer == kind {
            ProgressView()
        } else {
            Button(title, action: action)
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(handoff.transfer != nil)
        }
    }
}

private struct DeviceRow<Accessory: View>: View {
    let symbol: String
    let name: String
    let detail: String
    let playing: Bool
    @ViewBuilder let accessory: () -> Accessory

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: symbol)
                .font(.title2)
                .foregroundStyle(playing ? Color.pink : .secondary)
                .frame(width: 32)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(verbatim: name).font(.body.weight(.semibold)).lineLimit(1)
                    if playing {
                        Image(systemName: "waveform")
                            .font(.caption)
                            .foregroundStyle(.pink)
                            .symbolEffect(.variableColor.iterative)
                            .accessibilityLabel("Playing")
                    }
                }
                Text(verbatim: detail)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 8)
            accessory()
        }
        .padding(.vertical, 4)
    }
}
