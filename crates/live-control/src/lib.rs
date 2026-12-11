//! Market state machine for one live match (business rules 5 and 6). Pure: no I/O, no clock.
//!
//! States: OPEN ⇄ SUSPENDED, OPEN → CLOSED → SETTLED, and VOIDED from any state but VOIDED.
//! A match is suspended while at least one *hold* is active:
//! * goal and red card: suspend, then reopen right after the new prices are computed;
//! * penalty awarded: hold until the kick is resolved (goal or miss) for that side;
//! * VAR review: hold from start to end of the review;
//! * manual (a trader): hold until the trader reopens.
//!
//! The engine feeds `Signal`s in and gets back the transitions to publish, in order.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    Open,
    Suspended,
    Closed,
    Settled,
    Voided,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reason {
    Goal,
    Penalty,
    RedCard,
    VarReview,
    Repriced,
    Manual,
    FullTime,
    Abandoned,
    Settled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Home,
    Away,
}

/// Something that happened, as far as market state is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Goal(Side),
    PenaltyAwarded(Side),
    PenaltyMissed(Side),
    RedCard,
    VarStarted,
    VarEnded,
    ManualSuspend,
    ManualReopen,
    FullTime,
    Abandoned,
    Settled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transition {
    pub from: State,
    pub to: State,
    pub reason: Reason,
}

/// Rule 5: the only transitions a market may take.
pub fn allowed(from: State, to: State) -> bool {
    use State::{Closed, Open, Settled, Suspended, Voided};
    matches!(
        (from, to),
        (Open, Suspended) | (Suspended, Open) | (Open, Closed) | (Closed, Settled)
    ) || (to == Voided && from != Voided)
}

/// What the engine must do after a signal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Decision {
    /// Transitions to publish now, before pricing.
    pub transitions: Vec<Transition>,
    /// Prices must be recomputed (and published if the match ends up open).
    pub reprice: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveControl {
    state: State,
    penalty_holds: [u32; 2],
    var_holds: u32,
    manual_hold: bool,
}

impl Default for LiveControl {
    fn default() -> Self {
        Self {
            state: State::Open,
            penalty_holds: [0, 0],
            var_holds: 0,
            manual_hold: false,
        }
    }
}

fn side_index(side: Side) -> usize {
    match side {
        Side::Home => 0,
        Side::Away => 1,
    }
}

impl LiveControl {
    /// Rebuilds a controller from a checkpoint.
    pub fn restore(
        state: State,
        penalty_holds: [u32; 2],
        var_holds: u32,
        manual_hold: bool,
    ) -> Self {
        Self {
            state,
            penalty_holds,
            var_holds,
            manual_hold,
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn holds(&self) -> ([u32; 2], u32, bool) {
        (self.penalty_holds, self.var_holds, self.manual_hold)
    }

    pub fn is_open(&self) -> bool {
        self.state == State::Open
    }

    fn held(&self) -> bool {
        self.penalty_holds.iter().any(|h| *h > 0) || self.var_holds > 0 || self.manual_hold
    }

    fn terminal(&self) -> bool {
        matches!(self.state, State::Closed | State::Settled | State::Voided)
    }

    fn go(&mut self, to: State, reason: Reason, out: &mut Vec<Transition>) {
        if self.state != to && allowed(self.state, to) {
            out.push(Transition {
                from: self.state,
                to,
                reason,
            });
            self.state = to;
        }
    }

    pub fn on_signal(&mut self, signal: Signal) -> Decision {
        let mut transitions = Vec::new();
        match signal {
            Signal::Abandoned => {
                self.clear_holds();
                self.go(State::Voided, Reason::Abandoned, &mut transitions);
                return Decision {
                    transitions,
                    reprice: false,
                };
            }
            Signal::Settled => {
                self.go(State::Settled, Reason::Settled, &mut transitions);
                return Decision {
                    transitions,
                    reprice: false,
                };
            }
            _ if self.terminal() => return Decision::default(),
            Signal::FullTime => {
                self.clear_holds();
                // SUSPENDED → CLOSED is not a valid transition: reopen the state (no prices are
                // published at full time) and close.
                self.go(State::Open, Reason::FullTime, &mut transitions);
                self.go(State::Closed, Reason::FullTime, &mut transitions);
                return Decision {
                    transitions,
                    reprice: false,
                };
            }
            Signal::Goal(side) => {
                if self.penalty_holds[side_index(side)] > 0 {
                    self.penalty_holds[side_index(side)] -= 1;
                }
                self.go(State::Suspended, Reason::Goal, &mut transitions);
            }
            Signal::PenaltyAwarded(side) => {
                self.penalty_holds[side_index(side)] += 1;
                self.go(State::Suspended, Reason::Penalty, &mut transitions);
            }
            Signal::PenaltyMissed(side) => {
                let holds = &mut self.penalty_holds[side_index(side)];
                *holds = holds.saturating_sub(1);
            }
            Signal::RedCard => self.go(State::Suspended, Reason::RedCard, &mut transitions),
            Signal::VarStarted => {
                self.var_holds += 1;
                self.go(State::Suspended, Reason::VarReview, &mut transitions);
            }
            Signal::VarEnded => self.var_holds = self.var_holds.saturating_sub(1),
            Signal::ManualSuspend => {
                self.manual_hold = true;
                self.go(State::Suspended, Reason::Manual, &mut transitions);
            }
            Signal::ManualReopen => self.manual_hold = false,
        }
        Decision {
            transitions,
            reprice: true,
        }
    }

    /// Called once new prices exist: reopens the match if no hold is left.
    pub fn after_reprice(&mut self) -> Option<Transition> {
        if self.state == State::Suspended && !self.held() {
            let mut out = Vec::new();
            self.go(State::Open, Reason::Repriced, &mut out);
            return out.pop();
        }
        None
    }

    fn clear_holds(&mut self) {
        self.penalty_holds = [0, 0];
        self.var_holds = 0;
        self.manual_hold = false;
    }
}

#[cfg(test)]
mod tests;
