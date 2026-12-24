-- What a module keeps for itself, by module id and key. It has no foreign key to `plugins`: the
-- built-in modules have no row there, and what a module kept can outlive its uninstall.
CREATE TABLE module_storage (
    module_id TEXT NOT NULL,
    key TEXT NOT NULL,
    value BLOB NOT NULL,
    PRIMARY KEY (module_id, key)
);
