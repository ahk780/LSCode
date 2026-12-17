"""Exercise the actual LS Code Window web assets with a simulated native IPC bridge.

Run with python dev/test-collaboration-window.py after installing Python Playwright
and its Chromium browser. Each test uses a fresh browser context. All resources
come from src/app/ui. No installed app, daemon, account, or model is needed.
"""

import json
import os
import subprocess
import sys
import unittest
from pathlib import Path

from playwright.sync_api import expect, sync_playwright


UI = Path(__file__).resolve().parents[1] / "src" / "app" / "ui"
ORIGIN = "https://window.test/"
LEAD = "alpha"
SCOUT = "custom:beta-v2"
REVIEWER = "local:ollama/gamma:8b"
STATE = {
    "session": "s-test", "model": LEAD, "effort": "high", "mode": "ask",
    "cwd": "/project", "collaboration": True, "collaboration_rounds": True,
}


def model(slug, name, *efforts, **metadata):
    return {
        "id": slug, "name": name, "capabilities": {"tools": True},
        "context_length": 32000, "max_output_tokens": 4096,
        "effort_levels": [{"id": e, "name": e.title()} for e in efforts],
        **metadata,
    }


MODELS = [
    model(LEAD, "Alpha", "low", "high"),
    model(SCOUT, "Beta V2", "medium", "xhigh", provider="Custom"),
    model(REVIEWER, "Gamma", local=True, local_runtime="Ollama"),
]

BRIDGE = """
window.outgoing = [];
window.ipc = { postMessage(raw) {
    const m = JSON.parse(raw);
    window.outgoing.push(m);
    if (m.t === 'files_search') {
        const f = { name: 'parser.rs', dir: 'src', path: 'src/parser.rs' };
        const files = f.path.includes(m.q) ? [f] : [];
        queueMicrotask(() => window.ls.recv({ t: m.t, seq: m.seq, data: { files } }));
    }
}};
"""


class CollaborationWindow(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        driver = sync_playwright().start()
        cls.addClassCleanup(driver.stop)
        cls.browser = driver.chromium.launch()
        cls.addClassCleanup(cls.browser.close)
        cls.assets = {
            ORIGIN + path.name: path
            for path in UI.iterdir() if path.suffix in (".html", ".js", ".css")
        }

    def setUp(self):
        ctx = self.browser.new_context(viewport={"width": 1180, "height": 800}, service_workers="block")
        self.addCleanup(ctx.close)
        self.errors = []
        ctx.route("**/*", self.serve)
        ctx.add_init_script(BRIDGE)
        self.page = ctx.new_page()
        self.page.set_default_timeout(4000)
        self.page.on("pageerror", lambda err: self.errors.append(str(err)))
        self.page.on("console", lambda msg: self.errors.append(msg.text) if msg.type == "error" else None)
        self.find = self.page.locator
        self.input = self.find("#input")
        self.chat_picker = self.find("#model-select .menu")
        self.collab_picker = self.find("#collab-model")
        self.boot()

    def tearDown(self):
        self.assertEqual(self.errors, [])

    def serve(self, route):
        path = self.assets.get(route.request.url)
        if path is None:
            self.errors.append(f"Unexpected URL {route.request.url}")
            return route.abort()
        return route.fulfill(path=path)

    def recv(self, message):
        self.page.evaluate("m => window.ls.recv(m)", message)

    def events(self, *items):
        self.recv({"t": "events", "session": "s-test", "list": items})

    def interrupted_run(self, **overrides):
        # Use the engine wire format, including omitted default "rounds".
        team = {
            "text": "Check the pending jobs", "lead": {"model": LEAD, "effort": "low", "assignment": ""},
            "members": [{"model": SCOUT, "effort": "xhigh", "assignment": "Tester. Verify failures"}],
            "strategy": "independent", "parallel_edits": False, "concurrency": "auto",
            "budget_usd": 1.75, "minutes": "unlimited", "execution": "continuous",
            "share_workspace": False, "share_history": False, "share_draft": False,
        }
        return {"Collaboration": {
            "run": "interrupted", "session": STATE["session"], "member": 0, "model": LEAD,
            "stage": "recovered", "round": 3, "round_limit": None, "execution": "continuous",
            "expires_at": None, "config": team, **overrides,
        }}

    def boot(self, models=MODELS, state=STATE, email="dev@example.test"):
        self.page.goto(ORIGIN + "index.html")
        self.assertEqual(self.errors, [])
        self.recv({
            "t": "boot", "ready": True, "signedIn": True, "version": "test",
            "email": email, "models": models, "settings": {}, "cwd": state["cwd"],
        })
        self.events({"State": state})
        expect(self.find("#model-name")).to_have_text("Alpha")
        expect(self.input).to_be_visible()

    def commands(self):
        return self.page.evaluate("outgoing.filter(m => m.t === 'cmd').map(m => m.cmd)")

    def select_beta(self):
        self.input.fill("@beta")
        choice = self.find(f'#mention-pop .mention-model[data-model="{SCOUT}"]')
        expect(choice).to_have_attribute("aria-selected", "true")
        expect(self.input).to_have_attribute("aria-activedescendant", choice.get_attribute("id"))
        self.input.press("Enter")
        expect(self.input).to_have_value("")
        expect(self.find("#mention-pop")).to_be_hidden()
        chip = self.find(f'#collab-bar .collab-chip[data-model="{SCOUT}"]')
        expect(chip).to_be_visible()
        self.assertEqual(self.commands(), [])
        return chip

    def apply_editor(self):
        self.find("#modal-actions .primary").click()
        expect(self.find("#modal")).to_be_hidden()

    def set_limit(self, key, value):
        self.find(f"#collab-{key}-mode").select_option("custom")
        self.find(f"#collab-{key}").fill(str(value))

    def open_collab_picker(self):
        self.find("#tools-btn").click()
        self.find("#tools-collaborate").click()
        expect(self.collab_picker).to_be_visible()

    def helper_row(self, model_id):
        return self.collab_picker.locator(f'.menu-list .m-row[data-model="{model_id}"]')

    def assert_chat_model_unchanged(self):
        expect(self.find("#model-name")).to_have_text("Alpha")
        expect(self.find("#model-effort-pill")).to_have_text("High")
        self.assertFalse(self.page.evaluate("outgoing.some(m => ['model', 'effort'].includes(m.t))"))

    @unittest.skipUnless(sys.platform == "win32" and os.getenv("LSCODE_TEST_ENGINE") == "1",
                         "Set LSCODE_TEST_ENGINE=1 on Windows to include the Rust engine")
    def test_composer_engine_round_trip(self):
        self.composer_engine_round_trip(1)

    @unittest.skipUnless(sys.platform == "win32" and os.getenv("LSCODE_TEST_ENGINE") == "1",
                         "Set LSCODE_TEST_ENGINE=1 on Windows to include the Rust engine")
    def test_multi_round_composer_engine_round_trip(self):
        self.composer_engine_round_trip(2)

    @unittest.skipUnless(sys.platform == "win32" and os.getenv("LSCODE_TEST_ENGINE") == "1",
                         "Set LSCODE_TEST_ENGINE=1 on Windows to include the Rust engine")
    def test_auto_team_composer_engine_round_trip(self):
        self.composer_engine_round_trip(2, team=True)

    def composer_engine_round_trip(self, rounds, team=False):
        self.boot([model("leader", "Alpha", "low", "high"), model("first", "First", "low", "high"),
                   model("second", "Second", "low", "high")],
                  {**STATE, "model": "leader", "mode": "plan", "collaboration_team": True})
        for member in ("first", "second"):
            self.input.fill("@" + member)
            self.find(f'#mention-pop .mention-model[data-model="{member}"]').click()
        self.find("#collab-config").click()
        if team:
            expect(self.find("#collab-strategy")).to_have_value("auto")
        else:
            self.find("#collab-strategy").select_option("independent")
        self.find("#collab-workspace").uncheck()
        self.find('.collab-member[data-model="first"] .collab-effort').select_option("low")
        case = "window_to_engine_round_trip"
        if rounds > 1:
            self.find("#collab-execution").select_option("continuous")
            self.find("#collab-minutes-mode").select_option("unlimited")
            self.find("#collab-concurrency-mode").select_option("auto")
            self.set_limit("rounds", rounds)
            case = "window_to_engine_team_round_trip" if team else "window_to_engine_multi_round_trip"
        self.apply_editor()
        self.input.fill("Solve the example exactly")
        self.input.press("Enter")
        commands = self.commands()
        self.assertEqual(len(commands), 1)
        self.assertEqual(commands[0]["Collaborate"]["strategy"], "auto" if team else "independent")
        process = subprocess.run(
            ["cargo", "test", "--offline", "--locked", "--bin", "lscode",
             f"agent::collaboration::tests::{case}", "--", "--exact", "--nocapture"],
            cwd=UI.parents[2], capture_output=True, encoding="utf-8", errors="replace", timeout=360,
            env={**os.environ, "LSCODE_TEST_WINDOW_TURN": json.dumps(commands[0])},
        )
        self.assertEqual(process.returncode, 0, process.stderr + process.stdout)
        line = next(s for s in process.stdout.splitlines() if "WINDOW_EVENTS=" in s)
        events = json.loads(line.split("WINDOW_EVENTS=", 1)[1])
        progress = [e["Collaboration"] for e in events if "Collaboration" in e]
        self.assertEqual(len({p["run"] for p in progress}), 1)
        self.assertEqual({p.get("round", 1) for p in progress}, set(range(1, rounds + 1)))
        self.assertEqual([p.get("round", 1) for p in progress if p["stage"] == "finished"], [rounds])
        if rounds > 1:
            self.assertTrue(any(p["stage"] == "waiting" for p in progress))
            for member in (1, 2):
                self.assertEqual({p["round"] for p in progress if p["member"] == member and p["stage"] == "working"}, {1, 2})
        card = self.find("#feed .collab-run")
        if team:
            for number in range(1, rounds + 1):
                for member in (0, 1, 2):
                    stages = {p["stage"] for p in progress if p["member"] == member and p["round"] == number}
                    self.assertTrue({"exchange", "discussing", "revising", "ready"} <= stages,
                                    f"Round {number}, participant {member} only saw {stages}")
            # Render the first real pass while controls are still active. Jump
            # to the team before passing the remaining engine events to Window.
            split = next(i for i, e in enumerate(events) if isinstance(e, dict)
                         and e.get("Collaboration", {}).get("stage") == "waiting") + 1
            self.events(*events[:split])
            panel = card.locator(".collab-panel")
            summary = card.locator(".collab-summary")
            summary.click()
            self.assertFalse(panel.evaluate("el => el.open"))
            jump = self.find("#collab-view-team")
            expect(jump).to_contain_text("Round 1 of 2")
            jump.click()
            expect(summary).to_be_focused()
            expect(summary).to_be_in_viewport(ratio=0.95)
            self.assertTrue(panel.evaluate("el => el.open"))
            discussion = card.locator(".collab-exchanges")
            expect(discussion.locator("summary")).to_contain_text("Team discussion")
            expect(discussion.locator(".collab-question").filter(has_text="Evidence F1.").first).to_be_visible()
            expect(discussion.locator(".collab-response").filter(has_text="Confirmed the edge case.").first).to_be_visible()
            expect(discussion.locator(".collab-response").filter(has_text="Revised proposal.").first).to_be_visible()
            self.events(*events[split:])
            expect(jump).to_have_count(0)
            expect(discussion.locator(".collab-question").last).to_contain_text("Round 2")
        else:
            self.events(*events)
            expect(card.locator(".collab-question").first).to_contain_text("Check edge case")
            expect(card.locator(".collab-response").first).to_contain_text("Confirmed the edge case.")
        expect(card).to_have_count(1)
        expect(card.locator(".collab-participant")).to_have_count(3)
        expect(card.locator(".collab-again")).to_be_visible()
        expect(self.find("#feed .msg-user")).to_have_count(1)
        # The engine's waiting notice must separate successive lead messages.
        expect(self.find("#feed .msg-ai")).to_have_count(rounds)
        expect(self.find("#feed .msg-ai")).to_contain_text(["Final verified response."] * rounds)
        if rounds > 1:
            card.locator(".collab-again").click()
            expect(self.find("#collab-strategy")).to_have_value("auto" if team else "independent")
            expect(self.find("#collab-execution")).to_have_value("continuous")
            expect(self.find("#collab-rounds")).to_have_value("2")
            self.assertEqual(len(self.commands()), 1)

    def test_ordinary_chat_and_existing_mentions(self):
        self.input.fill("Read @parser")
        expect(self.find("#mention-pop .mention-item.on")).to_contain_text("parser.rs")
        self.input.press("Tab")
        expect(self.input).to_have_value("Read @src/parser.rs ")
        self.input.press_sequentially("and @git")
        expect(self.find("#mention-pop .mention-item.on")).to_contain_text("@git")
        self.input.press("Enter")
        self.assertEqual(self.commands(), [])
        self.input.press_sequentially("for dev@example.test")
        expect(self.find("#mention-pop")).to_be_hidden()
        self.input.press("Enter")
        self.assertEqual(self.commands(), [{"Submit": "Read @src/parser.rs and @git for dev@example.test"}])

    def test_literals_escape_and_clear_do_not_run_models(self):
        self.input.fill("Discuss @beta")
        expect(self.find("#mention-pop .mention-model")).to_be_visible()
        self.input.press("Escape")
        expect(self.find("#mention-pop")).to_be_hidden()
        expect(self.input).to_have_value("Discuss @beta")
        self.select_beta()
        self.input.fill("Discuss @beta in docs")
        self.find("#collab-clear").click()
        expect(self.find("#collab-bar")).to_be_hidden()
        expect(self.input).to_have_value("Discuss @beta in docs")
        self.input.press("Enter")
        self.assertEqual(self.commands(), [{"Submit": "Discuss @beta in docs"}])

    def test_paste_is_literal_until_explicit_keyboard_or_mouse_choice(self):
        def paste(text):
            # Simulate the browser input event without reading or modifying a user's clipboard.
            self.input.evaluate("""(input, text) => {
                input.value = text;
                input.setSelectionRange(text.length, text.length);
                input.dispatchEvent(new InputEvent('input', {inputType:'insertFromPaste', bubbles:true}));
            }""", text)

        paste("Discuss @beta")
        expect(self.find("#mention-pop .mention-model")).to_be_visible()
        expect(self.find("#mention-pop .mention-item.on")).to_have_count(0)
        self.input.press("Enter")
        self.assertEqual(self.commands(), [{"Submit": "Discuss @beta"}])
        expect(self.find("#collab-bar")).to_be_hidden()
        paste("Compare @beta")
        self.input.press("ArrowDown")
        self.input.press("Tab")
        expect(self.input).to_have_value("Compare ")
        expect(self.find("#collab-bar .collab-chip")).to_have_count(2)
        paste("Compare @gamma")
        self.find("#mention-pop .mention-model").click()
        expect(self.find("#collab-bar .collab-chip")).to_have_count(3)
        self.assertEqual(len(self.commands()), 1)

    def test_file_collision_and_command_context(self):
        self.boot([*MODELS, model("parser.rs", "Parser.rs test model", "medium")])
        self.input.fill("Check @parser.rs")
        expect(self.find("#mention-pop .mention-item.on .mention-dir")).to_have_text("src")
        self.input.press("Tab")
        expect(self.input).to_have_value("Check @src/parser.rs ")
        expect(self.find("#collab-bar")).to_be_hidden()
        self.input.fill("!echo @beta")
        expect(self.find("#mention-pop .mention-model")).to_have_count(0)
        self.input.fill("Check @model:parser.rs")
        self.input.press("Tab")
        expect(self.find('#collab-bar [data-model="parser.rs"]')).to_be_visible()
        self.assertEqual(self.commands(), [])

    def test_keyboard_and_mouse_keep_the_accepted_team_for_follow_ups(self):
        self.select_beta()
        self.input.fill("Compare @gamma")
        self.find(f'#mention-pop .mention-model[data-model="{REVIEWER}"]').click()
        expect(self.input).to_have_value("Compare ")
        self.input.press_sequentially("the proposals")
        self.find("#collab-config").click()
        beta = self.find(f'.collab-member[data-model="{SCOUT}"]')
        self.assertEqual(beta.locator(".collab-effort option").evaluate_all("o => o.map(x => x.value)"),
                         ["", "medium", "xhigh"])
        beta.locator(".collab-effort").select_option("xhigh")
        beta.locator(".collab-role").select_option("Researcher")
        beta.locator(".collab-assignment").fill("Collect primary sources")
        self.find("#collab-strategy").select_option("independent")
        self.set_limit("concurrency", 2)
        self.set_limit("budget", 2.5)
        self.set_limit("minutes", 8)
        expect(self.find("#collab-history")).not_to_be_checked()
        self.find("#collab-history").check()
        self.find("#collab-workspace").uncheck()
        self.apply_editor()
        self.find("#send").click()
        commands = self.commands()
        self.assertEqual(len(commands), 1)
        payload = commands[0]["Collaborate"]
        self.assertEqual(payload["text"], "Compare the proposals")
        self.assertEqual(payload["lead"], {"model": LEAD, "effort": "high"})
        self.assertEqual(payload["members"], [
            {"model": SCOUT, "effort": "xhigh", "assignment": "Researcher. Collect primary sources"},
            {"model": REVIEWER, "effort": None, "assignment": ""},
        ])
        self.assertEqual(payload["strategy"], "independent")
        self.assertEqual((payload["concurrency"], payload["budget_usd"], payload["minutes"]), (2, 2.5, 8))
        self.assertTrue(payload["share_history"])
        self.assertFalse(payload["share_draft"])
        self.assertFalse(payload["share_workspace"])
        self.assertFalse(payload["parallel_edits"])
        expect(self.find("#collab-bar")).to_be_hidden()
        expect(self.input).to_have_value("")
        self.events({"UserMessage": payload["text"]}, "TurnStarted", {"TurnFinished": "Done"})
        expect(self.find("#feed .msg-user")).to_have_count(1)
        expect(self.find("#collab-bar .collab-chip")).to_have_count(3)
        self.input.fill("Explain the result")
        self.input.press("Enter")
        self.assertEqual(self.commands()[1:], [{"Collaborate": {**payload, "text": "Explain the result"}}])
        self.assertFalse(self.page.evaluate("outgoing.some(m => ['model', 'effort'].includes(m.t))"))

    def restart_window(self, **options):
        # The native Window keeps site data but starts with a new page session.
        self.page.evaluate("sessionStorage.clear()")
        self.boot(**options)
        expect(self.input).to_have_value("")
        expect(self.find("#composer .attached")).to_have_count(0)
        self.assertEqual(self.commands(), [])

    def test_accepted_team_survives_restart_without_replaying_work_or_files(self):
        self.select_beta().locator(".collab-name").click()
        expect(self.find("#collab-keep")).to_be_checked()
        helper = self.find(f'.collab-member[data-model="{SCOUT}"]')
        helper.locator(".collab-effort").select_option("xhigh")
        helper.locator(".collab-role").select_option("Tester")
        helper.locator(".collab-assignment").fill("Verify the edge cases")
        self.find("#collab-draft").check()
        self.find("#collab-execution").select_option("until_complete")
        self.find("#collab-minutes-mode").select_option("unlimited")
        self.set_limit("rounds", 12)
        self.set_limit("budget", 3.5)
        self.apply_editor()
        chips = self.find("#collab-bar .collab-chip")
        chips.first.locator(".collab-effort").select_option("low")
        self.recv({"t": "files", "list": [{"path": "/project/first.md", "name": "first.md"}]})
        self.input.fill("Check the original proposal")
        self.input.press("Enter")
        first = self.commands()[0]["Collaborate"]
        self.assertIn("first.md", first["text"])
        expect(self.find("#collab-bar")).to_be_hidden()
        self.events({"UserMessage": first["text"]}, "TurnStarted", {"TurnFinished": "Done"})
        self.restart_window()
        expect(chips).to_have_count(2)
        expect(chips.first.locator(".collab-effort")).to_have_value("low")
        expect(chips.last.locator(".collab-effort")).to_have_value("xhigh")
        self.assert_chat_model_unchanged()
        self.input.fill("Check the revision")
        self.input.press("Enter")
        self.assertEqual(self.commands(), [{"Collaborate": {**first, "text": "Check the revision"}}])
        self.events({"UserMessage": "Check the revision"}, "TurnStarted", {"TurnFinished": "Done"})
        self.find("#collab-clear").click()
        self.restart_window()
        expect(self.find("#collab-bar")).to_be_hidden()
        self.input.fill("Reply on your own")
        self.input.press("Enter")
        self.assertEqual(self.commands(), [{"Submit": "Reply on your own"}])

    def test_accepted_team_stays_with_its_chat_project_account_and_team(self):
        chip = self.select_beta()
        self.input.fill("Review privately")
        self.input.press("Enter")
        self.events({"UserMessage": "Review privately"}, "TurnStarted", {"TurnFinished": "Done"})
        self.restart_window(state={**STATE, "session": "another-chat"})
        expect(self.find("#collab-bar")).to_be_hidden()
        self.restart_window(state={**STATE, "cwd": "/another-project"})
        expect(self.find("#collab-bar")).to_be_hidden()
        self.restart_window(email="another@example.test")
        expect(self.find("#collab-bar")).to_be_hidden()
        self.restart_window()
        expect(chip).to_be_visible()
        self.recv({"t": "team_state", "data": {"team": {"id": "other"}}})
        expect(self.find("#collab-bar")).to_be_hidden()
        self.recv({"t": "team_state", "data": {"team": None}})
        expect(chip).to_be_visible()
        self.assertEqual(self.commands(), [])

    def test_one_turn_team_does_not_return_after_completion_or_restart(self):
        self.select_beta().locator(".collab-name").click()
        self.find("#collab-keep").uncheck()
        self.apply_editor()
        self.input.fill("Help this time only")
        self.input.press("Enter")
        self.assertEqual(self.commands()[0]["Collaborate"]["text"], "Help this time only")
        self.events({"UserMessage": "Help this time only"}, "TurnStarted",
                    self.team_update(0, "planning"), self.team_update(0, "finished"),
                    {"TurnFinished": "Done"})
        expect(self.find("#collab-bar")).to_be_hidden()
        self.restart_window()
        expect(self.find("#collab-bar")).to_be_hidden()
        self.input.fill("Solo follow-up")
        self.input.press("Enter")
        self.assertEqual(self.commands(), [{"Submit": "Solo follow-up"}])

    def test_preset_restore_and_turn_isolation(self):
        self.select_beta().locator(".collab-name").click()
        self.find("#collab-strategy").select_option("review")
        self.find(f'.collab-member[data-model="{SCOUT}"] .collab-effort').select_option("medium")
        self.find("#collab-presets-section summary").click()
        self.find("#collab-preset-name").fill("Review squad")
        self.find("#collab-save").click()
        self.apply_editor()
        self.boot()
        expect(self.find("#collab-bar")).to_be_hidden()
        self.find("#tools-btn").click()
        self.find("#tools-collaborate").click()
        self.find("#collab-presets-section summary").click()
        self.find("#collab-presets").select_option("Review squad")
        self.find("#collab-restore").click()
        expect(self.find("#collab-strategy")).to_have_value("review")
        expect(self.find(f'.collab-member[data-model="{SCOUT}"] .collab-effort')).to_have_value("medium")
        self.apply_editor()
        self.events("Cleared", {"State": {**STATE, "session": "s-new"}}, {"Replayed": {"pending": None}})
        expect(self.find("#collab-bar")).to_be_hidden()
        self.assertEqual(self.commands(), [])

    def test_incompatible_daemon_retains_draft_and_attachments(self):
        self.select_beta()
        self.recv({"t": "files", "list": [{"path": "/project/plan.md", "name": "plan.md"}]})
        self.input.fill("Review the plan")
        self.events({"State": {**STATE, "collaboration": False}})
        self.input.press("Enter")
        self.assertEqual(self.commands(), [])
        expect(self.input).to_have_value("Review the plan")
        self.events({"State": STATE})
        self.input.press("Enter")
        self.assertEqual(self.commands()[0]["Collaborate"]["text"], 'Review the plan\n\nAttached: "/project/plan.md"')

    def test_draft_review_is_independent_of_workspace_and_history(self):
        self.select_beta().locator(".collab-name").click()
        expect(self.find("#collab-draft")).not_to_be_checked()
        self.find("#collab-workspace").uncheck()
        self.find("#collab-strategy").select_option("independent")
        expect(self.find(".collab-sharing")).to_contain_text("independent evidence")
        self.find("#collab-draft").check()
        expect(self.find("#collab-history")).not_to_be_checked()
        expect(self.find("#collab-workspace")).not_to_be_checked()
        expect(self.find(".collab-sharing")).to_contain_text("quote earlier messages")
        self.find(".collab-destinations summary").click()
        expect(self.find(".collab-preview")).to_contain_text("Draft for review")
        self.apply_editor()
        expect(self.find("#collab-bar")).to_contain_text("Lead draft for review")
        self.input.fill("Compare two ideas")
        self.input.press("Enter")
        payload = self.commands()[0]["Collaborate"]
        self.assertTrue(payload["share_draft"])
        self.assertFalse(payload["share_history"])
        self.assertFalse(payload["share_workspace"])
        self.assertEqual(payload["strategy"], "independent")

    def test_legacy_presets_and_invalid_records_do_not_grant_draft_access(self):
        self.page.evaluate("""({lead, helper}) => {
            const config = {lead: {model:lead,effort:null}, members:[{model:helper,effort:null,role:"",assignment:""}],
                strategy:"review", parallel_edits:false, concurrency:2, minutes:5, budget_usd:null,
                share_workspace:true, share_history:true};
            const invalid = [{minutes:"forever"}, {minutes:null}, {execution:"always"},
                {concurrency:33}, {concurrency:0}, {concurrency:"3"}, {budget_usd:-1},
                {execution:"continuous",rounds:0}, {execution:"until_complete",rounds:1.5},
                {execution:"continuous",rounds:"2"}, {execution:"continuous",rounds:1000001}];
            localStorage.setItem("lscode:collaboration-presets:v1", JSON.stringify([
                null, ...invalid.map((patch, i) => ({title:"Corrupt "+i, config:{...config,...patch}})),
                {title:"Previous",config}
            ]));
        }""", {"lead": LEAD, "helper": SCOUT})
        self.find("#tools-btn").click()
        self.find("#tools-collaborate").click()
        self.find("#collab-presets-section summary").click()
        expect(self.find("#collab-presets option")).to_have_count(1)
        self.find("#collab-restore").click()
        expect(self.find("#collab-draft")).not_to_be_checked()
        expect(self.find("#collab-history")).to_be_checked()
        expect(self.find("#collab-execution")).to_have_value("single")
        expect(self.find("#collab-minutes-mode")).to_have_value("custom")
        expect(self.find("#collab-minutes")).to_have_value("5")
        self.apply_editor()
        self.input.fill("Check a statement")
        self.input.press("Enter")
        payload = self.commands()[0]["Collaborate"]
        self.assertFalse(payload["share_draft"])
        self.assertNotIn("execution", payload)
        self.assertNotIn("rounds", payload)

    def test_duration_presets_and_single_task_stay_explicit(self):
        self.select_beta().locator(".collab-name").click()
        expect(self.find("#collab-execution")).to_have_value("single")
        expect(self.find("#collab-concurrency")).to_have_value("3")
        expect(self.find("#collab-rounds-mode")).to_be_hidden()
        expect(self.find("#collab-budget-mode")).to_have_value("unlimited")
        selector = self.find("#collab-minutes-mode")
        expect(selector).to_have_value("15")
        durations = ["15", "30", "60", "120", "360", "720", "1440"]
        self.assertEqual(selector.locator("option").evaluate_all("o => o.map(x => x.value)"),
                         [*durations, "custom", "unlimited"])
        for duration in durations:
            with self.subTest(minutes=duration):
                selector.select_option(duration)
                expect(self.find("#collab-minutes")).to_be_hidden()
                self.apply_editor()
                self.find("#collab-config").click()
                expect(selector).to_have_value(duration)
        # Returning to single must not retain a hidden active loop.
        self.find("#collab-execution").select_option("continuous")
        self.find("#collab-rounds-mode").select_option("unlimited")
        self.find("#collab-execution").select_option("single")
        expect(self.find("#collab-rounds-mode")).to_be_hidden()
        self.apply_editor()
        self.input.fill("Review once")
        self.input.press("Enter")
        payload = self.commands()[0]["Collaborate"]
        self.assertEqual(payload["minutes"], 1440)
        self.assertNotIn("execution", payload)
        self.assertNotIn("rounds", payload)

    def test_continuous_unlimited_rounds_restore_after_reload_and_send_once(self):
        self.select_beta().locator(".collab-name").click()
        self.find("#collab-execution").select_option("continuous")
        note = self.find("#collab-limits-note")
        expect(self.find("#collab-rounds-mode")).to_have_value("auto")
        expect(note).to_contain_text("No round limit")
        self.set_limit("minutes", 12345)
        self.set_limit("budget", 10000)
        self.set_limit("rounds", 3)
        self.set_limit("concurrency", 30)
        for key in ("minutes", "budget", "rounds", "concurrency"):
            self.find(f"#collab-{key}-mode").select_option("auto" if key == "concurrency" else "unlimited")
            expect(self.find(f"#collab-{key}")).to_be_hidden()
        expect(note).to_contain_text("No time limit")
        expect(note).to_contain_text("No spending limit")
        self.find("#collab-presets-section summary").click()
        self.find("#collab-preset-name").fill("Monitor")
        self.find("#collab-save").click()
        self.apply_editor()
        self.boot()
        self.open_collab_picker()
        self.find("#collab-presets-section summary").click()
        self.find("#collab-presets").select_option("Monitor")
        self.find("#collab-restore").click()
        expect(self.find("#collab-execution")).to_have_value("continuous")
        expect(self.find("#collab-rounds-mode")).to_have_value("unlimited")
        expect(self.find("#collab-minutes-mode")).to_have_value("unlimited")
        expect(self.find("#collab-budget-mode")).to_have_value("unlimited")
        expect(self.find("#collab-concurrency-mode")).to_have_value("auto")
        self.apply_editor()
        expect(self.find(".collab-info")).to_contain_text("Continuous")
        self.assertEqual(self.commands(), [])
        self.input.fill("Watch the queue")
        self.input.press("Enter")
        self.assertEqual(len(self.commands()), 1)
        payload = self.commands()[0]["Collaborate"]
        self.assertEqual((payload["execution"], payload["rounds"], payload["minutes"],
                          payload["budget_usd"], payload["concurrency"]),
                         ("continuous", "unlimited", "unlimited", None, "auto"))
        self.events({"UserMessage": payload["text"]}, "TurnStarted", {"TurnFinished": "Cancelled"})
        expect(self.find("#collab-bar")).to_be_visible()
        self.assertEqual(len(self.commands()), 1)
        self.find("#collab-clear").click()
        self.input.fill("What happened?")
        self.input.press("Enter")
        self.assertEqual(self.commands()[1:], [{"Submit": "What happened?"}])

    def test_until_completed_auto_and_lower_spending_limit_preview(self):
        self.events({"State": {**STATE, "budget_usd": 5}})
        self.select_beta().locator(".collab-name").click()
        self.find("#collab-execution").select_option("until_complete")
        note = self.find("#collab-limits-note")
        expect(note).to_contain_text("Up to 8 rounds")
        expect(note).to_contain_text("$5")
        expect(note).not_to_contain_text("No spending limit")
        self.set_limit("budget", 2.75)
        expect(note).to_contain_text("$2.75")
        self.find("#collab-budget").fill("30")
        expect(note).to_contain_text("$5")
        self.events({"State": {**STATE, "budget_usd": 4}})
        expect(note).to_contain_text("$4")
        self.set_limit("concurrency", 16)
        self.set_limit("minutes", 2880)
        self.apply_editor()
        self.events({"State": {**STATE, "budget_usd": 3}})
        expect(self.find(".collab-info")).to_contain_text("$3")
        self.input.fill("Resolve the open issues")
        self.input.press("Enter")
        payload = self.commands()[0]["Collaborate"]
        self.assertEqual((payload["execution"], payload["rounds"], payload["minutes"],
                          payload["budget_usd"], payload["concurrency"]),
                         ("until_complete", "auto", 2880, 30, 16))

    def test_custom_limits_reject_blank_zero_fractions_and_overflow(self):
        self.page.set_viewport_size({"width": 560, "height": 480})
        self.select_beta().locator(".collab-name").click()
        self.find("#collab-execution").select_option("continuous")
        for key, upper in [("concurrency", 32), ("rounds", 1000000), ("minutes", 5256000), ("budget", None)]:
            self.find(f"#collab-{key}-mode").select_option("custom")
            field = self.find(f"#collab-{key}")
            for value in ("", "0", "-1", *(() if upper is None else ("1.5", str(upper + 1)))):
                with self.subTest(key=key, value=value):
                    field.fill(value)
                    self.find("#modal-actions .primary").click()
                    expect(self.find("#modal")).to_be_visible()
                    self.assertEqual(self.commands(), [])
            field.fill(str(upper or 0.25))
        self.assertTrue(self.find("#modal-body").evaluate("e => e.scrollWidth <= e.clientWidth + 1"))
        self.apply_editor()
        self.input.fill("Process pending work")
        self.input.press("Enter")
        payload = self.commands()[0]["Collaborate"]
        self.assertEqual((payload["execution"], payload["rounds"], payload["minutes"],
                          payload["budget_usd"], payload["concurrency"]),
                         ("continuous", 1000000, 5256000, 0.25, 32))

    def test_incompatible_daemon_or_repeat_cannot_start_a_loop(self):
        self.select_beta().locator(".collab-name").click()
        self.find("#collab-execution").select_option("continuous")
        self.apply_editor()
        self.input.fill("Monitor changes")
        for patch in [{"collaboration_rounds": False}, {"repeat": {"prompt": "continue", "runs": 1}}]:
            self.events({"State": {**STATE, **patch}})
            self.input.press("Enter")
            self.assertEqual(self.commands(), [])
            expect(self.input).to_have_value("Monitor changes")
            expect(self.find("#collab-bar")).to_be_visible()
        self.events({"State": STATE})
        self.input.press("Enter")
        self.assertEqual(self.commands()[0]["Collaborate"]["execution"], "continuous")

    def test_keyboard_scope_scale_and_contrast(self):
        cdp = self.page.context.new_cdp_session(self.page)
        for w, h, theme, scale in [(560, 480, "light", 1), (560, 480, "dark", 2),
                                   (1180, 800, "dark", 1), (1180, 800, "light", 2)]:
            with self.subTest(width=w, height=h, theme=theme, scale=scale):
                cdp.send("Emulation.setDeviceMetricsOverride", dict(width=w, height=h, mobile=False, deviceScaleFactor=scale))
                self.boot([*MODELS, model("sub:codex/coder", "Native" + " extra-long" * 15, subscription="Codex")])
                self.page.evaluate("theme => document.documentElement.dataset.theme=theme", theme)
                self.input.fill("Investigate @native")
                self.input.press("Tab")
                self.find("#collab-config").press("Enter")
                control = self.find("#collab-workspace")
                scope = self.find(".collab-scope")
                expect(scope).to_contain_text("Subscription quota")
                expect(scope).to_have_attribute("role", "status")
                before = control.is_checked()
                control.press("Space")
                expect(control).to_be_focused()
                self.assertNotEqual(control.is_checked(), before)
                expect(scope).to_be_in_viewport(ratio=1)
                expect(self.find("#modal-actions .primary")).to_be_in_viewport(ratio=1)
                self.page.evaluate("() => Promise.all(document.querySelector('.modal-card').getAnimations().map(a => a.finished))")
                for link in self.find(".collab-links .collab-link:visible, .collab-member .collab-remove:visible").all():
                    self.assertGreaterEqual(link.bounding_box()["height"], 32)
                contrast = scope.evaluate(r"""node => {
                    const rgb = value => value.match(/[\d.]+/g).map(Number);
                    const lum = color => {
                        const [r,g,b] = rgb(color).map(n => n/255).map(v =>
                            v <= 0.04045 ? v/12.92 : ((v+0.055)/1.055)**2.4);
                        return .2126*r + .7152*g + .0722*b;
                    };
                    let bg = node;
                    while (bg.parentElement && rgb(getComputedStyle(bg).backgroundColor)[3] === 0) bg = bg.parentElement;
                    const a = lum(getComputedStyle(node).color), b = lum(getComputedStyle(bg).backgroundColor);
                    return (Math.max(a,b)+0.05)/(Math.min(a,b)+0.05);
                }""")
                self.assertGreaterEqual(contrast, 4.5)
                self.find("#modal-actions .primary").press("Enter")
                expect(self.input).to_be_focused()
                self.assertFalse(self.commands())

    def test_check_handoff_narrow_and_wide(self):
        self.boot()
        for w,h in [(560,480),(1180,800)]:
            self.page.set_viewport_size({"width":w,"height":h})
            self.events({"Verification":[{"id":"check-1","revision":2,"previous":1,"cwd":"sdk","files":["value.js"],
                     "status":"failed","command":"npm run typecheck","detail":"STATIC_FAILED","changed":["package-lock.json"]}]})
            self.page.evaluate("window.openDiffInspector()")
            panel=self.find(".check-panel")
            expect(panel).to_contain_text("checks unresolved")
            if not panel.evaluate("p => p.open"):
                panel.locator("summary").press("Enter")
            panel.locator(".check-row").press("Enter")
            expect(panel).to_contain_text("STATIC_FAILED")
            expect(panel).to_contain_text("package-lock.json")
            expect(panel).to_contain_text("value.js")
            panel.locator(".check-back").press("Enter")
            expect(panel.locator(".check-row")).to_be_focused()
            panel.get_by_text("Rerun affected checks").click()
            self.assertEqual(self.commands()[-1],{"Check":"--affected"})

    def test_eight_cli_helpers_and_mixed_reader_scope(self):
        members = [model(f"sub:codex/native{i}", f"Scout{i}", subscription="Codex", helper_reader=False) for i in range(8)]
        # The bridge's resolved capability wins over generic model metadata.
        for count in (0, 2):
            with self.subTest(count=count):
                roster = members[:8-count] + [model(f"local:reader{i}", f"Scout{i+6}", helper_reader=True) for i in range(count)]
                self.boot([*MODELS, *roster])
                for member in roster:
                    self.input.fill("@" + member["name"].lower())
                    self.find(f'#mention-pop .mention-model[data-model="{member["id"]}"]').click()
                self.find("#collab-config").click()
                scope = self.find(".collab-scope")
                expect(scope).to_contain_text(f"8 helpers · {count} with LS Code repository tools")
                self.find("#collab-workspace").uncheck()
                expect(scope).to_contain_text("0 with LS Code repository tools")
                expect(scope).not_to_contain_text("Shared excerpts")
                self.find("#collab-workspace").check()
                expect(scope).to_contain_text(f"{count} with LS Code repository tools")
                self.assertEqual(self.commands(), [])

    def test_cli_disclosure_and_permission_preview(self):
        self.boot([*MODELS, model("sub:codex/coder", "Native", subscription="Codex")])
        self.input.fill("Read @native")
        self.input.press("Tab")
        expect(self.find("#collab-bar .collab-cli")).to_be_visible()
        expect(self.find("#collab-bar")).to_contain_text("Native CLI permissions apply")
        self.find("#collab-config").click()
        expect(self.find(".collab-sharing .collab-cli")).to_be_visible()
        expect(self.find(".collab-scope")).to_contain_text("0 with LS Code repository tools")
        expect(self.find(".collab-scope")).to_contain_text("Subscription quota")
        expect(self.find(".collab-links")).to_contain_text("Prepare source brief")
        expect(self.find("#collab-parallel")).to_be_disabled()
        self.find("#collab-workspace").uncheck()
        self.find(".collab-destinations summary").click()
        expect(self.find(".collab-preview")).to_contain_text("Native CLI permissions apply")
        expect(self.find(".collab-preview")).not_to_contain_text("Brief only")
        self.assertEqual(self.commands(), [])

    def test_draft_roster_and_attachments_are_scoped_to_the_session(self):
        chip = self.select_beta()
        chip.locator(".collab-effort").select_option("medium")
        self.recv({"t": "files", "list": [{"path": "/project/notes.md", "name": "notes.md"}]})
        self.input.fill("Private draft @gamma")
        expect(self.find("#mention-pop")).to_be_visible()
        self.events("Cleared", {"State": {**STATE, "session": "second"}}, {"Replayed": {"pending": None}})
        expect(self.find("#mention-pop")).to_be_hidden()
        expect(self.find("#collab-bar")).to_be_hidden()
        expect(self.find(".attached")).to_have_count(0)
        expect(self.input).to_have_value("")
        self.input.fill("A different conversation")
        self.events("Cleared", {"State": STATE}, {"Replayed": {"pending": None}})
        expect(self.input).to_have_value("Private draft @gamma")
        expect(chip.locator(".collab-effort")).to_have_value("medium")
        expect(self.find(".attached")).to_contain_text("notes.md")
        self.events({"State": {**STATE, "cwd": "/other-project"}})
        expect(self.input).to_have_value("")
        expect(self.find("#collab-bar")).to_be_hidden()
        self.events({"State": {**STATE, "session": "second"}})
        expect(self.input).to_have_value("A different conversation")
        expect(self.find("#collab-bar")).to_be_hidden()
        self.assertEqual(self.commands(), [])

    def test_catalog_refresh_does_not_silently_swap_a_missing_model(self):
        self.select_beta()
        self.input.fill("Investigate the change")
        self.events({"Refreshed": {"models": [MODELS[0], MODELS[2]]}})
        expect(self.find("#collab-bar")).to_contain_text("Unavailable")
        self.input.press("Enter")
        expect(self.input).to_have_value("Investigate the change")
        self.assertEqual(self.commands(), [])
        self.events({"Refreshed": {"models": MODELS}})
        self.input.press("Enter")
        self.assertEqual(self.commands()[0]["Collaborate"]["members"][0]["model"], SCOUT)

    def test_presets_and_draft_do_not_cross_team_switches(self):
        self.select_beta().locator(".collab-name").click()
        self.find("#collab-presets-section summary").click()
        self.find("#collab-preset-name").fill("Personal")
        self.find("#collab-save").click()
        self.apply_editor()
        self.input.fill("A private task")
        self.recv({"t":"team_state", "data":{"team":{"id":"test-other", "name":"Other"}}})
        expect(self.input).to_have_value("")
        expect(self.find("#collab-bar")).to_be_hidden()
        self.find("#tools-btn").click()
        self.find("#tools-collaborate").click()
        expect(self.find("#collab-presets")).to_be_disabled()
        self.recv({"t":"team_state", "data":{"team":None}})
        expect(self.find("#modal")).to_be_hidden()
        expect(self.input).to_have_value("A private task")
        expect(self.find("#collab-bar")).to_be_visible()
        self.assertEqual(self.commands(), [])

    def test_window_recovery_restores_selections_but_no_sent_turn(self):
        chip = self.select_beta()
        chip.locator(".collab-effort").select_option("medium")
        chip.locator(".collab-name").click()
        self.find("#collab-execution").select_option("until_complete")
        self.find("#collab-minutes-mode").select_option("unlimited")
        self.set_limit("rounds", 14)
        self.apply_editor()
        self.input.fill("Analyze these sources")
        self.page.wait_for_function("""() => JSON.parse(sessionStorage.getItem('ls.kept'))?.draft === 'Analyze these sources'""")
        self.boot()
        self.recv({"t": "recovered"})
        expect(chip.locator(".collab-effort")).to_have_value("medium")
        expect(self.input).to_have_value("Analyze these sources")
        self.assertEqual(self.commands(), [])
        self.input.press("Enter")
        payload = self.commands()[0]["Collaborate"]
        self.assertEqual((payload["execution"], payload["minutes"], payload["rounds"]),
                         ("until_complete", "unlimited", 14))
        self.boot()
        self.recv({"t": "recovered"})
        expect(self.find("#collab-bar")).to_be_hidden()
        expect(self.input).to_have_value("")

    def test_interrupted_run_requires_review_and_preserves_draft_and_permissions(self):
        recovery = self.interrupted_run()
        self.events(recovery)
        restore = self.find(".collab-recover")
        expect(restore).to_be_visible()
        self.input.fill("Existing draft")
        restore.click()
        expect(self.input).to_have_value("Existing draft")
        self.input.fill("")
        self.events({"State": {**STATE, "model": REVIEWER, "effort": None}})
        restore.click()
        expect(self.find("#modal")).to_be_hidden()
        expect(self.input).to_have_value("")
        self.events({"State": STATE})
        restore.click()
        expect(restore).to_have_count(0)
        expect(self.find("#modal")).to_be_visible()
        expect(self.find("#collab-execution")).to_have_value("continuous")
        expect(self.find("#collab-rounds-mode")).to_have_value("auto")
        expect(self.find("#collab-budget")).to_have_value("1.75")
        expect(self.find("#collab-minutes-mode")).to_have_value("unlimited")
        expect(self.find("#collab-workspace")).not_to_be_checked()
        expect(self.find("#collab-history")).not_to_be_checked()
        expect(self.find("#collab-draft")).not_to_be_checked()
        helper = self.find(f'.collab-member[data-model="{SCOUT}"]')
        expect(helper.locator(".collab-role")).to_have_value("Tester")
        expect(helper.locator(".collab-assignment")).to_have_value("Verify failures")
        expect(helper.locator(".collab-effort")).to_have_value("xhigh")
        self.apply_editor()
        self.assertEqual(self.commands(), [])
        expect(self.input).to_have_value("Check the pending jobs")
        self.input.press("Enter")
        expected = {**recovery["Collaboration"]["config"], "rounds": "auto",
                    "lead": {"model": LEAD, "effort": "low"}}
        self.assertEqual(self.commands(), [{"Collaborate": expected}])

    def test_recovery_rechecks_expiration_and_session_before_restore(self):
        self.page.evaluate("() => { Date.now = () => 1700000000000; }")
        team = {**self.interrupted_run()["Collaboration"]["config"], "minutes": 18, "rounds": 4}
        recovery = self.interrupted_run(config=team, expires_at=1700000450, round_limit=7)
        self.events(
            self.interrupted_run(session="other-session"),
            self.interrupted_run(config=team, expires_at=1700000050),
            self.interrupted_run(config={**team, "rounds": 0}, expires_at=1700000600),
            self.interrupted_run(expires_at=1700000600),
        )
        restore = self.find(".collab-recover")
        expect(restore).to_have_count(0)
        self.events(recovery)
        self.find(".collab-dismiss").click()
        expect(restore).to_have_count(0)
        self.events(recovery, "TurnStarted")
        expect(restore).to_have_count(0)
        self.events({"TurnFinished": "Done"}, recovery)
        expect(restore).to_be_visible()
        self.page.evaluate("() => { Date.now = () => 1700000500000; }")
        restore.click()
        expect(self.input).to_have_value("")
        expect(self.find("#modal")).to_be_hidden()
        self.page.evaluate("() => { Date.now = () => 1700000000000; }")
        self.events(recovery)
        self.page.evaluate("() => { Date.now = () => 1700000120000; }")
        restore.click()
        expect(self.find("#collab-minutes")).to_have_value("5")
        expect(self.find("#collab-rounds")).to_have_value("4")
        self.assertEqual(self.commands(), [])

    def test_starred_models_sync_between_chat_mentions_and_collaborators(self):
        # Start with a local model ranked below Beta by the unpinned quick choices.
        toggle = self.find("#model-select .select-btn")
        toggle.click()
        chat_rows = self.chat_picker.locator(".menu-list .m-row")
        chat_gamma = chat_rows.filter(has_text="Gamma")
        chat_gamma.locator(".m-pin").click()
        expect(chat_gamma.locator(".m-pin")).to_have_attribute("aria-label", "Unpin Gamma")
        toggle.click()
        expect(self.chat_picker).to_be_hidden()
        self.input.fill("@")
        quick = self.find("#mention-pop .mention-model").first
        expect(quick).to_have_attribute("data-model", REVIEWER)
        expect(quick).to_contain_text("★")
        self.input.press("Escape")
        self.input.fill("Check the result")

        self.open_collab_picker()
        rows = self.collab_picker.locator(".menu-list .m-row")
        expect(self.collab_picker.locator(".menu-list .menu-group").first).to_contain_text("Pinned")
        expect(rows.first).to_have_attribute("data-model", REVIEWER)
        expect(self.helper_row(REVIEWER)).to_have_count(1)
        expect(self.helper_row(REVIEWER).locator(".m-pin")).to_have_attribute("aria-pressed", "true")
        pinned = self.collab_picker.locator(".menu-tab").filter(has_text="★ Pinned")
        pinned.click()
        expect(pinned).to_have_attribute("aria-selected", "true")
        expect(rows).to_have_count(1)
        expect(rows.first).to_have_attribute("data-model", REVIEWER)
        self.helper_row(REVIEWER).locator(".m-pin").click()
        expect(pinned).to_have_count(0)
        self.helper_row(SCOUT).locator(".m-pin").click()
        expect(pinned).to_be_visible()
        expect(rows.first).to_have_attribute("data-model", SCOUT)
        expect(self.helper_row(SCOUT).locator(".m-pin")).to_have_attribute("aria-pressed", "true")
        expect(self.find(".collab-member")).to_have_count(1)
        self.helper_row(SCOUT).locator(".m-pick").click()
        expect(self.collab_picker).to_be_visible()
        self.apply_editor()

        # The already rendered chat picker must invalidate its cached star state.
        toggle.click()
        expect(chat_rows.first).to_contain_text("Beta V2")
        expect(chat_gamma.locator(".m-pin")).to_have_attribute("aria-label", "Pin Gamma")
        self.chat_picker.locator(".menu-tab").filter(has_text="★ Pinned").click()
        expect(chat_rows).to_have_count(1)
        expect(chat_rows.first).to_contain_text("Beta V2")
        toggle.click()
        self.assert_chat_model_unchanged()
        expect(self.input).to_have_value("Check the result")
        self.assertEqual(self.commands(), [])

    def test_large_pinned_group_survives_reopen_and_hides_unavailable_models(self):
        models = [*MODELS, *(model(f"engine-{i}", f"Engine {i}", provider=f"Source {i % 7}") for i in range(300))]
        pins = [f"engine-{i}" for i in range(0, 300, 7)]
        self.page.evaluate("ids => localStorage.setItem('lscode:pinned_models', JSON.stringify(ids))",
                           [*pins, "unavailable"])
        self.boot(models)
        self.open_collab_picker()
        rows = self.collab_picker.locator(".menu-list .m-row")
        expect(rows).to_have_count(len(models))
        rendered = rows.evaluate_all("rs => rs.map(r => r.dataset.model)")
        self.assertEqual(rendered[:len(pins)], pins)
        self.assertEqual(len(set(rendered)), len(models))
        self.collab_picker.locator('.menu-tab[data-source="pinned"]').click()
        expect(rows).to_have_count(len(pins))
        self.helper_row(pins[-1]).locator(".m-pick").click()
        self.helper_row(pins[-1]).locator(".m-pin").click()
        expect(rows).to_have_count(len(pins) - 1)
        expect(self.find(".collab-member")).to_have_count(2)
        self.apply_editor()
        self.assert_chat_model_unchanged()
        self.boot(models)
        self.open_collab_picker()
        self.collab_picker.locator('.menu-tab[data-source="pinned"]').click()
        expect(rows).to_have_count(len(pins) - 1)
        expect(self.helper_row(pins[-1])).to_have_count(0)
        self.assertEqual(self.commands(), [])

    def test_collaborator_picker_source_filter_search_and_keyboard(self):
        self.boot([*MODELS, model("delta", "Delta", "medium", provider="Example",
                                  capabilities={"vision": True, "tools": True})])
        self.open_collab_picker()
        tabs = self.collab_picker.locator(".menu-tab")
        rows = self.collab_picker.locator(".menu-list .m-row")
        search = self.collab_picker.locator(".menu-search-input")
        for source, ids in (("Cloud", [LEAD]), ("Local", [REVIEWER]), ("API keys", [SCOUT, "delta"])):
            tab = tabs.filter(has_text=source)
            tab.click()
            expect(tab).to_have_attribute("aria-selected", "true")
            self.assertCountEqual(rows.evaluate_all("rows => rows.map(r => r.dataset.model)"), ids)
        search.fill("Ollama")
        expect(rows).to_have_count(0)
        search.press("Enter")
        expect(self.find(".collab-member")).to_have_count(1)
        tabs.filter(has_text="All").click()
        expect(rows).to_have_count(1)
        expect(rows.first).to_have_attribute("data-model", REVIEWER)
        search.fill("vision")
        expect(rows).to_have_count(1)
        expect(self.helper_row("delta").locator(".m-cap.c-vision")).to_be_visible()
        search.fill("")
        tabs.filter(has_text="API keys").click()
        search.press("ArrowDown")
        expect(rows.first.locator(".m-pick")).to_be_focused()
        self.page.keyboard.press("ArrowDown")
        expect(rows.nth(1).locator(".m-pick")).to_be_focused()
        self.page.keyboard.press("ArrowUp")
        self.page.keyboard.press("ArrowUp")
        expect(search).to_be_focused()
        search.fill("Custom")
        expect(rows).to_have_count(1)
        search.press("Enter")
        expect(self.find(f'.collab-member[data-model="{SCOUT}"]')).to_have_count(1)
        expect(self.collab_picker).to_be_visible()
        self.apply_editor()
        self.assert_chat_model_unchanged()
        self.assertEqual(self.commands(), [])
        self.input.fill("Check the change")
        self.input.press("Enter")
        team = self.commands()[0]["Collaborate"]
        self.assertEqual(team["lead"], {"model": LEAD, "effort": "high"})
        self.assertEqual([m["model"] for m in team["members"]], [SCOUT])

    def test_collaborator_catalog_refresh_keeps_filter_selection_and_focus(self):
        self.open_collab_picker()
        self.helper_row(REVIEWER).locator(".m-pick").click()
        api_tab = self.collab_picker.locator(".menu-tab").filter(has_text="API keys")
        api_tab.click()
        search = self.collab_picker.locator(".menu-search-input")
        search.fill("Beta")
        self.events({"Refreshed": {"models": [
            *MODELS, model("beta-cloud", "Beta Cloud"), model("api:new", "Beta New", provider="Example"),
        ]}})
        expect(search).to_be_focused()
        expect(search).to_have_value("Beta")
        expect(api_tab).to_have_attribute("aria-selected", "true")
        expect(self.collab_picker.locator(".menu-list .m-row")).to_have_count(2)
        expect(self.helper_row("beta-cloud")).to_have_count(0)
        self.helper_row("api:new").locator(".m-pick").click()
        self.apply_editor()
        self.assert_chat_model_unchanged()
        chips = self.find("#collab-bar .collab-chip")
        self.assertEqual(chips.evaluate_all("chips => chips.map(c => c.dataset.model)"),
                         [LEAD, REVIEWER, "api:new"])
        self.assertEqual(self.commands(), [])

    def test_same_model_different_efforts_and_reuse(self):
        self.select_beta().locator(".collab-effort").select_option("medium")
        self.find("#collab-bar .collab-more").click()
        search = self.collab_picker.locator(".menu-search-input")
        expect(search).to_be_focused()
        search.fill("beta")
        search.press("Enter")
        expect(self.find(f'.collab-member[data-model="{SCOUT}"]')).to_have_count(2)
        expect(self.helper_row(SCOUT).locator(".m-check")).to_have_text("2")
        expect(search).to_have_value("beta")
        expect(self.collab_picker).to_be_visible()
        self.apply_editor()
        chips = self.find("#collab-bar .collab-chip")
        expect(chips).to_have_count(3)
        chips.first.locator(".collab-effort").select_option("low")
        chips.last.locator(".collab-effort").select_option("xhigh")
        self.input.fill("Find the second failure")
        self.input.press("Enter")
        payload = self.commands()[0]["Collaborate"]
        self.assertEqual(payload["lead"], {"model": LEAD, "effort": "low"})
        self.assertEqual([p["model"] for p in payload["members"]], [SCOUT, SCOUT])
        self.assertEqual([p["effort"] for p in payload["members"]], ["medium", "xhigh"])
        self.assertEqual(payload["strategy"], "auto")
        expect(self.find("#model-effort-pill")).to_have_text("High")
        self.events({"UserMessage": payload["text"]}, "TurnStarted",
                    {"Collaboration": {"run": "dup", "member": 0, "model": LEAD, "stage": "planning"}},
                    {"TurnFinished": "Done"})
        self.find("#feed .collab-again").click()
        self.apply_editor()
        expect(chips).to_have_count(3)
        chips.nth(1).locator(".collab-remove").click()
        expect(chips.last.locator(".collab-effort")).to_have_value("xhigh")
        self.assertEqual(len(self.commands()), 1)

    def queue_team_follow_up(self, attach=False):
        chip = self.select_beta()
        chip.locator(".collab-effort").select_option("medium")
        self.input.fill("Start the review")
        self.input.press("Enter")
        first = self.commands()[0]["Collaborate"]
        expect(self.find("#collab-bar")).to_be_hidden()
        self.events({"UserMessage": first["text"]}, "TurnStarted", self.team_update(0, "planning"))
        expect(chip.locator(".collab-effort")).to_have_value("medium")
        if attach:
            self.recv({"t": "files", "list": [{"path": "/project/next.md", "name": "next.md"}]})
        self.input.fill("Review the follow-up")
        self.input.press("Enter")
        expected = "Review the follow-up" + ('\n\nAttached: "/project/next.md"' if attach else "")
        self.assertEqual(self.commands()[1:], [{"Collaborate": {**first, "text": expected}}])
        expect(self.input).to_have_value("")
        return expected

    def test_running_team_accepts_one_queued_team_turn_and_keeps_it_across_handoff(self):
        queued = self.queue_team_follow_up()
        self.events(self.team_update(1, "working"))
        self.input.fill("New draft")
        self.input.press("Enter")
        self.assertEqual(len(self.commands()), 2)
        expect(self.input).to_have_value("New draft")
        self.events(self.team_update(0, "finished"), {"TurnFinished": "Done"},
                    {"UserMessage": queued}, "TurnStarted",
                    self.progress("follow-up", 0, "planning", execution="single", round=1))
        expect(self.find("#feed .msg-user")).to_have_count(2)
        expect(self.find("#feed .msg-user").last).to_contain_text(queued)
        expect(self.find("#collab-bar .collab-chip")).to_have_count(2)
        self.events(self.progress("follow-up", 0, "finished", execution="single", round=1),
                    {"TurnFinished": "Done"})
        expect(self.input).to_have_value("New draft")
        self.assertEqual(len(self.commands()), 2)

    def test_cancel_restores_queued_team_message_with_its_files_without_resending(self):
        self.queue_team_follow_up(attach=True)
        self.events({"TurnFinished": "Cancelled"})
        expect(self.input).to_have_value("Review the follow-up")
        expect(self.find("#composer .attached")).to_contain_text("next.md")
        expect(self.find("#collab-bar .collab-chip")).to_have_count(2)
        self.assertEqual(len(self.commands()), 2)
        self.input.press("Enter")
        self.assertEqual(self.commands()[2:], self.commands()[1:2])

    def test_failed_preflight_after_team_handoff_recovers_the_queued_turn(self):
        self.queue_team_follow_up(attach=True)
        self.events(self.team_update(0, "finished"), {"TurnFinished": "Done"},
                    "TurnStarted", {"Error": "The chat model changed."}, {"TurnFinished": "Failed"})
        expect(self.input).to_have_value("Review the follow-up")
        expect(self.find("#composer .attached")).to_contain_text("next.md")
        expect(self.find("#feed .msg-user")).to_have_count(1)
        self.assertEqual(len(self.commands()), 2)
        self.input.press("Enter")
        self.assertEqual(self.commands()[2:], self.commands()[1:2])

    def test_preflight_failure_restores_draft_before_retry(self):
        chip = self.select_beta()
        chip.locator(".collab-effort").select_option("xhigh")
        self.recv({"t": "files", "list": [{"path": "/project/plan.md", "name": "plan.md"}]})
        self.input.fill("Review the plan")
        self.input.press("Enter")
        original = self.commands()[0]
        expect(self.input).to_have_value("")
        self.events("TurnStarted", {"Error": "The chat model changed."}, {"TurnFinished": "Failed"})
        expect(self.find("#feed .msg-user")).to_have_count(0)
        expect(self.input).to_have_value("Review the plan")
        expect(chip.locator(".collab-effort")).to_have_value("xhigh")
        expect(self.find("#composer .attached")).to_contain_text("plan.md")
        self.input.press("Enter")
        self.assertEqual(self.commands(), [original, original])
        self.events({"UserMessage": original["Collaborate"]["text"]}, "TurnStarted", {"TurnFinished": "Done"})
        expect(self.find("#feed .msg-user")).to_have_count(1)
        expect(chip.locator(".collab-effort")).to_have_value("xhigh")
        expect(self.find("#composer .attached")).to_have_count(0)

    def test_cancel_and_command_drafts_preserve_participants(self):
        chip = self.select_beta()
        chip.locator(".collab-name").click()
        self.find("#collab-strategy").select_option("independent")
        self.helper_row(REVIEWER).locator(".m-pick").click()
        expect(self.find(".collab-member")).to_have_count(3)
        self.page.keyboard.press("Escape")
        expect(self.find("#modal")).to_be_hidden()
        expect(self.find("#collab-bar .collab-chip")).to_have_count(2)
        self.input.fill("/review parser")
        self.find("#send").click()
        expect(self.input).to_have_value("/review parser")
        self.assertEqual(self.commands(), [])
        self.input.fill("Review parser")
        self.input.press("Enter")
        payload = self.commands()[0]["Collaborate"]
        self.assertEqual(payload["strategy"], "auto")
        self.assertEqual([p["model"] for p in payload["members"]], [SCOUT])

    def test_open_editor_tracks_changes_to_session_lead(self):
        self.select_beta().locator(".collab-name").click()
        self.events({"State": {**STATE, "model": REVIEWER, "effort": None}})
        self.apply_editor()
        expect(self.find("#model-name")).to_have_text("Gamma")
        self.input.fill("Compare approaches")
        self.input.press("Enter")
        self.assertEqual(self.commands()[0]["Collaborate"]["lead"], {"model": REVIEWER, "effort": None})

    def test_suggestions_respect_plan_and_project_scope(self):
        self.events({"State": {**STATE, "mode": "plan"}})
        self.input.fill("Investigate a test failure @collab")
        self.find("#mention-pop .mention-configure").click()
        self.find("#collab-suggest").click()
        expect(self.find(".collab-member")).to_have_count(3)
        expect(self.find(f'.collab-member[data-model="{REVIEWER}"] .collab-effort')).to_be_disabled()
        expect(self.find("#collab-parallel")).to_be_disabled()
        self.find("#collab-workspace").uncheck()
        self.find(".collab-destinations summary").click()
        expect(self.find(".collab-preview")).to_contain_text("Brief only")
        self.apply_editor()
        self.assertEqual(self.commands(), [])
        self.input.press("Enter")
        payload = self.commands()[0]["Collaborate"]
        self.assertEqual(payload["text"], "Investigate a test failure")
        self.assertEqual({p["model"] for p in payload["members"]}, {SCOUT, REVIEWER})
        self.assertFalse(payload["parallel_edits"])
        self.assertFalse(payload["share_workspace"])

    def test_suggested_effort_adapts_to_task_and_time_and_can_be_overridden(self):
        self.input.fill("Find the root cause of a race condition @collab")
        self.find("#mention-pop .mention-configure").click()
        self.find("#collab-suggest").click()
        selector = f'.collab-member[data-model="{SCOUT}"] .collab-effort'
        expect(self.find(selector)).to_have_value("xhigh")
        self.find(selector).select_option("medium")
        self.apply_editor()
        self.input.press("Enter")
        members = self.commands()[0]["Collaborate"]["members"]
        self.assertEqual(next(m for m in members if m["model"] == SCOUT)["effort"], "medium")

    def test_short_deadline_suggests_lighter_effort(self):
        self.input.fill("Find the root cause of a race condition @collab")
        self.find("#mention-pop .mention-configure").click()
        self.set_limit("minutes", 1)
        self.find("#collab-suggest").click()
        expect(self.find(f'.collab-member[data-model="{SCOUT}"] .collab-effort')).to_have_value("medium")

    def test_small_window_and_validation(self):
        self.page.set_viewport_size({"width": 640, "height": 580})
        expect(self.find("#send")).to_be_in_viewport(ratio=1)
        chip = self.select_beta()
        self.input.fill(("Research the following claims. " * 6 + "\n") * 20 + "@gamma")
        expect(self.find("#mention-pop .mention-model")).to_be_in_viewport(ratio=1)
        expect(self.input).to_be_in_viewport(ratio=1)
        expect(self.find("#send")).to_be_in_viewport(ratio=1)
        self.input.press("Escape")
        self.input.fill("")
        chip.locator(".collab-name").click()
        expect(self.find("#collab-strategy")).to_be_visible()
        self.assertTrue(self.find("#modal-body").evaluate("e => e.scrollWidth <= e.clientWidth + 1"))
        self.find("#collab-strategy").select_option("independent")
        self.find("#collab-parallel").check()
        expect(self.find("#collab-strategy")).to_have_value("divide")
        self.find("#collab-strategy").select_option("review")
        expect(self.find("#collab-parallel")).not_to_be_checked()
        self.find("#collab-parallel").check()
        self.set_limit("minutes", 0)
        self.find("#modal-actions .primary").click()
        expect(self.find("#modal")).to_be_visible()
        self.find("#collab-minutes").fill("20")
        self.apply_editor()
        self.input.fill("Split work by module")
        self.input.press("Enter")
        payload = self.commands()[0]["Collaborate"]
        self.assertEqual(payload["strategy"], "divide")
        self.assertTrue(payload["parallel_edits"])

    def test_large_team_keeps_each_stop_control_addressable(self):
        self.page.set_viewport_size({"width": 560, "height": 480})
        expect(self.find("#send")).to_be_in_viewport(ratio=1)
        self.select_beta()
        self.find("#collab-bar .collab-more").click()
        search = self.collab_picker.locator(".menu-search-input")
        expect(search).to_be_focused()
        expect(search).to_be_in_viewport(ratio=1)
        self.assertTrue(self.find("#modal-body").evaluate("e => e.scrollWidth <= e.clientWidth + 1"))
        search.fill("Beta")
        pick = self.helper_row(SCOUT).locator(".m-pick")
        pick.scroll_into_view_if_needed()
        expect(pick).to_be_in_viewport(ratio=1)
        # Fill all remaining seats via the picker. Repeated models have separate identities.
        self.find("#modal-body").evaluate("""(body, id) => {
            const key = '#collab-model .menu-list .m-row[data-model="' + id + '"] .m-pick';
            for (let i = 0; i < 32; ++i) body.querySelector(key).click();
        }""", SCOUT)
        expect(pick).to_be_disabled()
        expect(self.collab_picker.locator(".m-pick:enabled")).to_have_count(0)
        expect(self.find(".collab-member")).to_have_count(33)
        expect(self.find(f'.collab-member[data-model="{SCOUT}"]')).to_have_count(32)
        self.apply_editor()
        self.input.fill("Investigate")
        expect(self.find("#send")).to_be_in_viewport(ratio=1)
        self.input.press("Enter")
        team = self.commands()[0]["Collaborate"]
        self.assertEqual(len(team["members"]), 32)
        self.assertLess(team["concurrency"], len(team["members"]))
        self.events({"UserMessage": team["text"]}, "TurnStarted", *[
            {"Collaboration": {"run": "large", "member": i, "model": p["model"], "stage": "queued"}}
            for i, p in enumerate([team["lead"], *team["members"]])
        ])
        rows = self.find("#feed .collab-participant")
        expect(rows).to_have_count(33)
        rows.last.locator(".collab-stop").click()
        self.assertEqual(self.commands()[-1], {"CollabControl": {"run": "large", "member": 32}})

    def test_maximum_team_stays_interactive_after_one_thousand_rounds(self):
        """Exercise the actual event bridge, including streamed answers and live controls."""
        self.page.set_default_timeout(15000)
        samples = self.page.evaluate("""async () => {
            const send = list => window.ls.recv({ t: 'events', session: 's-test', list });
            const status = (round, member, stage, detail) => ({ Collaboration: {
                run: 'soak', member, model: member ? 'helper-' + member : 'leader', stage, round,
                execution: 'continuous', round_limit: null, seconds_left: null,
                spent_usd: round / 100, budget_usd: null, detail, tokens: round * 24, usd: round / 1000
            } });
            const count = selector => document.querySelectorAll(selector).length;
            const samples = [];
            send([{UserMessage: 'Check all reports'}, 'TurnStarted']);
            for (let i = 1; i <= 1000; i++) {
                const batch = [status(i, 0, 'planning', 'Plan ' + i)];
                for (let j = 1; j <= 32; j++) batch.push(status(i, j, 'working', 'Check ' + j));
                for (let j = 1; j <= 32; j++) {
                    if (j === 3) batch.push(status(i, j, 'question', 'From #1 to #3: ready?'));
                    batch.push(status(i, j, 'done', 'Done ' + i));
                }
                batch.push(status(i, 0, 'integrating', 'Checking'), {Text: 'Completed round ' + i + '.'},
                           status(i, 0, 'waiting', 'Waiting ' + i), {Notice: 'Round ' + i + ' finished'});
                send(batch);
                if (i % 20 === 0) await new Promise(resolve => setTimeout(resolve, 5));
                if ([100, 500, 1000].includes(i)) samples.push({
                    round: i, nodes: count('.collab-run *'), rows: count('.collab-participant'),
                    questions: count('.collab-question'), answers: count('#feed .msg-ai')
                });
            }
            return samples;
        }""")
        self.assertEqual([s["round"] for s in samples], [100, 500, 1000])
        for sample in samples:
            self.assertEqual(sample["rows"], 33)
            self.assertEqual(sample["questions"], 20)
            self.assertEqual(sample["answers"], sample["round"])
            self.assertLessEqual(sample["nodes"], samples[0]["nodes"] + 10)
        self.find("#collab-view-team").click()
        self.find(".collab-stop-all").click()
        self.assertEqual(self.page.evaluate("outgoing.filter(m => m.t === 'stop').length"), 1)
        self.events({"TurnFinished": "Cancelled"})
        self.input.fill("Ordinary turn")
        self.input.press("Enter")
        self.assertEqual(self.commands()[-1], {"Submit": "Ordinary turn"})

    def test_multi_round_progress_stays_bounded_and_can_stop_between_rounds(self):
        def event(number, member, stage, detail, run="long", limit=None):
            return {"Collaboration": {
                "run": run, "member": member, "model": MODELS[member]["id"],
                "stage": stage, "detail": detail, "strategy": "independent",
                "round": number, "execution": "continuous", "round_limit": limit,
                "tokens": number * 12, "usd": number / 100,
            }}

        self.events({"UserMessage": "Check for updates"}, "TurnStarted")
        for start in range(1, 101, 10):
            batch = []
            for number in range(start, start + 10):
                batch.extend([
                    event(number, 0, "planning", f"Plan {number}"),
                    event(number, 1, "working", f"Check {number}"),
                    event(number, 1, "question", f"From #0 to #1: Confirm {number}?"),
                    event(number, 1, "done", f"Verified {number}."),
                    event(number, 0, "waiting", f"Waiting after {number}"),
                ])
            self.events(*batch)
        card = self.find("#feed .collab-run")
        expect(card).to_have_count(1)
        expect(card.locator(".collab-summary")).to_contain_text("Round 100")
        expect(card.locator(".collab-participant")).to_have_count(2)
        expect(card.locator('[data-member="1"] .collab-usage')).to_contain_text("$1.0000")
        expect(card.locator(".collab-question")).to_have_count(20)
        expect(card.locator(".collab-response")).to_have_count(20)
        expect(card.locator(".collab-question").last).to_contain_text("Confirm 100?")
        expect(card.locator(".collab-response").last).to_contain_text("Verified 100.")
        self.assertLessEqual(card.locator(".collab-details div > p").count(), 40)
        panel = card.locator(".collab-panel")
        summary = card.locator(".collab-summary")
        summary.click()
        self.assertFalse(panel.evaluate("el => el.open"))
        jump = self.find("#collab-view-team")
        expect(jump).to_contain_text("Round 100")
        jump.click()
        self.assertTrue(panel.evaluate("el => el.open"))
        expect(summary).to_be_focused()
        expect(card.locator(".collab-stop-all")).to_be_enabled()
        card.locator(".collab-finish").click()
        self.assertEqual(self.commands(), [{"CollabControl": {"run": "long", "member": None}}])
        self.events(event(100, 0, "finished", "Finished"), {"TurnFinished": "Done"})
        expect(jump).to_be_hidden()
        expect(card.locator(".collab-summary")).to_contain_text("Round 100")
        expect(card.locator(".collab-finish:visible, .collab-stop-all:visible")).to_have_count(0)

        self.events({"UserMessage": "Repeat three times"}, "TurnStarted",
                    event(2, 0, "waiting", "Waiting", run="short", limit=3))
        expect(card.last.locator(".collab-summary")).to_contain_text("Round 2 of 3")
        card.last.locator(".collab-stop-all").click()
        self.assertEqual(self.page.evaluate("outgoing.filter(m => m.t === 'stop')"), [{"t": "stop"}])
        self.events({"TurnFinished": "Cancelled"})
        expect(self.find("#feed .collab-stop-all:visible")).to_have_count(0)

    def test_live_totals_ignore_stale_rounds_and_stopped_member_stays_stopped(self):
        def event(number, member, stage, spent, seconds):
            return {"Collaboration": {
                "run": "progress", "member": member, "model": MODELS[member]["id"],
                "stage": stage, "round": number, "execution": "until_complete", "round_limit": 4,
                "spent_usd": spent, "budget_usd": 4, "seconds_left": seconds,
            }}

        self.events({"UserMessage": "Verify all results"}, "TurnStarted",
                    event(1, 0, "planning", 0, 4000), event(1, 1, "done", 0.5, 3980),
                    event(1, 2, "done", 1, 3960), event(1, 0, "waiting", 1.25, 3930))
        card = self.find("#feed .collab-run")
        totals = card.locator(".collab-usage-summary")
        expect(totals).to_contain_text("$1.25 tracked of $4")
        expect(totals).to_contain_text("1h 5m left")
        stop = card.locator('[data-member="1"] .collab-stop')
        stop.click()
        self.assertEqual(self.commands(), [{"CollabControl": {"run": "progress", "member": 1}}])
        self.events(event(1, 1, "stopped", 1.25, 3920), event(2, 0, "planning", 1.25, 3800),
                    event(2, 2, "working", 1.5, 3700), event(1, 1, "working", 0.1, 3990))
        expect(card.locator('[data-member="1"]')).to_have_attribute("data-stage", "stopped")
        expect(stop).to_be_hidden()
        expect(totals).to_contain_text("$1.5 tracked of $4")
        self.events(event(2, 0, "integrating", 1.75, 0))
        expect(totals).to_contain_text("deadline reached")
        self.events(event(2, 0, "finished", 2, 0), {"TurnFinished": "Done"})
        expect(totals).to_have_text("$2 tracked of $4")

    def test_reattached_clock_and_budget_survive_out_of_order_snapshots(self):
        deadline = self.page.evaluate("Date.now() + 127000")
        def snapshot(member, spent, seconds):
            return {"Collaboration": {
                "run": "replay", "member": member, "model": MODELS[member]["id"],
                "stage": "done" if member else "waiting", "round": 17, "execution": "continuous",
                "spent_usd": spent, "budget_usd": 9, "seconds_left": seconds, "deadline_ms": deadline,
            }}
        self.events("TurnStarted", snapshot(0, 3.5, 900), snapshot(1, 2.5, 1800))
        totals = self.find(".collab-usage-summary")
        expect(totals).to_contain_text("$3.5 tracked of $9")
        expect(totals).to_contain_text("2m left")
        deadline = self.page.evaluate("Date.now() - 1000")
        self.events(snapshot(0, 3.7, 140))
        expect(totals).to_contain_text("deadline reached")
        self.assertEqual(self.commands(), [])

    def progress(self, run, member, stage, **kwargs):
        return {"Collaboration": {"run": run, "member": member, "model": MODELS[member]["id"],
                                  "stage": stage, "execution": "continuous", "round": 8, **kwargs}}

    def team_update(self, member, stage, detail="", **kwargs):
        return self.progress("teamwork", member, stage, detail=detail,
                             **{"strategy": "auto", "round": 1, "execution": "single", **kwargs})

    def test_teamwork_compatibility_keeps_drafts_and_legacy_strategies(self):
        for strategy in ("auto", "divide", "independent", "review"):
            with self.subTest(strategy=strategy):
                self.boot()
                self.select_beta().locator(".collab-name").click()
                self.find("#collab-strategy").select_option(strategy)
                self.apply_editor()
                self.recv({"t": "files", "list": [{"path": "/project/check.md", "name": "check.md"}]})
                self.input.fill("Compare assumptions")
                # The active daemon can change after Apply.
                self.events({"State": {**STATE, "collaboration_team": False}})
                self.input.press("Enter")
                if strategy in ("auto", "divide"):
                    self.assertEqual(self.commands(), [])
                    expect(self.input).to_have_value("Compare assumptions")
                    expect(self.find("#composer .attached")).to_contain_text("check.md")
                    expect(self.find("#collab-bar")).to_be_visible()
                    expect(self.find("#toast")).to_contain_text("updated background service")
                    self.events({"State": {**STATE, "collaboration_team": True}})
                    self.input.press("Enter")
                self.assertEqual(len(self.commands()), 1)
                payload = self.commands()[0]["Collaborate"]
                self.assertEqual(payload["strategy"], strategy)
                self.assertEqual(payload["text"], 'Compare assumptions\n\nAttached: "/project/check.md"')

    def test_auto_teamwork_shows_exchanges_and_keeps_helpers_available(self):
        self.select_beta()
        self.input.fill("@gamma")
        self.find(f'#mention-pop .mention-model[data-model="{REVIEWER}"]').click()
        self.find("#collab-config").click()
        strategy = self.find("#collab-strategy")
        expect(strategy).to_have_value("auto")
        expect(strategy.locator("option:checked")).to_contain_text("Teamwork")
        expect(self.find(".collab-editor")).to_contain_text("extra quota")
        expect(self.find(".collab-sharing")).to_contain_text("predefined checks")
        expect(self.find("#collab-draft")).not_to_be_checked()
        expect(self.find("#collab-history")).not_to_be_checked()
        self.find("#collab-draft").check()
        expect(self.find(".collab-sharing")).to_contain_text("lead questions and the draft")
        self.find("#collab-draft").uncheck()
        self.apply_editor()
        expect(self.find(".collab-info")).to_contain_text("Teamwork")
        self.input.fill("Review and compare the proposed changes")
        self.input.press("Enter")
        submitted = self.commands()
        self.assertEqual(len(submitted), 1)
        payload = submitted[0]["Collaborate"]
        self.assertEqual(payload["strategy"], "auto")
        self.assertEqual([m["model"] for m in payload["members"]], [SCOUT, REVIEWER])
        self.assertFalse(payload["share_history"] or payload["share_draft"] or payload["parallel_edits"])

        update = self.team_update
        self.events({"UserMessage": payload["text"]}, "TurnStarted", update(0, "planning"),
                    update(1, "working", assignment="Check syntax"), update(2, "working", assignment="Review tests"),
                    update(1, "ready", "The parser drops EOF."), update(2, "ready", "Checking newline coverage."))
        card = self.find('#feed .collab-run[data-run="teamwork"]')
        beta = card.locator('[data-member="1"]')
        gamma = card.locator('[data-member="2"]')
        expect(beta.locator(".collab-stage")).to_have_text("Available")
        expect(card.locator(".collab-summary")).to_contain_text("available")
        expect(card.locator(".collab-summary")).not_to_contain_text("finished")
        expect(card.locator(".collab-stop:visible")).to_have_count(2)
        expect(self.find("#collab-view-team")).to_have_text("View team")

        self.events(update(2, "exchange", "From #1 to #2: Verify <b>EOF</b> with no newline."),
                    update(2, "queued"), update(2, "discussing", "Comparing tests"))
        discussion = card.locator(".collab-exchanges")
        expect(discussion.locator("summary")).to_contain_text("Team discussion")
        self.assertTrue(discussion.evaluate("node => node.open"))
        discussion.locator("summary").click()
        self.events(update(1, "exchange", "From #2 to #1: Confirm trailing separators."),
                    update(1, "revising", "Checking the revised patch"))
        expect(gamma.locator(".collab-stage")).to_have_text("Peer check")
        expect(beta.locator(".collab-stage")).to_have_text("Revising")
        self.assertFalse(discussion.evaluate("node => node.open"))
        discussion.locator("summary").click()
        questions = discussion.locator(".collab-question")
        answers = discussion.locator(".collab-response")
        expect(questions).to_have_count(2)
        expect(questions.first).to_contain_text("Beta V2")
        expect(questions.first).to_contain_text("Gamma")
        expect(questions.first).to_contain_text("Verify <b>EOF</b>")
        expect(questions.locator("b")).to_have_count(0)
        # The second recipient answers first. Match reports to their recipients
        # and retain each completed response throughout the lead's checks.
        self.events(update(1, "ready", "Separators are preserved."),
                    update(2, "ready", "Regression reproduced without a newline."),
                    update(0, "checking", "Checking peer findings"))
        expect(answers.first).to_contain_text("Regression reproduced without a newline.")
        expect(answers.last).to_contain_text("Separators are preserved.")
        expect(card.locator('[data-member="0"] .collab-stage')).to_have_text("Lead check")
        expect(card.locator(".collab-stop:visible")).to_have_count(2)
        self.events(update(0, "integrating"), {"Text": "The regression is fixed."},
                    update(0, "finished", "Completed"), {"TurnFinished": "Done"})
        expect(beta.locator(".collab-stage")).to_have_text("Done")
        expect(gamma.locator(".collab-stage")).to_have_text("Done")
        expect(beta.locator(".collab-details > summary")).to_contain_text("Separators are preserved.")
        expect(card.locator(".collab-summary")).not_to_contain_text("stopped")
        expect(card.locator(".collab-stop:visible, .collab-stop-all:visible, .collab-finish:visible")).to_have_count(0)
        expect(self.find("#collab-view-team")).to_have_count(0)
        expect(self.find("#feed .msg-ai")).to_have_count(1)
        self.assertEqual(self.commands(), submitted)

    def test_teamwork_stop_while_available_and_failed_peer_check(self):
        update = self.team_update
        self.events("TurnStarted", update(0, "planning"), update(1, "ready", "First report"),
                    update(2, "ready", "Second report"), update(2, "exchange", "From #1 to #2: Cross-check"),
                    update(2, "discussing"))
        card = self.find("#feed .collab-run")
        helper = card.locator('[data-member="1"]')
        helper.locator(".collab-stop").click()
        self.assertEqual(self.commands(), [{"CollabControl": {"run": "teamwork", "member": 1}}])
        self.events(update(1, "stopped", "Stopped by user"), update(1, "ready", "Late reply"),
                    update(2, "failed", "Peer check unavailable"))
        expect(helper).to_have_attribute("data-stage", "stopped")
        expect(helper.locator(".collab-stop")).to_be_hidden()
        expect(card.locator(".collab-response")).to_contain_text("Peer check unavailable")
        card.locator(".collab-finish").click()
        self.assertEqual(self.commands()[-1], {"CollabControl": {"run": "teamwork", "member": None}})
        self.events(update(0, "finished", "Finished with available results"), {"TurnFinished": "Done"})
        expect(card.locator(".collab-summary")).to_contain_text("1 stopped")
        expect(card.locator(".collab-summary")).to_contain_text("1 failed")

    def test_teamwork_discussion_stays_bounded_and_separate_between_rounds(self):
        def exchange(n, stage, text):
            return self.team_update(1, stage, text, execution="continuous", strategy="divide", round=n)

        self.events("TurnStarted", self.team_update(0, "planning", execution="continuous", strategy="divide"),
                    exchange(1, "working", "Collect reports"), exchange(1, "exchange", "From #0 to #1: First question"),
                    exchange(2, "exchange", "From #0 to #1: Second question"), exchange(1, "ready", "Late answer"),
                    exchange(2, "ready", "Second answer"))
        discussion = self.find(".collab-exchanges")
        expect(discussion.locator(".collab-response").first).not_to_contain_text("Late answer")
        expect(discussion.locator(".collab-response").last).to_contain_text("Second answer")
        for n in range(3, 27):
            self.events(exchange(n, "exchange", f"From #0 to #1: Check {n}"),
                        exchange(n, "discussing", "Discussing"), exchange(n, "ready", f"Verified {n}"))
        expect(discussion.locator(".collab-question")).to_have_count(20)
        expect(discussion.locator(".collab-response")).to_have_count(20)
        expect(discussion.locator(".collab-question").last).to_contain_text("Round 26")
        expect(discussion.locator(".collab-response").last).to_contain_text("Verified 26")
        expect(self.find(".collab-participant")).to_have_count(2)
        self.assertEqual(self.commands(), [])

    def start_view_team(self):
        options = {"execution": "until_complete", "round": 1, "round_limit": 8}
        self.events({"UserMessage": "Check the implementation"}, "TurnStarted",
                    self.progress("current", 0, "planning", **options),
                    self.progress("current", 1, "working", detail="Checking the tests", **options))
        jump = self.find("#collab-view-team")
        expect(jump).to_have_count(1)
        expect(jump).to_contain_text("Round 1 of 8")
        expect(jump).to_contain_text("View team")
        return jump, self.find('#feed .collab-run[data-run="current"]')

    def stream_long_reply(self, marker):
        # Wait for the end of the stream fragment to be rendered, then for the
        # follow-scroll frame and its scroll listener. Inspecting only focus
        # can miss a jump immediately undone by a pending follow callback.
        self.events({"Text": "\n\n" + "Checking another file.\n\n" * 65 + marker})
        self.page.wait_for_function("""marker => {
            const body = document.getElementById("scroll");
            return body.scrollHeight > body.clientHeight * 2 &&
                document.querySelector("#feed .msg-ai:last-child")?.textContent.includes(marker);
        }""", arg=marker)
        self.page.evaluate("""async () => {
            for(let i=0; i<3; i++) await new Promise(requestAnimationFrame);
        }""")

    def test_view_team_label_aligns_to_message_column_after_resize(self):
        jump, card = self.start_view_team()
        for width in (1920, 1180, 560):
            with self.subTest(width=width):
                self.page.set_viewport_size({"width": width, "height": 750})
                expect(jump).to_be_in_viewport(ratio=1)
                # Measure the painted label, not the full-width button box.
                left = jump.evaluate("""button => {
                    const walk = document.createTreeWalker(button, NodeFilter.SHOW_TEXT);
                    while (walk.nextNode()) {
                        if (!walk.currentNode.textContent.includes("Round")) continue;
                        const range = document.createRange();
                        range.selectNodeContents(walk.currentNode);
                        return range.getBoundingClientRect().left;
                    }
                    throw Error("Missing round label");
                }""")
                column = card.bounding_box()
                self.assertAlmostEqual(left, column["x"], delta=1)
                self.assertAlmostEqual(left, self.find("#composer .input-box").bounding_box()["x"], delta=1)
                self.assertLessEqual(jump.bounding_box()["y"] + jump.bounding_box()["height"],
                                     self.input.bounding_box()["y"])
                expect(self.find("#send")).to_be_in_viewport(ratio=1)

    def test_view_team_already_in_view_holds_position_during_streaming(self):
        jump, card = self.start_view_team()
        summary = card.locator(".collab-summary")
        expect(summary).to_be_in_viewport(ratio=1)
        self.assertTrue(card.locator(".collab-panel").evaluate("panel => panel.open"))
        # Click the label itself, which is not necessarily the center of the button.
        text = jump.evaluate("""button => {
            const range = document.createRange();
            range.selectNodeContents(button);
            const r = range.getBoundingClientRect();
            return [r.left + r.width / 2, r.top + r.height / 2];
        }""")
        self.page.mouse.click(*text)
        expect(summary).to_be_focused()
        highlight = self.find("#feed .collab-run.is-viewing")
        expect(highlight).to_have_attribute("data-run", "current")
        expect(self.find("#to-bottom")).to_be_in_viewport(ratio=1)
        self.stream_long_reply("first fragment")
        expect(summary).to_be_in_viewport(ratio=0.95)
        expect(card.locator(".collab-stop-all")).to_be_in_viewport(ratio=1)
        self.find("#to-bottom").click()
        expect(highlight).to_have_count(0)
        expect(summary).not_to_be_in_viewport()
        self.stream_long_reply("second fragment")
        self.page.wait_for_function("""() => {
            const s = document.getElementById("scroll");
            return s.scrollHeight - s.scrollTop - s.clientHeight < 3;
        }""")
        self.assertEqual(self.commands(), [])

    def test_view_team_targets_current_run_with_keyboard_and_mouse(self):
        self.page.set_viewport_size({"width": 560, "height": 710})
        self.events({"UserMessage": "Earlier task"}, "TurnStarted",
                    self.progress("older", 0, "planning"), self.progress("older", 1, "working"),
                    self.progress("older", 0, "finished"), {"TurnFinished": "Done"})
        old = self.find('#feed .collab-run[data-run="older"]')
        old.locator(".collab-summary").click()
        jump, card = self.start_view_team()
        summary = card.locator(".collab-summary")
        panel = card.locator(".collab-panel")
        summary.click()
        self.assertFalse(panel.evaluate("panel => panel.open"))
        self.stream_long_reply("off screen")
        expect(summary).not_to_be_in_viewport()
        jump.focus()
        self.page.keyboard.press("Enter")
        expect(summary).to_be_focused()
        expect(self.find("#feed .collab-run.is-viewing")).to_have_attribute("data-run", "current")
        expect(summary).to_be_in_viewport(ratio=0.95)
        self.assertTrue(panel.evaluate("panel => panel.open"))
        self.assertFalse(old.locator(".collab-panel").evaluate("panel => panel.open"))
        self.stream_long_reply("more text")
        expect(summary).to_be_in_viewport(ratio=0.95)
        self.find("#to-bottom").click()
        expect(summary).not_to_be_in_viewport()
        jump.click()
        expect(summary).to_be_focused()
        expect(summary).to_be_in_viewport(ratio=0.95)
        # Reading the team must not trap the user in that part of the feed.
        scroll = self.find("#scroll")
        previous = scroll.evaluate("s => s.scrollTop")
        box = scroll.bounding_box()
        self.page.mouse.move(box["x"] + box["width"] / 2, box["y"] + box["height"] - 25)
        self.page.mouse.wheel(0, 600)
        self.page.wait_for_function("y => document.getElementById('scroll').scrollTop > y + 200", arg=previous)
        jump.press("Space")
        expect(summary).to_be_focused()
        expect(summary).to_be_in_viewport(ratio=0.95)
        self.assertEqual(self.commands(), [])
        cancel = card.locator('[data-member="1"] .collab-stop')
        expect(cancel).to_be_in_viewport(ratio=1)
        cancel.click()
        self.assertEqual(self.commands(), [{"CollabControl": {"run": "current", "member": 1}}])
        card.locator(".collab-stop-all").click()
        self.assertEqual(self.page.evaluate("outgoing.filter(m => m.t === 'stop')"), [{"t": "stop"}])
        self.events({"TurnFinished": "Cancelled"})
        expect(jump).to_have_count(0)
        expect(self.find("#feed .collab-run.is-viewing")).to_have_count(0)

    def test_finished_snapshot_cannot_resurrect_old_controls(self):
        # The daemon sends the latest event for each member in slot order.
        # A reconnect can see the lead's final event before the workers.
        self.events("TurnStarted", self.progress("old", 0, "finished", detail="Round limit reached"),
                    self.progress("old", 1, "done"), {"TurnFinished": "Done"})
        self.assertEqual(self.find(".collab-run").count(), 1)
        expect(self.find(".collab-summary")).to_contain_text("Round limit reached")
        self.events("TurnStarted", self.progress("new", 0, "waiting"), self.progress("old", 1, "working"))
        expect(self.find(".collab-run")).to_have_count(2)
        self.find(".collab-finish:visible").click()
        self.assertEqual(self.commands(), [{"CollabControl": {"run": "new", "member": None}}])

    def test_reattach_without_turn_start_keeps_stopped_members_and_deadline(self):
        # A sufficiently long task pushes TurnStarted out of the bounded log.
        self.page.evaluate("S.replaying = true")
        self.events(self.progress("long", 0, "waiting", seconds_left=125),
                    self.progress("long", 1, "queued", stopped=True, seconds_left=920),
                    {"Replayed": {"pending": None}})
        self.assertTrue(self.page.evaluate("S.busy"))
        expect(self.find("#send")).to_have_attribute("aria-label", "Stop")
        expect(self.find(".collab-usage-summary")).to_contain_text("2m left")
        self.find("#collab-view-team").click()
        member = self.find('.collab-participant[data-member="1"]')
        expect(member).to_have_attribute("data-stage", "stopped")
        self.events(self.progress("long", 0, "planning", round=9), self.progress("long", 1, "queued", round=9))
        expect(member).to_have_attribute("data-stage", "stopped")
        expect(member.locator(".collab-stop")).to_be_hidden()

    def test_stop_all_prevents_conflicting_requests_and_old_controls(self):
        self.events("TurnStarted", self.progress("one", 0, "planning"), self.progress("one", 1, "working"))
        self.find(".collab-stop-all").click()
        self.events(self.progress("one", 1, "done"), self.progress("one", 2, "queued"))
        self.assertTrue(self.find(".collab-finish").is_disabled())
        expect(self.find(".collab-stop:visible")).to_have_count(0)
        self.events({"TurnFinished": "Cancelled"})
        expect(self.find("#collab-view-team")).to_have_count(0)
        self.assertEqual(self.commands(), [])

    def test_pending_response_does_not_pin_older_exchanges(self):
        self.events("TurnStarted", self.progress("team", 1, "question", detail="Pending check"))
        for i in range(32):
            self.events(self.progress("team", 2, "question", detail=f"Check {i}"),
                        self.progress("team", 2, "done", detail=f"Answer {i}"))
        expect(self.find(".collab-question")).to_have_count(20)
        expect(self.find(".collab-question").first).to_contain_text("Pending check")
        self.events(self.progress("team", 1, "done", detail="Last response"))
        expect(self.find(".collab-response").first).to_contain_text("Last response")
        expect(self.find(".collab-response").last).to_contain_text("Answer 31")

    def test_team_switch_drops_reuse_actions_and_old_recovery(self):
        self.select_beta()
        self.input.fill("Do a final check")
        self.input.press("Enter")
        self.events({"UserMessage": "Do a final check"}, "TurnStarted",
                    self.progress("team", 0, "finished"), {"TurnFinished": "Done"})
        expect(self.find(".collab-again")).to_be_visible()
        self.events(self.interrupted_run())
        expect(self.find(".collab-recover")).to_be_visible()
        self.recv({"t": "team_state", "data": {"team": {"id": "elsewhere"}}})
        expect(self.find(".collab-again, .collab-recover")).to_have_count(0)

    def test_recovery_rechecks_remaining_minutes_after_display_restart(self):
        self.page.evaluate("Date.now = () => 1700000000000")
        team = {**self.interrupted_run()["Collaboration"]["config"], "minutes": 10}
        self.events(self.interrupted_run(config=team, expires_at=1700000600))
        self.find(".collab-recover").click()
        self.apply_editor()
        self.boot()
        self.page.evaluate("Date.now = () => 1700000130000")
        self.recv({"t": "recovered"})
        self.input.press("Enter")
        sent = self.commands()[0]["Collaborate"]
        self.assertEqual(sent["minutes"], 7)
        self.assertNotIn("recoveryExpiresAt", sent)

    def test_interrupted_deadline_keeps_counting_while_reviewing_draft(self):
        self.page.evaluate("Date.now = () => 1700000000000")
        team = {**self.interrupted_run()["Collaboration"]["config"], "minutes": 10}
        self.events(self.interrupted_run(config=team, expires_at=1700000600))
        self.find(".collab-recover").click()
        self.apply_editor()
        self.page.evaluate("Date.now = () => 1700000700000")
        self.input.press("Enter")
        self.assertEqual(self.commands(), [])
        expect(self.input).to_have_value("Check the pending jobs")
        self.find("#collab-config").click()
        self.find("#collab-minutes-mode").select_option("60")
        self.apply_editor()
        self.input.press("Enter")
        self.assertEqual(self.commands()[0]["Collaborate"]["minutes"], 60)

    def test_participant_lifecycle_and_controls(self):
        def event(member, stage, detail, **fields):
            return {"Collaboration": {
                "run": "turn-42", "member": member, "model": MODELS[member]["id"],
                "effort": "high" if member == 0 else None, "stage": stage, "detail": detail,
                "strategy": "divide", "assignment": "", "usd": None, "tokens": 0, **fields,
            }}

        self.events(
            {"UserMessage": "Check both proposals"}, "TurnStarted",
            event(0, "planning", "Assigning roles"),
            event(1, "queued", "Waiting"),
            event(2, "working", "Checking claims"),
            event(1, "working", "Reading <em>notes</em>"),
        )
        card = self.find("#feed .collab-run")
        expect(card).to_have_count(1)
        expect(card.locator(".collab-participant")).to_have_count(3)
        beta = card.locator(".collab-participant").filter(has_text="Reading <em>notes</em>")
        expect(beta).to_have_count(1)
        expect(beta.locator("em")).to_have_count(0)
        beta.locator(".collab-stop").click()
        self.assertEqual(self.commands(), [{"CollabControl": {"run": "turn-42", "member": 1}}])
        self.events(event(1, "stopped", "Stopped by user"),
                    event(2, "question", "From #0 to #2: Can you verify this?"),
                    event(2, "queued", "Waiting"), event(2, "reviewing", "Checking evidence"))
        card.locator(".collab-exchanges summary").click()
        expect(card.locator(".collab-question")).to_contain_text("Can you verify this?")
        card.locator(".collab-finish").click()
        self.assertEqual(self.commands()[-1], {"CollabControl": {"run": "turn-42", "member": None}})
        self.events(
            event(2, "done", "Verified one proposal", usd=0.15, tokens=1200),
            event(0, "integrating", "Reviewing the report"),
            {"Text": "The first proposal meets both requirements."},
            event(0, "finished", "Complete"), {"TurnFinished": "Done"},
        )
        expect(card.locator(".collab-response")).to_contain_text("Verified one proposal")
        expect(card.locator('[data-member="2"] .collab-usage')).to_contain_text("$0.1500")
        expect(card.locator(".collab-summary")).to_contain_text("1 stopped")
        expect(card.locator('[data-member="0"] .collab-details > summary')).not_to_contain_text("Reviewing the report")
        expect(card.locator(".collab-stop:visible, .collab-stop-all:visible, .collab-finish:visible")).to_have_count(0)
        expect(self.find("#feed .msg-ai")).to_have_count(1)
        self.events({"UserMessage": "Another task"}, "TurnStarted", event(0, "planning", "Planning", run="turn-43"))
        expect(card).to_have_count(2)
        card.last.locator(".collab-stop-all").click()
        self.assertEqual(self.page.evaluate("outgoing.filter(m => m.t === 'stop')"), [{"t": "stop"}])
        self.events({"TurnFinished": "Cancelled"})
        expect(self.find("#feed .collab-stop-all:visible")).to_have_count(0)


if __name__ == "__main__":
    unittest.main(verbosity=2)
