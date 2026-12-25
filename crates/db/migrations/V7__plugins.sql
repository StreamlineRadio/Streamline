-- The plugins that are installed. A plugin has one version installed at a time: an update replaces
-- its row. Built-in modules are not in here.
CREATE TABLE plugins (
    module_id TEXT PRIMARY KEY NOT NULL,
    version TEXT NOT NULL,
    -- The SHA-256 of the package, in lowercase hex digits. It names the folder the package is
    -- unpacked in.
    sha256 TEXT NOT NULL,
    -- The name of the copy of the package in the plugins folder.
    package_file TEXT NOT NULL,
    -- Where it came from: 'file' for a package the user opened, 'drop-in' for one found in the
    -- drop-in folder.
    source TEXT NOT NULL,
    installed_at INTEGER NOT NULL
);
