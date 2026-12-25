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
--
-- A ref is in lower case, as the keychain of Windows ignores the case of a name. The app only made
-- ids in lower case. When the ids of two encoders differ only in case, nobody knows whose password
-- that keychain has, so neither gets a row and the user is asked for it. An encoder that names the
-- password of another one has no say in where that goes.
INSERT INTO secrets (ref, encrypted_blob, host, port, tls, created_at, updated_at)
SELECT
    lower(encoder.password_ref),
    old.encrypted_blob,
    encoder.host,
    encoder.port,
    encoder.tls,
    ifnull(old.created_at, unixepoch() * 1000),
    ifnull(old.updated_at, unixepoch() * 1000)
FROM encoder_configs AS encoder
LEFT JOIN secrets_without_server AS old ON old.ref = encoder.password_ref
WHERE
    encoder.password_ref = 'encoder:' || encoder.id
    AND encoder.host IS NOT NULL
    AND encoder.port IS NOT NULL
    AND NOT EXISTS (
        SELECT 1 FROM encoder_configs AS other
        WHERE other.id <> encoder.id AND lower(other.id) = lower(encoder.id)
    );

DROP TABLE secrets_without_server;
