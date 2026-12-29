use aria_core::execution::{ensure_running, CancellationToken, Cancelled};

#[test]
fn cancellation_is_shared_monotonic_and_independent_between_turns() {
    let first = CancellationToken::default();
    let worker = first.clone();
    first.check().unwrap();
    first.cancel();
    first.cancel();
    assert_eq!(worker.check(), Err(Cancelled));
    let next_turn = CancellationToken::default();
    next_turn.check().unwrap();
    assert!(worker.is_cancelled());
    worker.cancel();
    next_turn.check().unwrap();
    assert_eq!(String::from(Cancelled), "cancelled");
    assert!(ensure_running(false).is_ok());
}

#[test]
fn a_worker_observes_cancellation_across_threads() {
    let token = CancellationToken::default();
    let worker = token.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        rx.recv().unwrap();
        assert_eq!(worker.check(), Err(Cancelled));
    });
    token.cancel();
    tx.send(()).unwrap();
    handle.join().unwrap();
}
