//! Coordinated passes: share deliverables, review a peer, then return the
//! critique to its author. No helper ever receives the lead's private thread.
use super::*;

type Question = (usize, usize, String);

impl Round {
    fn available(&self, i: usize) -> bool {
        self.completed.get(i) == Some(&true) && !self.tokens[i].is_cancelled()
    }

    fn can_consult(&self, i: usize) -> bool {
        self.strategy.coordinated() && i > 0 && self.available(i) && !self.consulted.contains(&i) && self.live()
    }

    fn exchange(&self, to: usize, from: usize, message: &str) {
        self.event(to, "exchange", &format!("From #{from} to #{to}: {}", tools::clip_middle(message, 1800)));
    }
}

fn incoming(questions: &[Question], to: usize) -> String {
    questions
        .iter()
        .filter(|(_, target, _)| *target == to)
        .map(|(from, _, question)| format!("From #{from} to #{to}: {question}"))
        .collect::<Vec<_>>()
        .join("\n")
}

impl Engine {
    /// Everyone reads the shared evidence, even if nobody used the optional
    /// ASK syntax. The rotation gives each member a specific peer responsible
    /// for checking their work and returns that check to the original author.
    pub(super) async fn discuss(&mut self, r: &mut Round, files: &[Vec<String>], questions: Vec<Question>) {
        let members: Vec<_> = (0..r.team.len()).filter(|&i| r.available(i)).collect();
        if members.len() < 2 || !r.live() || self.over_budget() {
            return;
        }
        // For focused teamwork an explicit question determines its recipient.
        // Keep a deliberately requested full peer pass available.
        let focused = std::env::var_os("LSCODE_FULL_ROTATION").is_none();
        let mut reviewer = vec![None; r.team.len()];
        let shared = r.digest(9000);
        let mut tasks = Vec::new();
        for (&i, &author) in members.iter().zip(members.iter().cycle().skip(1)) {
            let author = questions.iter().find(|(_, to, _)| *to == i).map(|(from, _, _)| *from).unwrap_or(author);
            if focused && incoming(&questions, i).is_empty() && !needs_review(&r.reports[author]) && r.team.len() > 3 {
                continue;
            }
            reviewer[author] = Some(i);
            let asked = incoming(&questions, i);
            let work = tools::clip_middle(&r.reports[author], 2400);
            let prompt = format!(
                "{}\n\nTeam peer check. Shared findings, unverified:\n{shared}\n\nYou are #{i}. Your assignment: {}\nCheck #{}'s contribution against the task and your own evidence. Build on good ideas, identify conflicts or gaps, and propose a concrete improvement or reproducible check. Answer any directed questions. If sound, explain what you validated. Reply directly to #{author} for their revision.\nContribution from #{author}: {work}\nQuestions from collaborators:\n{}",
                r.brief,
                r.team[i].assignment,
                author,
                tools::clip_middle(&asked, 2000)
            );
            r.exchange(i, author, &work);
            tasks.push(Task {
                slot: i,
                prompt,
                stage: "discussing",
                files: vec![],
            });
        }
        let mut critiques = vec![String::new(); r.team.len()];
        let mut follow_ups = Vec::new();
        for (i, ok, text) in self.wave(r, tasks, 0.22).await {
            if ok {
                if let Some((to, q)) = question(&text, i, r.team.len() - 1) {
                    follow_ups.push((i, to, q));
                }
                critiques[i] = text;
            } else {
                r.completed[i] = false;
                r.reports[i].push_str(&format!("\nPeer check incomplete: {text}"));
            }
        }
        self.pump();
        let mut revisions = Vec::new();
        for i in members {
            if !r.live() || self.over_budget() {
                break;
            }
            if !r.available(i) {
                continue;
            }
            let peer = reviewer[i];
            let mut feedback = Vec::new();
            // An ASK can name a different person than the assigned reviewer.
            // Always deliver their answer back to the originator as well.
            for j in peer.into_iter().chain(questions.iter().filter(|(from, to, _)| *from == i && Some(*to) != peer).map(|(_, to, _)| *to)) {
                if !critiques[j].is_empty() {
                    feedback.push((j, tools::clip_middle(&critiques[j], 2400)));
                }
            }
            let asked = incoming(&follow_ups, i);
            if focused
                && asked.is_empty()
                && !feedback.iter().any(|(_, text)| needs_review(text))
                && !questions.iter().chain(&follow_ups).any(|(from, _, _)| *from == i)
                && files[i].is_empty()
            {
                continue;
            }
            if feedback.is_empty() && asked.is_empty() {
                continue;
            }
            let checks = feedback
                .iter()
                .map(|(from, text)| format!("From #{from} to #{i}: {text}"))
                .collect::<Vec<_>>()
                .join("\n");
            let scope = if self.mode == PermissionMode::Plan || self.reviewing {
                vec![]
            } else {
                files[i].clone()
            };
            let action = if scope.is_empty() {
                "Return your revised deliverable and a concrete check for the lead."
            } else {
                "Inspect the integrated files. Fix confirmed issues only in your original files. If the work is sound, leave the files alone. State what changed and how to test it."
            };
            let prompt = format!(
                "{}\n\nTeam revision. Shared work (unverified):\n{shared}\nYour original contribution: {}\nYour peer check: {}\nYou are #{i}. {}\nReconcile this feedback with the original task and actual evidence. Answer directed questions, resolve disagreements explicitly, and identify any remaining gap. {action}\nFeedback for you:\n{checks}\n{}",
                r.brief,
                tools::clip_middle(&r.reports[i], 1800),
                tools::clip_middle(&critiques[i], 1000),
                r.team[i].assignment,
                tools::clip_middle(&asked, 1800)
            );
            r.event(i, "exchange", &format!("{checks}\n{asked}"));
            revisions.push(Task {
                slot: i,
                prompt,
                stage: "revising",
                files: scope,
            });
        }
        // Preserve completed peer checks even on Finish with results. Keep
        // original work and revisions distinct so clipping never drops a
        // short revision at the end of a long first contribution.
        for (i, critique) in critiques.iter().enumerate() {
            if !critique.is_empty() {
                let prior = tools::clip_middle(&r.reports[i], 2800);
                r.reports[i] = format!("{prior}\nPeer check by #{i}: {}", tools::clip_middle(critique, 1600));
            }
        }
        for (i, ok, text) in self.wave(r, revisions, 0.25).await {
            r.completed[i] = ok;
            let status = if ok { "Revised contribution" } else { "Revision incomplete" };
            r.reports[i] = format!("{status}: {}\nInitial evidence: {}", tools::clip_middle(&text, 3600), r.reports[i]);
        }
    }

    pub(in crate::agent) fn team_consultation_tool(&self) -> Option<ToolDef> {
        let r = self.collab_active.as_ref().filter(|a| !a.redirected)?.review.as_ref()?;
        let available: Vec<_> = (1..r.team.len()).filter(|&i| r.can_consult(i)).collect();
        if available.is_empty() || self.over_budget() {
            return None;
        }
        // Keep the tool schema static across consultations (minimum..maximum instead of a shrinking
        // enum) so consulting helper #1 does not mutate `tools` and bust the lead's KV cache.
        let max_member = r.team.len().saturating_sub(1).max(1);
        let mut properties = json!({
            "member": {"type":"integer","minimum":1,"maximum":max_member,"description":"The selected helper's number (1-based; each helper can be consulted once per round)."},
            "focus": {"type":"string","enum":["verify","challenge","reconcile"]}
        });
        if r.share_draft {
            properties["question"] = json!({"type":"string","maxLength":1000,"description":"Optional task-specific question for the selected helper. Do not include private context or secrets."});
        }
        Some(ToolDef {
            name: "consult_team".into(),
            description: "Bring a selected helper back for a read-only check during integration, once per helper per round. Verify current changes, challenge a proposed solution, or reconcile conflicting evidence. Use only for a concrete open question.".into(),
            parameters: json!({"type":"object","properties":properties,"required":["member","focus"],"additionalProperties":false}),
        })
    }

    pub(in crate::agent) async fn consult_team(&mut self, args: Value) -> ToolOutput {
        let Ok(request) = serde_json::from_value::<Consultation>(args) else {
            return ToolOutput::err("Choose a listed member and a valid check.");
        };
        let i = request.member;
        let Some(active) = self.collab_active.as_ref().filter(|a| !a.redirected) else {
            return ToolOutput::err("No active team for this task.");
        };
        let Some(r) = active.review.as_ref().filter(|r| r.can_consult(i) && !self.over_budget()) else {
            return ToolOutput::err("This member is unavailable or has already been consulted this round.");
        };
        let mut check = match request.focus {
            Focus::Verify => "Verify the result against your acceptance checks. Inspect current changes when available.",
            Focus::Challenge => "Challenge the proposed solution with a specific counterexample or test.",
            Focus::Reconcile => "Resolve conflicting evidence in the team's proposals. Identify what still needs a decision.",
        }
        .to_owned();
        if let Some(question) = request.question {
            if !r.share_draft || question.chars().count() > 1000 {
                return ToolOutput::err("Free text requires draft sharing and must fit 1,000 characters. Use only member and focus.");
            }
            check.push_str(&format!("\n{}", crate::secrets::guard(question, false)));
        }
        let files = if r.workspace && self.capable(&r.team[i]) {
            tools::clip(&self.turn_edited_files.join(", "), 1500)
        } else {
            String::new()
        };
        let prompt = format!(
            "{}\n\nTeam findings (unverified):\n{}\nChanged files shared for inspection: {files}\nYou are #{i}. {}\nLead's follow-up check: {check}\nReturn specific evidence, proposed corrections and remaining uncertainty.",
            r.brief,
            r.digest(8000),
            r.team[i].assignment
        );
        let mut round = self.collab_active.as_mut().unwrap().review.take().unwrap();
        round.consulted.insert(i);
        round.exchange(i, 0, &check);
        let task = Task {
            slot: i,
            stage: "checking",
            prompt,
            files: vec![],
        };
        let (_, ok, text) = self.wave(&mut round, vec![task], 0.15).await.pop().unwrap();
        round.completed[i] = ok;
        // Do not put private follow-ups in reports recycled for the next round.
        let result = if ok {
            let note = format!(
                "Follow-up from #{i} (unverified evidence): {}",
                tools::clip_middle(&text, (12000 / round.team.len()).min(2400))
            );
            if crate::subscriptions::uses_cli(&self.model) {
                ToolOutput::ok(note)
            } else {
                // The normal tool result is persisted. Deliver the actual reply
                // through trailing transient evidence so earlier turns stay cache-stable.
                self.collab_active.as_mut().unwrap().late_notes.push_str(&format!("\n{note}"));
                ToolOutput::ok(format!("Helper #{i} responded. See the updated team evidence for this pass."))
            }
        } else {
            ToolOutput::err(format!("Helper #{i} could not complete the follow-up. Verify this yourself."))
        };
        self.collab_active.as_mut().unwrap().review = Some(round);
        result
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Consultation {
    member: usize,
    focus: Focus,
    question: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Focus {
    Verify,
    Challenge,
    Reconcile,
}

fn needs_review(text:&str)->bool{
    let lower=text.to_lowercase();
    ["ask #","disagree","contradict","counterexample","missing","unverified","failed","incorrect","conflict","please verify","recheck","unresolved","not checked","?"].iter().any(|s|lower.contains(s))
}
