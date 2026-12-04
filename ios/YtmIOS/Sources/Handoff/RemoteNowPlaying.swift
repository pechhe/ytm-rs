import SwiftUI

/// The mini player while the Mac is the player: its song or station, "Playing on Mac",
/// and controls that drive the Mac.
struct RemoteMiniPlayerBar: View {
    @EnvironmentObject private var handoff: HandoffModel
    let state: HandoffState
    var chrome = true

    var body: some View {
        HStack(spacing: chrome ? 12 : 10) {
            RemoteArtwork(state: state, size: chrome ? 42 : 32, corner: chrome ? 8 : 6)

            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: state.title)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
                Label {
                    Text(state.playing ? "Playing on Mac" : "Paused on Mac")
                } icon: {
                    Image(systemName: "laptopcomputer")
                }
                .font(.caption)
                .foregroundStyle(.pink)
                .lineLimit(1)
            }

            Spacer()

            Button {
                handoff.remoteTogglePlay()
            } label: {
                Image(systemName: state.playing ? "pause.fill" : "play.fill")
                    .font(.title3)
                    .foregroundStyle(.primary)
            }
            .buttonStyle(.plain)
            .accessibilityLabel(state.playing ? "Pause on Mac" : "Resume on Mac")

            if state.track != nil {
                Button {
                    handoff.send(.next)
                } label: {
                    Image(systemName: "forward.fill")
                        .font(.body)
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Next on Mac")
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, chrome ? 10 : 0)
        .background {
            if chrome {
                RoundedRectangle(cornerRadius: 16, style: .continuous)
                    .fill(.ultraThinMaterial)
                    .shadow(color: .black.opacity(0.35), radius: 10, y: 4)
            }
        }
    }
}

/// Now Playing for the Mac's playback: its cover, title, position and transport, all
/// controlling the Mac, and the devices button to move it here.
struct RemoteNowPlaying: View {
    @EnvironmentObject private var handoff: HandoffModel
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        ZStack {
            NowPlayingView.gradient(NowPlayingView.radioBackdrop)
                .ignoresSafeArea()
            if let state = handoff.remote {
                content(state)
            }
        }
        .foregroundStyle(.white)
    }

    private func content(_ state: HandoffState) -> some View {
        VStack(spacing: 0) {
            HStack {
                Button { dismiss() } label: {
                    Image(systemName: "chevron.down").font(.title3.weight(.semibold)).frame(width: 44, height: 44)
                }
                .accessibilityLabel("Close")
                Spacer()
                Label {
                    let mac = handoff.paired?.name ?? "Mac"
                    Text(state.playing ? "Playing on \(mac)" : "Paused on \(mac)")
                } icon: {
                    Image(systemName: "laptopcomputer")
                }
                .font(.subheadline.weight(.semibold))
                .lineLimit(1)
                Spacer()
                Color.clear.frame(width: 44, height: 44)
            }
            .padding(.horizontal, -12)
            .frame(height: 44)

            Spacer(minLength: 8).frame(maxHeight: 36)
            RemoteArtwork(state: state, size: nil, corner: 8)
                .shadow(color: .black.opacity(0.35), radius: 18, y: 10)
                .layoutPriority(1)
            Spacer(minLength: 16)

            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: state.title)
                    .font(.title2.bold())
                    .lineLimit(1)
                    .minimumScaleFactor(0.75)
                Text(verbatim: state.subtitle)
                    .font(.body)
                    .foregroundStyle(.white.opacity(0.7))
                    .lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            Spacer(minLength: 14).frame(maxHeight: 36)
            if state.track != nil {
                RemoteScrubber(state: state)
            } else {
                Text(state.radio?.live == true ? "Live" : "Radio")
                    .font(.caption.weight(.semibold))
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            Spacer(minLength: 8).frame(maxHeight: 32)

            HStack {
                Spacer()
                Button { handoff.send(.prev) } label: {
                    Image(systemName: "backward.end.fill").font(.title).frame(width: 52, height: 52)
                }
                .accessibilityLabel("Previous")
                .disabled(state.track == nil)
                Spacer()
                Button { handoff.remoteTogglePlay() } label: {
                    Image(systemName: state.playing ? "pause.fill" : "play.fill")
                        .font(.system(size: 30, weight: .bold))
                        .foregroundStyle(.black)
                        .frame(width: 68, height: 68)
                        .background(Circle().fill(.white))
                }
                .accessibilityLabel(state.playing ? "Pause" : "Play")
                Spacer()
                Button { handoff.send(.next) } label: {
                    Image(systemName: "forward.end.fill").font(.title).frame(width: 52, height: 52)
                }
                .accessibilityLabel("Next")
                .disabled(state.track == nil)
                Spacer()
            }
            .buttonStyle(.plain)

            Spacer(minLength: 6).frame(maxHeight: 28)
            HStack {
                Spacer()
                HandoffDevicesButton()
                Spacer()
            }
            .padding(.bottom, 8)
        }
        .padding(.horizontal, 24)
    }
}

/// The Mac's cover, or its station's tile.
private struct RemoteArtwork: View {
    let state: HandoffState
    /// Nil: as big a square as there's room for.
    let size: CGFloat?
    let corner: CGFloat

    var body: some View {
        if let radio = state.radio, state.track == nil {
            if let size {
                StationTile(name: radio.station_name, on: true, size: size)
            } else {
                GeometryReader { g in
                    StationTile(name: radio.station_name, on: true, size: min(g.size.width, g.size.height))
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
                .aspectRatio(1, contentMode: .fit)
            }
        } else if let size {
            ArtworkView(url: state.track?.artwork_url, placeholder: "music.note", size: size, corner: corner)
        } else {
            ArtworkImage(url: Artwork.url(state.track?.artwork_url, px: 900), placeholder: "music.note")
                .aspectRatio(1, contentMode: .fit)
                .clipShape(RoundedRectangle(cornerRadius: corner, style: .continuous))
                .frame(maxWidth: .infinity)
        }
    }
}

/// The Mac's position on the seek bar, moving between its States; a seek goes to the Mac.
private struct RemoteScrubber: View {
    @EnvironmentObject private var handoff: HandoffModel
    let state: HandoffState

    var body: some View {
        TimelineView(.periodic(from: .now, by: 0.5)) { context in
            SeekBar(position: Double(handoff.remotePosition(at: context.date)) / 1_000,
                    duration: Double(state.duration_ms) / 1_000) { handoff.send(.seekTo(UInt64($0 * 1_000))) }
        }
    }
}
