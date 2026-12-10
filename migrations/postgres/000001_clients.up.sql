-- B2B clients (sportsbooks), their market catalog and their (fake) bettors.
BEGIN;

CREATE TYPE margin_method AS ENUM ('PROPORTIONAL', 'POWER', 'SHIN');

CREATE TYPE market_type AS ENUM (
    'MATCH_RESULT',
    'TOTAL_GOALS',
    'ASIAN_HANDICAP',
    'BOTH_TEAMS_TO_SCORE',
    'PLAYER_TO_SCORE'
);

CREATE TABLE clients (
    id                  uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    code                text        NOT NULL UNIQUE CHECK (code ~ '^[a-z0-9-]{3,32}$'),
    name                text        NOT NULL,
    margin              numeric(6, 5) NOT NULL CHECK (margin >= 0 AND margin < 0.5),
    margin_method       margin_method NOT NULL DEFAULT 'PROPORTIONAL',
    odds_tolerance      numeric(6, 5) NOT NULL CHECK (odds_tolerance >= 0 AND odds_tolerance < 1),
    live_bet_delay_ms   integer     NOT NULL CHECK (live_bet_delay_ms BETWEEN 0 AND 60000),
    max_stake_minor     bigint      NOT NULL CHECK (max_stake_minor > 0),
    exposure_cap_minor  bigint      NOT NULL CHECK (exposure_cap_minor > 0),
    currency            char(3)     NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
    created_at          timestamptz NOT NULL DEFAULT now(),
    updated_at          timestamptz NOT NULL DEFAULT now()
);

COMMENT ON COLUMN clients.margin IS 'Bookmaker margin applied on output, e.g. 0.06 for 6%.';
COMMENT ON COLUMN clients.odds_tolerance IS 'Max relative odds drop accepted between request and current price.';

CREATE TABLE client_catalog (
    client_id    uuid        NOT NULL REFERENCES clients (id) ON DELETE CASCADE,
    market_type  market_type NOT NULL,
    PRIMARY KEY (client_id, market_type)
);

CREATE TABLE bettors (
    id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    client_id     uuid          NOT NULL REFERENCES clients (id),
    external_ref  text          NOT NULL,
    stake_factor  numeric(6, 4) NOT NULL DEFAULT 1 CHECK (stake_factor > 0),
    created_at    timestamptz   NOT NULL DEFAULT now(),
    UNIQUE (client_id, external_ref)
);

COMMENT ON COLUMN bettors.stake_factor IS 'Stake limit multiplier derived from closing line value (CLV).';

COMMIT;
