album-lists-heading = Album lists
album-list-kind = Album list
album-list-smart-kind = Smart album list
album-list-new = New album list
album-list-new-smart = New smart album list
album-list-default-name = Album list { $count }
album-list-smart-default-name = Smart album list
album-list-card = Album list • { $count ->
    [one] 1 album
   *[other] { $count } albums
}
album-list-smart-card = Smart album list • { $count ->
    [one] 1 album
   *[other] { $count } albums
}
album-list-count = { $count ->
    [one] 1 album
   *[other] { $count } albums
}
album-list-sections = { $count ->
    [one] 1 period
   *[other] { $count } periods
}
album-list-section = { $name } · { $count }
album-list-gone = This album list was deleted.
album-list-empty = No albums yet. Use Add albums to pick some from your library.
album-list-no-matches = No saved albums match these rules yet.
album-list-add-albums = Add albums
album-list-add-to = Add to album list
album-list-added = Added to { $name }
album-list-already-in = Already in { $name }
album-list-rename = Rename
album-list-move-up = Move up
album-list-move-down = Move down
album-list-remove = Remove from this list
album-list-save-error = Couldn’t save this album list.
album-list-pick = Add albums
album-list-pick-find = Find by title or artist
album-list-pick-none = No more saved albums to add.
album-list-pick-add = { $count ->
    [0] Add
    [one] Add 1 album
   *[other] Add { $count } albums
}
album-list-liked-songs = { $count } liked
album-list-limit = Limit to
album-list-songs = songs
album-list-series = One section per period
album-list-series-desc = Groups the albums by when they were saved or first liked: a season, a year, or any stretch you like.
album-list-series-makes = { $count ->
    [one] 1 period
   *[other] { $count } periods
}: { $names }
album-list-matches = { $count ->
    [one] Matches 1 album
   *[other] Matches { $count } albums
}
album-list-period-season = season
album-list-genre-hint = house
album-list-genres-hint = jazz, soul, funk
album-field-stars = Album stars
album-field-saved-date = Date saved
album-field-liked-songs = Liked songs on it
album-field-first-liked = First song liked
album-field-genre = Genre
album-op-before-year = before
album-op-after-year = after
album-op-any-genre = is any of
