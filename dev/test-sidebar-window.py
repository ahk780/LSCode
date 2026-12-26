"""Exercise the desktop sidebar with real mouse input and a temporary browser profile.

Run with python dev/test-sidebar-window.py (Python Playwright and Edge or Chromium).
Only the native IPC bridge is simulated. No account or running LS Code session is used.
"""

import sys
from pathlib import Path
from tempfile import TemporaryDirectory

from playwright.sync_api import expect, sync_playwright


UI = Path(__file__).resolve().parents[1] / "src/app/ui"
ORIGIN = "https://window.test/"


def open_window(context, errors):
    assets = {ORIGIN + file.name: file for file in UI.iterdir() if file.is_file()}
    page = context.new_page()
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.route("**/*", lambda r: r.fulfill(path=assets[r.request.url]) if r.request.url in assets else r.abort())
    page.add_init_script("window.ipc = { postMessage() {} };")
    page.goto(ORIGIN + "index.html")
    page.evaluate("""() => {
        ls.recv({t: "boot", ready: true, signedIn: true, version: "test", settings: {}, models: [], cwd: "/project"});
        ls.recv({t: "events", session: "s", list: [{State: {session: "s", mode: "ask", cwd: "/project"}}]});
    }""")
    expect(page.locator("#input")).to_be_visible()
    return page


def drag(page, target, expected):
    side = page.locator("#side")
    page.mouse.move(side.bounding_box()["width"], 400)
    page.mouse.down()
    page.mouse.move(target, 440, steps=4)
    expect(side).to_have_css("width", f"{expected}px")
    page.mouse.up()
    expect(page.locator("#side-resize")).to_have_attribute("aria-valuenow", str(expected))
    assert not page.evaluate("getSelection().toString()")


def main():
    errors = []
    with TemporaryDirectory() as profile, sync_playwright() as driver:
        options = {"viewport": {"width": 1440, "height": 800}}
        if sys.platform == "win32":
            options["channel"] = "msedge"
        with driver.chromium.launch_persistent_context(profile, **options) as context:
            page = open_window(context, errors)
            expect(page.locator("#side")).to_have_css("width", "268px")
            drag(page, 460, 460)
            page.locator("#side-collapse").click()
            expect(page.locator("#side-resize")).to_be_hidden()
            page.locator("#side-toggle").click()
            expect(page.locator("#side")).to_have_css("width", "460px")
            drag(page, 242, 242)
            drag(page, 550, 550)

        with driver.chromium.launch_persistent_context(profile, **options) as context:
            page = open_window(context, errors)
            side, grip = page.locator("#side"), page.locator("#side-resize")
            expect(side).to_have_css("width", "550px")
            page.locator("#ws-inspector-btn").click()
            expect(page.locator("#main")).to_have_css("width", "520px")
            page.locator("#ins-close").click()
            expect(side).to_have_css("width", "550px")
            page.set_viewport_size({"width": 900, "height": 800})
            expect(side).to_have_css("width", "380px")
            page.set_viewport_size({"width": 560, "height": 800})
            page.locator("#side-toggle").click()
            expect(grip).to_be_hidden()
            expect(side).to_have_css("width", "268px")
            page.locator("#side-collapse").click()
            page.set_viewport_size(options["viewport"])
            expect(side).to_have_css("width", "550px")
            drag(page, 50, 216)
            drag(page, 1300, 720)
            grip.press("ArrowLeft")
            expect(side).to_have_css("width", "710px")
            grip.dblclick()
            expect(side).to_have_css("width", "268px")
    assert not errors, errors
    print("Sidebar drag, restart, layout limits, keyboard and reset passed.")


if __name__ == "__main__":
    main()
