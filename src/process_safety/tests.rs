use super::*;

#[cfg(unix)]
#[test]
fn helper_is_bounded_and_drains_both_pipes() {
    let input = vec![b'a'; 128 * 1024];
    let result = run(
        Command::new("sh").args(["-c", "printf private-status >&2; cat"]),
        Some(&input),
        input.len(),
        1024,
        Duration::from_secs(5),
    )
    .unwrap();
    assert!(result.status.success());
    assert_eq!(result.stdout, input);
    assert_eq!(result.stderr, b"private-status");
}

#[cfg(unix)]
#[test]
fn helper_timeout_and_output_limit() {
    assert!(
        run(
            Command::new("sh").args(["-c", "sleep 5"]),
            None,
            16,
            0,
            Duration::from_millis(100)
        )
        .is_err()
    );
    assert!(
        run(
            Command::new("sh").args(["-c", "printf 0123456789"]),
            None,
            4,
            0,
            Duration::from_secs(3)
        )
        .is_err()
    );
}
