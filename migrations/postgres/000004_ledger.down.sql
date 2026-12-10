BEGIN;
DROP TABLE IF EXISTS ledger_entries;
DROP FUNCTION IF EXISTS ledger_entries_check_balanced();
DROP FUNCTION IF EXISTS ledger_entries_reject_mutation();
DROP TYPE IF EXISTS ledger_entry_kind;
DROP TYPE IF EXISTS ledger_account;
COMMIT;
