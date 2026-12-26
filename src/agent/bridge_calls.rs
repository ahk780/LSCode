//! The tool calls of a connected subscription program (Claude Code, Codex and the like), run side
//! by side wherever LS Code's own loop would run them so.
//!
//! Such a program sends the calls of one reply that only read all together, and waits for the
//! answers. They run while others like them run, and each is answered as soon as it is done.
//! Research subagents are started and left to work. A call that may change something, or that the
//! user is asked about, waits until the ones that only read are done, and runs alone, in the order
//! it came.

use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use tokio::sync::oneshot;
use tokio::task::JoinSet;

use super::*;
use crate::sub_bridge::{BridgeCall, BridgeHandle, BridgeImage, BridgeReply, MAX_CONCURRENT_READS};
use crate::subscriptions::SubEvent;

/// How long to wait for the next of several subagents sent together, where they have to be counted first.
const TOGETHER: Duration = Duration::from_millis(150);
/// How long subagents that were told to stop are given to say what they used.
const STOPPING: Duration = Duration::from_secs(5);

/// A research subagent that is done, with whoever asked for it.
pub(super) struct Finished {
    id: String,
    reply: oneshot::Sender<BridgeReply>,
    result: Research,
}

/// Read futures borrow the engine. Answer immediately and apply accounting once those
/// borrows end. No need to keep the contents of successful replies.
pub(super) struct Receipt {
    error: Option<String>,
    usages: Vec<Usage>,
}

/// What is under way for a program besides the call being looked at.
pub(super) struct UnderWay {
    /// Stop reading the channel at the first call that needs to wait.
    pub waiting: Option<BridgeCall>,
    /// Research subagents at work. They end with the program that asked for them.
    pub helpers: JoinSet<Finished>,
    /// What the subagents say they are doing: which one, and what.
    pub news: mpsc::UnboundedReceiver<(String, String)>,
    tell: mpsc::UnboundedSender<(String, String)>,
    slots: Arc<Semaphore>,
    stop: CancellationToken,
}

impl UnderWay {
    pub(super) fn new(slots: Arc<Semaphore>, cancel: &CancellationToken) -> Self {
        let (tell, news) = mpsc::unbounded_channel();
        Self { waiting: None, helpers: JoinSet::new(), news, tell, slots, stop: cancel.child_token() }
    }

    pub(super) fn can_receive(&self) -> bool {
        !self.stop.is_cancelled() && (self.helpers.is_empty() || (self.waiting.is_none() && self.helpers.len() < MAX_CONCURRENT_READS))
    }
}

/// The next call to look at: one that was held back first, then what the program sends.
pub(super) async fn next(waiting: &mut Option<BridgeCall>, bridge: Option<&mut BridgeHandle>) -> Option<BridgeCall> {
    if let Some(call) = waiting.take() {
        return Some(call);
    }
    match bridge {
        Some(b) => b.calls_rx.recv().await,
        None => std::future::pending().await,
    }
}

/// Formats mid-turn user messages to attach directly to a bridged tool reply so subscription CLIs
/// receive live user steering on their very next LLM step without restarting the process.
pub(super) fn format_mid_turn_bridge_note(messages: &[String]) -> Option<String> {
    if messages.is_empty() {
        return None;
    }
    Some(format!(
        "\n\n[Live message from the user sent while you were working — read and follow this immediately at your next step:]\n{}",
        messages.join("\n\n")
    ))
}

impl Engine {
    /// Counts one call of a program for this turn, as `run_loop` counts its own.
    pub(super) fn count_call(&mut self, ok: bool, said: &str) {
        self.turn_tool_calls += 1;
        if !ok {
            self.turn_tool_errors += 1;
            self.turn_last_error = Some(tools::clip(said, 200));
        }
    }

    /// Whether this call is run by [`run_beside`](Self::run_beside). What a plugin wants to see before it runs, what the
    /// session was told not to use and what a team does are left to `run_tool`, which knows about them.
    pub(super) fn runs_beside(&self, call: &BridgeCall) -> bool {
        self.collab_active.is_none()
            && self.plugins.active_count() == 0
            && self.reads_without_asking(&call.name, &call.arguments)
    }

    /// Whether this call is run by [`start_helpers`](Self::start_helpers).
    pub(super) fn is_helper(&self, call: &BridgeCall) -> bool {
        call.name == "task" && self.collab_active.is_none() && self.tool_exclusion(&call.name).is_none()
    }

    /// Runs calls that only read side by side: `first`, and those like it that come in meanwhile.
    /// `show` puts what the program says on the screen while they run. Returns how each one went.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_beside(
        &self,
        first: BridgeCall,
        calls: &mut mpsc::Receiver<BridgeCall>,
        under_way: &mut UnderWay,
        seq: &mut usize,
        said: &mut mpsc::UnboundedReceiver<SubEvent>,
        show: &mut (dyn FnMut(SubEvent) + Send),
        cancel: &CancellationToken,
        mut steer_note: Option<String>,
    ) -> Vec<Receipt> {
        let ctx = ToolContext { cwd: self.cwd.clone(), api: self.api.clone(), cancel: cancel.clone(), jobs: self.jobs.clone(), proxy: self.settings.proxy_mode, progress: None };
        let ctx = &ctx;
        let run = |call: BridgeCall, id: String| async move {
            let asked = ToolCall { id, name: call.name, arguments: call.arguments.to_string() };
            let (mut out, images) = self.run_read_batch_full(std::slice::from_ref(&asked), ctx, None).await;
            (call.reply, out.pop().unwrap_or_else(|| ToolOutput::err("The call gave no result.")), images)
        };
        let mut running = FuturesUnordered::new();
        *seq += 1;
        running.push(run(first, format!("sub-bridge-{seq}")));
        let mut went = Vec::new();
        while !running.is_empty() {
            tokio::select! {
                Some((reply, out, images)) = running.next() => {
                    went.push(Receipt { error: (!out.ok).then(|| tools::clip(&out.content, 200)), usages: Vec::new() });
                    let images = images.iter().filter_map(|(_, data)| BridgeImage::from_data_url(data)).collect();
                    let mut content = crate::secrets::guard(out.content, !self.settings.secrets_hidden);
                    if let Some(note) = steer_note.take() {
                        content.push_str(&note);
                    }
                    let _ = reply.send(BridgeReply { ok: out.ok, content, images });
                }
                // A fast helper's answer and progress must not wait behind a slow lookup.
                Some(done) = under_way.helpers.join_next(), if !under_way.helpers.is_empty() => {
                    if let Ok(done) = done {
                        went.push(self.send_report(done, steer_note.take()));
                    }
                }
                Some((id, text)) = under_way.news.recv() => self.emit(Event::ToolProgress { id, text }),
                // Periodically return to the outer loop to settle usage, pump commands and save.
                Some(mut call) = calls.recv(), if !cancel.is_cancelled() && under_way.waiting.is_none()
                    && running.len() + under_way.helpers.len() < MAX_CONCURRENT_READS && went.len() < MAX_CONCURRENT_READS => {
                    tools::usual_argument_names(&call.name, &mut call.arguments);
                    if self.runs_beside(&call) {
                        *seq += 1;
                        running.push(run(call, format!("sub-bridge-{seq}")));
                    } else if self.is_helper(&call) && self.budget_usd.is_none() {
                        if let Err(receipt) = self.start_helper(call, None, under_way, seq) {
                            went.push(receipt);
                        }
                    } else {
                        under_way.waiting = Some(call);
                    }
                }
                Some(ev) = said.recv() => show(ev),
            }
        }
        went
    }

    /// Starts the research subagents a program sent together. With a limit on what the task may
    /// spend they share what is left of it, so they are all counted before the first one starts.
    pub(super) async fn start_helpers(&mut self, first: BridgeCall, calls: &mut mpsc::Receiver<BridgeCall>, under_way: &mut UnderWay, seq: &mut usize) {
        let mut together = vec![first];
        let left = match self.budget_usd {
            None => None,
            Some(budget) => {
                let until = tokio::time::Instant::now() + TOGETHER;
                while together.len() < MAX_CONCURRENT_READS && !self.over_budget() {
                    let mut call = tokio::select! {
                        _ = under_way.stop.cancelled() => return,
                        result = tokio::time::timeout_at(until, calls.recv()) => match result {
                            Ok(Some(call)) => call,
                            _ => break,
                        },
                    };
                    if !self.is_helper(&call) {
                        under_way.waiting = Some(call);
                        break;
                    }
                    tools::usual_argument_names(&call.name, &mut call.arguments);
                    together.push(call);
                }
                Some((budget - self.totals.task_usd).max(0.0) / together.len() as f64)
            }
        };
        for call in together {
            if let Err(receipt) = self.start_helper(call, left, under_way, seq) {
                self.record_bridge_result(receipt);
            }
        }
    }

    fn start_helper(&self, call: BridgeCall, left: Option<f64>, under_way: &mut UnderWay, seq: &mut usize) -> Result<(), Receipt> {
        *seq += 1;
        let id = format!("sub-bridge-{seq}");
        let asked = ToolCall { id: id.clone(), name: call.name, arguments: call.arguments.to_string() };
        let job = match self.subagent_job(&id, &asked, left, &under_way.stop) {
            Ok(job) => job,
            Err(why) => {
                let error = Some(tools::clip(&why.content, 200));
                let _ = call.reply.send(BridgeReply::text(false, crate::secrets::guard(why.content, !self.settings.secrets_hidden)));
                return Err(Receipt { error, usages: Vec::new() });
            }
        };
        let (slots, tell, who, reply) = (under_way.slots.clone(), under_way.tell.clone(), id.clone(), call.reply);
        under_way.helpers.spawn(async move {
            let _slot = slots.acquire_owned().await;
            let result = if job.cancel.is_cancelled() {
                Research { ok: false, text: "Stopped by the user.".into(), usages: Vec::new() }
            } else {
                research(job, |text| {
                    let _ = tell.send((who.clone(), text));
                }).await
            };
            Finished { id, reply, result }
        });
        Ok(())
    }

    fn send_report(&self, done: Finished, steer_note: Option<String>) -> Receipt {
        self.show_subagent_result(done.id, &done.result);
        let Research { ok, text, usages } = done.result;
        let error = (!ok).then(|| tools::clip(&text, 200));
        let mut content = crate::secrets::guard(text, !self.settings.secrets_hidden);
        if let Some(note) = steer_note {
            content.push_str(&note);
        }
        let _ = done.reply.send(BridgeReply::text(ok, content));
        Receipt { error, usages }
    }

    pub(super) fn record_bridge_result(&mut self, receipt: Receipt) {
        for usage in &receipt.usages {
            self.add_usage(usage, false);
        }
        self.count_call(receipt.error.is_none(), receipt.error.as_deref().unwrap_or_default());
    }

    /// Hands a finished subagent's report to the program that asked for it.
    pub(super) fn answer_helper(&mut self, done: Finished) {
        let steer_note = if self.collab_active.is_none() {
            self.pump();
            format_mid_turn_bridge_note(&self.take_in_messages_list())
        } else {
            None
        };
        self.record_bridge_result(self.send_report(done, steer_note));
    }

    /// The program has ended. Subagents still at work for it are stopped, and what they used is counted.
    pub(super) async fn stop_helpers(&mut self, mut under_way: UnderWay) {
        under_way.stop.cancel();
        let until = tokio::time::Instant::now() + STOPPING;
        while let Ok(Some(done)) = tokio::time::timeout_at(until, under_way.helpers.join_next()).await {
            if let Ok(done) = done {
                self.answer_helper(done);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subscriptions::BRIDGE_TEST_MODEL;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::Barrier;

    struct Folder(PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// One request: its path and its JSON.
    async fn request(socket: &mut tokio::net::TcpStream) -> Option<(String, Value)> {
        let (mut all, mut buf) = (Vec::new(), [0u8; 8192]);
        loop {
            let n = socket.read(&mut buf).await.ok().filter(|n| *n > 0)?;
            all.extend_from_slice(&buf[..n]);
            let Some(end) = all.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
            let head = String::from_utf8_lossy(&all[..end]).to_lowercase();
            let size = head.lines().find_map(|l| l.strip_prefix("content-length:")?.trim().parse::<usize>().ok()).unwrap_or(0);
            if all.len() >= end + 4 + size {
                return Some((head.split(' ').nth(1)?.to_string(), serde_json::from_slice(&all[end + 4..end + 4 + size]).unwrap_or(Value::Null)));
            }
        }
    }

    /// What the tools reach: a search engine, and the model the subagents run on. It answers those that
    /// are sent together when all three have come, and says so; one that comes alone waits in vain.
    async fn world(project: PathBuf) -> String {
        async fn all_here(barrier: &Barrier) -> &'static str {
            if tokio::time::timeout(Duration::from_secs(5), barrier.wait()).await.is_ok() { "together" } else { "alone" }
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let (searches, helpers) = (Arc::new(Barrier::new(3)), Arc::new(Barrier::new(3)));
        let overlap = Arc::new(Barrier::new(2));
        let release = Arc::new(tokio::sync::Notify::new());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (searches, helpers, project) = (searches.clone(), helpers.clone(), project.clone());
                let (overlap, release) = (overlap.clone(), release.clone());
                tokio::spawn(async move {
                    let Some((path, asked)) = request(&mut socket).await else { return };
                    let (kind, body) = if path == "/v1/search" {
                        let query = asked["query"].as_str().unwrap_or_default();
                        let found = match query {
                            q if q.starts_with("together") => all_here(&searches).await.to_string(),
                            "hold" => {
                                all_here(&overlap).await;
                                match tokio::time::timeout(Duration::from_secs(5), release.notified()).await {
                                    Ok(()) => "resumed".to_string(),
                                    Err(_) => "timed out".to_string(),
                                }
                            }
                            "release" => {
                                release.notify_one();
                                "released".to_string()
                            }
                            "slow" => {
                                tokio::time::sleep(Duration::from_millis(800)).await;
                                format!("one.txt is {}", if project.join("one.txt").exists() { "there" } else { "not there" })
                            }
                            _ => std::future::pending().await,
                        };
                        ("application/json", json!({ "results": [{ "title": query, "url": "https://example.test", "snippet": found }] }).to_string())
                    } else {
                        let asked = asked.to_string();
                        let said = if asked.contains("Never answer this.") {
                            std::future::pending().await
                        } else if asked.contains("Overlap with the lookup.") {
                            all_here(&overlap).await
                        } else if asked.contains("Look at part") {
                            all_here(&helpers).await
                        } else {
                            "fine"
                        };
                        let reply = json!({ "choices": [{ "delta": { "content": said }, "finish_reason": "stop" }], "usage": { "prompt_tokens": 10, "completion_tokens": 5 } });
                        ("text/event-stream", format!("data: {reply}\n\ndata: [DONE]\n\n"))
                    };
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = socket.write_all((head + &body).as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        address
    }

    /// One turn as a screen sees it: each call with when it started and ended, what the program said at the end, and how it went.
    struct Turn {
        calls: Vec<(String, usize, usize)>,
        said: Value,
        end: TurnEnd,
        took: Duration,
    }
    impl Turn {
        fn call(&self, about: &str) -> (usize, usize) {
            let found: Vec<_> = self.calls.iter().filter(|(summary, ..)| summary.contains(about)).collect();
            assert_eq!(found.len(), 1, "{about}: {:?}", self.calls);
            (found[0].1, found[0].2)
        }
    }

    async fn turn(handle: &EngineHandle, events: &mut mpsc::UnboundedReceiver<Event>, ask: &str, stop_after: Option<usize>) -> Turn {
        let began = std::time::Instant::now();
        handle.send(Command::Submit(ask.into()));
        let (mut open, mut calls, mut text, mut n) = (HashMap::new(), Vec::new(), String::new(), 0usize);
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(40), events.recv()).await.unwrap_or_else(|_| panic!("the turn hangs: {open:?} {calls:?}")).expect("the engine is gone");
            n += 1;
            match ev {
                Event::ToolStarted { id, summary, .. } => {
                    assert!(open.insert(id.clone(), (summary, n)).is_none(), "{id} was started twice");
                    if stop_after == Some(open.len()) {
                        handle.cancel();
                    }
                }
                Event::ToolFinished { id, .. } => {
                    let (summary, from) = open.remove(&id).unwrap_or_else(|| panic!("{id} ended without having started"));
                    calls.push((summary, from, n));
                }
                Event::Text(t) => text.push_str(&t),
                Event::Error(e) => panic!("{e}"),
                Event::TurnFinished(end) => {
                    assert!(open.is_empty(), "never ended: {open:?}");
                    return Turn { calls, said: serde_json::from_str(&text).unwrap_or(Value::Null), end, took: began.elapsed() };
                }
                _ => {}
            }
        }
    }

    #[tokio::test]
    async fn a_connected_program_has_its_reading_calls_and_subagents_run_side_by_side() {
        let root = Folder(std::env::temp_dir().join(format!("lscode-bridge-calls-{}", uuid::Uuid::new_v4().simple())));
        let cwd = root.0.join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(root.0.join("home")));
        let model = |id: &str| -> ModelInfo { serde_json::from_value(json!({ "id": id, "name": id, "context_length": 64000, "capabilities": { "tools": true } })).unwrap() };
        let mut remote = RemoteConfig::guest();
        remote.features.web_search = true;
        remote.models.main = Some(BRIDGE_TEST_MODEL.into());
        let (handle, mut events) = spawn(EngineConfig {
            api: Api::new_with_base(world(cwd.clone()).await, Some("test".into())),
            cwd: cwd.clone(),
            settings: Settings {
                permission_mode: PermissionMode::Full,
                proxy_mode: crate::settings::ProxyMode::Off,
                model_subagent: Some("helper".into()),
                tools_only: Some(["read_file", "write_file", "web_search", "task", "list_dir"].map(String::from).to_vec()),
                tools_deny: vec!["list_dir".into()],
                mcp_off: vec!["*".into()],
                auto_update_off: true,
                sounds_off: true,
                ..Settings::default()
            },
            remote,
            models: vec![model(BRIDGE_TEST_MODEL), model("helper")],
        })
        .unwrap();

        let t = turn(&handle, &mut events, "Use all kinds of calls.", None).await;
        assert_eq!(t.end, TurnEnd::Done);
        let went = |answer: &Value, ok: bool, words: &str| assert!(answer[0] == ok && answer[1].as_str().unwrap().contains(words), "wanted {ok} and {words:?}: {answer}");
        // Three lookups sent together were all under way before the first was answered. One that fails is only its own failure.
        for (i, answer) in t.said["read"].as_array().unwrap()[..3].iter().enumerate() {
            went(answer, true, &format!("together {}", i + 1));
            went(answer, true, "\ntogether");
        }
        went(&t.said["read"][3], false, "missing.txt");
        // So were three subagents.
        for answer in t.said["helpers"].as_array().unwrap() {
            went(answer, true, "together");
        }
        // The second search, which unblocks the first, is only sent after receiving the
        // helper's report. Waiting for all reads before replying would deadlock the client.
        went(&t.said["overlap"][0], true, "resumed");
        went(&t.said["overlap"][1], true, "together");
        let (lookup, helper) = (t.call(": hold"), t.call("during lookup"));
        assert!(lookup.0 < helper.1 && helper.1 < lookup.1, "{:?}", t.calls);
        went(&t.said["excluded"][0], false, "--disallowed-tools");
        went(&t.said["excluded"][1], false, "--tools");
        // A call that changes something waited for the lookup before it, and those after it waited for it.
        let mixed = &t.said["mixed"];
        went(&mixed[0], true, "one.txt is not there");
        went(&mixed[1], true, "one.txt");
        went(&mixed[2], true, "two.txt");
        went(&mixed[3], true, "2");
        let (slow, one) = (t.call(": slow"), t.call("one.txt"));
        assert!(slow.1 < one.0, "{:?}", t.calls);
        let two: Vec<_> = t.calls.iter().filter(|(summary, ..)| summary.contains("two.txt")).map(|(_, from, to)| (*from, *to)).collect();
        assert_eq!(two.len(), 2, "written, then read: {:?}", t.calls);
        assert!(one.1 < two[0].0 && two[0].1 < two[1].0, "{:?}", t.calls);

        // With a limit on spending the subagents are counted first, to share what is left. They still work together.
        handle.send(Command::SetBudget(Some(5.0)));
        let t = turn(&handle, &mut events, "Now share the money.", None).await;
        assert_eq!((t.end, t.said["helpers"].as_array().unwrap().len()), (TurnEnd::Done, 3));
        for answer in t.said["helpers"].as_array().unwrap() {
            went(answer, true, "together");
        }

        // A program that ends while a subagent works for it does not keep the turn open.
        let t = turn(&handle, &mut events, "Finish, and leave one at work.", None).await;
        assert_eq!((t.end, &t.said), (TurnEnd::Done, &json!("left")));
        assert_eq!(t.calls.len(), 1, "{:?}", t.calls);
        assert!(t.took < STOPPING, "it was waited for: {:?}", t.took);

        // The user's stop reaches calls that run side by side.
        let t = turn(&handle, &mut events, "Wait for nothing.", Some(2)).await;
        assert_eq!((t.end, t.calls.len()), (TurnEnd::Cancelled, 2));
        assert!(t.took < Duration::from_secs(15), "{:?}", t.took);
    }

    #[test]
    fn mid_turn_bridge_note_formats_non_empty_messages() {
        assert!(format_mid_turn_bridge_note(&[]).is_none());
        let note = format_mid_turn_bridge_note(&["Answer is option 1".into(), "Use Urdu voice".into()]).unwrap();
        assert!(note.contains("Live message from the user"));
        assert!(note.contains("Answer is option 1"));
        assert!(note.contains("Use Urdu voice"));
    }
}
