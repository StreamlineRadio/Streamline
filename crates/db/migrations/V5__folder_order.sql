-- The order of the folders in the tree, per level, as the user gave it. A new folder gets the
-- number after the last one of its level. Only the order counts: a number may be missing.
ALTER TABLE folders ADD COLUMN position INTEGER NOT NULL DEFAULT 0;

-- Existing folders start in the order the tree listed them in: by name, numbers by value. The
-- collation is made in Rust (see migrate.rs), because SQLite has no such order itself.
UPDATE folders SET position = ranked.position
FROM (
    SELECT id, ROW_NUMBER() OVER (
        PARTITION BY ifnull(parent_id, '') ORDER BY name COLLATE folder_name, id
    ) - 1 AS position
    FROM folders WHERE id != 'all-media'
) AS ranked
WHERE folders.id = ranked.id;
