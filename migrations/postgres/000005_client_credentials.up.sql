-- OAuth2 client credentials of the B2B clients (ADR 0011, item 8). Only an Argon2id hash
-- (PHC string) is stored; a separate table lets a secret be rotated without touching the
-- client's commercial settings.
BEGIN;

CREATE TABLE client_credentials (
    client_id    uuid        PRIMARY KEY REFERENCES clients (id) ON DELETE CASCADE,
    secret_hash  text        NOT NULL CHECK (secret_hash LIKE '$argon2id$%'),
    created_at   timestamptz NOT NULL DEFAULT now(),
    rotated_at   timestamptz
);

COMMENT ON COLUMN client_credentials.secret_hash IS 'Argon2id PHC string of the client secret; the secret itself is never stored.';

COMMIT;
