"""Checks that LS Code's window does no more work than it has to, in a long conversation and a long list.

It counts work (elements gone through, drawings made, rows set moving) and not milliseconds, so it
gives the same answer on every computer. The pages are the real ones from src/app/ui, with the same
simulated program behind them as in test-collaboration-window.py.

Run with python dev/test-window-speed.py after installing Python Playwright and its Chromium browser,
or with LSCODE_TEST_BROWSER=msedge to use the Edge that is on the computer (the window's own engine).
"""

import importlib.util
import json
import os
import time
import unittest
from pathlib import Path

from playwright.sync_api import expect, sync_playwright

spec = importlib.util.spec_from_file_location("collaboration_window", Path(__file__).with_name("test-collaboration-window.py"))
window = importlib.util.module_from_spec(spec)
spec.loader.exec_module(window)

# Waits for the page to have drawn what it was given.
FRAME = "const frame = () => new Promise(r => requestAnimationFrame(() => setTimeout(r)));"
# A screen with 250 frames a second, whatever this one has.
FAST_SCREEN = "window.requestAnimationFrame = f => setTimeout(() => f(performance.now()), 4); window.cancelAnimationFrame = clearTimeout;"


class WindowSpeed(unittest.TestCase):
    base = window.CollaborationWindow
    setUp, tearDown, serve, recv, events, boot = base.setUp, base.tearDown, base.serve, base.recv, base.events, base.boot

    @classmethod
    def setUpClass(cls):
        driver = sync_playwright().start()
        cls.addClassCleanup(driver.stop)
        cls.browser = driver.chromium.launch(channel=os.getenv("LSCODE_TEST_BROWSER") or None)
        cls.addClassCleanup(cls.browser.close)
        cls.assets = {window.ORIGIN + p.name: p for p in window.UI.iterdir() if p.suffix in (".html", ".js", ".css")}

    def long_conversation(self, turns=160):
        items = []
        for n in range(turns):
            items += [
                {"UserMessage": f"Question {n}"},
                "TurnStarted",
                {"ToolStarted": {"id": f"t{n}", "summary": f"Read src/part{n}.rs", "detail": None, "access": "Read"}},
                {"ToolFinished": {"id": f"t{n}", "ok": True, "output": "read"}},
                {"Text": f"Answer {n} with **bold words**, `code` and\n\n- a first point\n- a second one\n"},
                {"TurnFinished": "Done"},
            ]
        self.events(*items)
        self.page.evaluate(f"async () => {{ {FRAME} await frame(); await frame(); }}")
        size = self.page.evaluate("document.getElementById('feed').getElementsByTagName('*').length")
        self.assertGreater(size, 1500, "the conversation is long enough to tell")
        return size

    def gone_through(self, script):
        """How many elements the engine works out the style of again, each time it does, while `script` runs."""
        self.browser.start_tracing(page=self.page, categories=["devtools.timeline"])
        try:
            self.page.evaluate(f"async () => {{ {FRAME} {script} }}")
        finally:
            trace = json.loads(self.browser.stop_tracing())["traceEvents"]
        counts = [e["args"]["elementCount"] for e in trace if e["name"] == "UpdateLayoutTree" and "elementCount" in e.get("args", {})]
        self.assertGreater(len(counts), 20, "the engine says how much it goes through")
        return sorted(counts)

    WRITE = """for (let i = 0; i < 40; i++) {
        window.ls.recv({ t: "events", session: "s-test", list: [{ Text: `word ${i} and ` }] });
        await frame(); await frame();
    }"""

    def test_a_few_words_more_do_not_go_through_the_whole_conversation(self):
        size = self.long_conversation()
        self.events({"UserMessage": "Go on"}, "TurnStarted")
        counts = self.gone_through(self.WRITE)
        usual = counts[len(counts) * 9 // 10]
        self.assertLess(usual, 80, f"{usual} of {size} elements for a few words more: {counts}")

    def test_nor_do_they_with_a_team_at_work(self):
        size = self.long_conversation()
        self.events({"UserMessage": "Go on"}, "TurnStarted")
        ev = self.interrupted_run()["Collaboration"]
        self.events({"Collaboration": {**ev, "run": "now", "stage": "planning", "round": 1, "round_limit": 4}})
        self.assertTrue(self.page.evaluate("!!document.querySelector('#composer > .collab-navigation')"), "the bar that leads to the team shows")
        self.assertTrue(self.page.evaluate("document.getElementById('main').classList.contains('team-at-work')"))
        counts = self.gone_through(self.WRITE)
        usual = counts[len(counts) * 9 // 10]
        self.assertLess(usual, 80, f"{usual} of {size} elements for a few words more: {counts}")

    interrupted_run = base.interrupted_run

    def test_an_answer_is_drawn_sixty_times_a_second_on_any_screen(self):
        self.page.evaluate(FAST_SCREEN)
        self.events({"UserMessage": "Write"}, "TurnStarted")
        seen = self.page.evaluate("""async () => {
            const real = window.renderStream;
            let drawn = 0;
            window.renderStream = (...a) => { drawn++; return real(...a); };
            const t0 = performance.now();
            let n = 0;
            while (performance.now() - t0 < 900) {
                window.ls.recv({ t: "events", session: "s-test", list: [{ Text: `word${n++} ` }] });
                await new Promise(r => setTimeout(r));
            }
            const took = performance.now() - t0, during = drawn;
            // What came last is drawn too, without anything more arriving.
            await new Promise(r => setTimeout(r, 120));
            window.renderStream = real;
            return { n, took, during, whole: document.getElementById("feed").textContent.includes(`word${n - 1}`) };
        }""")
        self.assertGreater(seen["n"], 100, seen)
        self.assertLessEqual(seen["during"], seen["took"] / 16 + 2, seen)
        self.assertGreater(seen["during"], seen["took"] / 16 / 4, f"it still flows: {seen}")
        self.assertTrue(seen["whole"], seen)

    def test_a_thought_is_shown_whole_when_the_answer_begins(self):
        self.page.evaluate(FAST_SCREEN)
        self.events({"UserMessage": "Think"}, "TurnStarted")
        seen = self.page.evaluate("""async () => {
            const real = window.flushThinking;
            let drawn = 0;
            window.flushThinking = th => { drawn++; return real(th); };
            const t0 = performance.now();
            let n = 0;
            while (performance.now() - t0 < 600) {
                window.ls.recv({ t: "events", session: "s-test", list: [{ Reasoning: `thought${n++} ` }] });
                await new Promise(r => setTimeout(r));
            }
            const took = performance.now() - t0, during = drawn;
            // The answer begins before the last words of the thought had their turn.
            window.ls.recv({ t: "events", session: "s-test", list: [{ Reasoning: "lastthought " }, { Text: "The answer." }] });
            const feed = document.getElementById("feed");
            const text = feed.textContent;
            const missing = [...Array(n).keys()].filter(i => !text.includes(`thought${i} `));
            await new Promise(r => setTimeout(r, 120));
            window.flushThinking = real;
            return { n, took, during, last: text.includes("lastthought"), missing, twice: feed.textContent.split("lastthought").length - 1, answer: feed.textContent.includes("The answer.") };
        }""")
        self.assertGreater(seen["n"], 60, seen)
        self.assertLessEqual(seen["during"], seen["took"] / 16 + 2, seen)
        self.assertEqual((seen["last"], seen["missing"], seen["twice"], seen["answer"]), (True, [], 1, True), seen)

    def test_a_long_thought_is_kept_in_parts_and_reads_the_same(self):
        self.events({"UserMessage": "Think"}, "TurnStarted")
        pieces = []
        for n in range(1500):
            pieces.append(f"piece {n} of a thought" + ("\n\n" if n % 40 == 39 else "\n" if n % 11 == 10 else ", "))
        self.page.evaluate("""async pieces => {
            for (let i = 0; i < pieces.length; i += 5) {
                window.ls.recv({ t: "events", session: "s-test", list: pieces.slice(i, i + 5).map(p => ({ Reasoning: p })) });
                if (i % 25 === 0) await new Promise(r => setTimeout(r, 17));
            }
        }""", pieces)
        self.events({"Text": "The answer."})
        seen = self.page.evaluate("""() => {
            const d = document.querySelector("#feed details.think"), body = d.querySelector(":scope > div");
            d.open = true;
            d.closest(".worklog")?.classList.add("open");
            const parts = [...body.children].map(p => p.textContent.length), height = body.getBoundingClientRect().height, text = body.textContent;
            // The same words as one text, which is how they were kept before.
            body.textContent = text;
            return { parts, height, text, whole: body.getBoundingClientRect().height };
        }""")
        self.assertEqual(seen["text"], "".join(pieces))
        self.assertGreater(len(seen["parts"]), 6, seen["parts"])
        self.assertLess(max(seen["parts"]), 4500, seen["parts"])
        self.assertGreater(seen["height"], 1000)
        self.assertEqual(seen["height"], seen["whole"], "no line is added or lost where one part ends and the next begins")

    def test_looking_for_a_word_does_not_cut_a_thought_off(self):
        self.events({"UserMessage": "Think"}, "TurnStarted", {"Reasoning": "The walrus is first. "})
        look = "async word => { document.querySelector('#find-bar').hidden = false; const i = document.querySelector('#find-bar input'); i.value = word; i.dispatchEvent(new Event('input', { bubbles: true })); await new Promise(r => setTimeout(r, 400)); }"
        thought = "() => document.querySelector('#feed details.think > div').textContent"
        self.page.evaluate(look, "walrus")
        self.events({"Reasoning": "Then the "}, {"Reasoning": "carpenter. "})
        self.page.evaluate("() => new Promise(r => setTimeout(r, 80))")
        self.assertEqual(self.page.evaluate(thought), "The walrus is first. Then the carpenter. ")
        # The thought that is over can be marked; a model that thinks again in the middle of its answer adds to it.
        self.events({"Text": "An answer "})
        self.page.evaluate(look, "carpenter")
        self.assertEqual(self.page.evaluate("document.querySelectorAll('#feed details.think mark').length"), 1)
        self.events({"Reasoning": "And the oysters."}, {"Text": "that goes on."})
        self.page.evaluate("() => new Promise(r => setTimeout(r, 80))")
        self.assertEqual(self.page.evaluate(thought), "The walrus is first. Then the carpenter. And the oysters.")

    def test_long_blocks_grow_without_rebuilding_their_first_line(self):
        # Feed each piece separately so a rendering shortcut based on waiting longer or
        # skipping frames cannot pass. Measure work, not elapsed time on the runner.
        for kind, pieces in {
            "prose": [f"Sentence {n} with <tags> & text. " for n in range(180)],
            "table": ["| Name | Status |\n| --- | --- |\n"] + [f"| `part{n}` | **ready** |\n" for n in range(180)],
            "list": [f"{n}. Inspect **part {n}** & `file`\n" for n in range(180)],
        }.items():
            with self.subTest(kind=kind):
                seen = self.page.evaluate(r"""pieces => {
                    const render = window.md, st = {node: document.createElement('div'), text: ''};
                    let parsed = 0, first, replaced = 0;
                    window.md = text => { parsed += text.length; return render(text); };
                    try {
                        for (const piece of pieces) {
                            st.text += piece;
                            renderStream(st, false);
                            first ??= st.node.querySelector('tr, li, p').firstChild;
                            if (!st.node.contains(first)) replaced++;
                        }
                        const before = st.tail.innerHTML;
                        renderStream(st, true);
                        const whole = document.createElement('div');
                        whole.innerHTML = render(st.text);
                        return {replaced, parsed, live: before === whole.innerHTML, final: st.tail.innerHTML === whole.innerHTML};
                    } finally { window.md = render; }
                }""", pieces)
                self.assertTrue(seen["live"] and seen["final"], seen)
                self.assertEqual(seen["replaced"], 0, seen)
                self.assertLess(seen["parsed"], len("".join(pieces)) * 3, seen)

    def test_markup_split_at_every_character_matches_the_whole_message(self):
        # Includes markup that changes the meaning of earlier text, rows split after a
        # delimiter, list continuations and a switch from an active block to another one.
        texts = [
            "Crème brûlée & 東京 <i>…</i> https://example.test/x **strong** and `code`.\n\nSecond paragraph.",
            "- one\n- [x] two\n- [ ] three\n  - nested\n  continuation\n- back\n\n# Heading\nPlain",
            "1. item\n2) [a link](https://example.test/)\n10. [file](./doc.pdf)\n\n- item",
            "| name | info |\n| --- | :---: |\n| <div> | **bold** |\n| café | `x` |\n\nFinal.",
            "| a | b |\n| - | - |\n| 1 | 2 |\n| not a row\n\n- still here",
            "\n\nPlain\n\n### Next\n\n> x\n> y\n\n- item\n- last",
        ]
        mismatch = self.page.evaluate("""texts => {
            const whole = document.createElement('div');
            for (const text of texts) {
                const st = {node: document.createElement('div'), text: ''};
                for (const ch of text) {
                    st.text += ch;
                    renderStream(st, false);
                    const live = Array.from(st.node.children, b => b.innerHTML).join('');
                    whole.innerHTML = md(st.text);
                    if (live !== whole.innerHTML) return {text: st.text, live, expected: whole.innerHTML};
                }
            }
            return null;
        }""", texts)
        self.assertIsNone(mismatch, mismatch)

    def test_code_offsets_and_a_split_carriage_return_survive_turn_end(self):
        self.events({"UserMessage": "Write"}, "TurnStarted")
        for piece in ["\r", "\n\r\n```js\r", "\nconst x = 1;\r", "\n```\r\n", "\r\n- one\r", "\n- two"]:
            self.events({"Text": piece})
            self.page.evaluate(f"async () => {{ {FRAME} await frame(); await frame(); }}")
        self.events({"Text": " and **more**"}, {"TurnFinished": "Done"})
        expect(self.find("#feed .msg-ai pre code")).to_have_text("const x = 1;")
        expect(self.find("#feed .msg-ai li")).to_have_text(["one", "two and more"])
        expect(self.find("#feed .msg-ai li strong")).to_have_text("more")

    def test_unchanged_sidebar_keeps_focus_and_uses_the_latest_live_session(self):
        now = int(time.time())
        rows = [{"id": f"s_{n}", "title": f"Task {n}", "cwd": "/project", "updated": now - 3600 * (n + 1),
                 "parent_session": "s_0" if n else None} for n in range(150)]
        def send(live, waiting=False):
            self.recv({"t": "sessions", "list": rows, "pinned": [], "hidden": [], "cwd": "/project",
                       "running": [{"id": live, "saved": "s_1", "cwd": "/project", "waiting": waiting}]})
            self.page.evaluate(f"async () => {{ {FRAME} await frame(); await frame(); }}")

        send("old")
        row = self.find('#sessions .row[data-id="s_1"]')
        button = row.locator(".open")
        button.focus()
        self.page.evaluate("""() => {
            window.observed = [];
            window.watch = new MutationObserver(records => observed.push(...records));
            watch.observe(document.getElementById('sessions'), {attributes: true, childList: true, characterData: true, subtree: true});
        }""")
        send("new")
        edits = self.page.evaluate("() => { watch.disconnect(); return observed.map(m => m.attributeName || m.type); }")
        self.assertEqual(edits, [])
        expect(button).to_be_focused()
        # Changes in place and changes in a different row affect the labels too.
        rows[0]["title"] = "Renamed parent"
        rows[1]["title"] = "Updated"
        rows[1]["pinned"] = True
        send("new", waiting=True)
        expect(row.locator(".fork-tag")).to_have_attribute("title", 'Forked from "Renamed parent"')
        expect(row.locator(".pin")).to_have_attribute("aria-pressed", "true")
        expect(button).to_have_attribute("aria-label", "Updated, waiting for you, in project")
        expect(row.locator(".del")).to_be_hidden()
        send("latest", waiting=True)
        button.press("Enter")
        self.assertEqual(self.page.evaluate("outgoing.filter(m => m.t === 'attach').at(-1)?.id"), "latest")

    def test_only_the_conversations_in_view_are_set_moving(self):
        now = int(time.time())
        rows = [{"id": f"s_{n:03}", "title": f"Conversation {n}", "cwd": "/project", "named": False, "updated": now - 600 * (n + 1)} for n in range(150)]
        send = lambda: self.recv({"t": "sessions", "list": rows, "running": [], "pinned": [], "hidden": [], "cwd": "/project"})
        settle = f"""async () => {{ {FRAME} await frame(); await frame();
            const box = document.getElementById("sessions"), view = box.getBoundingClientRect();
            const all = [...box.querySelectorAll(".session.row")];
            const moving = new Set(document.getAnimations().map(a => a.effect.target).filter(e => all.includes(e)));
            const inView = all.filter(r => {{ const b = r.getBoundingClientRect(); return b.bottom > view.top && b.top < view.bottom; }}).length;
            return {{ all: all.length, inView, moving: moving.size, order: all.slice(0, 4).map(r => r.dataset.id) }}; }}"""
        send()
        first = self.page.evaluate(settle)
        self.assertGreater(first["all"], 140, first)
        self.assertLess(first["inView"], 40, first)
        # The list has just been filled, as it is each time the window opens.
        self.assertLessEqual(first["moving"], first["inView"] + 2, first)
        self.page.evaluate("() => new Promise(r => setTimeout(r, 400))")
        # The one at the end is used again and goes to the top: every row moves, those in view are seen to.
        rows[-1]["updated"] = now
        send()
        seen = self.page.evaluate(settle)
        self.assertIn("s_149", seen["order"][:2], seen)
        self.assertGreater(seen["moving"], first["inView"] // 2, f"those in view are slid to their place: {seen}")
        self.assertLessEqual(seen["moving"], first["inView"] + 6, f"and nothing else is: {seen}")
        # The same, with the list scrolled to its middle.
        self.page.evaluate("async () => { await new Promise(r => setTimeout(r, 400)); const b = document.getElementById('sessions'); b.scrollTop = b.scrollHeight / 2; }")
        rows[-2]["updated"] = now + 60
        send()
        seen = self.page.evaluate(settle)
        self.assertGreater(seen["moving"], first["inView"] // 2, seen)
        self.assertLessEqual(seen["moving"], first["inView"] + 8, seen)
        # Two that are deleted: the one in view folds away, the one out of sight is simply gone.
        self.page.evaluate("async () => { await new Promise(r => setTimeout(r, 400)); document.getElementById('sessions').scrollTop = 0; }")
        gone = [rows.pop(3), rows.pop(100)]
        send()
        left = self.page.evaluate(f"async () => {{ {FRAME} await frame(); return {json.dumps([g['id'] for g in gone])}.map(id => !!document.querySelector(`#sessions .row[data-id=\"${{id}}\"]`)); }}")
        self.assertEqual(left, [True, False])
        expect(self.find(f"#sessions .row[data-id='{gone[0]['id']}']")).to_have_count(0)

    def test_nested_and_commonmark_markdown_fences_and_tables(self):
        # 1. Balanced nested ```bash / ```powershell inside ```markdown heals into ONE unbroken block
        #    even when streamed chunk-by-chunk, and trailing prose stays outside!
        nested_md = (
            "### Post\n\n"
            "```markdown\n"
            "Intro with [LS Code](https://lessstrict.com/lscode) and `qwen3.5:35b`.\n\n"
            "```bash\n"
            "curl -fsSL https://lessstrict.com/install | sh\n"
            "```\n\n"
            "```powershell\n"
            "irm https://lessstrict.com/install | iex\n"
            "```\n\n"
            "End of post.\n"
            "```\n\n"
            "### Next Steps\n\n"
            "- Done"
        )
        seen = self.page.evaluate(r"""txt => {
            const whole = document.createElement('div');
            for (const sz of [7, 29, txt.length]) {
                const st = { node: document.createElement('div'), text: '' };
                for (let off = 0; off < txt.length; off += sz) {
                    st.text += txt.slice(off, off + sz);
                    renderStream(st, false);
                }
                renderStream(st, true);
                const pres = [...st.node.querySelectorAll('pre')];
                if (pres.length !== 1) return { err: 'pre count', sz, count: pres.length };
                const code = pres[0].querySelector('code');
                if (!code.textContent.includes('```bash') || !code.textContent.includes('```powershell') || !code.textContent.endsWith('End of post.')) {
                    return { err: 'body', sz, body: code.textContent };
                }
                if (code.innerHTML.includes('<span class="tok-c">//lessstrict.com')) {
                    return { err: 'url highlighted as C comment', html: code.innerHTML };
                }
                const hs = [...st.node.querySelectorAll('h3')].map(h => h.textContent);
                if (hs.join('|') !== 'Post|Next Steps') return { err: 'headings', sz, hs };
                whole.innerHTML = md(txt);
                const fin = Array.from(st.node.children, b => b.innerHTML).join('');
                if (fin !== whole.innerHTML) return { err: 'parity', sz };
            }
            // 2. CommonMark edge cases: 4-backtick, tilde, unclosed-inner 1-closer, inline ```foo```,
            //    4-space indented fence, ---- HR, ##### heading, multi-backtick inline, escaped/code pipe table.
            const cases = [
                ["````markdown\n```bash\necho 1\n```\n````\nAfter", 1, "After"],
                ["~~~markdown\n```js\n1\n```\n~~~\nAfter", 1, "After"],
                ["```markdown\nStart:\n```bash\n```\nProse after", 1, "Prose after"],
                ["```markdown\n    ```\n    indented\n    ```\nEnd\n```\nAfter", 1, "After"],
            ];
            for (const [doc, expPres, expTail] of cases) {
                const d = document.createElement('div');
                d.innerHTML = md(doc);
                if (d.querySelectorAll('pre').length !== expPres || !d.querySelector('p')?.textContent.includes(expTail)) {
                    return { err: 'case', doc, html: d.innerHTML };
                }
            }
            const inlineHtml = md("```foo``` is inline.\n\n----\n\n##### H5\n\nUse ``a ` b`` and **2 * 3** and 2 * 3 * 4.\n\n| Cmd | Note |\n|:---|---:|\n| `a | b` | x \\| y |");
            if (inlineHtml.includes('<pre') || !inlineHtml.includes('<hr>') || !inlineHtml.includes('<h4>H5</h4>') ||
                !inlineHtml.includes('<code>a ` b</code>') || !inlineHtml.includes('<strong>2 * 3</strong>') ||
                !inlineHtml.includes('<td><code>a | b</code></td><td style="text-align:right">x | y</td>')) {
                return { err: 'inline/table', inlineHtml };
            }
            return { ok: true };
        }""", nested_md)
        self.assertEqual(seen, {"ok": True}, seen)

    def test_subscription_scan_waits_for_manual_response(self):
        self.page.click("#open-settings")
        self.page.click('#settings-nav button[data-page="subscriptions"]')
        initial = {"t": "data", "what": "subscriptions", "data": {"auto_connect": True, "connected": 0, "items": []}}
        self.recv(initial)
        button = self.page.locator('.sub-hero-acts button.primary')
        button.click()
        expect(button).to_be_disabled()
        self.recv(initial)
        expect(button).to_be_disabled()
        self.assertEqual(self.page.evaluate("outgoing.filter(m => m.t === 'do' && m.what === 'sub_scan').length"), 1)
        codex = {"id": "codex", "name": "ChatGPT Codex", "status": "connected", "enabled": True, "installed": True,
                 "signed_in": True, "models": [{"id": "sub:codex/default", "name": "Codex Default"}], "default_model_id": "sub:codex/default"}
        self.recv({**initial, "scan_complete": True, "data": {"auto_connect": True, "connected": 1, "items": [codex]}})
        expect(button).to_be_enabled()
        expect(self.page.locator('.sub-hero-title')).to_have_text("1 subscription connected")
        self.page.get_by_role("button", name="Use in chat").click()
        self.assertEqual(self.page.evaluate("outgoing.filter(m => m.t === 'do' && m.what === 'sub_use').pop().model"), "sub:codex/default")

    def test_settings_changing_browser_option_never_jumps_to_previous_details_tab(self):
        # Visiting Subscriptions/MCP/Local earlier must never cause selecting an option in
        # Browser (or any other Settings page) to jump back to Subscriptions via async <details> toggle.
        self.page.click("#open-settings")
        for tab in ("subscriptions", "local", "mcp", "Browser"):
            self.page.click(f'#settings-nav button[data-page="{tab}"]')
            self.page.wait_for_timeout(30)
        self.assertEqual(self.page.evaluate("S.settingsPage"), "Browser")
        before_q = self.page.evaluate("outgoing.filter(m => m.t === 'q' && m.what === 'subscriptions').length")

        # Click "A browser window of LS Code's own" radio button, then toggle Separate windows & Pointer.
        self.page.click("#settings-body section.group.shown .choice button:nth-child(2)")
        self.page.wait_for_timeout(60)
        self.assertEqual(self.page.evaluate("S.settingsPage"), "Browser")
        self.assertEqual(self.page.evaluate("document.getElementById('settings-title').textContent"), "Browser")

        self.page.click("#settings-body section.group.shown .choice button:nth-child(1)")
        self.page.wait_for_timeout(60)
        self.assertEqual(self.page.evaluate("S.settingsPage"), "Browser")

        switches = self.page.locator('#settings-body section.group.shown button[role="switch"]')
        for idx in range(switches.count()):
            switches.nth(idx).click()
            self.page.wait_for_timeout(40)
            self.assertEqual(self.page.evaluate("S.settingsPage"), "Browser")

        # Incoming async browser data redraw also stays on Browser and never re-queries Subscriptions.
        self.recv({"t": "data", "what": "browser", "data": {"extensions": ["uBlock"]}})
        self.page.wait_for_timeout(60)
        self.assertEqual(self.page.evaluate("S.settingsPage"), "Browser")
        after_q = self.page.evaluate("outgoing.filter(m => m.t === 'q' && m.what === 'subscriptions').length")
        self.assertEqual(after_q, before_q, "changing Browser options must not re-query Subscriptions")

        # Direct programmatic opening of a <details.part> (as used by dev/app-more.mjs) still switches cleanly.
        self.page.evaluate("""() => {
            const d = document.querySelector('.part[data-part="memory"]');
            d.open = true;
            d.dispatchEvent(new Event('toggle'));
        }""")
        self.page.wait_for_timeout(40)
        self.assertEqual(self.page.evaluate("S.settingsPage"), "memory")


if __name__ == "__main__":
    unittest.main(verbosity=2)
