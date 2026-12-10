BEGIN;
DROP TABLE IF EXISTS markets;
DROP FUNCTION IF EXISTS markets_guard_state_transition();
DROP FUNCTION IF EXISTS market_state_transition_allowed(market_state, market_state);
DROP TABLE IF EXISTS matches;
DROP TYPE IF EXISTS market_state;
DROP TYPE IF EXISTS match_status;
COMMIT;
