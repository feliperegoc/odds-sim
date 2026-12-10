//! Parity harness: reads one JSON case per line on stdin and writes the priced markets as one
//! JSON line each on stdout. `quant/tests/test_parity.py` compares the output with the Python
//! reference for 10,000 random states.

use std::io::{self, BufRead, BufWriter, Write};

use pricing_core::{MatchRates, MatchState, PlayerShare, PricingConfig, price_match};
use serde::Deserialize;

#[derive(Deserialize)]
struct Case {
    rates: MatchRates,
    state: MatchState,
    config: PricingConfig,
    players: Vec<PlayerShare>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let stdin = io::stdin();
    let mut out = BufWriter::new(io::stdout().lock());
    for line in stdin.lock().lines() {
        let case: Case = serde_json::from_str(&line?)?;
        let rates = MatchRates::new(case.rates.home, case.rates.away, case.rates.rho)?;
        let markets = price_match(&rates, &case.state, &case.config, &case.players)?;
        serde_json::to_writer(&mut out, &markets)?;
        out.write_all(b"\n")?;
    }
    out.flush()?;
    Ok(())
}
