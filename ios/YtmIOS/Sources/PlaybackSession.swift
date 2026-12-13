import AVFoundation
import Combine
import MediaPlayer
import OSLog

/// Music and radio share the process-wide system session and remote commands.
/// Switching owners does not deactivate the session or let an old player publish
/// lock-screen metadata for the new one. Its owner is what the mini player and Now
/// Playing show.
@MainActor
final class PlaybackSession: ObservableObject {
    static let shared = PlaybackSession()
    enum Owner { case music, radio }

    struct Controls {
        let play: () -> Void
        let pause: () -> Void
        let previous: () -> Void
        let next: () -> Void
        let yield: () -> Void
        var interruption: (Bool, Bool) -> Void = { _, _ in }
    }

    @Published private(set) var owner: Owner?
    private var music: Controls?
    private var radio: Controls?
    private var observer: NSObjectProtocol?
    private let session = AVAudioSession.sharedInstance()

    private var current: Controls? {
        switch owner {
        case .music: music
        case .radio: radio
        case nil: nil
        }
    }

    private init() {
        let center = MPRemoteCommandCenter.shared()
        center.playCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.current?.play() }
            return .success
        }
        center.pauseCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.current?.pause() }
            return .success
        }
        center.nextTrackCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.current?.next() }
            return .success
        }
        center.previousTrackCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.current?.previous() }
            return .success
        }
        center.skipBackwardCommand.preferredIntervals = [30]
        center.skipBackwardCommand.addTarget { [weak self] _ in
            Task { @MainActor in if self?.owner == .radio { self?.current?.previous() } }
            return .success
        }
        center.skipForwardCommand.preferredIntervals = [30]
        center.skipForwardCommand.addTarget { [weak self] _ in
            Task { @MainActor in if self?.owner == .radio { self?.current?.next() } }
            return .success
        }
        refreshCommands()
        observer = NotificationCenter.default.addObserver(forName: AVAudioSession.interruptionNotification, object: session, queue: .main) { [weak self] n in
            let began = n.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt == AVAudioSession.InterruptionType.began.rawValue
            let raw = n.userInfo?[AVAudioSessionInterruptionOptionKey] as? UInt ?? 0
            let resume = AVAudioSession.InterruptionOptions(rawValue: raw).contains(.shouldResume)
            Task { @MainActor in self?.current?.interruption(began, resume) }
        }
    }

    /// Controls from elsewhere (a paired Mac) take the lock screen's paths.
    func play() { current?.play() }
    func pause() { current?.pause() }
    func next() { current?.next() }
    func previous() { current?.previous() }

    func register(_ owner: Owner, _ controls: Controls) {
        switch owner {
        case .music: music = controls
        case .radio: radio = controls
        }
    }

    /// The system wouldn't give the audio session. Its description is why, in words for
    /// the player: the system's own text names an error code, not a reason.
    struct Refused: LocalizedError {
        let code: Int

        init(_ error: Error) { code = (error as NSError).code }

        var errorDescription: String? {
            switch AVAudioSession.ErrorCode(rawValue: code) {
            case .insufficientPriority?, .cannotInterruptOthers?:
                String(localized: "Another app is using audio. Tap play to try again.")
            case .siriIsRecording?:
                String(localized: "Siri is listening. Tap play to try again.")
            case .cannotStartPlaying?:
                String(localized: "Audio can't start in the background. Tap play to try again.")
            default:
                String(localized: "Couldn't start audio. Tap play to try again.")
            }
        }
    }

    private static let log = Logger(subsystem: "com.henrypetch.ytmrs", category: "playback")

    /// Follow the system music destination, not the default output for short sounds.
    /// Keep the routing context intact across tracks, resumes and radio handovers.
    func activateAudio() throws {
        do {
            if session.category != .playback || session.mode != .default ||
                session.routeSharingPolicy != .longFormAudio {
                try session.setCategory(.playback, mode: .default, policy: .longFormAudio, options: [])
            }
            try session.setActive(true)
        } catch {
            // The code itself, for Console: the player shows only what it means.
            Self.log.error("The audio session was refused: \(error as NSError, privacy: .public)")
            throw Refused(error)
        }
    }

    func activate(_ next: Owner) throws {
        try activateAudio()
        if owner != next {
            let previous = current
            owner = next
            previous?.yield()
            refreshCommands()
        }
    }

    func release(_ old: Owner) {
        guard owner == old else { return }
        owner = nil
        refreshCommands()
        MPNowPlayingInfoCenter.default().nowPlayingInfo = nil
        // Do not deactivate the shared session in a routine handover.
    }

    private func refreshCommands() {
        let center = MPRemoteCommandCenter.shared()
        center.playCommand.isEnabled = owner != nil
        center.pauseCommand.isEnabled = owner != nil
        center.nextTrackCommand.isEnabled = owner == .music
        center.previousTrackCommand.isEnabled = owner == .music
        center.skipBackwardCommand.isEnabled = owner == .radio
        center.skipForwardCommand.isEnabled = owner == .radio
    }
}
