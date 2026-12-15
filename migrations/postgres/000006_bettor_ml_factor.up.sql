-- Stake multiplier from the sharp-bettor classifier (ADR 0012, item 5). It stays 1 unless
-- the ML model beats the CLV rule; the dynamic limit uses stake_factor * ml_factor.
ALTER TABLE bettors
    ADD COLUMN ml_factor numeric(6, 4) NOT NULL DEFAULT 1 CHECK (ml_factor > 0);

COMMENT ON COLUMN bettors.ml_factor IS 'Stake limit multiplier from the sharp-bettor classifier.';
