//! Interrupted team runs can be reviewed as a draft. Loading history never starts a model.
use super::*;
use sha2::{Digest, Sha256};

/// The live cancellation flags never go into the session file. Check them at save
/// time as a helper can be stopped after this round's checkpoint was prepared.
pub(in crate::agent) struct Checkpoint {
    draft: Draft,
    // A recovered draft stays inert until explicitly submitted. Metadata changes
    // may re-save it, but neither permissions nor live controls are restored.
    live: Option<Live>,
}

struct Live {
    stop: CancellationToken,
    tokens: Vec<CancellationToken>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Draft {
    run: String,
    owner: [u8; 32],
    round: u64,
    finished_round: bool,
    saved_at: u64,
    expires_at: Option<u64>,
    #[serde(default)]
    spent: f64,
    config: Collaboration,
}

// Do not store account identifiers or carry a draft into another team or fork.
fn owner(session: &str, remote: &RemoteConfig) -> [u8; 32] {
    let team = remote.team.as_ref().map(|t| t.id.as_str()).unwrap_or_default();
    Sha256::digest(format!("{session}\0{}\0{team}", remote.account.email)).into()
}

impl Checkpoint {
    pub(in crate::agent) fn changed_by_stop(&self, run: &str, member: Option<usize>) -> bool {
        self.draft.run == run
            && self.live.as_ref().is_some_and(|live| match member {
                Some(i) => i != 0 && live.tokens.get(i).is_some_and(CancellationToken::is_cancelled),
                None => live.stop.is_cancelled(),
            })
    }

    fn snapshot(&self, spent: f64) -> Option<Value> {
        let mut draft = self.draft.clone();
        if let Some(live) = &self.live {
            if live.stop.is_cancelled() || !spent.is_finite() || spent < 0.0 {
                return None;
            }
            draft.spent = spent;
            let mut helpers = live.tokens.iter().skip(1);
            draft.config.members.retain(|_| helpers.next().is_some_and(|t| !t.is_cancelled()));
        }
        if draft.config.members.is_empty() {
            return None;
        }
        serde_json::to_value(draft).ok()
    }
}

impl Draft {
    /// Charge every started round, including one interrupted before its lead finished.
    /// Deduct elapsed wall time while the service was down and round down to full minutes.
    fn remaining(&self, now: u64, spent: f64, session_budget: Option<f64>) -> Option<Collaboration> {
        if self.round == 0 || self.config.execution == Execution::Single || now < self.saved_at || !spent.is_finite() || spent < 0.0 {
            return None;
        }
        let mut team = self.config.clone();
        if let Some(limit) = team.round_limit() {
            let remaining = limit.checked_sub(self.round)?;
            if remaining == 0 {
                return None;
            }
            team.rounds = Limit::Number(u32::try_from(remaining).ok()?);
        }
        match (team.minutes, self.expires_at) {
            (Limit::Number(max), Some(end)) => {
                let minutes = end.checked_sub(now)? / 60;
                if minutes == 0 {
                    return None;
                }
                team.minutes = Limit::Number(minutes.min(u64::from(max)) as u32);
            }
            (Limit::Unlimited, None) => {}
            _ => return None,
        }
        if let Some(cap) = team.budget_usd.into_iter().chain(session_budget).reduce(f64::min) {
            let available = cap - spent;
            if !available.is_finite() || available <= 0.0 {
                return None;
            }
            team.budget_usd = Some(available);
        }
        Some(team)
    }
}

impl Engine {
    pub(super) fn checkpoint_team(
        &mut self,
        opts: &Collaboration,
        original: &str,
        round: &Round,
        budget: Option<f64>,
        finished_round: bool,
    ) {
        self.collab_checkpoint = None;
        if opts.execution == Execution::Single || !round.live() || round.limit.is_some_and(|limit| round.number >= limit) {
            return;
        }
        // Start with the user's choices. Never serialize a generated plan, brief,
        // lead-only expanded prompt, messages, reports, or provider session handles.
        let mut config = opts.clone();
        config.text = crate::secrets::redact(without_attachments(original)).0;
        config.budget_usd = budget;
        for m in std::iter::once(&mut config.lead).chain(&mut config.members) {
            m.assignment = crate::secrets::redact(&m.assignment).0;
        }
        let saved_at = crate::history::now();
        let expires_at = round
            .end
            .map(|end| saved_at.saturating_add(end.saturating_duration_since(tokio::time::Instant::now()).as_secs()));
        self.collab_checkpoint = Some(Checkpoint {
            draft: Draft {
                run: round.id.clone(),
                owner: owner(&self.session, &self.remote),
                round: round.number,
                finished_round,
                saved_at,
                expires_at,
                spent: self.totals.task_usd,
                config,
            },
            live: Some(Live {
                stop: round.stop.clone(),
                tokens: round.tokens.clone(),
            }),
        });
    }

    pub(in crate::agent) fn checkpoint_snapshot(&self) -> Option<Value> {
        let cp = self.collab_checkpoint.as_ref()?;
        if cp.draft.owner != owner(&self.session, &self.remote) {
            return None;
        }
        cp.snapshot(self.totals.task_usd)
    }

    pub(in crate::agent) fn offer_team_recovery(&mut self, data: Value, spent: f64) {
        let Ok(mut draft) = serde_json::from_value::<Draft>(data) else {
            return;
        };
        if draft.owner != owner(&self.session, &self.remote) || uuid::Uuid::parse_str(&draft.run).is_err() {
            return;
        }
        // Resume clears Totals.task_usd for new work. A later rename or settings
        // update must not replenish this draft's allowance, even on older saves.
        if !spent.is_finite() || spent < 0.0 || !draft.spent.is_finite() || draft.spent < 0.0 {
            return;
        }
        draft.spent = draft.spent.max(spent);
        let Some(team) = draft.remaining(crate::history::now(), draft.spent, self.budget_usd) else {
            return;
        };
        self.collab_checkpoint = Some(Checkpoint {
            draft: draft.clone(),
            live: None,
        });
        if self.validate_collaboration(&team).is_err() {
            return;
        }
        let when = if draft.finished_round { "after" } else { "during" };
        let event = json!({
            "stage":"recovered", "run":draft.run, "member":0, "session":self.session, "model":team.lead.model,
            "round":draft.round, "round_limit":draft.config.round_limit(), "execution":team.execution,
            "expires_at":draft.expires_at, "config":team,
            "detail":format!("Collaboration was interrupted {when} round {}. Review remaining limits, progress and attachments before sending again.", draft.round)
        });
        self.emit(Event::ToolProgress {
            id: format!("collaboration/{}/0/recovered", draft.run),
            text: event.to_string(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> Draft {
        Draft {
            run: uuid::Uuid::new_v4().simple().to_string(),
            owner: owner("chat", &RemoteConfig::guest()),
            round: 2,
            finished_round: false,
            saved_at: 1_000,
            expires_at: Some(1_900),
            spent: 0.0,
            config: serde_json::from_value(json!({
                "text":"Review the test fixture", "lead":{"model":"lead"},
                "members":[{"model":"first"},{"model":"second"}],
                "strategy":"independent","parallel_edits":false,"concurrency":"auto",
                "budget_usd":10,"minutes":15,"execution":"until_complete","rounds":"auto",
                "share_history":false,"share_workspace":false
            }))
            .unwrap(),
        }
    }

    #[test]
    fn queued_snapshot_cannot_restore_a_finished_or_stopped_round() {
        let mut bg = BgSave::default();
        let queued = bg.begin();
        assert!(bg.current(queued));
        // The final synchronous write took the I/O lock before the blocking pool did.
        bg.in_flight = false;
        assert!(!bg.current(queued));
        let new_run = bg.begin();
        assert!(bg.current(new_run));
        assert!(!bg.current(queued));
    }

    #[test]
    fn remaining_limits_deduct_interrupted_round_elapsed_time_and_spend() {
        let mut d = draft();
        let c = d.remaining(1_701, 2.25, Some(6.)).unwrap();
        assert_eq!(c.minutes, Limit::Number(3));
        assert_eq!(c.rounds, Limit::Number(6));
        assert_eq!(c.budget_usd, Some(3.75));
        assert!(d.remaining(999, 0., None).is_none());
        assert!(d.remaining(1_841, 0., None).is_none());
        assert!(d.remaining(1_901, 0., None).is_none());
        assert!(d.remaining(1_002, 10., None).is_none());
        d.config.rounds = Limit::Number(2);
        assert!(d.remaining(1_002, 0., None).is_none());
        d.config.rounds = Limit::Unlimited;
        d.config.minutes = Limit::Unlimited;
        d.config.budget_usd = None;
        d.expires_at = None;
        let c = d.remaining(95_000, 250., None).unwrap();
        assert_eq!(c.minutes, Limit::Unlimited);
        assert_eq!(c.rounds, Limit::Unlimited);
        assert!(c.budget_usd.is_none());
        d.config.execution = Execution::Single;
        assert!(d.remaining(1_002, 0., None).is_none());
    }

    #[test]
    fn draft_is_session_and_profile_scoped_and_drops_stopped_members() {
        let stop = CancellationToken::new();
        let cp = Checkpoint {
            draft: draft(),
            live: Some(Live {
                tokens: (0..3).map(|_| stop.child_token()).collect(),
                stop,
            }),
        };
        let mut remote = RemoteConfig::guest();
        assert_ne!(cp.draft.owner, owner("fork", &remote));
        remote.account.email = "other@example.test".into();
        assert_ne!(cp.draft.owner, owner("chat", &remote));
        remote.account.email.clear();
        remote.team = Some(serde_json::from_value(json!({"id":"different"})).unwrap());
        assert_ne!(cp.draft.owner, owner("chat", &remote));
        let live = cp.live.as_ref().unwrap();
        live.tokens[1].cancel();
        assert!(cp.changed_by_stop(&cp.draft.run, Some(1)));
        assert!(!cp.changed_by_stop("late", Some(1)));
        assert!(!cp.changed_by_stop(&cp.draft.run, Some(0)));
        assert_eq!(cp.snapshot(3.25).unwrap()["spent"], 3.25);
        assert_eq!(
            cp.snapshot(0.).unwrap()["config"]["members"],
            json!([{"model":"second","effort":null,"assignment":""}])
        );
        live.tokens[2].cancel();
        assert!(cp.snapshot(0.).is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn real_session_reopens_an_interrupted_draft_without_starting_a_model() {
        struct Temp(PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let temp = Temp(std::env::temp_dir().join(format!("collab-recovery-{}", uuid::Uuid::new_v4())));
        std::fs::create_dir_all(temp.0.join("home")).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(temp.0.join("home")));
        // A local socket holds the first request open while the saved checkpoint is copied.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut remote = RemoteConfig::guest();
        remote.models.main = Some("lead".into());
        let (handle, mut events) = spawn(EngineConfig {
            api: Api::new_with_base(format!("http://{}", listener.local_addr().unwrap()), Some("test".into())),
            cwd: temp.0.clone(),
            settings: Settings {
                task_budget_usd: Some(6.),
                auto_update_off: true,
                ..Settings::default()
            },
            remote,
            models: ["lead", "first", "second"]
                .into_iter()
                .map(|id| serde_json::from_value(json!({"id":id,"name":id,"context_length":64000})).unwrap())
                .collect(),
        })
        .unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            let id = loop {
                if let Event::State(s) = events.recv().await.unwrap() {
                    break s.session;
                }
            };
            let mut c = draft().config;
            c.text.push_str("\n\nAttached: \"private.pdf\"");
            c.members[0].assignment = "Reviewer.\nSESSION_SECRET=correct-horse-battery".into();
            handle.send(Command::Collaborate(Box::new(c)));
            loop {
                match events.recv().await.unwrap() {
                    Event::ToolProgress { id, .. } if id.ends_with("/working") => break,
                    Event::Error(e) => panic!("{e}"),
                    _ => {}
                }
            }
            let mut interrupted = crate::history::load(&id).unwrap();
            // A checkpoint written before draft-level spend tracking should also survive this migration.
            interrupted
                .collab_checkpoint
                .as_mut()
                .unwrap()
                .as_object_mut()
                .unwrap()
                .remove("spent");
            let data = interrupted.collab_checkpoint.as_ref().expect("save before the first helper starts");
            assert!(!data.to_string().contains("private.pdf"));
            assert!(!data.to_string().contains("correct-horse-battery"));
            assert_eq!(data["config"]["budget_usd"].as_f64(), Some(6.));
            handle.cancel();
            while !matches!(events.recv().await.unwrap(), Event::TurnFinished(TurnEnd::Cancelled)) {}
            assert!(crate::history::load(&id).unwrap().collab_checkpoint.is_none());
            // Reopen the exact bytes saved before Stop, with extra tracked usage as of that snapshot.
            interrupted.totals.task_usd = 0.75;
            crate::history::save(&interrupted).unwrap();
            handle.send(Command::Resume(id.clone()));
            let mut resumed = false;
            loop {
                match events.recv().await.unwrap() {
                    Event::Cleared => resumed = true,
                    Event::TurnStarted => panic!("recovery must require a new send"),
                    Event::ToolProgress { id: event_id, text } if event_id.ends_with("/recovered") => {
                        assert!(resumed);
                        let event: Value = serde_json::from_str(&text).unwrap();
                        assert_eq!(event["session"], id);
                        assert_eq!(event["config"]["rounds"], 7);
                        assert_eq!(event["config"]["budget_usd"], 5.25);
                        assert_eq!(event["config"]["text"], "Review the test fixture");
                        break;
                    }
                    _ => {}
                }
            }
            // Renaming re-saves an idle chat, whose task_usd has been reset to zero.
            handle.send(Command::Rename("Recovered test".into()));
            while !matches!(events.recv().await.unwrap(), Event::State(s) if s.title == "Recovered test") {}
            let renamed = crate::history::load(&id).unwrap();
            assert_eq!(renamed.totals.task_usd, 0.);
            assert_eq!(renamed.collab_checkpoint.unwrap()["spent"], 0.75);
            handle.send(Command::Resume(id.clone()));
            loop {
                match events.recv().await.unwrap() {
                    Event::TurnStarted => panic!("opening a saved draft started work"),
                    Event::ToolProgress { id: event_id, text } if event_id.ends_with("/recovered") => {
                        let event: Value = serde_json::from_str(&text).unwrap();
                        assert_eq!(event["config"]["budget_usd"], 5.25);
                        assert_eq!(event["config"]["rounds"], 7);
                        break;
                    }
                    _ => {}
                }
            }
            // An explicit new task supersedes the old draft.
            handle.send(Command::Submit("A new test".into()));
            while !matches!(events.recv().await.unwrap(), Event::TurnStarted) {}
            handle.cancel();
            while !matches!(events.recv().await.unwrap(), Event::TurnFinished(TurnEnd::Cancelled)) {}
            assert!(crate::history::load(&id).unwrap().collab_checkpoint.is_none());
        })
        .await
        .unwrap();
    }
}
