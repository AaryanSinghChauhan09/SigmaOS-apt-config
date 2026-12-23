//! Integration tests for the `apt-config` CLI — AAA pattern.
//! Mirrors real `apt-config(8)` semantics: `shell`/`dump` commands,
//! `-o`/`-c`/`--empty`/`--format` options, `E:`/`W:` diagnostics,
//! exit code 100 on errors.

use std::path::PathBuf;
use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_apt-config"))
}

fn run(args: &[&str]) -> std::process::Output {
    bin().args(args).output().unwrap()
}

fn stdout(o: &std::process::Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &std::process::Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn temp_conf(tag: &str, body: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("aptcfg-it-{}-{}", tag, std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("test.conf");
    std::fs::write(&f, body).unwrap();
    f
}

#[test]
fn shell_prints_quoted_pairs() {
    // Arrange + Act
    let o = run(&["-o", "Foo::Bar=baz qux", "shell", "FOO", "Foo::Bar"]);

    // Assert
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(stdout(&o), "FOO='baz qux'\n");
}

#[test]
fn shell_quotes_single_quotes() {
    // Arrange + Act
    let o = run(&["-o", "Foo::Bar=it's", "shell", "FOO", "Foo::Bar"]);

    // Assert
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(stdout(&o), "FOO='it'\\''s'\n");
}

#[test]
fn shell_missing_key_prints_nothing() {
    // Arrange + Act: key does not exist → no output line.
    let o = run(&["shell", "FOO", "Foo::NoSuchKey999"]);

    // Assert
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).is_empty());
}

#[test]
fn shell_odd_arguments_error() {
    // Arrange + Act
    let o = run(&["shell", "FOO"]);

    // Assert
    assert_eq!(o.status.code(), Some(100));
    assert!(
        stderr(&o).contains("Arguments not in pairs"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn dump_lists_option_set_keys() {
    // Arrange + Act
    let o = run(&["-o", "Foo::Bar=baz", "dump"]);

    // Assert: default dump format `%F "%v";`
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("Foo::Bar \"baz\";"), "{}", stdout(&o));
}

#[test]
fn dump_pattern_limits_output() {
    // Arrange + Act
    let o = run(&["-o", "Foo::Bar=baz", "-o", "Other::Thing=1", "dump", "Foo"]);

    // Assert: pattern names a subtree root.
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    assert!(out.contains("Foo::Bar"), "{out}");
    assert!(!out.contains("Other::Thing"), "{out}");
}

#[test]
fn dump_empty_and_format_options() {
    // Arrange + Act: --empty=false suppresses empty-value nodes;
    // --format changes the record format.
    let o = run(&[
        "--empty=false",
        "--format=%F=%v\n",
        "-o",
        "Foo::Bar=baz",
        "dump",
        "Foo",
    ]);

    // Assert
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("Foo::Bar=baz"), "{}", stdout(&o));
    assert!(!stdout(&o).contains("Foo::Bar;"), "{}", stdout(&o));
}

#[test]
fn option_requires_equals() {
    // Arrange + Act: `-o` consumes the next argv element as its argument.
    let o = run(&["-o", "Foo::Bar", "dump"]);

    // Assert
    assert_eq!(o.status.code(), Some(100));
    assert!(stderr(&o).contains("must have an =<val>"), "{}", stderr(&o));
}

#[test]
fn option_attached_equals_form() {
    // Arrange + Act: `-oFoo::Bar=baz` and `-o=Foo::Bar=baz` both work.
    let o1 = run(&["-oFoo::Bar=baz", "shell", "X", "Foo::Bar"]);
    let o2 = run(&["-o=Foo::Bar=baz", "shell", "X", "Foo::Bar"]);

    // Assert
    assert_eq!(stdout(&o1), "X='baz'\n");
    assert_eq!(stdout(&o2), "X='baz'\n");
}

#[test]
fn config_file_loads_values() {
    // Arrange
    let f = temp_conf("load", "Foo::FromFile \"hello world\";\n");
    let f = f.to_str().unwrap();

    // Act
    let o = run(&["-c", f, "shell", "X", "Foo::FromFile"]);

    // Assert
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(stdout(&o), "X='hello world'\n");
}

#[test]
fn missing_config_file_warns_and_fails() {
    // Arrange + Act
    let o = run(&["-c", "/nonexistent/apt.conf", "dump"]);

    // Assert
    assert_eq!(o.status.code(), Some(100));
    assert!(
        stderr(&o).contains("Unable to read /nonexistent/apt.conf"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn syntax_error_exits_100() {
    // Arrange
    let f = temp_conf("syntax", "Foo::Bar \"unterminated\n");
    let f = f.to_str().unwrap();

    // Act
    let o = run(&["-c", f, "dump"]);

    // Assert
    assert_eq!(o.status.code(), Some(100));
    assert!(stderr(&o).contains("Syntax error"), "{}", stderr(&o));
}

#[test]
fn keys_are_case_insensitive() {
    // Arrange + Act
    let o = run(&[
        "-o",
        "APT::Keep-Downloaded-Packages=true",
        "shell",
        "X",
        "apt::keep-downloaded-packages",
    ]);

    // Assert
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(stdout(&o), "X='true'\n");
}

#[test]
fn invalid_operation_exits_100() {
    // Arrange + Act
    let o = run(&["bogus"]);

    // Assert
    assert_eq!(o.status.code(), Some(100));
    assert!(
        stderr(&o).contains("Invalid operation bogus"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn help_exits_zero_on_stdout() {
    let o = run(&["--help"]);
    assert_eq!(o.status.code(), Some(0));
    assert!(stdout(&o).contains("Usage: apt-config"));
}

#[test]
fn version_exits_zero() {
    // Reference prints the APT suite version: "apt 2.8.4 (amd64)".
    let o = run(&["--version"]);
    assert_eq!(o.status.code(), Some(0));
    assert!(stdout(&o).starts_with("apt "), "{}", stdout(&o));
}

#[test]
fn no_command_exits_1_with_help() {
    let o = run(&[]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stdout(&o).contains("Usage: apt-config"));
}

#[test]
fn unknown_option_exits_100() {
    // Arrange + Act
    let o = run(&["--definitely-not-an-option", "dump"]);

    // Assert
    assert_eq!(o.status.code(), Some(100));
    assert!(stderr(&o).contains("not understood"), "{}", stderr(&o));
}

#[test]
fn double_dash_ends_options() {
    // Arrange + Act: `--` makes the rest operands.
    let o = run(&["--", "-o", "Foo::Bar=baz"]);

    // Assert: first operand "-o" is an invalid operation.
    assert_eq!(o.status.code(), Some(100));
    assert!(
        stderr(&o).contains("Invalid operation -o"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn dump_default_includes_builtin_defaults() {
    // Arrange + Act: real apt-config always dumps the builtin tree.
    let o = run(&["dump", "APT::Install-Recommends"]);

    // Assert
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(
        stdout(&o).contains("APT::Install-Recommends"),
        "{}",
        stdout(&o)
    );
}
