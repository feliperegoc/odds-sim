//! The live delay checks the state over the whole window, not just at its ends (ADR 0012
//! item 3).

use odds_proto::v1::MarketState::{self, Closed, Open, Suspended};
use proptest::prelude::*;

use crate::domain::StateTimeline;

fn timeline(entries: &[(i64, MarketState)]) -> StateTimeline {
    let mut t = StateTimeline::default();
    for &(at, state) in entries {
        t.push(at, state);
    }
    t
}

#[test]
fn a_match_without_commands_is_open() {
    let t = StateTimeline::default();
    assert_eq!(t.state_at(5), Open);
    assert!(t.open_throughout(0, 3_000));
}

#[test]
fn open_throughout_is_false_if_any_transition_leaves_open_inside_the_window() {
    let t = timeline(&[(1_000, Suspended), (1_500, Open)]);
    assert!(
        !t.open_throughout(0, 3_000),
        "suspended and reopened inside"
    );
    assert!(t.open_throughout(2_000, 3_000), "after the reopening");
    assert!(t.open_throughout(0, 999), "before the suspension");
}

#[test]
fn open_throughout_uses_the_state_in_force_at_the_start() {
    let t = timeline(&[(1_000, Suspended)]);
    assert!(!t.open_throughout(2_000, 3_000));
    assert_eq!(t.state_at(2_000), Suspended);
}

#[test]
fn both_ends_of_the_window_count() {
    let t = timeline(&[(3_000, Suspended)]);
    assert!(
        !t.open_throughout(0, 3_000),
        "suspension in the last instant"
    );
    let t = timeline(&[(0, Suspended), (1, Open)]);
    assert!(
        !t.open_throughout(0, 3_000),
        "suspension in the first instant"
    );
}

#[test]
fn entries_arriving_out_of_order_are_kept_in_time_order() {
    let t = timeline(&[(2_000, Open), (1_000, Suspended)]);
    assert_eq!(t.state_at(1_500), Suspended);
    assert_eq!(t.state_at(2_500), Open);
}

#[test]
fn closed_is_not_open() {
    let t = timeline(&[(1_000, Closed)]);
    assert!(!t.open_throughout(500, 1_500));
}

proptest! {
    #[test]
    fn a_suspension_inside_the_window_always_closes_it(
        start in 0i64..1_000_000,
        delay in 1i64..10_000,
        offset in 0i64..=10_000,
        reopen_after in 0i64..5_000,
    ) {
        let at = start + offset.min(delay);
        let t = timeline(&[(at, Suspended), (at + reopen_after + 1, Open)]);
        prop_assert!(!t.open_throughout(start, start + delay));
    }
}
