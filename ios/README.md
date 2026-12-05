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

## Layouts

The areas are Radio, Library, Smart Playlists and Search; Settings opens from the account button at the top of Library. On iOS 26.1 and later, every build offers two shell layouts, picked with `-YtmShell tabs|card` or in Settings > Layout:
- **Tabs** (default): Radio, Library and Smart Playlists as tabs, and Search as the system's search tab, with the player as the tab bar's accessory above them. Scrolling a list down shrinks the tabs to one button beside the player, so the bottom becomes almost all player; a tap on that button brings the tabs back. The player has the art (30 pt beside the minimized tabs, 32 pt above them), the title (13 pt semibold) over the artist (12.5 pt), or on the radio what's on over Live and the station, and play/pause; above the tabs, next beside it (on the radio, "What's this song?"), and beside the minimized tabs, on the radio "What's this song?" only. The accessory is 48 pt, and larger text would stretch it, so the player's text stops growing at xLarge, where two lines still fit; holding the titles or a button shows them larger. `ios/Tests/ShellLayoutProbe.swift` checks those measurements, against the accessory's size on iPhone SE, and the layout preference, on the host. `ios/UITests` checks the limit in the app, on the radio at Accessibility XXXL: Live shows on one line and the accessory stays 48 pt, above the tabs and minimized. Run it on an iPhone SE (3rd generation) simulator (elsewhere it skips): `xcodebuild test -project ios/YtmIOS.xcodeproj -scheme YtmIOS -destination 'platform=iOS Simulator,name=<your iPhone SE simulator>'`.
- **Card**: tabs along the bottom, with the player a card above them that shrinks to a pill as a list scrolls.

A stored preference from earlier layouts (`a`, `b` or `bar`) opens on tabs, and `c` is the card. A fresh install opens on tabs, and Settings ticks the same.

In every layout Now Playing zooms out of the player, and dragging it down takes it back in. Earlier iOS versions get tabs with a floating player. Screenshot runs: `-YtmDemo YES` with `-YtmDemoPanel library|playlist|smart|search|settings|radio|menu|dj|queue`, and `-YtmDemoRadio YES` to tune in the first station (`-YtmDemoStation <name>` for another, and `-YtmDemoRadioPage stations|tape` to open on that page); `-YtmDemoArtist <UC… id or name>` (with `-YtmDemoPanel artist`) opens that artist's page, read live from YouTube Music; `-YtmDemoBroken YES` makes the song (or, with the radio, the station's stream) fail, to show how a failure reads. The demo flags work in Debug builds only, and keep what they seed in a separate fixtures library.

## Radio engine

The Radio tab (`RadioView`) opens on On air, with Stations and Tape a switch away; all three read the same `RadioModel`, so switching never interrupts the station or its rewind. While a station is on, the mini player and Now Playing are the radio's (Live or how far behind, play and pause, the rewind bar, What's this song?); a song started over the radio takes them over and pauses the radio in place, still recording, and playing the station again hands them back. The lock screen follows the same `PlaybackSession` owner. A station that fails still takes the player, to say why; what it held plays on with the failure shown underneath, and once that has played out, play and pause become Retry, a fresh connection. `RadioModel` is injected as an environment object. It publishes stations, stream title, connection health, playback position/range, live offset, and captures. Position/range use Unix epoch milliseconds; `behindLive` is in seconds. Tuning, seeking, rewinding, jumping live, playback controls, directory search, and local station/capture management are model methods.

URLSession handles streaming; the shared Rust ring holds compressed MP3 or ADTS AAC (including AAC in MPEG-TS HLS). Apple's decoders run off the audio render thread. Capture fingerprints only the selected buffered audio; the YouTube Music lookup is signed out and results are saved to the local library. Captures and custom stations travel in the existing manual JSON sync snapshot; there is no background sync. The ring is bounded by both three hours and 160 MiB. HLS live playback runs behind the newest segment to allow for playlist/segment arrival jitter.

NTS (`RadioNtsView`, a fourth page) lists NTS's Infinite Mixtapes as stations, in the same cells as Your stations (a long press saves one, or removes it once saved), and its episodes, page after page from where NTS says the next starts, each with its tracklist to save as a private playlist. `ios/Tests/NtsPlaylistProbe.swift` checks the matching and saving against a stub (one playlist, even when its sheet is closed and opened again mid-save), the paging, and that an answer that isn't one is never kept; build and run it as its first lines say. `ios/UITests/NtsMixtapeMenuUITests.swift` checks a mixtape's long-press menu in the app, on any simulator.

Launch a Debug simulator build with `--radio-debug` to open the radio probe, or with `-YtmRadioSample YES` to save sample songs heard to a separate fixtures library that launches without the flag, and Release builds, never open (add `-YtmRadioSampleBroken YES` for one whose song won't load, to try retrying, and a Broken Station whose address isn't a stream). See [RadioFixtures](RadioFixtures/README.md) for the offline codec test and automated live check.
