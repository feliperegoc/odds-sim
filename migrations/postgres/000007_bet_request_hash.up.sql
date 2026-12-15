-- Hash of the bet request, so a resent bet_id with a different body is told apart from a
-- retry (ADR 0012, item 1). Rows written before this migration keep an empty hash.
BEGIN;

ALTER TABLE bets ADD COLUMN request_hash bytea NOT NULL DEFAULT '\x'::bytea;
ALTER TABLE bets ALTER COLUMN request_hash DROP DEFAULT;

COMMIT;
