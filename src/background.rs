//! Background jobs: commands that keep running while the work goes on.
//!
//! A dev server, a file watcher or a long build is started with the shell tool's `background`
//! option. It gets a number; its output is collected and read on request; it is stopped on request,
//! and in any case when the session ends, together with everything it started.

#[cfg(any(not(windows), test))]
use crate::proc::Quiet;
use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

/// Output kept per job; older text is dropped from the front.
const MAX_KEPT: usize = 6 * 1024 * 1024;
const MAX_JOBS: usize = 8;

/// Monotonic ring buffer tracking total bytes ever dropped from the front so `Job.read_to`
/// never drifts, skips new logs, or slices mid-UTF-8 character after trimming.
#[derive(Default)]
struct OutputBuf {
    text: String,
    dropped: usize,
}

struct Job {
    command: String,
    pid: u32,
    started: Instant,
    /// Everything the job has printed that is still kept, plus cumulative dropped byte offset.
    output: Arc<Mutex<OutputBuf>>,
    /// Monotonic cumulative byte offset already handed to the model.
    read_to: usize,
    /// Set when the job has ended: its exit code, if it had one.
    ended: Arc<Mutex<Option<Option<i32>>>>,
    /// The model has been told how the job ended (it read that, or it stopped the job itself).
    told: bool,
    stop: CancellationToken,
    exited: Arc<tokio::sync::Notify>,
    output_notify: Arc<tokio::sync::Notify>,
    /// On Windows the job and everything it starts, held together. It ends them when the job is
    /// stopped and when the session lets go of it, also when LS Code itself is ended without a
    /// chance to tidy up: a dev server no longer stays behind holding its port.
    #[cfg(windows)]
    _tree: Option<Arc<crate::proc::Tree>>,
}

#[derive(Default)]
struct Inner {
    evidence: crate::evidence::Store,
    next: u32,
    jobs: BTreeMap<u32, Job>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        for job in self.jobs.values() {
            job.stop.cancel();
            kill_tree(job.pid);
        }
    }
}

/// The jobs of one session. Cheap to clone; all clones share the same jobs.
#[derive(Clone, Default)]
pub struct Jobs(Arc<Mutex<Inner>>);

pub struct JobInfo {
    pub id: u32,
    pub command: String,
    pub running: bool,
    pub secs: u64,
}

/// Ends a process and everything it started. A shell that is killed alone leaves its children running.
pub(crate) fn kill_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(windows)]
    crate::proc::end_tree(pid);
    #[cfg(not(windows))]
    {
        // The job leads its own process group, so the whole group can be signalled.
        let group = format!("-{pid}");
        let _ = std::process::Command::new("kill").quiet().args(["-TERM", "--", &group]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(2));
            let _ = std::process::Command::new("kill").quiet().args(["-KILL", "--", &group]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        });
    }
}

/// How many of these bytes can be turned into text now: all of them, unless they end in the middle
/// of a character. A read from a pipe ends wherever the pipe's buffer does, and a character cut in
/// two used to come out as two "unknown character" marks.
fn whole_chars(bytes: &[u8]) -> usize {
    match std::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        // `error_len` is None exactly when the bytes end inside a character that may still be completed.
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        Err(_) => {
            // Bytes that are wrong somewhere: only an unfinished character at the very end is held back.
            let tail = bytes.len().saturating_sub(3);
            (tail..bytes.len()).find(|&i| matches!(std::str::from_utf8(&bytes[i..]), Err(e) if e.valid_up_to() == 0 && e.error_len().is_none())).unwrap_or(bytes.len())
        }
    }
}

fn append_chunk(output: &Mutex<OutputBuf>, chunk: &str) {
    if chunk.is_empty() {
        return;
    }
    let mut o = output.lock().unwrap();
    o.text.push_str(chunk);
    // Cap unread background output in memory so noisy dev servers can never exhaust RAM.
    let cap = MAX_KEPT + 400_000;
    if o.text.len() > cap {
        let mut cut = o.text.len() - MAX_KEPT;
        while cut < o.text.len() && !o.text.is_char_boundary(cut) {
            cut += 1;
        }
        o.text.drain(..cut);
        o.dropped = o.dropped.saturating_add(cut);
    }
}

impl Jobs {
    pub fn output_preview(&self, text: &str, limit: usize) -> String {
        self.0.lock().unwrap().evidence.preview(text, limit)
    }
    pub fn clear_evidence(&self) {
        self.0.lock().unwrap().evidence = Default::default();
    }
    pub fn evidence(&self, args: &serde_json::Value) -> Result<String, String> {
        self.0.lock().unwrap().evidence.read(args)
    }
    /// Returns `Some(code)` when `id` has already exited with a non-zero exit code.
    pub fn nonzero_exit(&self, id: u32) -> Option<i32> {
        let inner = self.0.lock().unwrap();
        let job = inner.jobs.get(&id)?;
        match *job.ended.lock().unwrap() {
            Some(Some(code)) if code != 0 => Some(code),
            _ => None,
        }
    }

    /// Starts `cmd` (already set up with its shell, folder and environment) as a job.
    /// Returns its number and what it printed in its first moments.
    pub async fn start(&self, mut cmd: tokio::process::Command, command: &str) -> Result<(u32, String), String> {
        if self.0.lock().unwrap().jobs.values().filter(|j| j.ended.lock().unwrap().is_none()).count() >= MAX_JOBS {
            return Err(format!("{MAX_JOBS} background jobs are already running. Stop one with shell_stop first."));
        }
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().map_err(|e| format!("Could not start the command: {e}"))?;
        let pid = child.id().unwrap_or(0);
        #[cfg(windows)]
        let tree = Arc::new(crate::proc::Tree::of(&child));
        let output = Arc::new(Mutex::new(OutputBuf::default()));
        let ended = Arc::new(Mutex::new(None));
        let stop = CancellationToken::new();
        let exited = Arc::new(tokio::sync::Notify::new());
        let output_notify = Arc::new(tokio::sync::Notify::new());
        // Register and enable early-exit notification BEFORE spawning the waiter task so a process
        // that crashes in <1 ms never misses notify_waiters() and stalls the full 2.5 s startup wait.
        let early_exit = exited.notified();
        tokio::pin!(early_exit);
        early_exit.as_mut().enable();
        for mut pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Unpin + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Unpin + Send>)].into_iter().flatten() {
            let output = output.clone();
            let output_notify = output_notify.clone();
            tokio::spawn(async move {
                // Chunked lossy UTF-8 reader: survives Windows CP1252 / arbitrary binary bytes and
                // flushes `\r`-only progress spinners immediately without waiting for `\n`.
                let mut buf = [0u8; 8192];
                // The first bytes of a character whose rest comes with the next read.
                let mut held: Vec<u8> = Vec::new();
                loop {
                    match pipe.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            held.extend_from_slice(&buf[..n]);
                            let whole = whole_chars(&held);
                            append_chunk(&output, &String::from_utf8_lossy(&held[..whole]));
                            output_notify.notify_waiters();
                            held.drain(..whole);
                        }
                    }
                }
                if !held.is_empty() {
                    append_chunk(&output, &String::from_utf8_lossy(&held));
                    output_notify.notify_waiters();
                }
            });
        }
        {
            let (ended, stop, exited) = (ended.clone(), stop.clone(), exited.clone());
            #[cfg(windows)]
            let tree = tree.clone();
            tokio::spawn(async move {
                let code = tokio::select! {
                    s = child.wait() => s.ok().and_then(|s| s.code()),
                    _ = stop.cancelled() => {
                        #[cfg(windows)]
                        tree.end();
                        kill_tree(pid);
                        let _ = child.kill().await;
                        None
                    }
                };
                *ended.lock().unwrap() = Some(code);
                exited.notify_waiters();
            });
        }
        let id = {
            let mut inner = self.0.lock().unwrap();
            inner.next += 1;
            let id = inner.next;
            inner.jobs.insert(id, Job {
                command: command.to_string(),
                pid,
                started: Instant::now(),
                output,
                read_to: 0,
                ended,
                told: false,
                stop,
                exited: exited.clone(),
                output_notify,
                #[cfg(windows)]
                _tree: Some(tree),
            });
            id
        };
        // Wait briefly for initial output, waking right away if the command finishes early.
        let _ = tokio::time::timeout(Duration::from_millis(2500), early_exit).await;
        // If it just exited, give pipe reader tasks a short beat to flush final stdout/stderr lines.
        if self.0.lock().unwrap().jobs.get(&id).and_then(|j| *j.ended.lock().unwrap()).is_some() {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        Ok((id, self.read(id).unwrap_or_default()))
    }

    /// What the job has printed since the last read, followed by whether it is still running.
    pub fn read(&self, id: u32) -> Result<String, String> {
        let mut inner = self.0.lock().unwrap();
        let known: Vec<String> = inner.jobs.keys().map(|k| k.to_string()).collect();
        let job = inner.jobs.get_mut(&id).ok_or_else(|| if known.is_empty() { "There are no background jobs.".to_string() } else { format!("There is no background job {id}. Jobs: {}.", known.join(", ")) })?;
        let (fresh, skipped) = {
            let mut out = job.output.lock().unwrap();
            // Old output is dropped once there is a lot; monotonic `dropped` keeps `read_to` exact.
            if out.text.len() > MAX_KEPT {
                let mut cut = out.text.len() - MAX_KEPT;
                while cut < out.text.len() && !out.text.is_char_boundary(cut) {
                    cut += 1;
                }
                out.text.drain(..cut);
                out.dropped = out.dropped.saturating_add(cut);
            }
            let skipped = out.dropped.saturating_sub(job.read_to);
            let mut rel = job.read_to.saturating_sub(out.dropped).min(out.text.len());
            while rel < out.text.len() && !out.text.is_char_boundary(rel) {
                rel += 1;
            }
            let text = out.text[rel..].to_string();
            job.read_to = out.dropped.saturating_add(out.text.len());
            (text, skipped)
        };
        let ended = *job.ended.lock().unwrap();
        if ended.is_some() {
            job.told = true;
        }
        let state = match ended {
            None => format!("(job {id} is still running, {}s so far)", job.started.elapsed().as_secs()),
            Some(Some(0)) => format!("(job {id} has finished)"),
            Some(Some(code)) => format!("(job {id} ended with exit code {code})"),
            Some(None) => format!("(job {id} was stopped)"),
        };
        let cleaned = crate::tools::clean_shell_output(fresh.trim_end());
        let clipped = inner.evidence.preview(&cleaned, 30_000);
        let body = if skipped > 0 && !clipped.is_empty() {
            format!("[... skipped {} bytes of older unread output ...]\n{clipped}", crate::tools::thousands(skipped as u64))
        } else {
            clipped
        };
        Ok(if body.is_empty() { format!("No new output.\n{state}") } else { format!("{body}\n{state}") })
    }

    /// The same as `read`, after waiting for something worth reading: the job ending, or `until`
    /// (a regular expression) turning up in what it has printed since the last read, for at most
    /// `wait`. With no wait asked for it still waits a moment when there is nothing new, so a model
    /// that asks again at once does not pay a whole round trip to be told "no new output".
    ///
    /// Before this the only way to wait for a server's ready line or the end of a build was to ask
    /// again and again, each time a full request to the model, and after a few identical calls the
    /// loop guard ended the task.
    /// Non-destructively inspects a job's retained output with optional `tail_lines` and/or `grep`
    /// regex filter without advancing the incremental `read_to` cursor.
    pub fn read_inspect(&self, id: u32, tail_lines: Option<usize>, grep: Option<&regex::Regex>) -> Result<String, String> {
        let mut inner = self.0.lock().unwrap();
        let known: Vec<String> = inner.jobs.keys().map(|k| k.to_string()).collect();
        let job = inner.jobs.get(&id).ok_or_else(|| if known.is_empty() { "There are no background jobs.".to_string() } else { format!("There is no background job {id}. Jobs: {}.", known.join(", ")) })?;
        let raw = job.output.lock().unwrap().text.clone();
        let ended = *job.ended.lock().unwrap();
        let state = match ended {
            None => format!("(job {id} is still running, {}s so far)", job.started.elapsed().as_secs()),
            Some(Some(0)) => format!("(job {id} has finished)"),
            Some(Some(code)) => format!("(job {id} ended with exit code {code})"),
            Some(None) => format!("(job {id} was stopped)"),
        };
        let cleaned = crate::tools::clean_shell_output(raw.trim_end());
        let mut lines: Vec<&str> = cleaned.lines().collect();
        if let Some(re) = grep {
            lines.retain(|l| re.is_match(l));
        }
        if let Some(n) = tail_lines {
            let keep = n.clamp(1, 2000);
            if lines.len() > keep {
                lines.drain(..lines.len() - keep);
            }
        }
        let body = inner.evidence.preview(&lines.join("\n"), 30_000);
        Ok(if body.is_empty() {
            format!("No matching output.\n{state}")
        } else {
            format!("{body}\n{state}")
        })
    }

    pub async fn read_when(&self, id: u32, wait: Option<Duration>, until: Option<&regex::Regex>, cancel: &CancellationToken) -> Result<String, String> {
        let notifiers = {
            let inner = self.0.lock().unwrap();
            inner.jobs.get(&id).map(|j| (j.exited.clone(), j.output_notify.clone()))
        };
        let Some((exited_n, output_n)) = notifiers else {
            return self.read(id);
        };
        // Check whether the job ended, `until` matched (including the last 64 KB of already-printed
        // output so a ready line printed during start() never stalls for 30s), or new output arrived.
        let look = |me: &Self| -> Option<(bool, bool, bool)> {
            let inner = me.0.lock().unwrap();
            let job = inner.jobs.get(&id)?;
            let out = job.output.lock().unwrap();
            let mut rel = job.read_to.saturating_sub(out.dropped).min(out.text.len());
            while rel < out.text.len() && !out.text.is_char_boundary(rel) {
                rel += 1;
            }
            let unread = &out.text[rel..];
            let hit = until.is_some_and(|re| {
                // Search unread tail first, then fall back to the most recent 64 KB of retained output.
                let mut u_from = unread.len().saturating_sub(256 * 1024);
                while u_from < unread.len() && !unread.is_char_boundary(u_from) {
                    u_from += 1;
                }
                if re.is_match(&crate::tools::clean_shell_output(&unread[u_from..])) {
                    return true;
                }
                let mut r_from = out.text.len().saturating_sub(64 * 1024);
                while r_from < out.text.len() && !out.text.is_char_boundary(r_from) {
                    r_from += 1;
                }
                re.is_match(&crate::tools::clean_shell_output(&out.text[r_from..]))
            });
            Some((job.ended.lock().unwrap().is_some(), hit, !unread.trim().is_empty()))
        };
        let asked = wait.is_some() || until.is_some();
        let limit = wait.unwrap_or(Duration::from_secs(if until.is_some() { 30 } else { 2 })).min(Duration::from_secs(600));
        let started = Instant::now();
        let mut timed_out = false;
        loop {
            // Enable both notifies BEFORE checking state so a wakeup between `look` and `select!` is never missed.
            let out_wait = output_n.notified();
            let exit_wait = exited_n.notified();
            tokio::pin!(out_wait);
            tokio::pin!(exit_wait);
            out_wait.as_mut().enable();
            exit_wait.as_mut().enable();

            let Some((ended, hit, fresh)) = look(self) else { break };
            if ended || hit || (!asked && fresh) {
                break;
            }
            let Some(rem) = limit.checked_sub(started.elapsed()) else {
                timed_out = asked;
                break;
            };
            tokio::select! {
                _ = out_wait => {}
                _ = exit_wait => {}
                _ = tokio::time::sleep(rem) => {
                    timed_out = asked;
                    break;
                }
                _ = cancel.cancelled() => return Err("Stopped.".to_string()),
            }
        }
        let text = self.read(id)?;
        Ok(if timed_out {
            let what = if until.is_some() { "the awaited text did not appear" } else { "the job did not end" };
            format!("{text}\n(waited {}s: {what})", started.elapsed().as_secs())
        } else {
            text
        })
    }

    /// Stops a job and returns its last output.
    pub async fn stop(&self, id: u32) -> Result<String, String> {
        let pending = {
            let inner = self.0.lock().unwrap();
            let job = inner.jobs.get(&id).ok_or_else(|| format!("There is no background job {id}."))?;
            if job.ended.lock().unwrap().is_some() {
                None
            } else {
                Some((job.stop.clone(), job.exited.clone(), job.ended.clone()))
            }
        };
        if let Some((stop, exited, ended)) = pending {
            let wait = exited.notified();
            tokio::pin!(wait);
            wait.as_mut().enable();
            stop.cancel();
            if ended.lock().unwrap().is_none() {
                let _ = tokio::time::timeout(Duration::from_secs(8), wait).await;
            }
        }
        self.read(id)
    }

    /// What the user sees with `/jobs <n>`: the end of the job's output. Unlike `read`, it takes
    /// nothing away from what the model has still to read.
    pub fn show(&self, id: u32) -> Result<String, String> {
        let inner = self.0.lock().unwrap();
        let job = inner.jobs.get(&id).ok_or_else(|| format!("There is no background job {id}."))?;
        let out = job.output.lock().unwrap();
        let mut from = out.text.len().saturating_sub(6000);
        while from < out.text.len() && !out.text.is_char_boundary(from) {
            from += 1;
        }
        let state = match *job.ended.lock().unwrap() {
            None => format!("(job {id} is still running, {}s so far)", job.started.elapsed().as_secs()),
            Some(Some(0)) => format!("(job {id} has finished)"),
            Some(Some(code)) => format!("(job {id} ended with exit code {code})"),
            Some(None) => format!("(job {id} was stopped)"),
        };
        let cleaned = crate::tools::clean_shell_output(out.text[from..].trim_end());
        Ok(if cleaned.is_empty() { format!("No output yet.\n{state}") } else { format!("{cleaned}\n{state}") })
    }

    /// The jobs that have ended without the model knowing: it neither read their end nor stopped them.
    pub fn ended_untold(&self) -> Vec<(u32, String)> {
        self.0.lock().unwrap().jobs.iter().filter(|(_, j)| !j.told && j.ended.lock().unwrap().is_some()).map(|(id, j)| (*id, j.command.clone())).collect()
    }

    /// Marks a job as known to the model without reading it (the user stopped it themselves).
    pub fn mark_told(&self, id: u32) {
        if let Some(j) = self.0.lock().unwrap().jobs.get_mut(&id) {
            j.told = true;
        }
    }

    pub fn list(&self) -> Vec<JobInfo> {
        self.0.lock().unwrap().jobs.iter().map(|(id, j)| JobInfo { id: *id, command: j.command.clone(), running: j.ended.lock().unwrap().is_none(), secs: j.started.elapsed().as_secs() }).collect()
    }

    /// Stops every running job and clears the list (used on /clear and /resume so jobs do not leak
    /// into a different conversation). Cancelling each token wakes its waiter task to kill its process tree.
    pub fn clear_and_stop(&self) -> usize {
        let drained: Vec<Job> = {
            let mut inner = self.0.lock().unwrap();
            let list = std::mem::take(&mut inner.jobs).into_values().collect();
            inner.next = 0;
            list
        };
        let mut stopped = 0;
        for j in drained {
            if j.ended.lock().unwrap().is_none() {
                j.stop.cancel();
                stopped += 1;
            }
        }
        stopped
    }

    /// For the model's instructions: the jobs that are running now.
    pub fn running_note(&self) -> String {
        let running: Vec<String> = self.list().into_iter().filter(|j| j.running).map(|j| format!("job {}: {}", j.id, crate::tools::clip(&j.command, 80))).collect();
        if running.is_empty() { String::new() } else { format!("\nBackground jobs running now: {}. Read one with shell_output, stop it with shell_stop.\n", running.join("; ")) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(line: &str) -> tokio::process::Command {
        if cfg!(windows) {
            let mut c = tokio::process::Command::new("powershell.exe"); c.quiet();
            c.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", line]);
            c
        } else {
            let mut c = tokio::process::Command::new("sh"); c.quiet();
            c.args(["-c", line]);
            c
        }
    }

    #[test]
    fn a_character_cut_in_two_by_a_read_is_held_back_until_its_rest_comes() {
        let text = "caf\u{e9} \u{2713} \u{1F600}";
        let bytes = text.as_bytes();
        // Cut at every place: what is given out now and what is held always make up the text again.
        for cut in 0..=bytes.len() {
            let whole = whole_chars(&bytes[..cut]);
            assert!(std::str::from_utf8(&bytes[..whole]).is_ok(), "cut at {cut}");
            assert!(cut - whole < 4, "at most one unfinished character is held (cut at {cut})");
            let mut held = bytes[whole..cut].to_vec();
            held.extend_from_slice(&bytes[cut..]);
            assert_eq!(whole_chars(&held), held.len(), "the rest completes it (cut at {cut})");
        }
        // Bytes that are not text at all are passed on, not held for ever.
        assert_eq!(whole_chars(&[0xFF, 0xFE, 0x41]), 3);
        assert_eq!(whole_chars(&[0xFF, 0x41, 0xE2, 0x9C]), 2, "a broken start, then an unfinished character at the end");
        assert_eq!(whole_chars(b""), 0);
    }

    #[tokio::test]
    async fn waiting_for_a_job_returns_when_its_line_comes_or_it_ends() {
        let jobs = Jobs::default();
        let cancel = CancellationToken::new();
        let line = if cfg!(windows) { "echo starting; Start-Sleep -Seconds 3; echo 'ready on port 4000'; Start-Sleep -Seconds 60" } else { "echo starting; sleep 3; echo 'ready on port 4000'; sleep 60" };
        let (id, _) = jobs.start(shell(line), line).await.unwrap();
        // One call waits for the line a server prints when it is up: no asking again and again.
        let at = Instant::now();
        let re = regex::Regex::new(r"ready on port \d+").unwrap();
        let got = jobs.read_when(id, Some(Duration::from_secs(40)), Some(&re), &cancel).await.unwrap();
        assert!(got.contains("ready on port 4000") && got.contains("still running"), "{got}");
        assert!(at.elapsed() < Duration::from_secs(30), "it came back when the line appeared, not at the limit");
        // A line that never comes: the wait ends at its limit and says so.
        let never = regex::Regex::new("never printed").unwrap();
        let got = jobs.read_when(id, Some(Duration::from_millis(700)), Some(&never), &cancel).await.unwrap();
        assert!(got.contains("the awaited text did not appear") && got.contains("still running"), "{got}");
        // A read with nothing new and no wait asked for still takes a moment instead of answering at once.
        let at = Instant::now();
        let got = jobs.read_when(id, None, None, &cancel).await.unwrap();
        assert!(got.starts_with("No new output.") && at.elapsed() >= Duration::from_millis(1500), "{got} after {:?}", at.elapsed());
        jobs.stop(id).await.unwrap();

        // Waiting with no text given waits for the job to end.
        let line = if cfg!(windows) { "Start-Sleep -Seconds 2; echo built" } else { "sleep 2; echo built" };
        let (id, early) = jobs.start(shell(line), line).await.unwrap();
        let rest = if early.contains("has finished") { String::new() } else { jobs.read_when(id, Some(Duration::from_secs(40)), None, &cancel).await.unwrap() };
        let combined = format!("{early}\n{rest}");
        assert!(combined.contains("built") && combined.contains("has finished"), "{combined}");
        // A stop asked for by the user ends the wait at once.
        let line = if cfg!(windows) { "Start-Sleep -Seconds 60" } else { "sleep 60" };
        let (id, _) = jobs.start(shell(line), line).await.unwrap();
        let stopper = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            stopper.cancel();
        });
        assert_eq!(jobs.read_when(id, Some(Duration::from_secs(40)), None, &cancel).await.unwrap_err(), "Stopped.");
        jobs.stop(id).await.unwrap();
        assert!(jobs.read_when(99, None, None, &CancellationToken::new()).await.unwrap_err().contains("no background job 99"));
    }

    #[tokio::test]
    async fn a_job_runs_on_is_read_in_pieces_and_can_be_stopped() {
        let jobs = Jobs::default();
        let line = if cfg!(windows) { "echo first; Start-Sleep -Seconds 4; echo second; Start-Sleep -Seconds 60" } else { "echo first; sleep 4; echo second; sleep 60" };
        let (id, mut early) = jobs.start(shell(line), line).await.unwrap();
        // A slow machine can take a few seconds to start the shell; wait for its first line.
        for _ in 0..40 {
            if early.contains("first") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            early.push_str(&jobs.read(id).unwrap());
        }
        assert!(early.contains("first") && early.contains("still running"), "{early}");
        assert!(jobs.read(id).unwrap().starts_with("No new output."), "what was read is not given twice");
        // The second line comes about four seconds after the first; a slow machine is given longer.
        let mut later = String::new();
        for _ in 0..60 {
            later.push_str(&jobs.read(id).unwrap());
            if later.contains("second") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        assert!(later.contains("second") && !later.contains("first"), "{later}");
        assert!(jobs.list()[0].running);
        let last = jobs.stop(id).await.unwrap();
        assert!(last.contains("was stopped"), "{last}");
        assert!(!jobs.list()[0].running);
        assert!(jobs.read(99).unwrap_err().contains("no background job 99"));
        assert!(jobs.ended_untold().is_empty(), "a job the model stopped itself is not news to it");

        let (quick, text) = jobs.start(shell("echo done-quickly"), "echo done-quickly").await.unwrap();
        assert!(text.contains("done-quickly") && text.contains("has finished"), "{text}");
        assert!(jobs.stop(quick).await.is_ok(), "stopping a finished job is harmless");

        // A job that ends by itself later is news until the model has read its end. Looking at it
        // as the user does (show) changes nothing about that.
        let line = if cfg!(windows) { "Start-Sleep -Seconds 4; echo late-result" } else { "sleep 4; echo late-result" };
        let (late, _) = jobs.start(shell(line), line).await.unwrap();
        assert!(jobs.ended_untold().is_empty(), "still running");
        for _ in 0..60 {
            if !jobs.ended_untold().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        assert_eq!(jobs.ended_untold().iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![late]);
        assert!(jobs.show(late).unwrap().contains("late-result"));
        assert_eq!(jobs.ended_untold().len(), 1, "the user looking does not count as the model knowing");
        assert!(jobs.read(late).unwrap().contains("late-result"));
        assert!(jobs.ended_untold().is_empty());
    }

    #[test]
    fn output_buf_monotonic_ring_drain_with_utf8_and_ansi_never_panics_or_skips_new() {
        let jobs = Jobs::default();
        let output = Arc::new(Mutex::new(OutputBuf::default()));
        {
            let mut inner = jobs.0.lock().unwrap();
            inner.next = 1;
            inner.jobs.insert(
                1,
                Job {
                    command: "dev-server".into(),
                    pid: 0,
                    started: Instant::now(),
                    output: output.clone(),
                    read_to: 0,
                    ended: Arc::new(Mutex::new(None)),
                    told: false,
                    stop: CancellationToken::new(),
                    exited: Arc::new(tokio::sync::Notify::new()),
                    output_notify: Arc::new(tokio::sync::Notify::new()),
                    #[cfg(windows)]
                    _tree: None,
                },
            );
        }
        // Push 100 KB of multibyte UTF-8 + ANSI + CR spinners, then read.
        append_chunk(&output, "\x1b[32mbooting ✓ café 🔥\x1b[0m\r\nstep 1\rstep 2\rstep 3\n");
        let first = jobs.read(1).unwrap();
        assert!(first.contains("booting ✓ café 🔥") && first.contains("step 3") && !first.contains('\x1b'), "{first}");
        assert!(jobs.read(1).unwrap().starts_with("No new output."));

        // Flood the whole ring with multibyte UTF-8 to force a drain past read_to.
        let line = "🔥 café status line — 0123456789abcdef\n";
        for _ in 0..(MAX_KEPT + 500_000) / line.len() {
            append_chunk(&output, line);
        }
        append_chunk(&output, "\x1b[36mFINAL_TAIL_MARKER ✓\x1b[0m\n");
        let drained = jobs.read(1).unwrap();
        assert!(drained.contains("skipped") && drained.contains("FINAL_TAIL_MARKER ✓"), "{drained}");
        assert!(!drained.contains('\x1b'), "ANSI must be stripped in job read");

        // Subsequent append after ring-buffer drain must still be read accurately (monotonic read_to!).
        append_chunk(&output, "AFTER_DRAIN_OK\n");
        let after = jobs.read(1).unwrap();
        assert!(after.contains("AFTER_DRAIN_OK") && !after.contains("FINAL_TAIL_MARKER"), "{after}");
        assert!(jobs.show(1).unwrap().contains("AFTER_DRAIN_OK"));
    }
}
