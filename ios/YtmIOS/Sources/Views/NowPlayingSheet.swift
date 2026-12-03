import SwiftUI

struct NowPlayingSheet: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var store: YtmCoreStore
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 22) {
                    if let track = player.currentTrack {
                        // Artwork card
                        RoundedRectangle(cornerRadius: 22, style: .continuous)
                            .fill(
                                LinearGradient(
                                    colors: [.pink.opacity(0.6), .purple.opacity(0.45), .black],
                                    startPoint: .topLeading,
                                    endPoint: .bottomTrailing
                                )
                            )
                            .frame(width: 260, height: 260)
                            .overlay(
                                Image(systemName: player.djMixEnabled ? "waveform.circle.fill" : "music.note")
                                    .font(.system(size: 76))
                                    .foregroundStyle(.white.opacity(0.9))
                            )
                            .shadow(color: .pink.opacity(0.25), radius: 22, y: 12)
                            .padding(.top, 12)

                        VStack(spacing: 6) {
                            Text(track.title)
                                .font(.title2.bold())
                                .multilineTextAlignment(.center)
                            Text(track.artist)
                                .font(.subheadline)
                                .foregroundStyle(.secondary)

                            if let bpm = track.bpm {
                                HStack(spacing: 8) {
                                    Label("\(String(format: "%.1f", bpm)) BPM", systemImage: "metronome")
                                    if let key = track.musical_key {
                                        Text("· Key \(key)")
                                    }
                                }
                                .font(.caption.weight(.semibold))
                                .padding(.horizontal, 12)
                                .padding(.vertical, 5)
                                .background(Color.pink.opacity(0.18), in: Capsule())
                                .foregroundStyle(.pink)
                                .padding(.top, 4)
                            }
                        }

                        // Scrubber
                        VStack(spacing: 4) {
                            Slider(
                                value: Binding(
                                    get: { player.positionSecs },
                                    set: { player.seek(to: $0) }
                                ),
                                in: 0...max(1, player.durationSecs)
                            )
                            .tint(.pink)

                            HStack {
                                Text(formatTime(player.positionSecs))
                                Spacer()
                                Text(formatTime(player.durationSecs))
                            }
                            .font(.caption2.monospacedDigit())
                            .foregroundStyle(.secondary)
                        }
                        .padding(.horizontal, 24)

                        // Transport controls
                        HStack(spacing: 38) {
                            Button { player.previous() } label: {
                                Image(systemName: "backward.fill").font(.title)
                            }
                            Button { player.togglePlayPause() } label: {
                                Image(systemName: player.isPlaying ? "pause.circle.fill" : "play.circle.fill")
                                    .font(.system(size: 62))
                            }
                            Button { player.next(manual: true) } label: {
                                Image(systemName: "forward.fill").font(.title)
                            }
                        }
                        .foregroundStyle(.primary)

                        // DJ Mix Console Card (powered by Rust ytm-core DSP + transition planner)
                        VStack(alignment: .leading, spacing: 14) {
                            HStack {
                                Label("DJ Mixing Mode", systemImage: "dial.medium.fill")
                                    .font(.headline)
                                    .foregroundStyle(.pink)
                                Spacer()
                                Toggle("", isOn: $player.djMixEnabled)
                                    .labelsHidden()
                                    .tint(.pink)
                            }

                            Picker("Transition Style", selection: $player.djPreset) {
                                ForEach(DjPreset.allCases) { preset in
                                    Text(preset.shortLabel).tag(preset)
                                }
                            }
                            .pickerStyle(.segmented)
                            .onChange(of: player.djPreset) { _, _ in
                                player.recomputeTransitionPlan()
                            }

                            if let plan = player.activeTransitionPlan {
                                HStack(spacing: 10) {
                                    Image(systemName: plan.beat_matched ? "checkmark.seal.fill" : "waveform")
                                        .foregroundStyle(plan.beat_matched ? .green : .secondary)
                                    Text(plan.beat_matched
                                         ? "Beat-matched · \(plan.transition_ms / 1000)s phrase\(plan.harmonic_match ? " · Harmonic" : "")"
                                         : "Smooth \(plan.transition_ms / 1000)s \(player.djPreset.shortLabel) transition")
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                            }

                            Button {
                                player.reorderQueueForDjMix()
                            } label: {
                                Label("Reorder Queue for Harmonic DJ Mix", systemImage: "wand.and.stars")
                                    .frame(maxWidth: .infinity)
                            }
                            .buttonStyle(.borderedProminent)
                            .tint(.pink.opacity(0.85))
                        }
                        .padding(16)
                        .background(Color.white.opacity(0.06), in: RoundedRectangle(cornerRadius: 16, style: .continuous))
                        .padding(.horizontal, 18)
                    }
                }
                .padding(.bottom, 24)
            }
            .navigationTitle("Now Playing")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button("Done") { dismiss() }
                }
            }
        }
    }

    private func formatTime(_ secs: Double) -> String {
        let total = max(0, Int(secs))
        return String(format: "%d:%02d", total / 60, total % 60)
    }
}
