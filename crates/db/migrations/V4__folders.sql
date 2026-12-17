DROP TABLE library_folders;

CREATE TABLE folders (
    id TEXT PRIMARY KEY NOT NULL,
    parent_id TEXT REFERENCES folders (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    -- The name composed (NFC) and in lower case, made in Rust: SQLite only lower-cases ASCII.
    name_key TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

-- NULL parents count as distinct in a unique index, so the top level needs ifnull.
CREATE UNIQUE INDEX folders_sibling_names ON folders (ifnull(parent_id, ''), name_key);
CREATE INDEX folders_parent_id ON folders (parent_id);

-- The fixed list with every item. It is never listed in the tree, and can't be renamed, moved
-- or deleted.
INSERT INTO folders (id, parent_id, name, name_key, created_at)
VALUES ('all-media', NULL, 'All media', 'all media', CAST(strftime('%s', 'now') AS INTEGER) * 1000);

CREATE TABLE folder_entries (
    -- AUTOINCREMENT, so an id is never used again after its entry is gone.
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    folder_id TEXT NOT NULL REFERENCES folders (id) ON DELETE CASCADE,
    -- A file that changed on disk gets a new song id, and its entries follow.
    song_id TEXT NOT NULL REFERENCES songs (id) ON UPDATE CASCADE ON DELETE CASCADE,
    -- From 0 without gaps. Not unique: a shift passes through doubles.
    position INTEGER NOT NULL
);

CREATE INDEX folder_entries_folder_position ON folder_entries (folder_id, position);
CREATE INDEX folder_entries_song_id ON folder_entries (song_id);
CREATE UNIQUE INDEX folder_entries_all_media_song ON folder_entries (song_id)
    WHERE folder_id = 'all-media';

CREATE TABLE pending_imports (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    target_folder_id TEXT NOT NULL REFERENCES folders (id) ON DELETE CASCADE,
    keep_subfolders INTEGER NOT NULL DEFAULT 0,
    -- The last file path that was added.
    done_through TEXT,
    -- The spot: the item below the line, and the last item this import added. Each becomes
    -- NULL when its entry goes.
    before_entry_id INTEGER REFERENCES folder_entries (id) ON DELETE SET NULL,
    last_entry_id INTEGER REFERENCES folder_entries (id) ON DELETE SET NULL
);

CREATE TABLE pending_import_paths (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    import_id INTEGER NOT NULL REFERENCES pending_imports (id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    -- The choice for a picked folder that clashes: a new name, or merging.
    folder_name TEXT,
    merge INTEGER NOT NULL DEFAULT 0,
    CHECK (merge = 0 OR folder_name IS NULL)
);

CREATE INDEX pending_import_paths_import_id ON pending_import_paths (import_id);

CREATE TABLE pending_import_folders (
    import_id INTEGER NOT NULL REFERENCES pending_imports (id) ON DELETE CASCADE,
    disk_path TEXT NOT NULL,
    -- NULL: the folder was deleted meanwhile.
    folder_id TEXT REFERENCES folders (id) ON DELETE SET NULL,
    PRIMARY KEY (import_id, disk_path)
);

CREATE INDEX pending_import_folders_folder_id ON pending_import_folders (folder_id);
