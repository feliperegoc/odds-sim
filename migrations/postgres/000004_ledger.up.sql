-- Immutable double-entry ledger. Every transaction must sum to zero per currency.
BEGIN;

CREATE TYPE ledger_account AS ENUM ('BETTOR_WALLET', 'OPEN_STAKES', 'HOUSE');

CREATE TYPE ledger_entry_kind AS ENUM ('DEPOSIT', 'BET_PLACED', 'BET_WON', 'BET_LOST', 'BET_REFUNDED');

CREATE TABLE ledger_entries (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    transaction_id  uuid              NOT NULL,
    client_id       uuid              NOT NULL REFERENCES clients (id),
    account         ledger_account    NOT NULL,
    bettor_id       uuid              REFERENCES bettors (id),
    bet_id          uuid              REFERENCES bets (id),
    kind            ledger_entry_kind NOT NULL,
    amount_minor    bigint            NOT NULL CHECK (amount_minor <> 0),
    currency        char(3)           NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
    created_at      timestamptz       NOT NULL DEFAULT now(),
    CONSTRAINT ledger_wallet_has_bettor CHECK ((account = 'BETTOR_WALLET') <= (bettor_id IS NOT NULL))
);

CREATE INDEX ledger_entries_transaction_id_idx ON ledger_entries (transaction_id);
CREATE INDEX ledger_entries_bet_id_idx ON ledger_entries (bet_id) WHERE bet_id IS NOT NULL;

-- Entries can never be changed or removed; corrections are new reversing entries.
CREATE FUNCTION ledger_entries_reject_mutation()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    RAISE EXCEPTION 'ledger_entries is append-only (% rejected)', TG_OP
        USING ERRCODE = 'insufficient_privilege';
END;
$$;

CREATE TRIGGER ledger_entries_no_update_delete
    BEFORE UPDATE OR DELETE ON ledger_entries
    FOR EACH ROW
    EXECUTE FUNCTION ledger_entries_reject_mutation();

CREATE TRIGGER ledger_entries_no_truncate
    BEFORE TRUNCATE ON ledger_entries
    FOR EACH STATEMENT
    EXECUTE FUNCTION ledger_entries_reject_mutation();

-- Checked at commit time, so a transaction may insert its legs one by one.
CREATE FUNCTION ledger_entries_check_balanced()
RETURNS trigger
LANGUAGE plpgsql
AS $$
DECLARE
    unbalanced_currency char(3);
BEGIN
    SELECT currency INTO unbalanced_currency
    FROM ledger_entries
    WHERE transaction_id = NEW.transaction_id
    GROUP BY currency
    HAVING sum(amount_minor) <> 0
    LIMIT 1;

    IF FOUND THEN
        RAISE EXCEPTION 'ledger transaction % does not balance in %', NEW.transaction_id, unbalanced_currency
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NULL;
END;
$$;

CREATE CONSTRAINT TRIGGER ledger_entries_balanced
    AFTER INSERT ON ledger_entries
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW
    EXECUTE FUNCTION ledger_entries_check_balanced();

COMMIT;
