smart-default-name = My Smart Playlist
smart-matched-count = { $count } songs
smart-edit-rules = Edit rules
smart-dj-order = DJ Mix order
smart-no-matches = No locally indexed songs match these rules yet. Play songs, visit Liked Music, or import from Spotify / Google Takeout to populate metadata.
smart-takeout-title = Backfill historical dates (Google Takeout)
smart-takeout-likes = Liked videos CSV
smart-takeout-likes-desc = Import YouTube Takeout "Liked videos.csv" to backfill exact historical liked dates.
smart-import-csv = Import CSV…
smart-takeout-likes-done = Imported { $count } liked timestamps
smart-takeout-history = Watch history JSON
smart-takeout-history-desc = Import YouTube Takeout "watch-history.json" to backfill play counts and last played dates.
smart-import-json = Import JSON…
smart-takeout-history-done = Imported { $count } play events
smart-name-label = Name:
smart-match-all = Match all rules
smart-match-any = Match any rule
smart-add-rule = + Add rule
smart-sort-by = Sort by:
smart-save = Save
smart-card-subtitle = Smart playlist • { $count ->
    [one] 1 song
   *[other] { $count } songs
}
smart-gone = This smart playlist was deleted.
smart-series-gone = This series was deleted.
smart-series-count = { $count ->
    [one] 1 playlist
   *[other] { $count } playlists
}
smart-kind = Smart playlist
smart-in-series = Part of { $name }
smart-copied = Copied to YouTube Music
smart-extra-copies =
    { $count ->
        [one] 1 extra copy on YouTube Music
       *[other] { $count } extra copies on YouTube Music
    }
smart-delete-extra-title = Delete extra copies?
smart-delete-extra-body = This permanently deletes these extra playlists from YouTube Music. Your smart playlist and its main copy are kept.
smart-extra-open = Open
smart-extra-track-count = { $count ->
    [one] 1 track
   *[other] { $count } tracks
}
smart-add-blocked = Can't add songs to a smart playlist copy.
smart-copying = Syncing to YouTube Music…
smart-local = Kept on this Mac
smart-delete-series = Delete series
smart-ai-platform = Describing a playlist needs macOS 26 or later.
smart-ai-device = Describing a playlist needs a Mac that supports Apple Intelligence.
smart-ai-off = Turn on Apple Intelligence in System Settings to describe a playlist.
smart-ai-downloading = Apple Intelligence is still downloading. Try again in a while.
smart-ai-other = Apple Intelligence isn't available right now.
smart-ai-failed = Couldn't turn that into rules. Try saying it another way, or set the rules below.
smart-describe = Describe it
smart-describe-hint = Like "songs I liked each season, named Winter 2026 and so on"
smart-describing = Working it out…
smart-describe-go = Make rules
smart-series = One playlist per period
smart-series-desc = Makes a playlist for each stretch of time, from now back to your first song, and adds the next when it starts.
smart-series-makes = Makes { $count ->
    [one] 1 playlist
   *[other] { $count } playlists
}: { $names }
smart-series-invalid-anchor = Enter a valid start date in YYYY-MM-DD format.
smart-series-out-of-range = These dates are outside the supported range.
smart-series-too-many = This would make { $count } playlists; the most is { $max }.
smart-series-read-error = Couldn't read the library to preview this series.
smart-series-save-error = Couldn't save this series.
smart-series-by = By
smart-series-every = every
smart-series-from = starting
smart-series-labels = Labels in turn
smart-series-labels-hint = Winter, Spring, Summer, Fall
smart-series-names = Named
smart-series-year = Year from
smart-unit-days = days
smart-unit-weeks = weeks
smart-unit-months = months
smart-unit-years = years
smart-year-midpoint = Middle of the period
smart-year-start = Start of the period
smart-year-end = End of the period
smart-level-liked-or-loved = Liked or loved
smart-level-or = or
smart-level-not-liked = Not liked
smart-level-liked = Liked
smart-level-loved = Loved
smart-field-liked-date = Date Liked
smart-field-loved-date = Date Loved
smart-field-like-level = Like Level
smart-field-play-count = Play Count
smart-field-skip-count = Skip Count
smart-field-last-played = Last Played
smart-field-title = Title
smart-field-artist = Artist
smart-field-album = Album
smart-field-duration-secs = Duration (sec)
smart-field-release-year = Release Year
smart-field-bpm = BPM
smart-field-musical-key = Musical Key
smart-field-is-upload = Uploaded Track
smart-op-in-last-days = in the last (days)
smart-op-not-in-last-days = not in the last (days)
smart-op-between = between
smart-op-after = after
smart-op-before = before
smart-op-is-set = is liked
smart-op-is-not-set = is empty / never
smart-op-greater-or-equal = is at least
smart-op-less-or-equal = is at most
smart-op-equals = equals
smart-op-contains = contains
smart-op-not-contains = does not contain
smart-op-harmonic-compatible = compatible with key
smart-op-is-true = is yes
smart-op-is-false = is no
smart-op-is-any-of = is
smart-sort-duration-secs = Duration

uploader-nav = Uploader
uploader-title = Upload to Library
uploader-subtitle = Auto-tag, convert unsupported formats (WAV/AIFF/OPUS), skip duplicates, and auto-like or place into playlists once YouTube Music finishes processing.
uploader-pick-files = Add audio files…
uploader-like-after = Like after upload
uploader-no-playlist = Do not add to a playlist
uploader-start = Upload { $count }
uploader-empty = Drop audio files onto this window or click "Add audio files…" to stage them with editable tags.
uploader-inbox-title = Watched inbox folder
uploader-inbox-none = No folder selected (e.g. ~/Music/YTM Inbox)
uploader-inbox-watch = Auto-upload new files
uploader-inbox-choose = Choose folder…
uploader-pending-title = Processing on YouTube Music ({ $count } pending)
uploader-check-now = Check now

folder-heading-count = { $name } ({ $count })
folder-new = New folder
folder-name-hint = Folder name…
folder-delete = Delete folder
folder-move-to = Move to folder
folder-remove-from = Remove from folder

dj-mix-title = DJ Mix
dj-now-detected = Detected: { $meta }
dj-transition-style = Transition style
dj-order-queue = Reorder queue for DJ Mix
dj-queue-reordered = Queue reordered for smooth BPM & harmonic DJ transitions
smart-ios-sync = Cross-device sync (Mac & iOS)
smart-ios-sync-desc = Export or merge Smart Playlists, folders, liked dates, and DJ analysis via iCloud Drive
smart-sync-export = Export snapshot
smart-sync-import = Import snapshot
smart-sync-exported = Exported sync snapshot
smart-sync-imported = Merged { $count } tracks from sync snapshot

## Radio
radio-title = Radio
radio-subtitle = Live stations you can pause and rewind up to three hours. Song capture tells you what played, and when.
radio-connecting = Connecting…
radio-reconnecting = The stream dropped. Reconnecting…
radio-failed = Couldn't play this station: { $why }
radio-stop = Stop
radio-pause = Pause
radio-back-30 = Back 30 s
radio-go-live = Go live
radio-live = LIVE
radio-behind = { $time } behind live · aired at { $at }
radio-capture = Song capture
radio-capturing = Song capture is listening every 30 seconds
radio-whats-this = What's this?
radio-listening = Listening…
radio-shazam-busy = Shazam asked us to wait. Trying again shortly.
radio-shazam-offline = Can't reach Shazam.
radio-shazam-no-answer = Shazam didn't answer.
radio-stations = Stations
radio-captured = Captured songs
radio-captured-note = Songs heard on the radio, with the time they aired. Go back plays that moment again while the station is still playing and the moment is in its rewind buffer.
radio-captured-none = Nothing captured yet. Play a station and switch on Song capture, or press What's this?
radio-unsure-match = closest YouTube Music match
radio-remove = Remove
radio-like = Like
radio-liked = Added to your liked songs
radio-play-song = Play song
radio-search-song = Search
radio-go-back = Go back
radio-find = Find stations
radio-find-hint = Station name, like Kiosk or Dublab
radio-find-button = Search
radio-find-none = No stations found.
radio-find-failed = Couldn't search for stations: { $why }
radio-add-url = Add a stream address
radio-add-name = Name
radio-add = Add

## Radio design options (YTM_RADIO_LAYOUT), until one is chosen
radio-opt-whats-this = What's this song?
radio-opt-listening = Listening to the last 12 seconds…
radio-opt-heard = Heard on the radio
radio-opt-result = Heard at { $time } on { $station }
radio-opt-held = Rewinds as far as { $time } ({ $length } held of 3 hours)
radio-opt-held-short = { $length } held
radio-opt-live = Live
radio-opt-live-at = Live at { $time }
radio-opt-behind = { $time } behind live
radio-opt-behind-at = { $time } behind live, aired at { $at }
radio-opt-your-stations = Your stations
radio-opt-search-hint = Search 50,000 stations
radio-opt-add-stream = Add a stream
radio-opt-find-more = Find stations
radio-opt-found = Stations found
radio-opt-not-held = Not recorded yet
radio-opt-save = Save station
radio-opt-hours = { $h } h { $m } min
radio-opt-minutes = { $m } min
radio-opt-pick = Pick a station to start listening. You can rewind up to three hours once it's on.
