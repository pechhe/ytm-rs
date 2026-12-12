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
smart-add-group = + Add group
smart-group-all = All of
smart-group-any = Any of
smart-not = Not
smart-not-hint = Match the songs this doesn't
smart-cycle = Can't save: { $path } would include itself.
smart-limit = Limit to
smart-limit-songs = Songs
smart-limit-minutes = Minutes
smart-per-artist = Per artist
smart-refresh-live = Live updating
smart-refresh-daily = New each day
smart-sort-shuffle = Shuffle (new each day)
smart-any-playlist = Any of my playlists
smart-playlist-hint = Your YouTube Music playlists are listed once you've opened them here.
smart-recent-in-last = in the last
smart-stars = stars
smart-source-spotify = Spotify
smart-source-upload = My uploads
smart-source-radio = Radio
smart-origin-any = Any
smart-period-day = day
smart-period-week = week
smart-period-month = month
smart-period-year = year
smart-sort-by = Sort by:
smart-save = Save
smart-save-error = Couldn’t save this smart playlist.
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
smart-rotating-mirror = Mirror to YouTube Music
smart-rotating-mirror-desc = Replaces the YouTube Music copy’s songs every day.
smart-rotating-mirror-error = Couldn’t save the YouTube Music mirror setting.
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
smart-sound-low = Low
smart-sound-medium = Medium
smart-sound-high = High
smart-bass-low = Light
smart-bass-medium = Medium
smart-bass-high = Heavy
smart-sound-hint = From the song's sound, once it's been analyzed for DJ mixing. Songs not yet analyzed don't match.
smart-field-liked-date = Date Liked
smart-field-loved-date = Date Loved
smart-field-like-level = Like Level
smart-field-play-count = Play Count
smart-field-skip-count = Skip Count
smart-field-skip-rate = Skip Rate
smart-field-recent-plays = Recent Plays
smart-field-first-played = First Played
smart-field-playlist = Playlist
smart-field-source = Source
smart-field-album-rating = Album Rating
smart-field-last-played = Last Played
smart-field-title = Title
smart-field-artist = Artist
smart-field-album = Album
smart-field-duration-secs = Duration (sec)
smart-field-release-year = Release Year
smart-field-bpm = BPM
smart-field-musical-key = Musical Key
smart-field-energy = Energy
smart-field-bass = Bass
smart-field-is-upload = Uploaded Track
smart-op-in-last-days = in the last
smart-op-not-in-last-days = not in the last
smart-op-in-this = in this
smart-op-is-in = is in
smart-op-is-not-in = is not in
smart-op-is-from = is from
smart-op-is-not-from = is not from
smart-op-is-rated = is rated
smart-op-is-not-rated = isn't rated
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

grab-title = Grab from Web
grab-subtitle = Download Bandcamp, YouTube, or SoundCloud tracks and albums as 320 kbps tagged MP3s (with Bandcamp or Discogs artwork) and upload them straight into Peach Music.
grab-url-hint = Paste a Bandcamp, YouTube, or SoundCloud link…
grab-url-action = Grab URL
grab-this-page = Grab This Page
grab-cancel = Cancel
grab-save-local = Save MP3 copies locally
grab-auto-upload = Auto-upload to Peach Music
grab-folder-title = Local Grab folder
grab-folder-choose = Choose folder…
grab-folder-open = Open folder
grab-import-all = Import Grab folder
grab-import-cancel = Cancel import
grab-discogs-token = Discogs token (optional)
grab-discogs-token-hint = Only needed if Discogs blocks artwork downloads
grab-tray-this-page = Grab This Page
grab-tray-grabbing = Grabbing…
grab-tray-grabbing-target = Grabbing { $target }
grab-tray-starting = Starting…
grab-tray-cancel = Cancel Grab
grab-tray-open-folder = Open Grab Folder
grab-tray-show-file = Show { $name }
grab-tray-show-tracks = Show { $count } Tracks
grab-tray-show-error = Show Last Grab Error…

folder-new = New folder
folder-name-hint = Folder name…
folder-delete = Delete folder
folder-move-to = Move to folder
folder-remove-from = Remove from folder

dj-mixing = DJ mixing
dj-tip-on = Turn on DJ mixing for this session
dj-tip-on-playlist = Turn DJ mixing back on (off for this session)
dj-tip-off = Turn off DJ mixing (on for this session)
dj-tip-off-playlist = Turn off DJ mixing for this session (on for this playlist)
dj-mix-now = Mix now
dj-mix-now-tip = Mix into the next song at the next point that suits them both. Shift-click to skip straight to it.
dj-mix-now-cancel-tip = Waiting for the right point in this song. Click to call it off.
dj-mix-now-mixing-tip = Mixing into the next song
dj-mix-mark = Where the next song mixes in
dj-mix-mark-at = Mixes at { $time }
dj-mix-mark-hint = Mixes at { $time } · drag to move
dj-mix-mark-moved = Mixes at { $time } · double-click to put back
dj-mix-now-analyzing = Still analyzing these songs. Try again in a moment.
dj-playlist-switch = DJ mix
dj-playlist-mix = DJ mix this playlist
dj-playlist-switch-tip = Mix songs into each other whenever this playlist plays
dj-edit-transition = Edit transition
dj-close-transition = Close Edit transition
dj-save = Save
dj-saved = Transition saved
dj-nothing-next = Nothing plays after this song.
dj-analyzing = Analyzing the songs…
dj-analysis-failed = Couldn't analyze one of these songs.
dj-bpm = { $bpm } BPM
dj-bars = { $bars } bars
dj-length = Transition length
dj-preview = Preview the transition
dj-preview-stop = Stop the preview
dj-preview-failed = Couldn't prepare the preview
dj-presets = Presets
dj-preset-auto = Auto
dj-preset-fade = Fade
dj-preset-rise = Rise
dj-preset-blend = Blend
dj-preset-wave = Wave
dj-preset-cut = Cut
dj-preset-custom = Custom
dj-preset-layer = Layer
dj-preset-echo = Echo
dj-preset-roll = Roll
dj-volume = Volume
dj-volume-overlap = Overlap
dj-volume-fade = Fade out, fade in
dj-volume-cut = Cut
dj-volume-echo = Echo out
dj-eq = EQ
dj-eq-bass-swap = Bass swap
dj-eq-center-bass-swap = Center bass swap
dj-eq-layered = Highs, mids, then bass
dj-eq-bass-drop = Bass drop
dj-filter = Filter
dj-filter-low-pass-out = Low-pass out
dj-filter-high-pass-in = High-pass in
dj-filter-both = Low-pass out, high-pass in
dj-filter-high-pass-out = High-pass out
dj-fx = Effect
dj-fx-echo-throw = Echo throw
dj-fx-roll = Loop roll
dj-none = None
dj-beatmatch = Beatmatching
dj-beatmatch-far = The tempos are too far apart to match
dj-grid-uncertain = The beat grid is uncertain for one of these songs, so the kicks may drift.
dj-order-queue = Reorder queue for mixing
dj-order-queue-tip = Puts what's to come in an order that flows by key and tempo
dj-queue-reordered = Queue reordered for smooth BPM & harmonic DJ transitions
smart-ios-sync = Cross-device sync (Mac & iOS)
smart-ios-sync-desc = Export or merge Smart Playlists, folders, liked dates, and DJ analysis via iCloud Drive
smart-sync-export = Export snapshot
smart-sync-import = Import snapshot
smart-sync-exported = Exported sync snapshot
smart-sync-imported = Merged { $count } tracks from sync snapshot

## Radio
radio-title = Radio
radio-connecting = Connecting…
radio-reconnecting = The stream dropped. Reconnecting…
radio-failed = Couldn't play this station: { $why }
radio-stop = Stop
radio-pause = Pause
radio-back-30 = Back 30 s
radio-go-live = Go live
radio-capturing = Listening for each new song
radio-shazam-busy = Shazam asked us to wait. Trying again shortly.
radio-shazam-offline = Can't reach Shazam.
radio-shazam-no-answer = Shazam didn't answer.
radio-captured-none = Nothing captured yet. Play a station and turn on What's this song?
radio-unsure-match = closest YouTube Music match
radio-remove = Remove
radio-like = Like
radio-liked = Added to your liked songs
radio-play-song = Play song
radio-search-song = Search
radio-go-back = Go back
radio-find = Find stations
radio-find-button = Search
radio-find-none = No stations found.
radio-find-failed = Couldn't search for stations: { $why }
radio-add-url = Add a stream address
radio-add-name = Name
radio-add = Add

## Radio views

comet-retro = Retro
comet-plain = Plain
comet-look = Choose your look
comet-startup = Play a sound on startup
comet-preview = Preview sound
comet-search = Search
comet-liked = Liked Music
radio-view-on-air = Live
radio-view-catch-up = Catch up
radio-all = All
radio-latest = Latest episodes
radio-view-nts = NTS
radio-add-url-hint = https://…/stream
radio-whats-this = What's this song?
radio-whats-this-tip = Identify each song as it comes on
radio-identifying = Identifying songs
radio-listening = Listening to the last 12 seconds…
radio-heard = Heard on the radio
radio-held = Rewinds as far as { $time } ({ $length } held of 3 hours)
radio-held-short = { $length } held
radio-live = Live
radio-behind-short = { $time } behind
radio-behind-at = { $time } behind live, aired at { $at }
radio-your-stations = Your stations
radio-search-hint = Search 50,000 stations
radio-not-held = Not recorded yet
radio-save = Save station
radio-hours = { $h } h { $m } min
radio-minutes = { $m } min
radio-seconds = { $s } s
radio-pick = Pick a station to start listening. You can rewind up to three hours once it's on.

## NTS, under Radio

nts-mixtapes = Infinite Mixtapes
nts-mixtapes-about = NTS's non-stop themed streams. Rewind them and ask what's playing, as with any station.
nts-episodes = Episodes
nts-search-hint = Search NTS episodes
nts-recent = Recently added
# The words searched for, as the chip showing that search.
nts-searched = “{ $query }”
nts-genres = Genres
nts-moods = Moods
nts-none = No episodes found.
nts-offline = Can't reach NTS right now.
nts-more = Show more
# When an episode aired, as "Dec 4, 2026". $month is radio-month-short's, $day the day of
# the month and $year the year.
nts-aired-date = { $month } { $day }, { $year }
# Back from an episode to NTS's mixtapes and episodes.
nts-back = NTS
nts-make-playlist = Make playlist
nts-make-playlist-tip = Find these songs on YouTube Music and save them as a private playlist
nts-listen = Listen to the mix
# { $place } is SoundCloud, Mixcloud or NTS.
nts-listen-on = Opens the mix on { $place } in your browser
nts-tracklist = Tracklist
nts-tracks = { $count ->
    [one] { $count } track
   *[other] { $count } tracks
}
nts-no-tracklist = NTS has no tracklist for this episode.

## Radio shows

radio-show-with = { $show } with { $hosts }
radio-show-hosts = with { $hosts }
radio-show-hours = { $from }–{ $to }
radio-show-until = until { $time }
radio-show-next = Next: { $show } at { $time }
radio-show-start = Start of this show
radio-show-start-tip = Go back to the start of { $show }
radio-show-held-tip = Go back as far as the tape holds of { $show }
radio-schedule = Today on { $station }
radio-schedule-tomorrow = Tomorrow on { $station }
radio-tomorrow = Tomorrow

## Following radio shows

radio-follow = Follow
radio-following = Following
radio-follow-tip = Get a notification when { $show } is on
radio-unfollow-tip = Stop notifications for { $show }
radio-following-title = Following
radio-following-next = Next: { $when } on { $station }
# When a followed show is next on, in "Next: …": its day, date and time. $weekday is
# radio-weekday-short's, $month radio-month-short's, $day the day of the month and $time
# the time, as 18:30.
radio-following-when = { $weekday } { $day } { $month }, { $time }
# A day of the week, short. $weekday is one of mon, tue, wed, thu, fri, sat, sun.
radio-weekday-short = { $weekday ->
        [mon] Mon
        [tue] Tue
        [wed] Wed
        [thu] Thu
        [fri] Fri
        [sat] Sat
       *[sun] Sun
    }
# A month, short. $month is one of jan, feb, mar, apr, may, jun, jul, aug, sep, oct, nov, dec.
radio-month-short = { $month ->
        [jan] Jan
        [feb] Feb
        [mar] Mar
        [apr] Apr
        [may] May
        [jun] Jun
        [jul] Jul
        [aug] Aug
        [sep] Sep
        [oct] Oct
        [nov] Nov
       *[dec] Dec
    }
radio-following-now = On now on { $station }
radio-following-looking = Looking for its next airing
radio-following-not-soon = Not on in the next two weeks
radio-following-heads-up = Also notify me 5 minutes before
radio-following-denied = Notifications are off for { $app }. Turn them on in System Settings › Notifications.
radio-following-unavailable = Notifications only work in the installed app.
radio-alert-on = { $show } is on { $station } now
radio-alert-soon = { $show } starts on { $station } in 5 minutes

## Listen Later
listen-later-title = Listen Later
listen-later-nav-count = Listen Later ({ $count })
listen-later-save = Save to Listen Later
listen-later-save-again = Save to Listen Later again
listen-later-saved-pill = In Listen Later
listen-later-remove-short = Remove from Listen Later
listen-later-remove = Remove from Listen Later
listen-later-save-current = Save current song to Listen Later
listen-later-added = Saved "{ $title }" to Listen Later
listen-later-moved-back = Moved "{ $title }" back to Listen Later
listen-later-already-saved = "{ $title }" is already in Listen Later
listen-later-added-many = Saved { $count } songs to Listen Later
listen-later-already-saved-many = Already in Listen Later
listen-later-removed = Removed from Listen Later
listen-later-marked-listened = Marked as listened
listen-later-marked-unlistened = Moved back to To Listen
listen-later-cleared = Cleared { $count } listened items
listen-later-mark-listened = Mark as listened
listen-later-mark-unlistened = Move back to To Listen
listen-later-clear-listened = Clear listened
listen-later-empty-sub = Songs and albums you want to listen to later
listen-later-empty-title = Nothing in Listen Later yet
listen-later-empty-hint = Use "Save to Listen Later" from any song or album menu, or drag a song onto Listen Later in the sidebar.
listen-later-caught-up = You're all caught up! Everything saved so far is in Listened below.
listen-later-summary-open = { $count } to listen
listen-later-summary = { $open } to listen · { $listened } listened
listen-later-listened-heading = Listened ({ $count })
listen-later-filter-all = All
listen-later-album-badge = Album
listen-later-album-tracks = { $count } tracks
listen-later-album-progress = { $heard } / { $total } listened
listen-later-album-done = { $count } tracks · Listened
listen-later-resume-album = Continue album
listen-later-play-from-start = Play from beginning
listen-later-show-tracks = Show tracks
listen-later-hide-tracks = Hide tracks

# Track display metadata overrides & canonical album versions
track-edit-info = Edit song info…
track-edit-info-title = Edit song info
track-edit-info-field-title = Title
track-edit-info-field-artist = Artist
track-edit-info-field-album = Album
track-edit-info-original = Original on YouTube Music: { $raw }
track-edit-info-reset = Reset to original
track-edit-info-saved = Updated song info
track-edit-info-cleared = Restored original song info
track-find-album-version = Find album version
track-find-album-searching = Looking for album version…
track-find-album-found = Playing album version ({ $album })
track-find-album-none = No official album version found — keeping original

# Unified Home (Your Music + Discover)
home-your-music = Your Music
home-discover = Discover
home-jump-back-in = Jump back in
home-forgotten-favorites = Forgotten favorites
home-recent-uploads = Recent uploads & grabs
home-play-album = Play album

# Record labels search & label pages
labels-section-title = Record labels
labels-badge = Record label
labels-catalogue = Releases
labels-tab = Labels
labels-more = Load more releases
labels-filter = Title, artist, year or catalog number
labels-none = No matching releases.
labels-follow-hint = Search for a record label and choose Follow label to save it here.
labels-failed = Couldn’t load releases. Try again.
labels-oldest = Oldest
labels-search-ytm = Search on YouTube Music
labels-empty = No releases found for this label.
labels-opening-release = Opening release on YouTube Music…
labels-follow = Follow label
labels-following = Following

# Radio Following hub, BBC Radio 6 Music, and in-app on-demand episode streaming
radio-view-following = Following
radio-view-bbc6 = BBC 6 Music
radio-following-hub-about = All your followed shows across NTS, BBC Radio 6 Music, and other stations — with upcoming live airings and catch-up episodes.
radio-following-hub-empty = Follow a show in Live or Catch up to see it here.
radio-browse-nts-episodes = Browse NTS episodes
radio-bbc6-about = Recent BBC Radio 6 Music broadcasts from the last 10 days, ready to stream in Peach Music or follow.
radio-bbc6-search-hint = Search 6 Music shows and presenters…
radio-bbc6-loading = Loading BBC Radio 6 Music shows…
radio-bbc6-refresh = Refresh
radio-play-in-app = Play in Peach Music
radio-open-browser = Open in browser
radio-ondemand-loading = Loading stream for { $title }…
