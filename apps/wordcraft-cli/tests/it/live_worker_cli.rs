//! `wordcraft-cli live-worker --exclusive-steps`: the command line wiring of the step switch.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const SECRET_A: &str = "relay-secret-for-tests-only-0123456789ab";
const SECRET_B: &str = "worker-secret-for-tests-only-0123456789";

fn worker(extra: &[&str], env: &[(&str, &str)]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli"));
    c.args(["live-worker", "--listen", "127.0.0.1:0", "--relay", "https://relay.example/craft", "--nextcloud", "https://cloud.example"])
        .args(extra)
        .env("CRAFT_RELAY_SECRET", SECRET_A)
        .env("CRAFT_WORKER_SECRET", SECRET_B)
        .env_remove("CRAFT_EXCLUSIVE_STEPS")
        .env_remove("CRAFT_STEP_AUDIT_ROUTE")
        .stdin(Stdio::null());
    for (k, v) in env {
        c.env(k, v);
    }
    c
}

/// Start the worker and read its stderr until it says it listens (or `wait` passes); kill it.
/// `None` when it exited on its own.
fn started(mut cmd: Command) -> Option<String> {
    let mut child: Child = cmd.stderr(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    let (tx, rx) = mpsc::channel();
    let stderr = child.stderr.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                return;
            }
        }
    });
    let mut seen = String::new();
    let listening = loop {
        match rx.recv_timeout(Duration::from_secs(20)) {
            Ok(line) => {
                seen.push_str(&line);
                seen.push('\n');
                if line.contains("listening on") {
                    break true;
                }
            }
            Err(_) => break false,
        }
    };
    let alive = child.try_wait().unwrap().is_none();
    let _ = child.kill();
    let _ = child.wait();
    (listening && alive).then_some(seen)
}

#[test]
fn a_flag_with_no_value_is_the_usual_error() {
    let out = worker(&["--exclusive-steps"], &[]).output().unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("--exclusive-steps requires a value"), "{err}");
    let out = worker(&["--exclusive-steps", "on", "--exclusive-steps", "off"], &[]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("duplicate --exclusive-steps"));
}

#[test]
fn a_bad_value_in_the_flag_or_the_environment_starts_the_worker_with_steps_off() {
    let seen = started(worker(&["--exclusive-steps", "maybe"], &[])).expect("the worker listens");
    assert!(seen.contains("exclusive steps are OFF") && seen.contains("maybe"), "{seen}");
    let seen = started(worker(&[], &[("CRAFT_EXCLUSIVE_STEPS", "ofv")])).expect("the worker listens");
    assert!(seen.contains("exclusive steps are OFF") && seen.contains("ofv"), "{seen}");
}

#[test]
fn a_good_flag_starts_the_worker_quietly_and_says_when_it_wins() {
    let seen = started(worker(&["--exclusive-steps", "off"], &[])).expect("the worker listens");
    assert!(!seen.contains("OFF"), "{seen}");
    let seen = started(worker(&["--exclusive-steps", "on"], &[("CRAFT_EXCLUSIVE_STEPS", "0")])).expect("the worker listens");
    assert!(seen.contains("--exclusive-steps on is used over CRAFT_EXCLUSIVE_STEPS=0"), "{seen}");
}

#[test]
fn help_lists_the_accepted_values() {
    let out = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli")).arg("--help").output().unwrap();
    let help = String::from_utf8_lossy(&out.stdout);
    assert!(help.contains("--exclusive-steps") && help.contains("on, 1, true, yes") && help.contains("off, 0, false, no"), "{help}");
}
