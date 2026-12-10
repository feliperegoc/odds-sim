-- Odds history written in batches by the pricing engine (phase 4), off the critical path.
-- One row per published selection price.
CREATE TABLE IF NOT EXISTS odds.odds_history
(
    match_id          UUID,
    sequence          UInt64,
    market_type       LowCardinality(String),
    line              Float64,
    player_id         String,
    selection_id      LowCardinality(String),
    probability       Float64,
    odds              Float64,
    market_state      LowCardinality(String),
    is_snapshot       Bool,
    source_event_id   String,
    source_event_at   DateTime64(6, 'UTC'),
    published_at      DateTime64(6, 'UTC'),
    ingested_at       DateTime64(6, 'UTC') DEFAULT now64(6)
)
ENGINE = MergeTree
PARTITION BY toYYYYMM(published_at)
ORDER BY (match_id, market_type, line, player_id, selection_id, sequence)
TTL toDateTime(published_at) + INTERVAL 180 DAY;

-- Latest price per selection, for reports that only need the closing line.
CREATE TABLE IF NOT EXISTS odds.closing_odds
(
    match_id      UUID,
    market_type   LowCardinality(String),
    line          Float64,
    player_id     String,
    selection_id  LowCardinality(String),
    odds          Float64,
    probability   Float64,
    sequence      UInt64,
    published_at  DateTime64(6, 'UTC')
)
ENGINE = ReplacingMergeTree(sequence)
ORDER BY (match_id, market_type, line, player_id, selection_id);

CREATE MATERIALIZED VIEW IF NOT EXISTS odds.closing_odds_mv TO odds.closing_odds AS
SELECT match_id, market_type, line, player_id, selection_id, odds, probability, sequence, published_at
FROM odds.odds_history;
