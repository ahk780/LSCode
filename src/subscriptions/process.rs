//! A provider's turn and the lifetime of its process are separate. In
//! particular, Codex may finish a turn and then wait on a background command.
//! A grandchild can also keep an inherited pipe open after the CLI exits.
use super::*;
use tokio::process::Child;

const ERROR_TAIL: usize = 64 * 1024;

async fn reap(child: &mut Child) {
    // Target just our CLI. A server the user asked to leave running can
    // legitimately outlive the provider that launched it.
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
}

/// Observe stdout, stderr and process exit together. The grace period starts
/// only on a protocol terminal, stdout EOF, or exit. An ordinary message,
/// a silent model and a long-running tool cannot start the clock.
pub(super) async fn collect_turn_output(
    mut child: Child,
    state: &mut StreamParser,
    cancel: &CancellationToken,
    mut on_event: impl FnMut(SubEvent) + Send,
    grace: Duration,
) -> Result<(), ApiError> {
    let name = state.kind.name();
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| ApiError::Network(format!("{name} stdout pipe unavailable.")))?;
    let mut lines = BufReader::new(stdout).lines();
    let mut stderr = child.stderr.take();
    let mut tail = Vec::new();
    let mut buf = [0u8; 8192];
    let mut output_closed = false;
    let mut status: Option<std::process::ExitStatus> = None;
    let mut deadline = None;

    loop {
        if cancel.is_cancelled() {
            if status.is_none() {
                reap(&mut child).await;
            }
            return Err(ApiError::Cancelled);
        }
        if status.is_some() && (output_closed || state.terminal) && stderr.is_none() {
            break;
        }
        if deadline.is_none() && (state.terminal || output_closed || status.is_some()) {
            deadline = Some(tokio::time::Instant::now() + grace);
        }
        let expired = async {
            match deadline {
                Some(end) => tokio::time::sleep_until(end).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            _ = cancel.cancelled() => continue,
            _ = expired => {
                if status.is_none() {
                    // Do not turn our own cleanup into a spurious provider error.
                    reap(&mut child).await;
                    if cancel.is_cancelled() {
                        return Err(ApiError::Cancelled);
                    }
                    if !state.terminal {
                        return Err(ApiError::Network(format!("{name} closed its output without confirming completion and did not exit.")));
                    }
                }
                break;
            }
            result = child.wait(), if status.is_none() => {
                status = Some(result.map_err(|e| ApiError::Network(format!("{name} exited unexpectedly: {e}")))?);
            }
            result = lines.next_line(), if !output_closed => match result {
                Ok(Some(line)) => state.feed_line(&line, &mut on_event),
                Ok(None) => output_closed = true,
                Err(_) if state.terminal => output_closed = true,
                Err(e) => {
                    if status.is_none() { reap(&mut child).await; }
                    return Err(ApiError::Network(format!("Lost output from {name}: {e}")));
                }
            },
            // Reading in this loop avoids a detached read_to_end that can
            // outlive both the session and the process holding the pipe.
            result = async { stderr.as_mut().unwrap().read(&mut buf).await }, if stderr.is_some() => match result {
                Ok(0) | Err(_) => stderr = None,
                Ok(n) => {
                    tail.extend_from_slice(&buf[..n]);
                    if tail.len() > ERROR_TAIL {
                        tail.drain(..tail.len() - ERROR_TAIL);
                    }
                }
            }
        }
    }
    if state.is_error || status.is_some_and(|s| !s.success()) {
        let stderr_text = String::from_utf8_lossy(&tail);
        let message = if !state.error_message.is_empty() {
            state.error_message.clone()
        } else if !state.result_text.is_empty() && state.is_error {
            state.result_text.clone()
        } else if !stderr_text.trim().is_empty() {
            stderr_text.trim().to_owned()
        } else if let Some(code) = status.and_then(|s| s.code()) {
            format!("{name} exited with status {code}")
        } else {
            format!("{name} failed to complete its turn.")
        };
        return Err(ApiError::Server {
            status: 500,
            code: "subscription_cli_error".to_string(),
            message: friendly_cli_error(state.kind, &message),
        });
    }
    if state.emitted_text.is_empty() && !state.result_text.is_empty() {
        on_event(SubEvent::Text(state.result_text.clone()));
        state.emitted_text = state.result_text.clone();
    }
    if state.emitted_text.trim().is_empty() && state.permission_denials > 0 {
        let stderr_text = String::from_utf8_lossy(&tail);
        let n = state.permission_denials;
        let message = if !stderr_text.trim().is_empty() {
            friendly_cli_error(state.kind, stderr_text.trim())
        } else {
            format!(
                "{name} produced no output because {n} tool permission request{} auto-denied in headless mode.",
                if n == 1 { " was" } else { "s were" }
            )
        };
        return Err(ApiError::Server {
            status: 403,
            code: "subscription_permission_denied".to_string(),
            message,
        });
    }
    Ok(())
}
