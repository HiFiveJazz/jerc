use super::*;

#[test]
fn index_transaction_waits_for_transient_contention() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("index.json");
    let guard = transaction_lock(&path).unwrap();
    let other_path = path.clone();
    let (ready, started) = mpsc::channel();
    let waiter = thread::spawn(move || {
        // Verify the lock is genuinely held before reporting readiness.
        assert!(
            matches!(transaction_lock(&other_path), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
        );
        ready.send(()).unwrap();
        wait_for_transaction_lock(&other_path).map(drop)
    });
    started.recv().unwrap();
    thread::sleep(Duration::from_millis(10));
    drop(guard);
    waiter.join().unwrap().unwrap();
}

#[test]
fn index_transaction_times_out_without_bypassing_lock() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("index.json");
    let guard = transaction_lock(&path).unwrap();
    assert!(
        matches!(wait_for_transaction_lock(&path), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
    );
    drop(guard);
    assert!(wait_for_transaction_lock(&path).is_ok());
}

#[test]
fn index_lock_releases_even_with_a_duplicated_descriptor() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("index.json");
    let guard = transaction_lock(&path).unwrap();
    let duplicate = guard.0.try_clone().unwrap();
    // Real contention remains nonblocking and retains its error kind.
    assert!(
        matches!(transaction_lock(&path), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
    );
    drop(guard);
    // The duplicate models a descriptor inherited by a child before exec.
    // It must not prevent the next transaction from taking the lock.
    let next = transaction_lock(&path).unwrap();
    drop(next);
    drop(duplicate);
    assert!(transaction_lock(&path).is_ok());
}
