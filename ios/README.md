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
- **Tabs** (default): one compact bar along the bottom, always: a glass circle for the tabs, the player in a capsule beside it, and Search in a circle at the other end, where and as large as the system's tab bar is once minimized. Lists scroll under it with the system's soft edge, no band behind it. A tap on the tabs' circle opens it in place into Radio, Library and Smart Playlists; picking one, scrolling, or four seconds left alone (unless VoiceOver is on) closes them again. With nothing playing, the circles alone. The system's tab bar can't be held minimized, so it's hidden and the bar drawn in its place. The player has the art (30 pt), the title (13 pt semibold) over the artist (12.5 pt), or on the radio what's on over Live and the station, and play/pause (on the radio, "What's this song?" too). The bar is 48 pt, and larger text would stretch the player, so its text stops growing at xLarge, where two lines still fit; the tabs keep the system tab bar's fixed sizes; holding the titles or a button shows them larger. `ios/Tests/ShellLayoutProbe.swift` checks those measurements on iPhone SE, and the layout preference, on the host. `ios/UITests/CompactBarUITests.swift` checks the bar in the app, on the radio at Accessibility XXXL: Live shows on one line, the player stays 48 pt, and the tabs open whole and close once one is picked. Run it on an iPhone SE (3rd generation) simulator (elsewhere it skips): `xcodebuild test -project ios/YtmIOS.xcodeproj -scheme YtmIOS -destination 'platform=iOS Simulator,name=<your iPhone SE simulator>'`.
- **Card**: tabs along the bottom, with the player a card above them that shrinks to a pill as a list scrolls.

A stored preference from earlier layouts (`a`, `b` or `bar`) opens on tabs, and `c` is the card. A fresh install opens on tabs, and Settings ticks the same.

In every layout Now Playing grows out of the player (a tap, or in the compact bar a swipe up), and dragging it down or Close takes it back in; its cover and the cover's color are fetched while the song is in the player, so it opens with both (`CompactBarUITests` checks it opens and closes; `ios/Tests/ArtworkSizesProbe.swift` checks, on the host, that a cover already held stands in for it and that covers let go aren't kept). Earlier iOS versions get tabs with a floating player. Screenshot runs: `-YtmDemo YES` with `-YtmDemoPanel library|playlist|smart|search|settings|radio|menu|dj|queue`, and `-YtmDemoRadio YES` to tune in the first station (`-YtmDemoStation <name>` for another, and `-YtmDemoRadioPage stations|tape` to open on that page); `-YtmDemoArtist <UC… id or name>` (with `-YtmDemoPanel artist`) opens that artist's page, read live from YouTube Music; `-YtmDemoBroken YES` makes the song (or, with the radio, the station's stream) fail, to show how a failure reads, and `-YtmDemoAudioBusy YES` plays the song with the audio session refused once, as when a call or another app holds it (`ios/UITests/PlaybackProblemUITests.swift` checks the player says so, and that play tries again); `-YtmDemoIdle YES` queues nothing, so nothing is playing. `-YtmDemoQueued YES` adds two songs to Next in queue. The demo flags work in Debug builds only, and keep what they seed in a separate fixtures library.

## Queue

The queue is the Mac's: `DjAudioEngine` plays what the shared model (`ytm_core::queue::Queue`, through `YtmQueue` in `YtmCoreBridge.swift`) holds. After the song playing come "Next in queue", the songs added by hand (Add to queue at its end; Play next at its top, stacking in the order picked until the song changes), then "Next from" the list playing, which shuffle and DJ mixing's harmonic reorder rearrange and a new list replaces. A song tapped in a list while songs wait in Next in queue asks first: Add to queue, Play next, or Play now (which keeps them next); a list's Play and Shuffle play at once, keeping them too. `ios/UITests/QueueUITests.swift` checks the question and both parts, on any simulator.

## Radio engine

The Radio tab (`RadioView`) opens on On air, with Stations and Tape a switch away; all three read the same `RadioModel`, so switching never interrupts the station or its rewind. While a station is on, the mini player and Now Playing are the radio's (Live or how far behind, play and pause, the rewind bar, What's this song?); a song started over the radio takes them over and pauses the radio in place, still recording, and playing the station again hands them back. The lock screen follows the same `PlaybackSession` owner. A station that fails still takes the player, to say why; what it held plays on with the failure shown underneath, and once that has played out, play and pause become Retry, a fresh connection. `RadioModel` is injected as an environment object. It publishes stations, stream title, connection health, playback position/range, live offset, and captures. Position/range use Unix epoch milliseconds; `behindLive` is in seconds. Tuning, seeking, rewinding, jumping live, playback controls, directory search, and local station/capture management are model methods.

URLSession handles streaming; the shared Rust ring holds compressed MP3 or ADTS AAC (including AAC in MPEG-TS HLS). Apple's decoders run off the audio render thread. Capture fingerprints only the selected buffered audio; the YouTube Music lookup is signed out and results are saved to the local library. Captures and custom stations travel in the existing manual JSON sync snapshot; there is no background sync. The ring is bounded by both three hours and 160 MiB. HLS live playback runs behind the newest segment to allow for playlist/segment arrival jitter.

NTS (`RadioNtsView`, a fourth page) lists NTS's Infinite Mixtapes as stations, in the same cells as Your stations (a long press saves one, or removes it once saved), and its episodes, page after page from where NTS says the next starts, each with its tracklist to save as a private playlist. `ios/Tests/NtsPlaylistProbe.swift` checks the matching and saving against a stub (one playlist, even when its sheet is closed and opened again mid-save), the paging, and that an answer that isn't one is never kept; build and run it as its first lines say. `ios/UITests/NtsMixtapeMenuUITests.swift` checks a mixtape's long-press menu in the app, on any simulator.

Launch a Debug simulator build with `--radio-debug` to open the radio probe, or with `-YtmRadioSample YES` to save sample songs heard to a separate fixtures library that launches without the flag, and Release builds, never open (add `-YtmRadioSampleBroken YES` for one whose song won't load, to try retrying, and a Broken Station whose address isn't a stream). See [RadioFixtures](RadioFixtures/README.md) for the offline codec test and automated live check.
