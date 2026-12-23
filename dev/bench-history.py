"""Time real LS Code history queries offline. Pass one release binary or compare several.

Each binary starts with the same generated conversations and no index. Report the
first search separately from median warm queries. Different replies are a failure,
not a speed improvement. No clock-based pass/fail threshold is used.
"""
import argparse
import json
import os
from pathlib import Path
import re
from statistics import median
import subprocess
import tempfile
import threading
import time


PAGE_SIZE = 10
QUERIES = {
    "broad": "compile", "compound": "tests project module", "prefix": "compil",
    "miss": "unmatchedterm", "archive": "cumulonimbus", "file": "file:helpers",
    "unicode": "café", "phrase": '"data structure"', "role": "role:user compile", "title": "project",
}


def fixtures(folder, count):
    folder.mkdir()
    sessions, archived_ids, unicode_ids = set(), set(), set()
    turns = 0
    # Offset the dates from day boundaries so the same human-readable ages are
    # displayed when an identical query is repeated on another binary.
    start = int(time.time()) - 30 * 86400 - 90
    totals = dict(requests=4, input_tokens=1500, output_tokens=1200, cached_tokens=45,
                  value_usd=0.013, wallet_usd=0.013, task_usd=0.013, context_tokens=115, context_window=8192)
    for i in range(count):
        name = f"s_{i:05}"
        sessions.add(name)
        if i % 7 == 0:
            unicode_ids.add(name)
        messages, transcript = [], []
        for n in range(12):
            user = (f"Task {i} part {n}. Please compile the module and run the tests on the current project. "
                    "Review expected behavior. " + ("Café. " if name in unicode_ids else ""))
            answer = (f"Checked {name} part {n}. The data structure and supporting documentation are ready. "
                      + "Some more information. " * (i % 4))
            assistant = dict(role="assistant", content=answer)
            if n == 0:
                assistant["tool_calls"] = [dict(id=f"q{i}", name="read_file", arguments=json.dumps({"path": f"src/helpers{i}.rs"}))]
            messages.extend([dict(role="user", content=user), assistant])
            transcript.extend([{"UserMessage": user}, {"Text": answer}])
            turns += 1
        doc = dict(id=name, cwd=f"/projects/local{i % 4}", model="general", title=f"Notes about project {i}",
                   messages=messages, transcript=transcript, updated=start - i * 180, totals=totals)
        (folder / f"{name}.json").write_text(json.dumps(doc), encoding="utf-8")
        if i % 10 == 0:
            archived_ids.add(name)
            archived = dict(role="user", content="cumulonimbus, stratus and cirrus")
            (folder / f"{name}.history.jsonl").write_text(json.dumps(archived) + "\n", encoding="utf-8")
    expected = dict.fromkeys(QUERIES, sessions)
    expected.update(archive=archived_ids, unicode=unicode_ids, miss=set())
    return expected, turns


def check_replies(replies, expected, turns):
    # A pair of binaries could agree because both returned partial or empty results.
    stats = re.search(r"Sessions:\s*(\d+)\s*·\s*User turns:\s*(\d+)", replies["stats"])
    if not stats or tuple(map(int, stats.groups())) != (len(expected["broad"]), turns):
        raise RuntimeError(f"Wrong session or turn count: {replies['stats'][:200]}")
    for key, eligible in expected.items():
        text = replies[key]
        ids = re.findall(r"\[id: ([^\]]+)\]", text)
        if (len(ids) != min(PAGE_SIZE, len(eligible)) or len(set(ids)) != len(ids)
                or not eligible.issuperset(ids) or (not eligible and not text.startswith("No saved"))):
            raise RuntimeError(f"Unexpected {key} result: {text[:200]}")


def measure(binary, home, samples):
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("LSCODE_")}
    env.update(LSCODE_HOME=str(home), LSCODE_NO_DEFAULTS="1")
    index = home / "sessions" / ".fts.idx"
    index.unlink(missing_ok=True)
    start = time.perf_counter()
    proc = subprocess.Popen([binary, "mcp-serve"], cwd=home, env=env, encoding="utf-8",
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    watchdog = threading.Timer(120, proc.kill)
    seq = 0

    def request(method, **params):
        nonlocal seq
        seq += 1
        proc.stdin.write(json.dumps(dict(jsonrpc="2.0", id=seq, method=method, params=params)) + "\n")
        proc.stdin.flush()
        line = proc.stdout.readline()
        if not line:
            raise RuntimeError(f"{binary}: MCP stopped or timed out during {method}")
        reply = json.loads(line)
        if reply.get("id") != seq or "result" not in reply or reply["result"].get("isError"):
            raise RuntimeError(reply)
        return reply["result"]

    def probe(key):
        tool, args = ("lscode_usage_stats", {}) if key == "stats" else (
            "lscode_session_search", {"query": QUERIES[key], "limit": PAGE_SIZE})
        t0 = time.perf_counter()
        reply = request("tools/call", name=tool, arguments=args)["content"][0]["text"]
        return reply, (time.perf_counter() - t0) * 1000

    watchdog.start()
    try:
        request("initialize")
        ms = {"start_to_initialize": (time.perf_counter() - start) * 1000}
        replies = {}
        replies["broad"], ms["first_search"] = probe("broad")
        if not index.is_file():
            raise RuntimeError("First search did not create the index")
        replies["stats"], ms["first_stats"] = probe("stats")
        runs = {key: [] for key in [*QUERIES, "stats"]}
        for _ in range(samples):
            for key, times in runs.items():
                text, elapsed = probe(key)
                if text != replies.setdefault(key, text):
                    raise RuntimeError(f"{binary}: inconsistent reply for {key}")
                times.append(elapsed)
        ms.update({key: median(times) for key, times in runs.items()})
    finally:
        proc.stdin.close()
        proc.wait()
        proc.stdout.close()
        watchdog.cancel()
        watchdog.join()
    if proc.returncode:
        raise RuntimeError(f"{binary}: exit code {proc.returncode}")
    return replies, {k: round(v, 3) for k, v in ms.items()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, nargs="+")
    parser.add_argument("--sessions", type=int, default=1200)
    parser.add_argument("--samples", type=int, default=9)
    args = parser.parse_args()
    if min(args.sessions, args.samples) < 1:
        parser.error("--sessions and --samples must be positive")
    with tempfile.TemporaryDirectory(prefix="lscode-history-") as temp:
        home = Path(temp)
        expected, turns = fixtures(home / "sessions", args.sessions)
        print(f"{args.sessions} sessions; median of {args.samples} warm calls; milliseconds")
        reference = None
        for binary in args.binary:
            replies, times = measure(binary.resolve(strict=True), home, args.samples)
            check_replies(replies, expected, turns)
            if reference is not None and replies != reference:
                changed = [k for k in replies if replies[k] != reference[k]]
                raise RuntimeError(f"{binary}: replies differ from the first binary: {changed}")
            reference = replies
            print(binary, json.dumps(times), flush=True)


if __name__ == "__main__":
    main()
