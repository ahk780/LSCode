//! Background jobs: commands that keep running while the work goes on.
//!
//! A dev server, a file watcher or a long build is started with the shell tool's `background`
//! option. It gets a number; its output is collected and read on request; it is stopped on request,
//! and in any case when the session ends, together with everything it started.

use crate::proc::Quiet;
use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio_util::sync::CancellationToken;

/// Output kept per job; older text is dropped from the front.
const MAX_KEPT: usize = 400_000;
const MAX_JOBS: usize = 8;

struct Job {
    command: String,
    pid: u32,
    started: Instant,
    /// Everything the job has printed that is still kept.
    output: Arc<Mutex<String>>,
    /// How much of `output` has been handed to the model already.
    read_to: usize,
    /// Set when the job has ended: its exit code, if it had one.
    ended: Arc<Mutex<Option<Option<i32>>>>,
    /// The model has been told how the job ended (it read that, or it stopped the job itself).
    told: bool,
    stop: CancellationToken,
    exited: Arc<tokio::sync::Notify>,
}

#[derive(Default)]
struct Inner {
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
    {
        // Spawn without waiting so killing a hung process tree never stalls a Tokio worker thread.
        let _ = std::process::Command::new("taskkill").quiet().args(["/PID", &pid.to_string(), "/T", "/F"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    }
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

fn append(output: &Mutex<String>, line: &str) {
    let mut o = output.lock().unwrap();
    o.push_str(line);
    o.push('\n');
    // Cap unread background output in memory so noisy dev servers can never exhaust RAM.
    let cap = MAX_KEPT * 2;
    if o.len() > cap {
        let mut cut = o.len() - MAX_KEPT;
        while !o.is_char_boundary(cut) {
            cut += 1;
        }
        o.drain(..cut);
    }
}

impl Jobs {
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
        let output = Arc::new(Mutex::new(String::new()));
        let ended = Arc::new(Mutex::new(None));
        let stop = CancellationToken::new();
        let exited = Arc::new(tokio::sync::Notify::new());
        for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Unpin + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Unpin + Send>)].into_iter().flatten() {
            let output = output.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(pipe).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    append(&output, &line);
                }
            });
        }
        {
            let (ended, stop, exited) = (ended.clone(), stop.clone(), exited.clone());
            tokio::spawn(async move {
                let code = tokio::select! {
                    s = child.wait() => s.ok().and_then(|s| s.code()),
                    _ = stop.cancelled() => {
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
            inner.jobs.insert(id, Job { command: command.to_string(), pid, started: Instant::now(), output, read_to: 0, ended, told: false, stop, exited: exited.clone() });
            id
        };
        // Wait briefly for initial output, waking right away if the command finishes early.
        let _ = tokio::time::timeout(Duration::from_millis(2500), exited.notified()).await;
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
        let fresh = {
            let mut out = job.output.lock().unwrap();
            // Old output is dropped once there is a lot; the part not yet read is kept as far as possible.
            if out.len() > MAX_KEPT {
                let mut cut = out.len() - MAX_KEPT;
                while !out.is_char_boundary(cut) {
                    cut += 1;
                }
                out.drain(..cut);
                job.read_to = job.read_to.saturating_sub(cut);
            }
            let from = job.read_to.min(out.len());
            let text = out[from..].to_string();
            job.read_to = out.len();
            text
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
        let fresh = crate::tools::clip_middle(fresh.trim_end(), 30_000);
        Ok(if fresh.is_empty() { format!("No new output.\n{state}") } else { format!("{fresh}\n{state}") })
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
        let mut from = out.len().saturating_sub(6000);
        while !out.is_char_boundary(from) {
            from += 1;
        }
        let state = match *job.ended.lock().unwrap() {
            None => format!("(job {id} is still running, {}s so far)", job.started.elapsed().as_secs()),
            Some(Some(0)) => format!("(job {id} has finished)"),
            Some(Some(code)) => format!("(job {id} ended with exit code {code})"),
            Some(None) => format!("(job {id} was stopped)"),
        };
        let text = out[from..].trim_end();
        Ok(if text.is_empty() { format!("No output yet.
{state}") } else { format!("{text}
{state}") })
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
}
