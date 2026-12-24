use super::*;
#[test]
fn does_not_intercept_existing_commands() {
    assert!(
        private_file_credential("pass show mail/example")
            .unwrap()
            .is_none()
    );
}
#[test]
fn rejects_relative_paths() {
    assert!(private_file_credential("@file:relative").is_err());
}
#[test]
fn reads_private_file_without_truncating_password() {
    let f = tempfile::NamedTempFile::new().unwrap();
    fs::write(f.path(), "abc  !\n").unwrap();
    assert_eq!(
        private_file_credential(&format!("@file:{}", f.path().display()))
            .unwrap()
            .as_deref(),
        Some("abc  !")
    );
}
#[test]
fn rejects_missing_private_file() {
    let d = tempfile::tempdir().unwrap();
    assert!(
        private_file_credential(&format!(
            "@file:{}",
            d.path().join("no-such-file").display()
        ))
        .is_err()
    );
}
#[test]
fn rejects_empty_secret_file() {
    let f = tempfile::NamedTempFile::new().unwrap();
    assert!(private_file_credential(&format!("@file:{}", f.path().display())).is_err());
}
#[cfg(unix)]
#[test]
fn refuses_symlinks_and_world_readable_secrets() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let d = tempfile::tempdir().unwrap();
    let target = d.path().join("secret");
    fs::write(&target, "secret").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(private_file_credential(&format!("@file:{}", target.display())).is_err());
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    let link = d.path().join("link");
    symlink(&target, &link).unwrap();
    assert!(private_file_credential(&format!("@file:{}", link.display())).is_err());
}

#[test]
fn credential_output_bounds_and_empty_secret() {
    let file = tempfile::NamedTempFile::new().unwrap();
    fs::write(file.path(), vec![b'x'; MAX_SECRET + 1]).unwrap();
    assert!(private_file_credential(&format!("@file:{}", file.path().display())).is_err());
    assert!(keyring_command("").is_err());
    assert!(keyring_command("--help").is_err());
    assert!(keyring_command("email\nother").is_err());
}

#[cfg(unix)]
#[test]
fn existing_password_commands_remain_supported_without_logging_stderr() {
    let result = run_credential_command("printf 'abcd  \\n'; printf 'ignored secret' >&2").unwrap();
    assert_eq!(result, "abcd  ");
    assert!(run_credential_command("printf 'secret' >&2; exit 1").is_err());
    assert!(run_credential_command("printf ''").is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn keyring_label_is_one_argument_not_shell_code() {
    let label = "test; $(false)";
    let command = keyring_command(label).unwrap();
    let args: Vec<_> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert_eq!(command.get_program(), "secret-tool");
    assert_eq!(args, ["lookup", "application", "jerc", "account", label]);
}
