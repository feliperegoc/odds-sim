-- Matches and their markets, with the market state machine enforced in the database
-- as a second line of defence (the live-control service is the primary owner).
BEGIN;

CREATE TYPE match_status AS ENUM ('SCHEDULED', 'LIVE', 'FINISHED', 'ABANDONED');

CREATE TYPE market_state AS ENUM ('OPEN', 'SUSPENDED', 'CLOSED', 'SETTLED', 'VOIDED');

CREATE TABLE matches (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    home_team   text         NOT NULL,
    away_team   text         NOT NULL CHECK (away_team <> home_team),
    kickoff_at  timestamptz  NOT NULL,
    status      match_status NOT NULL DEFAULT 'SCHEDULED',
    home_score  smallint     NOT NULL DEFAULT 0 CHECK (home_score >= 0),
    away_score  smallint     NOT NULL DEFAULT 0 CHECK (away_score >= 0),
    created_at  timestamptz  NOT NULL DEFAULT now()
);

CREATE TABLE markets (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    match_id     uuid          NOT NULL REFERENCES matches (id) ON DELETE CASCADE,
    market_type  market_type   NOT NULL,
    line         numeric(4, 2) NOT NULL DEFAULT 0,
    player_id    text          NOT NULL DEFAULT '',
    state        market_state  NOT NULL DEFAULT 'OPEN',
    updated_at   timestamptz   NOT NULL DEFAULT now(),
    UNIQUE (match_id, market_type, line, player_id),
    -- Lines move in half-goal steps; ranges are configuration, not schema.
    CONSTRAINT markets_line_step CHECK (mod(line * 2, 1) = 0),
    CONSTRAINT markets_line_usage CHECK (
        CASE market_type
            WHEN 'TOTAL_GOALS' THEN line > 0
            WHEN 'ASIAN_HANDICAP' THEN true
            ELSE line = 0
        END
    ),
    CONSTRAINT markets_player_usage CHECK ((market_type = 'PLAYER_TO_SCORE') = (player_id <> ''))
);

CREATE INDEX markets_match_id_idx ON markets (match_id);

-- Allowed: OPEN <-> SUSPENDED, OPEN -> CLOSED -> SETTLED, any non-terminal state -> VOIDED.
CREATE FUNCTION market_state_transition_allowed(from_state market_state, to_state market_state)
RETURNS boolean
LANGUAGE sql
IMMUTABLE
AS $$
    SELECT from_state = to_state
        OR (from_state, to_state) IN (
            ('OPEN', 'SUSPENDED'),
            ('SUSPENDED', 'OPEN'),
            ('OPEN', 'CLOSED'),
            ('CLOSED', 'SETTLED')
        )
        OR (to_state = 'VOIDED' AND from_state <> 'VOIDED');
$$;

CREATE FUNCTION markets_guard_state_transition()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    IF NOT market_state_transition_allowed(OLD.state, NEW.state) THEN
        RAISE EXCEPTION 'invalid market state transition % -> %', OLD.state, NEW.state
            USING ERRCODE = 'check_violation';
    END IF;
    NEW.updated_at := now();
    RETURN NEW;
END;
$$;

CREATE TRIGGER markets_state_transition
    BEFORE UPDATE OF state ON markets
    FOR EACH ROW
    EXECUTE FUNCTION markets_guard_state_transition();

COMMIT;
