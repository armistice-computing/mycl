use std::{fs, process::Command};

#[test]
fn cli_converts_once_without_logging_source() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("input.json");
    let output = tmp.path().join("vault");
    let raw = br#"{"id":"private-sentinel","name":"Workspace","lists":[],"cards":[]}"#;
    fs::write(&input, raw).unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_trello-import"))
            .arg(&input)
            .arg(&output)
            .output()
            .unwrap()
    };
    let first = run();
    assert!(first.status.success());
    assert!(first.stdout.is_empty() && first.stderr.is_empty());
    let second = run();
    assert!(!second.status.success());
    assert!(!String::from_utf8_lossy(&second.stderr).contains("private-sentinel"));
    assert_eq!(fs::read(output.join("original.json")).unwrap(), raw);
}
