-- The database of an app whose schema is at version 5: what the migrations V1 to V5 leave, with
-- the history that refinery keeps, so the app migrates it from V6 on. A test of streamline-db
-- checks that it is what `open_at_version(path, 5)` makes. A test that needs the profile of an
-- older app starts from this file: the database of the app as it is now can't be put back to an
-- older version, because every migration after that version would run again on it.
CREATE TABLE encoder_configs (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    type TEXT NOT NULL,
    format TEXT NOT NULL,
    bitrate_kbps INTEGER NOT NULL DEFAULT 128,
    sample_rate INTEGER NOT NULL DEFAULT 48000,
    channels INTEGER NOT NULL DEFAULT 2,
    host TEXT,
    port INTEGER,
    mount TEXT,
    username TEXT,
    password_ref TEXT,
    public_listing INTEGER NOT NULL DEFAULT 0,
    stream_name TEXT,
    description TEXT,
    genre TEXT,
    url TEXT,
    path_template TEXT,
    rotate_every_minutes INTEGER,
    auto_start INTEGER NOT NULL DEFAULT 0,
    last_started_at INTEGER
, tls INTEGER NOT NULL DEFAULT 0);
CREATE TABLE folder_entries (
    -- AUTOINCREMENT, so an id is never used again after its entry is gone.
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    folder_id TEXT NOT NULL REFERENCES folders (id) ON DELETE CASCADE,
    -- A file that changed on disk gets a new song id, and its entries follow.
    song_id TEXT NOT NULL REFERENCES songs (id) ON UPDATE CASCADE ON DELETE CASCADE,
    -- From 0 without gaps. Not unique: a shift passes through doubles.
    position INTEGER NOT NULL
);
CREATE TABLE folders (
    id TEXT PRIMARY KEY NOT NULL,
    parent_id TEXT REFERENCES folders (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    -- The name composed (NFC) and in lower case, made in Rust: SQLite only lower-cases ASCII.
    name_key TEXT NOT NULL,
    created_at INTEGER NOT NULL
, position INTEGER NOT NULL DEFAULT 0);
INSERT INTO "folders" VALUES('all-media',NULL,'All media','all media',1798093572000,0);
CREATE TABLE layouts (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    is_active INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE module_instances (
    id TEXT PRIMARY KEY NOT NULL,
    layout_id TEXT NOT NULL REFERENCES layouts (id) ON DELETE CASCADE,
    module_id TEXT NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    x REAL NOT NULL DEFAULT 100,
    y REAL NOT NULL DEFAULT 100,
    width REAL NOT NULL DEFAULT 400,
    height REAL NOT NULL DEFAULT 300,
    z_index INTEGER NOT NULL DEFAULT 1,
    minimized INTEGER NOT NULL DEFAULT 0,
    settings_json TEXT NOT NULL DEFAULT '{}'
);
CREATE TABLE pending_import_folders (
    import_id INTEGER NOT NULL REFERENCES pending_imports (id) ON DELETE CASCADE,
    disk_path TEXT NOT NULL,
    -- NULL: the folder was deleted meanwhile.
    folder_id TEXT REFERENCES folders (id) ON DELETE SET NULL,
    PRIMARY KEY (import_id, disk_path)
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
CREATE TABLE refinery_schema_history(
             version int4 PRIMARY KEY,
             name VARCHAR(255),
             applied_on VARCHAR(255),
             checksum VARCHAR(255));
INSERT INTO "refinery_schema_history" VALUES(1,'schema','2026-12-24T06:26:12.064071452Z','15789455906022660314');
INSERT INTO "refinery_schema_history" VALUES(2,'analysis','2026-12-24T06:26:12.064083563Z','11250030793642087909');
INSERT INTO "refinery_schema_history" VALUES(3,'encoder_tls','2026-12-24T06:26:12.064085223Z','16186945078654302212');
INSERT INTO "refinery_schema_history" VALUES(4,'folders','2026-12-24T06:26:12.064086595Z','184019474797232451');
INSERT INTO "refinery_schema_history" VALUES(5,'folder_order','2026-12-24T06:26:12.064087994Z','11243266999390227252');
CREATE TABLE secrets (
    ref TEXT PRIMARY KEY NOT NULL,
    encrypted_blob BLOB NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE settings (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);
CREATE TABLE songs (
    id TEXT PRIMARY KEY NOT NULL,
    path TEXT NOT NULL UNIQUE,
    file_size INTEGER NOT NULL,
    file_mtime INTEGER NOT NULL,
    title TEXT,
    artist TEXT,
    album TEXT,
    duration_sec REAL,
    sample_rate INTEGER,
    channels INTEGER,
    bitrate_kbps INTEGER,
    codec TEXT,
    added_at INTEGER NOT NULL,
    last_played_at INTEGER,
    play_count INTEGER NOT NULL DEFAULT 0,
    missing INTEGER NOT NULL DEFAULT 0
, peaks_key TEXT, loudness_lufs REAL, true_peak_dbtp REAL, cue_in_ms INTEGER, cue_out_ms INTEGER, analyzed_at INTEGER);
CREATE UNIQUE INDEX layouts_single_active ON layouts (is_active) WHERE is_active = 1;
CREATE INDEX module_instances_layout_id ON module_instances (layout_id);
CREATE UNIQUE INDEX folders_sibling_names ON folders (ifnull(parent_id, ''), name_key);
CREATE INDEX folders_parent_id ON folders (parent_id);
CREATE INDEX folder_entries_folder_position ON folder_entries (folder_id, position);
CREATE INDEX folder_entries_song_id ON folder_entries (song_id);
CREATE UNIQUE INDEX folder_entries_all_media_song ON folder_entries (song_id)
    WHERE folder_id = 'all-media';
CREATE INDEX pending_import_paths_import_id ON pending_import_paths (import_id);
CREATE INDEX pending_import_folders_folder_id ON pending_import_folders (folder_id);
