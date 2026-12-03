# ytm-rs for iOS

Native SwiftUI iOS client sharing the exact same Rust core (`crates/ytm-core`) as desktop `ytm-rs`:
- Local SQLite library index (`library.db`) with `liked_at` timestamps, play/skip counts, BPM/key cache, and unified catalog + Uploads
- Apple Music-style Smart Playlists rule engine & visual Rule Editor
- Native collapsible Playlist Folders (matching Spotify imports & desktop sidebar)
- Spotify-style DJ Mixing mode (Rust BPM/Camelot key analyzer, beat-matched transition planner, per-deck bass swap & filter sweep DSP)
- Background audio (`AVAudioSession`) + Lock Screen / Control Center (`MPNowPlayingInfoCenter`)
- Cross-device Mac <-> iOS sync snapshots (JSON via Files / iCloud Drive)

## Building
1. Build the Rust static library XCFramework (device + simulator):
   ```sh
   ./ios/build-xcframework.sh
   ```
2. Open `ios/YtmIOS.xcodeproj` in Xcode, select your development team under Signing & Capabilities for physical iPhone deployment, and run on Simulator or iPhone.
