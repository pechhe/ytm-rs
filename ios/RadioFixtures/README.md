# Radio simulator fixtures

Four seconds of generated stereo tones, not a copyrighted radio recording. The same signal is encoded as MP3, ADTS AAC-LC, ADTS HE-AAC, and AAC-LC in MPEG-TS. The HE-AAC fixture uses Apple's HE encoder and includes a 5.95 kHz component. `ffprobe` identifies the respective AAC profiles as LC and HE-AAC. Fixtures are not part of the app bundle.

With the Debug simulator app installed, put these four files in its data container and launch the probe:

```sh
SIM=<simulator-udid>
APP=com.henrypetch.ytmrs
DATA=$(xcrun simctl get_app_container "$SIM" "$APP" data)
mkdir -p "$DATA/Documents/RadioFixtures"
cp ios/RadioFixtures/test* "$DATA/Documents/RadioFixtures/"
xcrun simctl launch --terminate-running-process --console "$SIM" "$APP" --radio-debug --radio-fixtures
```

The probe reports each fixture's seek, behind-live, stereo PCM, and mono fingerprint through `RADIO_PROBE` lines. It does not use network or player-account data. Pass `--radio-interruption-check` to test the model's pause, Now Playing rate, and rewind position after an interruption ends without permission to resume. Pass `--radio-failure-check` to test that a station whose address isn't a stream takes the player from a song, and that a failed stream offers Retry only once no held audio is left to play. Pass `--radio-handed-logo-check` to test that a station handed over from the Mac, kept here without a logo, draws the logo the Mac sent until one is found for it here, which then takes its place without counting as a new tune. Pass `--radio-lock-logo-check` to test that the lock screen draws a logo found for the station on at once, keeps a logo it has drawn after it leaves memory, and tries a logo that failed to load again later, drawing it then. Pass `--radio-dedupe-check` to test that asking about a song again, after another was caught in between, returns its first capture instead of saving a second. Pass `--radio-schedule-check` to test that today's schedule ends at London's local midnight on the days the clocks change (23 and 25 hours long), with tomorrow's shows apart. Pass `--radio-shows-check` to test that a schedule is kept as soon as it's read, with the pictures already read, though others are slow (those get their own time, and aren't waited for past it), and that a read of a station forgotten and wanted again can't overwrite the newer read's line-up. Launch with `--radio-adjustable-check` and play a station for a minute and a half to test that the rewind bar on On air and Tape is adjustable for VoiceOver, 30 seconds a swipe within what's held; and with `-YtmRadioDirectory <url>` to point station search at a directory of your own, to try a slow or failing search. Pass `--radio-denied-check <url>` with a stream address that refuses (an HTTP 403, say) to test that a station failing before any audio offers Retry and shows playback stopped on the lock screen. Pass `--radio-rewind-check <url>` with a stream that sends at least 40 seconds of audio, drops, and then refuses to reconnect, to test that once its held audio has played out and a song has taken over, Back 30 seconds replays what's held instead of reconnecting. To exercise the stations and recognition, pass `--radio-live-check`; this saves successful captures to that installation's local SQLite database. A separate simulator bundle ID keeps the live run isolated from any existing library.

To check HLS networking against an in-process loopback server on macOS (no simulator or external network), set `CARGO_TARGET_DIR` to an absolute build directory outside the checkout and run:

```sh
python3 ios/RadioFixtures/stream-probe.py
```

The server supplies segments 100 and 101, then returns HTTP 503 for 102. The probe checks the exact buffered bytes after every retry and that the retry budget is exhausted. It also checks that reconnecting to a different variant or a same-URL encoder with a rolled-back sequence starts at the replacement's live edge and decodes HE-AAC after AAC-LC. A window that slides forward past the cursor must append all available segments without resetting the decoder. A playlist redirect that changes its query token on the next poll must not replay buffered segments or reset the decoder. Oversized playlist and segment responses must close before EOF, both with and without a declared length.

After a Debug simulator build, verify that all compiler-extracted radio error, Radio screen, probe, handoff and artist page strings are in the checked-in catalog:

```sh
python3 ios/RadioFixtures/check-radio-strings.py <Debug-simulator-derivedDataPath>
```

To recreate the fixtures (macOS with FFmpeg):

```sh
WAV=/tmp/radio-tone-scratch.wav
ffmpeg -f lavfi -i 'aevalsrc=0.25*sin(2*PI*440*t)+0.11*sin(2*PI*1420*t)+0.09*sin(2*PI*5950*t):s=48000:d=4' -ac 2 -c:a pcm_s16le "$WAV"
ffmpeg -i "$WAV" -c:a libmp3lame -b:a 80k -write_xing 0 -id3v2_version 0 test.mp3
ffmpeg -i "$WAV" -c:a aac -b:a 80k -f adts test-lc.aac
ffmpeg -i "$WAV" -c:a aac -b:a 80k -f mpegts test.ts
afconvert -f adts -d aach -b 48000 "$WAV" test-he.aac
```
