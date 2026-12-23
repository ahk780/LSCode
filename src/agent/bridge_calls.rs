//! The tool calls of a connected subscription program (Claude Code, Codex and the like), run side
//! by side wherever LS Code's own loop would run them so.
//!
//! Such a program sends the calls of one reply that only read all together, and waits for the
//! answers. They run while others like them run, and each is answered as soon as it is done.
//! Research subagents are started and left to work. A call that may change something, or that the
//! user is asked about, waits until the ones that only read are done, and runs alone, in the order
//! it came.

use std::collections::VecDeque;

use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use tokio::sync::oneshot;
use tokio::task::JoinSet;

use super::*;
use crate::sub_bridge::{BridgeCall, BridgeHandle, BridgeImage, BridgeReply};
use crate::subscriptions::SubEvent;

/// How many calls that only read run at once, at the most.
const MOST: usize = 12;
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

/// What is under way for a program besides the call being looked at.
pub(super) struct UnderWay {
    /// Calls that came in while others ran and have to wait for those to end.
    pub waiting: VecDeque<BridgeCall>,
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
        Self { waiting: VecDeque::new(), helpers: JoinSet::new(), news, tell, slots, stop: cancel.child_token() }
    }
}

/// The next call to look at: one that was held back first, then what the program sends.
pub(super) async fn next(waiting: &mut VecDeque<BridgeCall>, bridge: Option<&mut BridgeHandle>) -> Option<BridgeCall> {
    if let Some(call) = waiting.pop_front() {
        return Some(call);
    }
    match bridge {
        Some(b) => b.calls_rx.recv().await,
        None => std::future::pending().await,
    }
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
            && !self.settings.tools_deny.iter().any(|d| d.eq_ignore_ascii_case(&call.name))
            && self.reads_without_asking(&call.name, &call.arguments)
    }

    /// Whether this call is run by [`start_helpers`](Self::start_helpers).
    pub(super) fn is_helper(&self, call: &BridgeCall) -> bool {
        call.name == "task" && self.collab_active.is_none()
    }

    /// Runs calls that only read side by side: `first`, and those like it that come in meanwhile.
    /// `show` puts what the program says on the screen while they run. Returns how each one went.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_beside(
        &self,
        first: BridgeCall,
        calls: &mut mpsc::UnboundedReceiver<BridgeCall>,
        under_way: &mut UnderWay,
        seq: &mut usize,
        said: &mut mpsc::UnboundedReceiver<SubEvent>,
        show: &mut (dyn FnMut(SubEvent) + Send),
        cancel: &CancellationToken,
    ) -> Vec<(bool, String)> {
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
                    went.push((out.ok, tools::clip(&out.content, 200)));
                    let images = images.iter().filter_map(|(_, data)| BridgeImage::from_data_url(data)).collect();
                    let _ = reply.send(BridgeReply { ok: out.ok, content: crate::secrets::guard(out.content, !self.settings.secrets_hidden), images });
                }
                // Once one has to wait, those after it wait behind it, so everything keeps its order.
                Some(mut call) = calls.recv(), if under_way.waiting.is_empty() && running.len() < MOST => {
                    tools::usual_argument_names(&call.name, &mut call.arguments);
                    if self.runs_beside(&call) {
                        *seq += 1;
                        running.push(run(call, format!("sub-bridge-{seq}")));
                    } else if self.is_helper(&call) && self.budget_usd.is_none() {
                        self.start_helper(call, None, under_way, seq);
                    } else {
                        under_way.waiting.push_back(call);
                    }
                }
                Some(ev) = said.recv() => show(ev),
            }
        }
        went
    }

    /// Starts the research subagents a program sent together. With a limit on what the task may
    /// spend they share what is left of it, so they are all counted before the first one starts.
    pub(super) async fn start_helpers(&self, first: BridgeCall, calls: &mut mpsc::UnboundedReceiver<BridgeCall>, under_way: &mut UnderWay, seq: &mut usize) {
        let mut together = vec![first];
        let left = match self.budget_usd {
            None => None,
            Some(budget) => {
                while let Ok(Some(call)) = tokio::time::timeout(TOGETHER, calls.recv()).await {
                    if self.is_helper(&call) && under_way.waiting.is_empty() {
                        together.push(call);
                    } else {
                        under_way.waiting.push_back(call);
                    }
                }
                Some(((budget - self.totals.task_usd) / together.len() as f64).max(0.01))
            }
        };
        for call in together {
            self.start_helper(call, left, under_way, seq);
        }
    }

    fn start_helper(&self, call: BridgeCall, left: Option<f64>, under_way: &mut UnderWay, seq: &mut usize) {
        *seq += 1;
        let id = format!("sub-bridge-{seq}");
        let asked = ToolCall { id: id.clone(), name: call.name, arguments: call.arguments.to_string() };
        let job = match self.subagent_job(&id, &asked, left, &under_way.stop) {
            Ok(job) => job,
            Err(why) => {
                let _ = call.reply.send(BridgeReply::text(false, why.content));
                return;
            }
        };
        let (slots, tell, who, reply) = (under_way.slots.clone(), under_way.tell.clone(), id.clone(), call.reply);
        under_way.helpers.spawn(async move {
            let _slot = slots.acquire_owned().await;
            let result = research(job, |text| {
                let _ = tell.send((who.clone(), text));
            })
            .await;
            Finished { id, reply, result }
        });
    }

    /// Hands a finished subagent's report to the program that asked for it.
    pub(super) fn answer_helper(&mut self, done: Finished) {
        let out = self.subagent_done(done.id, done.result);
        self.count_call(out.ok, &out.content);
        let _ = done.reply.send(BridgeReply::text(out.ok, crate::secrets::guard(out.content, !self.settings.secrets_hidden)));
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
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (searches, helpers, project) = (searches.clone(), helpers.clone(), project.clone());
                tokio::spawn(async move {
                    let Some((path, asked)) = request(&mut socket).await else { return };
                    let (kind, body) = if path == "/v1/search" {
                        let query = asked["query"].as_str().unwrap_or_default();
                        let found = match query {
                            q if q.starts_with("together") => all_here(&searches).await.to_string(),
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
}
