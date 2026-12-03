# Playlist suggestions for liked songs.
suggest-to-sort = To sort
suggest-add-song = Add “{ $song }” to
suggest-not-now = Not now
suggest-added = Added
suggest-targets = Sort liked songs into
suggest-targets-note = Liked songs are matched to these playlists by what's in them. A few words about one (“late-night, slow, warm”) help too.
suggest-targets-empty = Pick playlists to sort liked songs into. When you like a song, the ones it fits are suggested, and nothing is added until you choose.
suggest-add-target = Add a playlist
suggest-use-for = Sort liked songs into this
suggest-stop-using = Stop sorting into this
suggest-learning = Reading its songs…
suggest-read-failed = Couldn't read its songs
suggest-learned = { $count ->
    [one] Learned from 1 song
   *[other] Learned from { $count } songs
}
suggest-describe-hint = Describe it, e.g. late-night, slow, warm
suggest-include-older = Include older likes
suggest-include-older-desc = Also list songs liked before suggestions were turned on.
suggest-nothing-to-sort = Every liked song is sorted. New likes show here until they're in one of your playlists.
suggest-no-match = No playlist fits it well yet
suggest-dismiss = Don't sort this song
# The first reason starts the line; the others follow it as fragments.
suggest-reasons-two = { $first }, { $second }
suggest-reasons-three = { $first }, { $second }, { $third }
suggest-reason-artist = { $count ->
    [one] { $position ->
        [first] A song by { $artist }
       *[next] a song by { $artist }
    }
   *[other] { $count } songs by { $artist }
}
suggest-reason-album = { $count ->
    [one] { $position ->
        [first] A song from its album
       *[next] a song from its album
    }
   *[other] { $count } songs from its album
}
suggest-reason-tempo = { $position ->
    [first] Similar tempo (~{ $bpm } BPM)
   *[next] similar tempo (~{ $bpm } BPM)
}
suggest-reason-key = { $position ->
    [first] Key fits ({ $key })
   *[next] key fits ({ $key })
}
suggest-reason-era = { $position ->
    [first] Same years ({ $from }–{ $to })
   *[next] same years ({ $from }–{ $to })
}
suggest-reason-words = { $position ->
    [first] Fits “{ $word }”
   *[next] fits “{ $word }”
}
