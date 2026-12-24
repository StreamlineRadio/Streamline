-- A stored password belongs to the server it was saved for and goes to no other one. A row is one
-- stored password: `encrypted_blob` holds it, or is NULL when the keychain does.
ALTER TABLE secrets RENAME TO secrets_without_server;

CREATE TABLE secrets (
    ref TEXT PRIMARY KEY NOT NULL,
    encrypted_blob BLOB,
    host TEXT NOT NULL,
    port INTEGER NOT NULL,
    tls INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

-- The passwords from before this belong to the server their encoder has now. Which encoders have
-- one in the keychain isn't known here, so every encoder without a blob gets a row for it. Reading
-- a password that isn't there finds nothing, as before.
INSERT OR IGNORE INTO secrets (ref, encrypted_blob, host, port, tls, created_at, updated_at)
SELECT
    encoder.password_ref,
    old.encrypted_blob,
    encoder.host,
    encoder.port,
    encoder.tls,
    ifnull(old.created_at, unixepoch() * 1000),
    ifnull(old.updated_at, unixepoch() * 1000)
FROM encoder_configs AS encoder
LEFT JOIN secrets_without_server AS old ON old.ref = encoder.password_ref
WHERE encoder.password_ref IS NOT NULL AND encoder.host IS NOT NULL AND encoder.port IS NOT NULL
ORDER BY encoder.rowid;

DROP TABLE secrets_without_server;
