//! Each command takes only its own flags: one that belongs to another command is a usage
//! error naming both, and never runs the command.

use std::process::Command;

fn run(args: &[&str]) -> (Option<i32>, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_acnh-universal"))
        .args(args)
        .output()
        .unwrap();
    (
        output.status.code(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    )
}

#[test]
fn each_command_rejects_another_commands_flag() {
    let cases: &[(&[&str], &str)] = &[
        (&["check", "--target", "linux"], "--target"),
        (&["build", "--anyway"], "--anyway"),
        (&["play", "--target", "linux"], "--target"),
        (&["sync", "--pair"], "--pair"),
        (&["steam-add", "--game", "game"], "--game"),
        (&["hub", "--game", "game"], "--game"),
        (&["fleet", "--pair"], "--pair"),
        (&["dev", "--pair"], "--pair"),
        (&["manifest", "--pair"], "--pair"),
        (&["cloud-upload", "--pair"], "--pair"),
    ];
    for (args, flag) in cases {
        let (code, text) = run(args);
        assert_eq!(code, Some(2), "{args:?}: {text}");
        let line = format!(
            "{} does not take {flag}
",
            args[0]
        );
        assert!(text.starts_with(&line), "{args:?}: {text}");
    }
}
