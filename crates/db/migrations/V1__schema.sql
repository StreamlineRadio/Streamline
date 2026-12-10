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
);

CREATE TABLE library_folders (
    path TEXT PRIMARY KEY NOT NULL,
    added_at INTEGER NOT NULL
);

CREATE TABLE layouts (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    is_active INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE UNIQUE INDEX layouts_single_active ON layouts (is_active) WHERE is_active = 1;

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

CREATE INDEX module_instances_layout_id ON module_instances (layout_id);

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
);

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
