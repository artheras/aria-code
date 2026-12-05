use aria_core::journal::{BatchLedger, BatchStatus, CallState, MAX_CALLS};

#[test]
fn ledger_preserves_uncertainty_and_rejects_out_of_order_transitions() {
    assert!(BatchLedger::new(0).is_err());
    assert!(BatchLedger::new(MAX_CALLS + 1).is_err());
    let mut ledger = BatchLedger::new(2).unwrap();
    assert!(ledger.transition(0, CallState::Completed).is_err());
    assert!(ledger.finish(BatchStatus::Completed).is_err());
    ledger.transition(0, CallState::Preflight).unwrap();
    assert_eq!(ledger.calls()[0].outcome(), "unknown");
    ledger.transition(0, CallState::Started).unwrap();
    assert_eq!(ledger.calls()[0].outcome(), "unknown");
    ledger.transition(0, CallState::Completed).unwrap();
    assert_eq!(ledger.calls()[1].outcome(), "not_dispatched");
    ledger.finish(BatchStatus::Cancelled).unwrap();
    assert!(ledger.transition(1, CallState::Preflight).is_err());
    assert!(ledger.finish(BatchStatus::Completed).is_err());
}

#[test]
fn completed_batches_require_a_recorded_or_blocked_result_for_every_call() {
    let mut ledger = BatchLedger::new(2).unwrap();
    ledger.transition(0, CallState::Preflight).unwrap();
    ledger.transition(0, CallState::Blocked).unwrap();
    ledger.transition(1, CallState::Preflight).unwrap();
    ledger.transition(1, CallState::Started).unwrap();
    assert!(ledger.finish(BatchStatus::Completed).is_err());
    ledger.transition(1, CallState::Completed).unwrap();
    ledger.finish(BatchStatus::Completed).unwrap();
    assert_eq!(ledger.status(), BatchStatus::Completed);
    assert!(CallState::parse("future").is_err());
    assert!(BatchStatus::parse("future").is_err());
}
