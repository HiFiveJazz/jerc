use super::*;

#[test]
fn replacing_local_recovery_is_atomic_and_keeps_private_permissions() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("recovery");
    let mut draft = Composer::new();
    draft.body = "first draft 😊".into();
    save_draft(&root, "Personal", &draft).unwrap();
    draft.body = "second complete draft".into();
    save_draft(&root, "Personal", &draft).unwrap();
    assert_eq!(
        load_draft(&root, "Personal").unwrap().unwrap().body,
        draft.body
    );
    let files = fs::read_dir(&root)
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(files.len(), 1, "unique temporary files must be cleaned up");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = files[0].metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o600,
            "private postponed draft must not be world-readable"
        );
    }
}
