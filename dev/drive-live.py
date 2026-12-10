"""The real thing: LS Code connects to the user's own Chrome (its switch is on), which shows its Allow box.
The user is called to click Allow; then the AI works in a background tab and closes it again.
usage: drive-live.py <project dir> <home dir>"""
import json, os, re, subprocess, sys, threading, time
import pyte
from winpty import PtyProcess

EXE = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "target", "debug", "lscode.exe"))
proj, home = [os.path.abspath(x) for x in sys.argv[1:3]]
os.makedirs(proj, exist_ok=True)
os.makedirs(home, exist_ok=True)
env = dict(os.environ, LSCODE_API_URL="http://127.0.0.1:3000", LSCODE_HOME=home, LSCODE_NO_DEFAULTS="1")
env.pop("LSCODE_BROWSER_PROFILE", None)
env.pop("LSCODE_BROWSER_HEADLESS", None)
env.pop("LSCODE_NO_SOUND", None)
sys.stdout.reconfigure(encoding="utf-8")
ok = []


def step(name, cond, extra=""):
    ok.append(bool(cond))
    print(("PASS " if cond else "FAIL ") + name + (f"  -> {extra}" if extra != "" and not cond else ""), flush=True)


subprocess.run([EXE, "daemon", "stop"], env=env, capture_output=True)
json.dump({}, open(os.path.join(home, "settings.json"), "w"))
p = PtyProcess.spawn([EXE, "--model", "ls-mock", "--mode", "full"], cwd=proj, env=env, dimensions=(50, 150))
scr = pyte.Screen(150, 50)
st = pyte.Stream(scr)


def pump():
    while True:
        try:
            d = p.read(4096)
        except Exception:
            break
        if not d:
            break
        try:
            st.feed(d)
        except Exception:
            pass


threading.Thread(target=pump, daemon=True).start()
flat = lambda: re.sub(r"\s+", " ", "\n".join(scr.display))


def wait(n, t=60):
    end = time.time() + t
    while time.time() < end:
        if n in flat():
            return True
        time.sleep(0.15)
    return False


def say(text):
    p.write(text)
    time.sleep(0.4 + len(text) / 150)
    p.write("\r")
    time.sleep(0.7)


wait("Describe a task", 40)
t0 = time.time()
say('BROWSER: [{"do":"open","url":"https://example.com"},{"do":"text"}]')
asked = wait("is asking whether LS Code may connect", 12)
step("the user is told to click Allow in Chrome (with the attention sound)", asked, flat()[-600:])
connected = wait("Connected to Chrome", 160)
step("Chrome allowed the connection", connected, flat()[-700:])
if connected:
    print(f"   (connected {time.time() - t0:.1f} s after the request, including the wait for Allow)")
    step("the page opened in a background tab and its words were read", wait("Here is what I found after 1 web step", 60) and "Example Domain" in flat(), flat()[-900:])
    t1 = time.time()
    say('BROWSER: [{"do":"click","ref":1},{"do":"back"},{"do":"tabs"}]')
    step("a click, back and the list of tabs in one call, with no second Allow", wait("Here is what I found after 1 web step: 1. Clicked [1].", 60), flat()[-900:])
    print(f"   (three steps and the model's two replies took {time.time() - t1:.1f} s)")
    say('BROWSER: [{"do":"close"}]')
    step("the AI's tab was closed again", wait("Closed tab", 40), flat()[-700:])
say("/quit")
time.sleep(2)
try:
    p.terminate(force=True)
except Exception:
    pass
subprocess.run([EXE, "daemon", "stop"], env=env, capture_output=True)
print(f"\n{sum(ok)}/{len(ok)} passed")
