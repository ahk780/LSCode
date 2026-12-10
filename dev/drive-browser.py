"""End to end, through the real program in a real terminal, with the mock model:
  browser - the AI works in a browser: asks first, is walked through connecting, works a page, and is told only what changed
  mid     - a message sent while a task runs reaches the AI at its next step, in the same task
  keep    - a setting changed in one session is where the next session starts
usage: drive-browser.py <project dir> <home dir> [names...]"""
import glob, json, os, re, subprocess, sys, threading, time
import pyte
from winpty import PtyProcess

EXE = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "target", "debug", "lscode.exe"))
proj, home = [os.path.abspath(x) for x in sys.argv[1:3]]
only = sys.argv[3:]
os.makedirs(proj, exist_ok=True)
os.makedirs(home, exist_ok=True)
empty_profile = os.path.join(home, "no-chrome-here")
os.makedirs(empty_profile, exist_ok=True)
env = dict(os.environ, LSCODE_API_URL="http://127.0.0.1:3000", LSCODE_HOME=home, LSCODE_NO_DEFAULTS="1", LSCODE_NO_SOUND="1", LSCODE_BROWSER_HEADLESS="1", LSCODE_BROWSER_PROFILE=empty_profile)
sys.stdout.reconfigure(encoding="utf-8")
ok = []

PAGE = """<!doctype html><html><head><title>Sign-up test</title></head><body>
<h1>Join the list</h1>
<form onsubmit="event.preventDefault();document.getElementById('out').textContent='Welcome, '+document.getElementById('n').value+'!'">
<label for="n">Your name</label><input id="n">
<button type="submit">Join</button></form>
<p id="out" role="status"></p></body></html>"""
page = os.path.join(proj, "signup.html")
open(page, "w", encoding="utf-8").write(PAGE)
url = "file:///" + page.replace("\\", "/")


def step(name, cond, extra=""):
    ok.append(bool(cond))
    print(("PASS " if cond else "FAIL ") + name + (f"  -> {extra}" if extra != "" and not cond else ""), flush=True)


class Run:
    def __init__(self, cwd, *args, mode="full"):
        self.p = PtyProcess.spawn([EXE, "--model", "ls-mock", "--mode", mode, *args], cwd=cwd, env=env, dimensions=(50, 150))
        self.scr = pyte.Screen(150, 50)
        self.st = pyte.Stream(self.scr)
        threading.Thread(target=self.pump, daemon=True).start()

    def pump(self):
        while True:
            try:
                d = self.p.read(4096)
            except Exception:
                break
            if not d:
                break
            try:
                self.st.feed(d)
            except Exception:
                pass

    def flat(self):
        return re.sub(r"\s+", " ", "\n".join(self.scr.display))

    def wait(self, n, t=60):
        end = time.time() + t
        while time.time() < end:
            if n in self.flat():
                return True
            time.sleep(0.15)
        return False

    def key(self, seq, pause=0.5):
        self.p.write(seq)
        time.sleep(pause)

    def say(self, text, pause=0.7):
        self.p.write(text)
        time.sleep(0.4 + len(text) / 150)
        self.p.write("\r")
        time.sleep(pause)

    def quit(self):
        self.say("/quit")
        time.sleep(2)
        try:
            self.p.terminate(force=True)
        except Exception:
            pass


def stop():
    subprocess.run([EXE, "daemon", "stop"], env=env, capture_output=True)


def sessions():
    out = []
    for f in glob.glob(os.path.join(home, "sessions", "*.json")):
        try:
            out.append(json.load(open(f, encoding="utf-8")))
        except Exception:
            pass
    return sorted(out, key=lambda s: s.get("updated", 0))


def clean(settings=None):
    stop()
    for f in glob.glob(os.path.join(home, "sessions", "*")):
        os.remove(f)
    s = os.path.join(home, "settings.json")
    if os.path.exists(s):
        os.remove(s)
    if settings is not None:
        json.dump(settings, open(s, "w"))


def want(name):
    return not only or name in only


who = subprocess.run([EXE, "whoami"], env=env, capture_output=True, text=True)
print("whoami:", (who.stdout + who.stderr).strip()[:200], flush=True)

if want("browser"):
    print("-- the AI works in a browser: asked first, walked through connecting, then works the page")
    clean({})
    a = Run(proj, mode="ask")
    a.wait("Describe a task", 40)
    a.say('BROWSER: [{"do":"open","url":"%s"}]' % url)
    step("the first browser step asks for a yes", a.wait("Let the AI work in your browser", 40), a.flat()[-700:])
    step("it says the AI works in background tabs", "background tabs" in a.flat(), a.flat()[-700:])
    step("and offers not to ask again in this session", a.wait("ask again for browser work", 10), a.flat()[-900:])
    a.key("a", 1.0)
    # No Chrome with the switch on is found: the user is walked through it.
    step("it explains how to let it into Chrome", a.wait("chrome://inspect/#remote-debugging", 30), a.flat()[-900:])
    scr = a.flat()
    step("with the three ways on", "I switched it on" in scr and "separate LS Code browser window" in scr and "Not now" in scr, scr[-900:])
    a.key("1", 1.5)
    step("saying it is on when it is not is caught, and explained again", a.wait("still cannot see the switch", 30), a.flat()[-900:])
    a.key("2", 1.0)
    step("choosing the separate window starts LS Code's own browser", a.wait("Connected to LS Code's browser", 60), a.flat()[-900:])
    step("the page was opened and the AI answered", a.wait("Here is what I found after 1 web step", 60), a.flat()[-900:])
    step("the screen shows where the browser is", "Sign-up test" in a.flat(), a.flat()[-900:])
    saved = json.load(open(os.path.join(home, "settings.json"))) if os.path.exists(os.path.join(home, "settings.json")) else {}
    step("the choice of the separate window is remembered for new sessions", saved.get("browser_own") is True, saved)
    time.sleep(2)
    s = sessions()[-1]
    tool = [m for m in s["messages"] if m.get("role") == "tool" and m.get("name") == "browser"]
    step("the AI was given the page as a short numbered list", tool and '[1] textbox "Your name" = ""' in tool[-1]["content"] and '[2] button "Join"' in tool[-1]["content"] and 'h1 "Join the list"' in tool[-1]["content"], tool[-1]["content"] if tool else "no tool message")
    # Second call in the same session: no question, no connecting again, several steps at once.
    a.say('BROWSER: [{"do":"type","ref":1,"text":"Sam"},{"do":"click","ref":2}]')
    step("several steps run in one call", a.wait("Here is what I found after 1 web step: 1. Typed into [1].", 60), a.flat()[-700:])
    scr = a.flat()
    step("without asking or connecting a second time", scr.count("Connected to LS Code's browser") <= 1 and "Let the AI work in your browser" not in scr[-600:], scr[-900:])
    time.sleep(1)
    s = sessions()[-1]
    tool = [m for m in s["messages"] if m.get("role") == "tool" and m.get("name") == "browser"]
    last = tool[-1]["content"] if tool else ""
    step("the AI was told only what changed on the page", "Changed since you last read it" in last and '~ [1] textbox "Your name" = "Sam"' in last and '+ message "Welcome, Sam!"' in last and "Join the list" not in last, last)
    # A script in the page needs its own yes.
    a.say('BROWSER: [{"do":"js","code":"document.title"}]')
    step("running a script asks separately", a.wait("Let the AI run a script in the page", 40), a.flat()[-700:])
    a.key("n", 1.0)
    step("and a no is respected", a.wait("You said no", 30), a.flat()[-700:])
    a.wait("Here is what I found", 30)
    # Plan mode: looking is allowed, acting is not.
    a.key("\x1b[Z", 0.6)
    a.key("\x1b[Z", 0.6)
    a.key("\x1b[Z", 0.8)
    step("the mode is plan", "plan" in " ".join(l.strip() for l in a.scr.display[-4:]), a.scr.display[-4:])
    a.say('BROWSER: [{"do":"click","ref":2}]')
    step("in plan mode the browser may not act", a.wait("Not allowed in plan mode", 40), a.flat()[-700:])
    a.quit()
    stop()

if want("mid"):
    print("-- a message sent while a task runs reaches the AI at its next step, in the same task")
    clean({"browser_own": True})
    for f in glob.glob(os.path.join(proj, "*.txt")):
        os.remove(f)
    a = Run(proj)
    a.wait("Describe a task", 40)
    a.say("RUN: ping -n 7 127.0.0.1; WRITE: first.txt")
    step("the first command is running", a.wait("ping", 30), a.flat()[-500:])
    time.sleep(2)
    a.say("one more thing please WRITE: extra.txt")
    step("the task carries on and takes the message in", a.wait("While I worked you also wrote: one more thing please WRITE: extra.txt", 90), a.flat()[-900:])
    time.sleep(2)
    step("what was asked first was done", os.path.exists(os.path.join(proj, "first.txt")))
    step("and what was asked in the middle was done too", os.path.exists(os.path.join(proj, "extra.txt")))
    s = sessions()[-1]
    users = [m for m in s["messages"] if m.get("role") == "user"]
    marked = [m for m in users if "the user sent the message below while you were working" in json.dumps(m)]
    step("the AI was given the message marked as sent during the task", len(marked) == 1 and "one more thing please" in json.dumps(marked[0]), [json.dumps(m)[:200] for m in users])
    finals = [m for m in s["messages"] if m.get("role") == "assistant" and "Here is what I found" in (m.get("content") or "")]
    step("there was one task with one final report, not two", len(finals) == 1, len(finals))
    order = [m.get("name") for m in s["messages"] if m.get("role") == "tool"]
    step("the steps ran in order: the command, the first file, then the extra one", order == ["shell", "write_file", "write_file"], order)
    shown = [e for e in s["transcript"] if isinstance(e, dict) and "UserMessage" in e]
    step("both messages are in the saved conversation", len(shown) == 2, shown)
    a.quit()
    stop()

if want("keep"):
    print("-- a setting changed in one session is where the next session starts")
    clean({})
    a = Run(proj)
    a.wait("Describe a task", 40)
    a.say("/temperature 0.3")
    a.say("/sound off")
    step("the session confirms", a.wait("Sounds are off, here and in new sessions", 20), a.flat()[-500:])
    a.say("/browser own")
    a.wait("browser window of LS Code's own", 20)
    a.quit()
    stop()
    saved = json.load(open(os.path.join(home, "settings.json")))
    step("the changes are saved as where new sessions start", saved.get("temperature") == 0.3 and saved.get("sounds_off") is True and saved.get("browser_own") is True, saved)
    b = Run(proj)
    b.wait("Describe a task", 40)
    b.say("/settings")
    b.wait("Settings", 20)
    scr = b.flat()
    step("a new session starts with them", "0.3" in scr and "LS Code's own window" in scr, scr[-1400:])
    b.key("\x1b", 0.5)
    b.quit()
    stop()

print(f"\n{sum(ok)}/{len(ok)} passed")
sys.exit(0 if all(ok) else 1)
