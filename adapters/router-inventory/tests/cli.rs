use std::process::Command;

#[test]
fn no_installation_or_launch_on_an_invalid_request() {
    let home = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_router-inventory"));
    command
        .env_clear()
        .env("HOME", home.path())
        .current_dir(home.path());
    let result = command
        .args(["refresh", "private-input", "shadow"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&result.stderr).contains("private-input"));
    assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
}
