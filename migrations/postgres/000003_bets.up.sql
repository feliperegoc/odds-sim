-- Bets. Money is stored as integer minor units (e.g. cents).
BEGIN;

CREATE TYPE bet_status AS ENUM ('PENDING', 'ACCEPTED', 'REJECTED', 'WON', 'LOST', 'PUSH', 'VOID');

CREATE TABLE bets (
    id                uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    client_id         uuid           NOT NULL REFERENCES clients (id),
    bettor_id         uuid           NOT NULL REFERENCES bettors (id),
    market_id         uuid           NOT NULL REFERENCES markets (id),
    selection_id      text           NOT NULL,
    requested_odds    numeric(10, 4) NOT NULL CHECK (requested_odds > 1),
    accepted_odds     numeric(10, 4) CHECK (accepted_odds > 1),
    closing_odds      numeric(10, 4) CHECK (closing_odds > 1),
    stake_minor       bigint         NOT NULL CHECK (stake_minor > 0),
    currency          char(3)        NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
    is_live           boolean        NOT NULL,
    status            bet_status     NOT NULL DEFAULT 'PENDING',
    rejection_reason  text,
    void_reason       text,
    payout_minor      bigint         CHECK (payout_minor >= 0),
    placed_at         timestamptz    NOT NULL,
    decided_at        timestamptz,
    settled_at        timestamptz,
    CONSTRAINT bets_accepted_has_odds CHECK (
        status IN ('PENDING', 'REJECTED') OR accepted_odds IS NOT NULL
    ),
    CONSTRAINT bets_rejected_has_reason CHECK (
        (status = 'REJECTED') = (rejection_reason IS NOT NULL)
    ),
    CONSTRAINT bets_settled_has_payout CHECK (
        status NOT IN ('WON', 'LOST', 'PUSH', 'VOID') OR (payout_minor IS NOT NULL AND settled_at IS NOT NULL)
    )
);

CREATE INDEX bets_open_exposure_idx ON bets (market_id, selection_id) WHERE status = 'ACCEPTED';
CREATE INDEX bets_bettor_id_idx ON bets (bettor_id);
CREATE INDEX bets_client_id_placed_at_idx ON bets (client_id, placed_at);

COMMIT;
