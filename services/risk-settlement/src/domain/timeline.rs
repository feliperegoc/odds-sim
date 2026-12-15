//! Market state of one match over time, from the commands read (ADR 0012 item 3).

use odds_proto::v1::MarketState;

/// Transitions of one match, ordered by the time of the command.
#[derive(Debug, Clone, Default)]
pub struct StateTimeline {
    entries: Vec<(i64, MarketState)>,
}

impl StateTimeline {
    /// Records a transition; commands may arrive out of time order across topics.
    pub fn push(&mut self, at_ns: i64, state: MarketState) {
        let index = self.entries.partition_point(|&(at, _)| at <= at_ns);
        self.entries.insert(index, (at_ns, state));
    }

    /// State in force at `at_ns`; a match without commands is open (occurrence 26).
    pub fn state_at(&self, at_ns: i64) -> MarketState {
        let index = self.entries.partition_point(|&(at, _)| at <= at_ns);
        index
            .checked_sub(1)
            .map_or(MarketState::Open, |i| self.entries[i].1)
    }

    /// Open at `from_ns` and at every transition up to and including `to_ns`.
    pub fn open_throughout(&self, from_ns: i64, to_ns: i64) -> bool {
        self.state_at(from_ns) == MarketState::Open
            && self
                .entries
                .iter()
                .filter(|&&(at, _)| at > from_ns && at <= to_ns)
                .all(|&(_, state)| state == MarketState::Open)
    }

    /// Latest state.
    pub fn current(&self) -> MarketState {
        self.entries.last().map_or(MarketState::Open, |&(_, s)| s)
    }
}
