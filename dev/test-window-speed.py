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


if __name__ == "__main__":
    unittest.main(verbosity=2)
