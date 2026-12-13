//! Layout of `odds:book:<match_id>` (a Valkey hash), written by the pricing engine and read by
//! the distribution API:
//!
//! - one field per selection, `<MARKET>|<line>|<player_id>|<selection_id>`, with the value
//!   `<fair probability>;<odds>;<withdrawn 0|1>`; numbers use the shortest text that parses
//!   back to the same `f64` bits, so a round trip is exact;
//! - [`SEQUENCE`]: last `PriceUpdate.sequence` applied;
//! - [`VALID`]: `1` when every update since the last snapshot was applied, else `0`;
//! - [`STATE`]: market state shared by the match (`MARKET_STATE_OPEN`, ...);
//! - [`STATE_AT_NS`]: `changed_at` of the command that set the state, in Unix nanoseconds.

use std::collections::HashMap;

use odds_proto::v1::{MarketKey, MarketState, MarketType, SelectionPrice};

/// Prefix of the Valkey key of a match.
pub const KEY_PREFIX: &str = "odds:book:";
/// Field with the last applied price sequence.
pub const SEQUENCE: &str = "_sequence";
/// Field telling whether the stored book is complete since its last snapshot.
pub const VALID: &str = "_valid";
/// Field with the market state of the match.
pub const STATE: &str = "_state";
/// Field with the time the state was set at its source.
pub const STATE_AT_NS: &str = "_state_at_ns";

/// Valkey key of a match.
pub fn key(match_id: &str) -> String {
    format!("{KEY_PREFIX}{match_id}")
}

fn market_name(value: i32) -> &'static str {
    MarketType::try_from(value)
        .map_or("MARKET_TYPE_UNSPECIFIED", |m| m.as_str_name())
        .trim_start_matches("MARKET_TYPE_")
}

/// Field name of a selection; `None` without a market.
pub fn selection_field(price: &SelectionPrice) -> Option<String> {
    let m = price.market.as_ref()?;
    Some(format!(
        "{}|{}|{}|{}",
        market_name(m.market_type),
        m.line,
        m.player_id,
        price.selection_id
    ))
}

/// Value of a selection.
pub fn selection_value(price: &SelectionPrice) -> String {
    format!(
        "{};{};{}",
        price.probability,
        price.odds,
        u8::from(price.withdrawn)
    )
}

/// Name stored in [`STATE`].
pub fn state_name(state: i32) -> &'static str {
    MarketState::try_from(state)
        .unwrap_or(MarketState::Unspecified)
        .as_str_name()
}

/// A stored book that does not follow the layout.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FormatError {
    #[error("field {field:?}: {reason}")]
    Field { field: String, reason: &'static str },
    #[error("missing field {0}")]
    Missing(&'static str),
}

fn bad(field: &str, reason: &'static str) -> FormatError {
    FormatError::Field {
        field: field.to_owned(),
        reason,
    }
}

/// Parses one selection field and its value back into a `SelectionPrice` (state OPEN: the
/// state belongs to the match, in [`StoredBook::state`]).
pub fn parse_selection(
    match_id: &str,
    field: &str,
    value: &str,
) -> Result<SelectionPrice, FormatError> {
    let mut parts = field.splitn(4, '|');
    let (Some(market), Some(line), Some(player_id), Some(selection_id)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(bad(field, "expected MARKET|line|player|selection"));
    };
    let market_type = MarketType::from_str_name(&format!("MARKET_TYPE_{market}"))
        .ok_or_else(|| bad(field, "unknown market"))?;
    let line: f64 = line.parse().map_err(|_| bad(field, "bad line"))?;
    let mut numbers = value.split(';');
    let (Some(probability), Some(odds), Some(withdrawn), None) = (
        numbers.next(),
        numbers.next(),
        numbers.next(),
        numbers.next(),
    ) else {
        return Err(bad(field, "expected probability;odds;withdrawn"));
    };
    Ok(SelectionPrice {
        market: Some(MarketKey {
            match_id: match_id.to_owned(),
            market_type: market_type as i32,
            line,
            player_id: player_id.to_owned(),
        }),
        selection_id: selection_id.to_owned(),
        probability: probability
            .parse()
            .map_err(|_| bad(field, "bad probability"))?,
        odds: odds.parse().map_err(|_| bad(field, "bad odds"))?,
        state: MarketState::Open as i32,
        withdrawn: match withdrawn {
            "0" => false,
            "1" => true,
            _ => return Err(bad(field, "withdrawn must be 0 or 1")),
        },
    })
}

/// A book key lives this long after its last write (the engine sets it on every write; live
/// matches rewrite it constantly).
pub const KEY_TTL_S: i64 = 86_400;

/// When a book key was last written, from the time left on it (`PTTL`, in ms): the engine
/// gives every write a fresh [`KEY_TTL_S`]. `None` when the key has no expiry or is gone.
pub fn last_write_ns(now_ns: i64, pttl_ms: i64) -> Option<i64> {
    (pttl_ms >= 0)
        .then(|| now_ns.saturating_sub((KEY_TTL_S * 1_000 - pttl_ms).saturating_mul(1_000_000)))
}

/// A match as stored in Valkey.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredBook {
    pub match_id: String,
    pub sequence: u64,
    pub valid: bool,
    pub state: i32,
    pub state_at_ns: i64,
    /// Every stored selection, sorted by field name.
    pub selections: Vec<SelectionPrice>,
}

impl StoredBook {
    /// Reads the fields of `odds:book:<match_id>` (as returned by `HGETALL`).
    pub fn decode(match_id: &str, fields: &HashMap<String, String>) -> Result<Self, FormatError> {
        let meta = |name: &'static str| fields.get(name).ok_or(FormatError::Missing(name));
        let sequence = meta(SEQUENCE)?
            .parse()
            .map_err(|_| bad(SEQUENCE, "not a number"))?;
        let valid = meta(VALID)? == "1";
        let state = MarketState::from_str_name(meta(STATE)?)
            .ok_or_else(|| bad(STATE, "unknown state"))? as i32;
        let state_at_ns = meta(STATE_AT_NS)?
            .parse()
            .map_err(|_| bad(STATE_AT_NS, "not a number"))?;
        let mut names: Vec<&String> = fields.keys().filter(|k| !k.starts_with('_')).collect();
        names.sort();
        let selections = names
            .into_iter()
            .map(|name| parse_selection(match_id, name, &fields[name]))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            match_id: match_id.to_owned(),
            sequence,
            valid,
            state,
            state_at_ns,
            selections,
        })
    }

    /// The fields that store this book (the inverse of [`StoredBook::decode`]).
    pub fn encode(&self) -> Vec<(String, String)> {
        let mut fields: Vec<(String, String)> = self
            .selections
            .iter()
            .filter_map(|p| Some((selection_field(p)?, selection_value(p))))
            .collect();
        fields.sort();
        fields.extend([
            (SEQUENCE.to_owned(), self.sequence.to_string()),
            (VALID.to_owned(), u8::from(self.valid).to_string()),
            (STATE.to_owned(), state_name(self.state).to_owned()),
            (STATE_AT_NS.to_owned(), self.state_at_ns.to_string()),
        ]);
        fields
    }
}

#[cfg(test)]
mod tests;
