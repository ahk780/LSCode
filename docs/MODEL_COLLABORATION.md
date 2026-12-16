# Model collaboration in LS Code Window

Your current chat model checks the helpers’ findings and gives you one answer. Start with one or two helpers for a difficult task. Each model uses time and quota.

## Try it

1. In an idle chat with Goal mode off, write a regular message. Shell and slash commands run separately.
2. Type `@` and part of a model name. Click a result or press Enter or Tab to select it. Pasting a name alone won’t start a helper. File mentions and `@git` still work.
3. Open **+ → Collaborate**, click a chip, or use the **+** beside your helpers. The picker shares stars with chat. Favorites appear first in **All**, under **★ Pinned**, and in the quick suggestions when you type `@`. Click a star to pin or unpin a model in both pickers.
4. Search by model, provider, or capability and use the source tabs to narrow the list. Click a row or press Enter to add a helper. The picker stays open so you can select several. Pick the same model again to give it another role or effort. You can add up to 32 helpers or choose **Suggest helpers**.
5. Leave **Auto · Teamwork** selected to have the lead plan the work and the models check and revise each other's contributions. **Divide the work** uses the same process with separate assignments and supports optional parallel editing. Choose **Independent** for separate answers or **Review** for targeted critique.
6. Click **Limits** to choose how long the team should work. Check **Preview sharing and prices**, click **Apply** and send. The team stays together for that run. Save settings and assignments locally under **Presets** or click **Use these models again** after a run. Presets are separate for each account and team. Older presets use **Single task**. A preset saved before draft sharing was introduced keeps that option off.

## What happens in a teamwork round

1. The lead proposes assignments with acceptance checks. Your manual roles and assignments stay attached. If the plan is unusable, the team continues with read-only assignments.
2. The models work on their assignments, in parallel where possible. A dependent job receives results from the assignments it needs. Everyone who succeeds gets a digest of the team's findings.
3. Each participant checks one peer's work, answers directed questions and can raise a new issue. LS Code routes each critique back to its author for a revision. A worker with permission to edit can propose a correction in the same files. The lead checks disagreements against the evidence.
4. While integrating the work, a lead with tools can bring each successful helper back once for an additional check. Eligible helpers get a final chance to review the combined result before the answer is published. Findings go back to the lead for correction.

Select **View team** above the composer. The chat holds its position while you read. Use the down arrow to follow new messages again. Expand **Team discussion** for the latest exchanges or a model's row to inspect its activity. **Available** means the model has responded and can be called again. It uses no extra quota while waiting. Stopped and failed helpers can leave gaps in a round.

These steps happen inside a single round, even in **Single task** mode. With a lead and two helpers, a pass can involve one planning request, three initial contributions, three peer checks, three revisions, lead integration and two final reviews. Tool calls, retries, lead questions and a completion check can add more requests. Use **Independent** when you only need a second opinion. That strategy allows directed questions but skips the automatic peer check and revision.

## Example

> Fix the parser dropping the last line when a file lacks a trailing newline. Add a regression test and run the parser suite.

Choose **Divide the work**. Assign an **Engineer** to trace the final read in `src/parser.rs` and a **Tester** to cover files with and without a trailing newline in `tests/parser.rs`. Substitute your project’s paths.

## What helpers can see and change

Each helper has separate context. The task, assignments, findings and critiques can reach the selected providers. Long contributions may be shortened. The saved chat records the models and their effort levels alongside the result. Helper transcripts stay out of your next prompt.

- **Share project context** defaults on. Helpers receive permitted project instructions and file mentions. Models with tools can inspect permitted files. Personal instructions, parent folders, hidden files and Git-ignored paths are excluded from these automatic excerpts. Media goes to the lead, though helpers may see attachment paths.
- **Share recent chat history** defaults off. Enabling it shares excerpts of up to six recent messages. Those excerpts can mention project details even if you turn off project access.
- **Share lead questions and draft** defaults off. In teamwork, the lead can request predefined checks without sending private text. Enable sharing to allow a custom follow-up question and let participating helpers check the proposed answer. In **Independent** and **Review** this option is called **Share lead draft for review** and sends the answer to one helper or up to three reviewers, respectively. A question or draft might quote earlier messages or files. With the draft withheld, eligible reviewers can still inspect the workspace if project sharing is enabled.
- The task and assignments always go to the selected providers. A connected command-line assistant runs in a temporary directory with its own native permissions. LS Code gives it no project tools. Long prompts may be shortened to fit the model or command line.
- By default only the lead edits the project. **Parallel edits** selects **Divide the work** and requires project sharing, a writable Git checkout, an eligible helper with tools and a mode permitting edits. Assign separate files. Helpers edit isolated copies and changes follow the project’s approval rules. Reviewers and researchers remain read-only.

## Execution modes

| Mode | What happens | Auto rounds |
| --- | --- | --- |
| Single task | The team investigates, the lead integrates and the optional review runs once. This is the default. | One pass |
| Until completed | After each pass, the selected lead checks the result in a fresh read-only context. A specific gap triggers another pass. | Up to 8 |
| Continuous 24/7 | The same team repeats the task even after a successful answer. Choose this for recurring checks. | No round limit |

Give **Until completed** a concrete finish condition such as “The parser keeps the final line and the regression test passes.” The completion check uses the lead's own model and quota. It can make mistakes. The team stops if the check reports a blocker, cannot be read, or asks for another pass after three identical lead answers. The final status explains why the team stopped.

For a recurring check, choose **Continuous 24/7**, **Unlimited** duration and **Auto** or **Unlimited** rounds. For example, ask the team to inspect a project for newly failing tests, report only changes since the last check and avoid changing files. Continuous runs pause for 15 seconds between passes. Identical lead answers double the pause up to 15 minutes. **Until completed** pauses for two seconds between passes. Turn off **Repeat prompt** before selecting either multi-round mode.

## Limits for the whole run

| Setting | Choices |
| --- | --- |
| Concurrent models | **Auto** uses the selected team up to the account limit. **Custom** accepts 1–32 and defaults to 3. The lead uses a slot when working alongside helpers. Extra models queue. |
| Collaboration duration | 15 minutes (default), 30 minutes, 1, 2, 6, 12 or 24 hours, **Custom** from 1 to 5,256,000 whole minutes, or **Unlimited**. The same clock covers every pass, including pauses. |
| Budget ($) | **Custom** accepts a positive dollar amount. **Unlimited** adds no run cap. The effective limit is always the lower of the run and session limits. |
| Collaboration rounds | **Auto** follows the mode. **Custom** sets a maximum of 1–1,000,000 passes. **Unlimited** removes the round cap. Single task always runs once. |

The first applicable limit wins. **Continuous 24/7** with the default 15-minute duration still has a 15-minute deadline. At the deadline, unfinished collaborator jobs are cancelled, queued jobs do not start and the lead can finish the current answer using the available evidence. At the spending limit, even the lead stops making new requests. The displayed total includes tracked usage from all rounds, follow-ups and completion checks. Requests already in progress can exceed a limit. Provider quotas, subscription terms and external billing still apply. An unlimited run can incur ongoing costs.

Each new pass starts from the selected assignments and a short digest of the previous reports. Helpers do not receive the lead's private conversation by default. **Auto · Teamwork** and **Divide the work** replan on each pass. Helpers with tools still have a per-assignment step limit and built-in GGUF requests run serially. New user messages go to the lead. The team finishes its current work before handing control to the new request.

During long runs, the lead keeps the original objective and up to eight recent passes in its working context. Large results can reduce that number. LS Code rolls out whole passes so tool requests stay with their results. Older passes go to the local history archive, subject to the usual history size limits. Only edits made in the current pass trigger the automatic verification step. The final turn record covers all edited files.

For an unattended run, first try **Custom** with two rounds and a small budget. Check the results and any requested permissions before switching to longer durations. Select **Until completed** for a finite project. Reserve **Continuous 24/7** for checks that are safe to repeat. A provider outage or a lost connection can still require intervention. Use **View team** to check the last completed round, remaining time and recorded spending.

## Stopping and reopening a run

Use **View team** beside the composer to find the status card. **Stop** removes one helper for the rest of the run. **Finish with results** ends helper work and future rounds while allowing the current lead response to finish. **Stop all** cancels the turn, including a pause between rounds. Edits already applied remain in place.

Keep the computer awake and connected. A running background service can continue when the Window closes. Reopen the same live chat to reconnect. Provider failures, required approvals or stopping the service can interrupt a run.

If the service exits unexpectedly, reopen the same saved chat in the same workspace and account. When an eligible checkpoint remains, **Restore draft** offers the original task and team for review. Reattach any files, check current changes and review the remaining limits before sending. Reopening a saved chat never starts a new paid run automatically. The interrupted round counts as used. The draft deducts saved spending and elapsed time, rounded down to full remaining minutes. Requests in flight and changes since the last save may be missing. A recovery draft is unavailable after an ordinary stop, an exhausted limit or a change that makes the saved team unavailable.

While a recoverable team is waiting on a slow participant, LS Code checks every five seconds for newly reported spending to save. A helper that is still working may have costs it has yet to report. Renaming the chat or changing settings keeps the interrupted draft and its recorded spend. Recovery time keeps counting while you review the draft. Choosing a new duration starts a new time allowance.

## Developer checks

Run from the repository root in PowerShell. The offline browser tests use Python Playwright and Chromium. The native WebView bridge is simulated. On Windows the engine option sends a real selection through the command parser, a temporary LS Code background service and the engine. It returns streamed responses from a local model simulator to the chat. The last command also exercises the native message bridge in an invisible WebView2 host using a temporary profile. It requires Rust and the WebView2 runtime.

The Rust endurance tests advance Tokio's clock between requests while retaining real loopback HTTP, session files, team controls and usage accounting. They include 97 teamwork passes over a simulated day, 193 independent passes over two simulated days and a separate 24-hour cutoff. The one-minute deadline test uses wall time. The Window stress test sends 70,000 events for 1,000 rounds with 32 helpers. The WebView2 check opens the team mid-run and measures the label, conversation and composer with native scrollbars. These checks do not require a paid model or launch an unattended run.

```powershell
cargo test --locked --bin lscode collab
$env:LSCODE_TEST_ENGINE = "1"
python dev/test-collaboration-window.py
python dev/test-collaboration-webview.py
```
