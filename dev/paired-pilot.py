"""Plan paired evaluations and score externally graded attempts. Never calls a model.

Use 'plan' for the common coding matrix or 'plan --teams' for a roster study.
Give 'score FILE' a JSON array of completed rows. The independent grader adds
supported, verified, elapsed_ms, cost_usd, tokens, defects (IDs), and failure.
The elapsed time, token and cost fields must include failures and retries.
Record retries and human_repairs as counts when present. A verified result
without these fields certifies a first-attempt pass without manual repair.
Pin the model, revision, limits, machine and allowed tools in the study record.
"""
from collections import Counter, defaultdict
from itertools import combinations
from pathlib import Path
from statistics import mean, median
import argparse
import json
import math
import random

GROUPS = {"behavior": 6, "multi_file": 4, "verification": 4,
          "navigation": 4, "integration": 3, "interruption": 3}
HARNESS = ("lscode", "hermes", "opencode")
TEAMS = ("solo", "reviewer", "team")


def plan(teams=False, seed=17):
    rng = random.Random(seed)
    for group, size in GROUPS.items():
        for index in range(size):
            for trial in range(3):
                arms = list(TEAMS if teams else HARNESS)
                rng.shuffle(arms)
                for arm in arms:
                    yield dict(task=f"{group}-{index+1}", group=group, trial=trial+1, arm=arm)


def percentile(values, fraction):
    return sorted(values)[math.ceil(len(values)*fraction)-1] if values else None


def total(rows, key):
    values = [r.get(key) for r in rows]
    if None in values or not values:
        return None
    if any(type(n) not in (int, float) or n < 0 or not math.isfinite(n) for n in values):
        raise ValueError("Expected nonnegative numbers for " + key)
    return sum(values)


def first_pass(row):
    for key in ("retries", "human_repairs"):
        count = row.get(key, 0)
        if type(count) is not int or count < 0:
            raise ValueError("Invalid " + key)
    return row["verified"] and not row.get("retries") and not row.get("human_repairs")


def summary(rows):
    count = len(rows)
    rows = [r for r in rows if r["supported"]]
    wins = sum(first_pass(r) for r in rows)
    times = [r["elapsed_ms"] for r in rows]
    result = dict(assigned=count, attempts=len(rows), unsupported=count-len(rows), successes=wins,
                  first_pass_rate=wins/len(rows) if rows else None,
                  failure_rate=1-wins/len(rows) if rows else None,
                  eventually_verified=sum(r["verified"] for r in rows),
                  retries=sum(r.get("retries", 0) for r in rows),
                  human_repairs=sum(r.get("human_repairs", 0) for r in rows),
                  failures=Counter(r.get("failure") or ("repaired" if r["verified"] else "unspecified")
                                   for r in rows if not first_pass(r)),
                  false_completions=sum(r.get("claimed", False) and not r["verified"] for r in rows),
                  median_ms=median(times) if times else None, p95_ms=percentile(times, 0.95))
    for key in ("elapsed_ms", "cost_usd", "tokens"):
        v = total(rows, key)
        result[key + "_total"] = v
        result[key + "_per_verified"] = v/wins if v is not None and wins else None
        if key != "tokens":
            result["verified_per_" + ("minute" if key == "elapsed_ms" else "usd")] = (
                wins*(60000 if key == "elapsed_ms" else 1)/v if v else None)
    return result


def paired(rows, a, b):
    # Pair within trial, then bootstrap tasks to keep repeated observations together.
    by_task = defaultdict(list)
    for (task, trial), arms in rows.items():
        if all(arm in arms and arms[arm]["supported"] for arm in (a,b)):
            by_task[task].append(int(first_pass(arms[b]))-int(first_pass(arms[a])))
    if not by_task:
        return dict(tasks=0, delta=None, interval=None)
    scores = [mean(items) for items in by_task.values()]
    rng = random.Random(17)
    samples = [mean(rng.choices(scores, k=len(scores))) for _ in range(1500)]
    return dict(tasks=len(scores), delta=mean(scores), interval=[
        percentile(samples,.025), percentile(samples,.975)] if len(scores) >= 2 else None)


def team_value(rows):
    # This is an offline decision aid only. It cannot change a selected roster.
    complete = [pair for pair in rows.values() if all(
        arm in pair and pair[arm]["supported"] and "defects" in pair[arm] for arm in TEAMS)]
    values = {}
    for group in sorted({p["solo"]["group"] for p in complete}):
        pairs = [p for p in complete if p["solo"]["group"] == group]
        baseline = [p["solo"] for p in pairs]
        best = "solo"
        most = 0
        outcome = {}
        for arm in TEAMS[1:]:
            assisted = [p[arm] for p in pairs]
            # Repeating a single favorable task cannot justify escalation.
            by_task = defaultdict(list)
            for base, other in zip(baseline, assisted):
                gain = len(set(other["defects"])-set(base["defects"]))
                by_task[base["task"]].append(gain)
            extra = sum(sum(gains) for gains in by_task.values())
            gains = [mean(observations) for observations in by_task.values()]
            rng = random.Random(17)
            lower = percentile([mean(rng.choices(gains, k=len(gains))) for _ in range(1500)], .025)
            replicated = sum(v > 0 for v in gains) >= 2 and lower > 0
            lost = sum(bool(set(base["defects"])-set(other["defects"])) or
                       (first_pass(base) and not first_pass(other)) for base,other in zip(baseline,assisted))
            minutes = (total(assisted,"elapsed_ms")-total(baseline,"elapsed_ms"))/60000
            a, b = total(assisted,"cost_usd"), total(baseline,"cost_usd")
            cost = a-b if a is not None and b is not None else None
            outcome[arm] = dict(extra=extra, lower_task_gain=lower, regressions=lost, added_minutes=minutes, added_usd=cost,
                defects_per_added_minute=extra/minutes if minutes > 0 else None,
                defects_per_added_usd=extra/cost if cost is not None and cost > 0 else None)
            if (extra > most and replicated and not lost
                    and len(pairs) == sum(1 for r in rows.values() if next(iter(r.values()))["group"] == group)
                    and all(len(v) >= 3 for v in by_task.values())
                    and cost is not None and all(r.get("escalation") in
                        ("missing_check","disagreement","costly_reversal") for r in baseline)):
                best, most = arm, extra
        values[group] = dict(paired_trials=len(pairs), recommendation=best, comparison=outcome)
    return values


def score(results):
    if not results:
        raise ValueError("No attempts supplied")
    rows = defaultdict(dict)
    by_arm = defaultdict(list)
    for r in results:
        key = r["task"], r["trial"]
        if r["arm"] in rows[key]:
            raise ValueError(f"Duplicate trial {key}")
        if type(r.get("supported")) is not bool or (r["supported"] and (
                type(r.get("verified")) is not bool or r.get("elapsed_ms") is None)):
            raise ValueError("A supported attempt requires independent grading and elapsed_ms")
        if rows[key]:
            first = next(iter(rows[key].values()))
            for field in ("group","model","revision","limits","hardware","cache","tools","effort","os","provider","languages","indexes"):
                if first.get(field) != r.get(field):
                    raise ValueError(f"Unmatched {field} on {key}")
        rows[key][r["arm"]] = r
        by_arm[r["arm"]].append(r)
    order = TEAMS if "solo" in by_arm else HARNESS
    if set(by_arm)-set(order):
        raise ValueError("Use separate studies for harnesses and rosters")
    return dict(arms={arm: summary(records) for arm,records in by_arm.items()},
        missing_cells=sum(len(set(order)-set(pair)) for pair in rows.values()),
        paired={f"{b} minus {a}":paired(rows,a,b) for a,b in combinations(order,2)},
        teams=team_value(rows))


def self_test():
    rows=list(plan(True))
    assert len(rows)==len(list(plan()))==216
    for r in rows:
        r.update(supported=True,verified=True,elapsed_ms=60000,cost_usd=0.5,defects=[],escalation="missing_check")
    assert score(rows)["teams"]["behavior"]["recommendation"]=="solo"
    fixed = [(r["arm"], r["task"], r["trial"]) for r in rows]
    for r in rows:
        if r["arm"]=="reviewer" and r["task"]=="behavior-1":
            r["defects"]=["single-case"]
    assert score(rows)["teams"]["behavior"]["recommendation"]=="solo"
    assert fixed == [(r["arm"], r["task"], r["trial"]) for r in rows]
    for r in rows:
        if r["arm"]=="reviewer":
            r.update(defects=["new"],cost_usd=1,elapsed_ms=120000)
    report=score(rows)
    assert report["teams"]["behavior"]["recommendation"]=="reviewer"
    assert report["teams"]["behavior"]["comparison"]["reviewer"]["defects_per_added_minute"]==1
    assert report["paired"]["reviewer minus solo"]["tasks"]==24
    assert report["paired"]["reviewer minus solo"]["interval"]==[0,0]
    first = next(r for r in rows if r["arm"]=="reviewer")
    first["verified"]=False
    assert score(rows)["teams"]["behavior"]["recommendation"]=="solo"
    first["verified"]=True
    first["cost_usd"]=None
    assert score(rows)["teams"]["behavior"]["recommendation"]=="solo"
    rows[0]["cost_usd"]=None
    assert summary(rows)["cost_usd_per_verified"] is None
    clean = dict(rows[0], verified=True, cost_usd=1, elapsed_ms=5, tokens=12)
    failed = dict(clean, verified=False, claimed=True, elapsed_ms=20)
    repaired = dict(clean, retries=1, human_repairs=1, elapsed_ms=15)
    unsupported = dict(clean, supported=False)
    measured = summary([clean, failed, repaired, unsupported])
    assert (measured["assigned"], measured["attempts"], measured["successes"]) == (4, 3, 1)
    assert measured["first_pass_rate"] == 1/3 and measured["eventually_verified"] == 2
    assert measured["elapsed_ms_total"] == measured["elapsed_ms_per_verified"] == 40
    assert measured["cost_usd_total"] == 3 and measured["tokens_total"] == 36
    assert measured["false_completions"] == 1 and measured["retries"] == 1
    assert summary([repaired, failed])["cost_usd_per_verified"] is None
    assert summary([unsupported])["first_pass_rate"] is None
    assert summary([dict(clean, tokens=None)])["tokens_total"] is None
    for invalid in [[], rows[:1]*2, [dict(rows[0],verified=None)], [dict(clean, retries=-1)]]:
        try:
            score(invalid)
        except ValueError:
            continue
        raise AssertionError("Invalid study accepted")
    print("Paired grading self-test passed. No model calls.")


if __name__ == "__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action",choices=["plan","score","self-test"])
    parser.add_argument("file",nargs="?",type=Path)
    parser.add_argument("--teams",action="store_true")
    args=parser.parse_args()
    if args.action=="self-test":
        self_test()
    elif args.action=="plan":
        print(json.dumps(list(plan(args.teams)),indent=2))
    else:
        if not args.file:
            parser.error("A file of independently graded attempts is required")
        print(json.dumps(score(json.loads(args.file.read_text(encoding="utf-8"))),indent=2))
