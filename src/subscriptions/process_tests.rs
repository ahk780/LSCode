//! Exercise the native CLI reader with real pipes and independently exiting
//! processes. Only this unit-test executable is ever launched.
use super::*;
use std::io::{Read as _, Write as _};
use tokio::process::Child;

const CASE: &str = "LSCODE_SUBSCRIPTION_PROCESS_FIXTURE";
const GRACE: Duration = Duration::from_millis(120);
const LIMIT: Duration = Duration::from_secs(3);
const COMPLETED: &str = r#"{"type":"turn.completed","usage":{"input_tokens":813,"cached_input_tokens":205,"output_tokens":37}}"#;
const MESSAGE: &str = r#"{"type":"item.completed","item":{"type":"agent_message","id":"final","text":"Verified."}}"#;

pub(super) fn fixture_command(case: &str) -> std::process::Command {
    let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "--exact",
        "subscriptions::process_tests::mock_cli",
        "--test-threads=1",
        "--nocapture",
    ])
    .env(CASE, case);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn spawn(case: &str) -> Child {
    Command::from(fixture_command(case))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

fn send(line: &str) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}").unwrap();
    out.flush().unwrap();
}

#[test]
fn mock_cli() {
    let Ok(case) = std::env::var(CASE) else { return };
    let linger = Duration::from_secs(4);
    // Separate JSON from the test runner's "test ... " prefix on stdout.
    send("");
    match case.as_str() {
        "queued_follow_up" => {
            let mut prompt = String::new();
            std::io::stdin().read_to_string(&mut prompt).unwrap();
            if prompt.contains("Is it better now?") {
                assert!(prompt.contains("Assistant: Verified."));
                assert!(!prompt.contains("[LS Code collaboration evidence]"));
                assert!(!prompt.contains("Evidence F1."));
                send(r#"{"type":"thread.started","thread_id":"ordinary-thread"}"#);
                send(r#"{"type":"item.completed","item":{"type":"agent_message","id":"reply","text":"Follow-up answered."}}"#);
                send(COMPLETED);
                return;
            }
            assert!(prompt.contains("[LS Code collaboration evidence]"));
            assert!(prompt.contains("Evidence F1."));
            send(r#"{"type":"thread.started","thread_id":"private-team-thread"}"#);
            send(MESSAGE);
            send(COMPLETED);
            // Outlast the parent test's deadline. Success requires the reader to
            // act on turn.completed while the child's pipes are still open.
            std::thread::sleep(Duration::from_secs(45));
            return;
        }
        "progress" => {
            send(r#"{"type":"thread.started","thread_id":"offline-thread"}"#);
            send(r#"{"type":"item.completed","item":{"type":"agent_message","id":"progress","text":"Checking. "}}"#);
            // A progress message is not the end of a turn. A tool may start
            // after a silence longer than the terminal cleanup grace period.
            std::thread::sleep(GRACE * 2);
            send(r#"{"type":"item.started","item":{"type":"command_execution","id":"check","command":"mock check"}}"#);
            send(r#"{"type":"item.completed","item":{"type":"command_execution","id":"check","exit_code":0,"aggregated_output":"ok"}}"#);
            send(MESSAGE);
            send(COMPLETED);
        }
        "failed" => send(r#"{"type":"turn.failed","error":{"message":"fixture rejected the task"}}"#),
        "exit_error" => {
            eprintln!("fixture exited unsuccessfully");
            std::process::exit(17);
        }
        "no_terminal" => send(MESSAGE),
        "partial_exit" => {
            send(MESSAGE);
            return;
        }
        "completed" => send(&format!("{MESSAGE}\n{COMPLETED}")),
        "agy" => send(
            r#"{"event":"result","result":{"conversation_id":"offline-agy","status":"SUCCESS","response":"Verified.","usage":{"input_tokens":813,"output_tokens":37,"cache_read_tokens":205}}}"#,
        ),
        "hold_both" | "hold_stderr" => {
            send(MESSAGE);
            send(COMPLETED);
            // Reproduce a CLI exiting while a browser it launched inherits
            // output handles. Waiting here would defeat the purpose of the test.
            let mut descendant = fixture_command("descendant");
            descendant.stdin(Stdio::inherit()).stderr(Stdio::inherit());
            if case == "hold_stderr" {
                descendant.stdout(Stdio::null());
            }
            let _descendant = descendant.spawn().unwrap();
            return;
        }
        "descendant" => {
            // The outer test owns the stdin writer and closes it on return.
            // Keep a short independent timeout even if the test is interrupted.
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = std::io::stdin().read(&mut [0]);
                let _ = tx.send(());
            });
            let _ = rx.recv_timeout(linger);
            return;
        }
        "silent" => {}
        _ => panic!("unknown CLI fixture"),
    }
    std::thread::sleep(linger);
}

async fn collect(child: Child, kind: SubKind) -> (Result<(), ApiError>, StreamParser, Vec<SubEvent>) {
    let mut state = StreamParser::new(kind, 64_000, false);
    let mut events = Vec::new();
    let cancel = CancellationToken::new();
    let output = collect_turn_output(child, &mut state, &cancel, |ev| events.push(ev), GRACE);
    let result = tokio::time::timeout(LIMIT, output)
        .await
        .expect("CLI collection waited for the hanging process or pipe");
    (result, state, events)
}

fn assert_usage(state: &StreamParser) {
    assert_eq!(
        (state.usage.input_tokens, state.usage.cached_tokens, state.usage.output_tokens),
        (813, 205, 37)
    );
}

#[tokio::test]
async fn delayed_codex_tool_and_final_text_survive_hanging_process() {
    let (result, state, events) = collect(spawn("progress"), SubKind::Codex).await;
    result.unwrap();
    assert_eq!(state.session_id.as_deref(), Some("offline-thread"));
    assert_eq!(state.emitted_text, "Checking. Verified.");
    assert_usage(&state);
    assert!(
        matches!(&events[..], [
        SubEvent::Text(first), SubEvent::ToolStarted { id, .. },
        SubEvent::ToolFinished { id: finished, ok: true, .. }, SubEvent::Text(last)
    ] if first == "Checking. " && id == "check" && finished == id && last == "Verified."),
        "{events:?}"
    );
}

#[tokio::test]
async fn terminal_failure_and_nonzero_exit_propagate_cli_errors() {
    for (case, reason) in [
        ("failed", "fixture rejected the task"),
        ("exit_error", "fixture exited unsuccessfully"),
    ] {
        let (result, _, _) = collect(spawn(case), SubKind::Codex).await;
        let error = result.unwrap_err();
        assert!(error.to_string().contains(reason), "{case}: {error}");
    }
}

#[tokio::test]
async fn exited_cli_does_not_wait_for_descendant_stdout_or_stderr() {
    for case in ["hold_both", "hold_stderr"] {
        let mut child = spawn(case);
        let release = child.stdin.take().unwrap();
        let (result, state, _) = collect(child, SubKind::Codex).await;
        drop(release);
        result.unwrap();
        assert_eq!(state.emitted_text, "Verified.");
        assert_usage(&state);
    }
}

#[tokio::test]
async fn cancellation_interrupts_silent_output_and_terminal_cleanup() {
    for case in ["no_terminal", "completed"] {
        let mut state = StreamParser::new(SubKind::Codex, 64_000, false);
        let cancel = CancellationToken::new();
        let signal = cancel.clone();
        let output = collect_turn_output(
            spawn(case),
            &mut state,
            &cancel,
            move |ev| {
                if matches!(ev, SubEvent::Text(_)) {
                    let signal = signal.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(80)).await;
                        signal.cancel();
                    });
                }
            },
            Duration::from_secs(2),
        );
        let result = tokio::time::timeout(LIMIT, output)
            .await
            .expect("Stop did not interrupt CLI collection");
        assert!(matches!(result, Err(ApiError::Cancelled)), "{case}: {result:?}");
        assert_eq!(state.emitted_text, "Verified.");
        if case == "completed" {
            assert_usage(&state);
        }
    }
}

#[tokio::test]
async fn closed_stdout_without_terminal_marker_cannot_complete_a_hanging_turn() {
    // Supply a real, closed pipe containing an intermediate message while the
    // process being waited on stays alive. This avoids platform-specific close().
    let mut stuck = spawn("silent");
    let mut source = spawn("partial_exit");
    let _keep_open = stuck.stdout.replace(source.stdout.take().unwrap());
    assert!(source.wait().await.unwrap().success());
    let (result, state, _) = collect(stuck, SubKind::Codex).await;
    assert!(result.is_err(), "stdout EOF is insufficient while the CLI is still running");
    assert_eq!(state.emitted_text, "Verified.");
}

#[tokio::test]
async fn antigravity_terminal_result_is_emitted_once_even_if_process_lingers() {
    let (result, state, events) = collect(spawn("agy"), SubKind::Antigravity).await;
    result.unwrap();
    assert_eq!(state.session_id.as_deref(), Some("offline-agy"));
    assert_usage(&state);
    assert!(matches!(&events[..], [SubEvent::Text(text)] if text == "Verified."), "{events:?}");
}
