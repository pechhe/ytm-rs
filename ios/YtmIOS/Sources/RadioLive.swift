import YtmCoreC

/// Whether playback is live: the one live the badge, Go live, the bars, Now Playing and song
/// capture all go by, as on the Mac (`Snapshot::at_live`). Live is playing near the station's
/// live (`RadioRing.live`), within `RadioModel.liveMs` to come in and, once in, a further half
/// the stream's hold-back (an HLS segment) to leave (`ytm_core::radio::still_live`), so it
/// doesn't flicker as an HLS station's segments come in. Going live is live at once;
/// pausing or moving by hand isn't, until playback is heard near live again.
struct RadioLive {
    /// Live when last read, or sent live (tuning in, Go live) and not heard yet.
    private(set) var isLive = true

    /// Sent live: tuned in, or Go live.
    mutating func went() { isLive = true }
    /// Paused, or moved by hand (a seek, Back 30 s, a drag).
    mutating func left() { isLive = false }

    /// Reads playback `behindMs` behind live (`nil`: the output isn't heard yet, so it's
    /// where it was sent), for a stream holding back `holdBackMs`.
    mutating func read(behindMs: Int64?, holdBackMs: Int64, playing: Bool) -> Bool {
        isLive = playing && (behindMs.map { ytm_radio_still_live(isLive, $0, holdBackMs) } ?? isLive)
        return isLive
    }
}
