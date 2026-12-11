use super::*;
use proptest::prelude::*;

fn run(signals: &[Signal]) -> (LiveControl, Vec<Transition>) {
    let mut control = LiveControl::default();
    let mut all = Vec::new();
    for signal in signals {
        let decision = control.on_signal(*signal);
        all.extend(decision.transitions);
        if decision.reprice {
            all.extend(control.after_reprice());
        }
    }
    (control, all)
}

#[test]
fn transition_table_matches_rule_5() {
    use State::*;
    let states = [Open, Suspended, Closed, Settled, Voided];
    let expected = [
        (Open, Suspended),
        (Suspended, Open),
        (Open, Closed),
        (Closed, Settled),
        (Open, Voided),
        (Suspended, Voided),
        (Closed, Voided),
        (Settled, Voided),
    ];
    for from in states {
        for to in states {
            assert_eq!(
                allowed(from, to),
                expected.contains(&(from, to)),
                "{from:?} -> {to:?}"
            );
        }
    }
}

#[test]
fn goal_suspends_then_reopens_after_repricing() {
    let (control, t) = run(&[Signal::Goal(Side::Home)]);
    assert_eq!(
        t.iter().map(|t| (t.to, t.reason)).collect::<Vec<_>>(),
        vec![
            (State::Suspended, Reason::Goal),
            (State::Open, Reason::Repriced)
        ]
    );
    assert!(control.is_open());
}

#[test]
fn penalty_holds_until_the_kick() {
    let (control, _) = run(&[Signal::PenaltyAwarded(Side::Away)]);
    assert_eq!(control.state(), State::Suspended);
    let (control, t) = run(&[
        Signal::PenaltyAwarded(Side::Away),
        Signal::RedCard,
        Signal::Goal(Side::Away),
    ]);
    assert!(control.is_open());
    assert_eq!(t.last().unwrap().reason, Reason::Repriced);
    let (control, _) = run(&[
        Signal::PenaltyAwarded(Side::Home),
        Signal::PenaltyMissed(Side::Home),
    ]);
    assert!(control.is_open());
}

#[test]
fn var_and_manual_holds_stack() {
    let (control, _) = run(&[Signal::VarStarted, Signal::ManualSuspend, Signal::VarEnded]);
    assert_eq!(
        control.state(),
        State::Suspended,
        "manual hold still active"
    );
    let (control, _) = run(&[
        Signal::VarStarted,
        Signal::ManualSuspend,
        Signal::VarEnded,
        Signal::ManualReopen,
    ]);
    assert!(control.is_open());
}

#[test]
fn full_time_while_suspended_reopens_state_then_closes() {
    let (control, t) = run(&[Signal::VarStarted, Signal::FullTime]);
    assert_eq!(control.state(), State::Closed);
    let tail: Vec<_> = t
        .iter()
        .rev()
        .take(2)
        .rev()
        .map(|t| (t.from, t.to))
        .collect();
    assert_eq!(
        tail,
        vec![
            (State::Suspended, State::Open),
            (State::Open, State::Closed)
        ]
    );
}

#[test]
fn closed_markets_ignore_danger_and_can_be_settled_or_voided() {
    let (control, t) = run(&[Signal::FullTime, Signal::Goal(Side::Home), Signal::Settled]);
    assert_eq!(control.state(), State::Settled);
    assert!(
        t.iter()
            .all(|t| t.to != State::Suspended || t.from == State::Open)
    );
    let (control, _) = run(&[
        Signal::Abandoned,
        Signal::Goal(Side::Home),
        Signal::Abandoned,
    ]);
    assert_eq!(control.state(), State::Voided);
}

fn signal() -> impl Strategy<Value = Signal> {
    let side = prop_oneof![Just(Side::Home), Just(Side::Away)];
    prop_oneof![
        side.clone().prop_map(Signal::Goal),
        side.clone().prop_map(Signal::PenaltyAwarded),
        side.prop_map(Signal::PenaltyMissed),
        Just(Signal::RedCard),
        Just(Signal::VarStarted),
        Just(Signal::VarEnded),
        Just(Signal::ManualSuspend),
        Just(Signal::ManualReopen),
        Just(Signal::FullTime),
        Just(Signal::Abandoned),
        Just(Signal::Settled),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    /// Whatever the order of events, only rule-5 transitions are emitted, they chain, and a
    /// match that is held stays suspended.
    #[test]
    fn random_event_sequences_never_break_the_rules(signals in prop::collection::vec(signal(), 0..60)) {
        let mut control = LiveControl::default();
        let mut state = State::Open;
        for s in signals {
            let decision = control.on_signal(s);
            let mut emitted = decision.transitions.clone();
            if decision.reprice {
                emitted.extend(control.after_reprice());
            }
            for t in &emitted {
                prop_assert!(allowed(t.from, t.to), "invalid {t:?}");
                prop_assert_eq!(t.from, state);
                state = t.to;
            }
            prop_assert_eq!(state, control.state());
            let (penalties, var, manual) = control.holds();
            if penalties.iter().any(|h| *h > 0) || var > 0 || manual {
                prop_assert!(control.state() != State::Open, "open while held");
            }
        }
    }
}
