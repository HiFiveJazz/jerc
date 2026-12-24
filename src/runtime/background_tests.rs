use super::*;

#[test]
fn mail_session_lease_prevents_concurrent_journal_owners() {
    let root = tempfile::tempdir().unwrap();
    let first = acquire_lease_at(root.path(), Duration::ZERO).unwrap();
    assert!(acquire_lease_at(root.path(), Duration::ZERO).is_err());
    drop(first);
    assert!(acquire_lease_at(root.path(), Duration::ZERO).is_ok());
}

#[test]
fn release_protocol_is_one_byte_and_does_not_require_cli_arguments() {
    let (mut foreground, mut child) = UnixStream::pair().unwrap();
    child.write_all(&[RELEASE]).unwrap();
    let mut byte = [0];
    foreground.read_exact(&mut byte).unwrap();
    assert_eq!(byte, [RELEASE]);
}

#[test]
fn detached_child_retains_lease_until_work_finishes() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("probe.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "runtime::background::tests::child_detach_probe",
            "--nocapture",
        ])
        .env("JERC_TEST_DETACH_ROOT", root.path())
        .env("JERC_TEST_DETACH_SOCKET", &socket)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    && Instant::now() < deadline
                    && child.try_wait().unwrap().is_none() =>
            {
                thread::sleep(Duration::from_millis(10));
            }
            other => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("detachment probe did not connect: {other:?}");
            }
        }
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut byte = [0];
    let result = stream.read_exact(&mut byte);
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result.unwrap();
    assert_eq!(byte, [RELEASE]);
    assert!(
        child.try_wait().unwrap().is_none(),
        "child must still be running"
    );
    assert!(acquire_lease_at(root.path(), Duration::ZERO).is_err());
    stream.write_all(b"F").unwrap();
    assert!(child.wait().unwrap().success());
    assert!(acquire_lease_at(root.path(), Duration::ZERO).is_ok());
}

#[test]
fn child_detach_probe() {
    let Some(root) = std::env::var_os("JERC_TEST_DETACH_ROOT") else {
        return; // Only the subprocess above actually detaches itself.
    };
    let socket = std::env::var_os("JERC_TEST_DETACH_SOCKET").unwrap();
    let control = UnixStream::connect(socket).unwrap();
    control
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let _lease = acquire_lease_at(std::path::Path::new(&root), Duration::ZERO).unwrap();
    let mut session = Session { control, _lease };
    session.detach().unwrap();
    let mut byte = [0];
    session.control.read_exact(&mut byte).unwrap();
    assert_eq!(byte, *b"F");
}

#[test]
fn reopen_request_clears_when_contender_acquires_lease() {
    let root = tempfile::tempdir().unwrap();
    let first = acquire_lease_at(root.path(), Duration::ZERO).unwrap();
    // Model an inherited descriptor that has not yet been closed by exec.
    let inherited = first.0.try_clone().unwrap();
    assert!(acquire_lease_at(root.path(), Duration::from_millis(100)).is_err());
    assert!(recent_reopen_request(root.path()));
    drop(first);
    let _next = acquire_lease_at(root.path(), Duration::ZERO).unwrap();
    assert!(!recent_reopen_request(root.path()));
    drop(inherited);
    // Closing the previous owner's duplicate must not release the new lease.
    assert!(acquire_lease_at(root.path(), Duration::ZERO).is_err());
}

#[test]
fn session_lock_and_marker_do_not_follow_symlinks() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("unrelated");
    fs::write(&target, b"keep").unwrap();
    symlink(&target, root.path().join("mail-session.lock")).unwrap();
    assert!(acquire_lease_at(root.path(), Duration::ZERO).is_err());
    let marker = root.path().join(REOPEN_REQUEST);
    symlink(&target, &marker).unwrap();
    write_marker(&marker).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"keep");
    assert!(fs::symlink_metadata(&marker).unwrap().is_file());
}
