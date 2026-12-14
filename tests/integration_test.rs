//! Integration tests for the `apt-config` CLI — AAA pattern.

use std::path::PathBuf;
use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_apt-config"))
}

fn cfg_file(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("aptcfg-it-{}-{}", tag, std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("apt.conf")
}

fn run(args: &[&str]) -> std::process::Output {
    bin().args(args).output().unwrap()
}

fn stdout(o: &std::process::Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn set_get_dump_roundtrip() {
    // Arrange
    let f = cfg_file("roundtrip");
    let f = f.to_str().unwrap();

    // Act: set two keys
    assert!(run(&[
        "--file",
        f,
        "set",
        "Dir::Etc::SourceList",
        "/etc/apt/sources.list"
    ])
    .status
    .success());
    assert!(run(&["--file", f, "set", "Debug::NoLocking", "1"])
        .status
        .success());

    // Assert: get returns quoted scalar; dump lists both keys sorted
    let out = stdout(&run(&["--file", f, "get", "Dir::Etc::SourceList"]));
    assert_eq!(out.trim(), "\"/etc/apt/sources.list\"");
    let out = stdout(&run(&["--file", f, "dump"]));
    assert!(out.contains("Dir::Etc::SourceList"), "{out}");
    assert!(out.contains("Debug::NoLocking"), "{out}");
    let out = stdout(&run(&["--file", f, "list"]));
    assert!(out.contains("Debug::NoLocking"), "{out}");
}

#[test]
fn get_is_case_insensitive() {
    // Arrange
    let f = cfg_file("case");
    let f = f.to_str().unwrap();
    run(&["--file", f, "set", "APT::Keep-Downloaded-Packages", "true"]);

    // Act + Assert
    let out = stdout(&run(&["--file", f, "get", "apt::keep-downloaded-packages"]));
    assert_eq!(out.trim(), "\"true\"");
}

#[test]
fn unset_removes_key() {
    // Arrange
    let f = cfg_file("unset");
    let f = f.to_str().unwrap();
    run(&["--file", f, "set", "Foo::Bar", "baz"]);

    // Act
    assert!(run(&["--file", f, "unset", "Foo::Bar"]).status.success());

    // Assert
    let o = run(&["--file", f, "get", "Foo::Bar"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("key not set"));
}

#[test]
fn missing_file_reads_as_empty_config() {
    // Arrange: path that does not exist
    let f = cfg_file("missing").with_file_name("nonexistent.conf");
    let f = f.to_str().unwrap();

    // Act + Assert: dump succeeds with empty output
    let o = run(&["--file", f, "dump"]);
    assert!(o.status.success());
    assert!(stdout(&o).is_empty());
}

#[test]
fn help_exits_zero_on_stdout() {
    let o = run(&["--help"]);
    assert_eq!(o.status.code(), Some(0));
    assert!(stdout(&o).contains("usage: apt-config"));
    assert!(o.stderr.is_empty());
}

#[test]
fn usage_errors_exit_nonzero() {
    assert_eq!(run(&[]).status.code(), Some(2));
    assert_eq!(run(&["bogus"]).status.code(), Some(2));
    assert_eq!(run(&["--file"]).status.code(), Some(1));
    let f = cfg_file("usage");
    assert_eq!(
        run(&["--file", f.to_str().unwrap(), "get"]).status.code(),
        Some(2)
    );
    assert_eq!(
        run(&["--file", f.to_str().unwrap(), "set", "onlykey"])
            .status
            .code(),
        Some(2)
    );
}
