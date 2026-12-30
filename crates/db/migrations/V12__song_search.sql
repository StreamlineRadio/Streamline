-- Every three characters in a row of the text of a song, so a search for a part of a word doesn't
-- read every song. It takes some letters for one another that a search tells apart, so it only says
-- which songs can match. It keeps no text and no places in the text: the songs table has those.
CREATE VIRTUAL TABLE song_search USING fts5(
    title,
    artist,
    album,
    path,
    content='songs',
    tokenize='trigram',
    detail=none,
    columnsize=0
);

INSERT INTO song_search (song_search) VALUES ('rebuild');

-- These keep it the same as the songs, whoever writes them. Only an INSERT OR REPLACE would go
-- around them: SQLite runs no delete trigger for the row that it replaces.
CREATE TRIGGER songs_insert_search AFTER INSERT ON songs BEGIN
    INSERT INTO song_search (rowid, title, artist, album, path)
    VALUES (new.rowid, new.title, new.artist, new.album, new.path);
END;

CREATE TRIGGER songs_delete_search AFTER DELETE ON songs BEGIN
    INSERT INTO song_search (song_search, rowid, title, artist, album, path)
    VALUES ('delete', old.rowid, old.title, old.artist, old.album, old.path);
END;

CREATE TRIGGER songs_update_search AFTER UPDATE ON songs
WHEN (old.title, old.artist, old.album, old.path)
    IS NOT (new.title, new.artist, new.album, new.path)
BEGIN
    INSERT INTO song_search (song_search, rowid, title, artist, album, path)
    VALUES ('delete', old.rowid, old.title, old.artist, old.album, old.path);
    INSERT INTO song_search (rowid, title, artist, album, path)
    VALUES (new.rowid, new.title, new.artist, new.album, new.path);
END;
