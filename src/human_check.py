#!/usr/bin/env python3
"""human_check.py - style checks for a draft, no dependencies, no network.

Usage:
    python human_check.py FILE [--json] [--min-words N]

Exit code 1 when a hard check fails, 0 otherwise.

What this can and cannot do. It measures the shapes that make a reader think
"a machine wrote this": flat sentence rhythm, stock phrases, blocked paragraphs,
uniform lists, no concrete detail. It cannot prove authorship; it is a local
style and readability check.

The thresholds below were set from published human prose (Paul Graham, Joel
Spolsky, Coding Horror, Julia Evans, Dan Luu) and from drafts written to break
each rule. Notes on the ones people get wrong:

  * Sentence length variance matters more than average length. Human
    paragraphs in that sample had a standard deviation of 7-18 words and
    contained at least one sentence under 12 words. Machine drafts cluster
    around 14-18 words with a deviation near 4.
  * A paragraph of one long, heavily subordinated sentence is normal in
    human prose (36-60 words, four or five clauses). Do not split them all.
  * Concrete detail is the strongest single signal. Human technical writing
    ran 8-20 figures, dates and names per 1000 words. Marketing drafts run 0.
  * Stock phrases are the fastest tell, and the cheapest to fix.
"""
import json
import re
import statistics
import sys

STOCK = [
    "delve", "delving", "in today's fast-paced", "in the ever-evolving",
    "it's worth noting", "it is worth noting", "when it comes to",
    "unlock the", "unlocking", "elevate your", "seamless", "seamlessly",
    "robust", "game-changer", "game changer", "navigate the landscape",
    "testament to", "pivotal", "leverage", "harness the", "foster",
    "myriad", "a tapestry", "embark", "in the realm of", "underscore",
    "bolster", "intricate", "meticulous", "comprehensive guide",
    "dive into", "let's explore", "in conclusion", "in summary",
    "look no further", "the world of", "a deep dive", "cutting-edge",
    "revolutionize", "transformative", "holistic", "synergy",
    "at the end of the day", "needless to say", "it goes without saying",
    "plays a crucial role", "plays a vital role", "a wide range of",
    "in the ever-changing", "ever-evolving landscape",
]
CONNECTIVE_OPENERS = [
    "furthermore", "moreover", "additionally", "however", "therefore",
    "overall", "in addition", "that said", "ultimately", "consequently",
    "nevertheless", "nonetheless", "thus", "hence", "firstly", "secondly",
]
HEDGES = [
    "may", "might", "could", "often", "generally", "typically",
    "potentially", "arguably", "perhaps", "somewhat", "relatively",
    "in many cases", "tends to", "can be",
]
GENERIC_OPENERS = ("the ", "this ", "it ", "these ", "that ", "there ")


def strip_markdown(text):
    text = re.sub(r"```.*?```", " ", text, flags=re.S)
    text = re.sub(r"`[^`]*`", " ", text)
    text = re.sub(r"!\[[^\]]*\]\([^)]*\)", " ", text)
    text = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", text)
    text = re.sub(r"^\s{0,3}#{1,6}\s*", "", text, flags=re.M)
    text = re.sub(r"^\s{0,3}>\s?", "", text, flags=re.M)
    text = re.sub(r"(\*\*|__|\*|_)", "", text)
    text = re.sub(r"^\s*([-*+]|\d+[.)])\s+", "", text, flags=re.M)
    text = re.sub(r"^\s*\|.*\|\s*$", "", text, flags=re.M)
    return text


def sentences_of(paragraph):
    parts = re.split(r"(?<=[.!?])\s+", paragraph.strip())
    return [p.strip() for p in parts if p.strip()]


def words_of(text):
    return re.findall(r"[A-Za-z0-9'\u2019\-]+", text)


def syllables(word):
    word = re.sub(r"[^a-z]", "", word.lower())
    if not word:
        return 0
    groups = re.findall(r"[aeiouy]+", word)
    count = len(groups)
    if word.endswith("e") and count > 1 and not word.endswith(("le", "ee")):
        count -= 1
    return max(1, count)


def analyse(raw, min_words=400):
    body = strip_markdown(raw)
    paragraphs = [p.strip() for p in re.split(r"\n\s*\n", body) if len(words_of(p)) >= 8]
    if not paragraphs:
        return {"error": "no prose found"}

    all_sentences = []
    for paragraph in paragraphs:
        all_sentences.extend(sentences_of(paragraph))
    words = words_of(body)
    n_words = len(words)
    n_sent = len(all_sentences)
    if not n_words or not n_sent:
        return {"error": "no prose found"}

    s_lens = [len(words_of(s)) for s in all_sentences]
    p_lens = [len(words_of(p)) for p in paragraphs]
    lower = body.lower()

    def per_1000(count):
        return round(count * 1000.0 / max(1, n_words), 1)

    def per_100(count):
        return round(count * 100.0 / max(1, n_words), 1)

    stock_hits = []
    for phrase in STOCK:
        found = len(re.findall(r"\b" + re.escape(phrase), lower))
        if found:
            stock_hits.append((phrase, found))
    stock_total = sum(count for _, count in stock_hits)

    connective = sum(1 for s in all_sentences if s.lower().startswith(tuple(CONNECTIVE_OPENERS)))
    generic = sum(1 for s in all_sentences if s.lower().startswith(GENERIC_OPENERS))
    hedges = sum(len(re.findall(r"\b" + re.escape(h) + r"\b", lower)) for h in HEDGES)
    contractions = len(re.findall(r"\b\w+['\u2019](s|t|re|ve|ll|d|m)\b", body))
    figures = len(re.findall(r"\b\d[\d.,]*\b", body))
    figures += len(re.findall(r"[$£€]\s?\d", body))
    em_dash = body.count("\u2014")
    semicolon = body.count(";")
    bold = len(re.findall(r"\*\*[^*]+\*\*", raw))
    bullets = len(re.findall(r"^\s*([-*+]|\d+[.)])\s+", raw, flags=re.M))
    nonblank = len([line for line in raw.splitlines() if line.strip()])
    questions = sum(1 for s in all_sentences if s.endswith("?"))

    # Long subordinated sentences: commas and conjunctions per sentence.
    subordinators = len(re.findall(r"\b(which|because|although|while|since|that|where|when|if)\b", lower))

    trigrams = {}
    tokens = [w.lower() for w in words]
    for i in range(len(tokens) - 2):
        tri = " ".join(tokens[i:i + 3])
        if any(len(t) < 3 for t in tri.split()):
            continue
        trigrams[tri] = trigrams.get(tri, 0) + 1
    repeated = sorted(((k, v) for k, v in trigrams.items() if v >= 3), key=lambda kv: -kv[1])[:8]

    starts = {}
    for sentence in all_sentences:
        first = (words_of(sentence) or [""])[0].lower()
        if first:
            starts[first] = starts.get(first, 0) + 1
    top_start = max(starts.items(), key=lambda kv: kv[1]) if starts else ("", 0)

    total_syllables = sum(syllables(w) for w in words)
    flesch = round(206.835 - 1.015 * (n_words / n_sent) - 84.6 * (total_syllables / n_words), 1)

    issues = []

    def add(level, code, text):
        issues.append({"level": level, "code": code, "text": text})

    if n_words < min_words:
        add("warn", "short", f"{n_words} words; under the {min_words} this check assumes for a full page.")

    sd = statistics.pstdev(s_lens) if len(s_lens) > 1 else 0.0
    short_share = 100.0 * sum(1 for n in s_lens if n <= 10) / n_sent
    long_share = 100.0 * sum(1 for n in s_lens if n >= 28) / n_sent

    # Rhythm: human paragraphs vary a lot. sd under 5 is the machine pattern.
    if n_sent >= 8 and sd < 5.0:
        add("fail", "flat-rhythm",
            f"Sentence lengths barely vary (sd {sd:.1f}). Mix a 6-word sentence with a 40-word one.")
    elif n_sent >= 8 and sd < 7.0:
        add("warn", "flat-rhythm", f"Sentence length variation is low (sd {sd:.1f}); human prose runs 7-18.")
    if n_sent >= 8 and short_share < 12:
        add("warn", "no-short-sentences",
            f"Only {short_share:.0f}% of sentences are 10 words or fewer. Plain short sentences are the human tell.")
    if n_sent >= 10 and long_share < 5:
        add("warn", "no-long-sentences",
            f"Only {long_share:.0f}% of sentences run 28+ words; nothing is subordinated. Real writing has some.")

    if len(p_lens) >= 5 and statistics.pstdev(p_lens) < 8:
        add("warn", "uniform-paragraphs",
            "Paragraphs are all about the same length. Vary them, and use a one-line paragraph once.")
    if len(p_lens) >= 3 and min(p_lens) > 60:
        add("warn", "no-short-paragraphs", "Every paragraph is long; drop in a short one.")

    if stock_total >= 2:
        add("fail", "stock-phrases",
            f"{stock_total} stock phrases: " + ", ".join(f"{p} x{c}" for p, c in stock_hits[:6]))
    elif stock_total:
        add("warn", "stock-phrases", "Stock phrase: " + ", ".join(f"{p} x{c}" for p, c in stock_hits[:6]))

    if connective / n_sent > 0.08:
        add("warn", "connective-openers",
            f"{connective / n_sent * 100:.0f}% of sentences open with Furthermore/Moreover/However and the like.")
    if generic / n_sent > 0.45:
        add("warn", "same-subject",
            f"{generic / n_sent * 100:.0f}% of sentences start with The/This/It/These/That.")
    if contractions == 0 and n_words >= 300 and questions / n_sent < 0.15:
        add("warn", "no-contractions", "No contractions at all; most human prose has some.")
    if per_1000(figures) < 5:
        add("fail" if per_1000(figures) < 2 else "warn", "no-detail",
            f"{figures} figures, dates or numbers in {n_words} words. This is the strongest human signal.")
    if per_1000(em_dash) > 8:
        add("warn", "em-dashes", f"{per_1000(em_dash)} em dashes per 1000 words; a known machine tell.")
    if per_100(hedges) > 5:
        add("warn", "hedging", f"{per_100(hedges)} hedge words per 100; say it or cut it.")
    # Repeats are reported but never scored: deliberate repetition is a normal human
    # device (Paul Graham says "doing great work" thirteen times in one essay on purpose),
    # and no threshold separates that from padding reliably.
    if repeated:
        add("info", "repeats",
            "Repeated three-word runs: " + ", ".join(f"'{k}' x{v}" for k, v in repeated[:4]))
    if questions / n_sent > 0.12:
        add("warn", "question-heavy",
            f"{questions / n_sent * 100:.0f}% of sentences are questions; a common machine shape.")
    if nonblank and bullets / nonblank > 0.4:
        add("warn", "list-heavy", f"{bullets / nonblank * 100:.0f}% of lines are list items; write prose first.")
    if per_1000(bold) > 20:
        add("warn", "bold-heavy", "Heavy bold; it reads like a brochure.")
    if top_start[1] / n_sent > 0.18 and top_start[1] >= 4:
        add("warn", "one-opener", f"{top_start[1]} sentences start with '{top_start[0]}'.")
    if subordinators / n_sent < 0.3 and n_sent >= 10:
        add("warn", "choppy",
            "Almost no subordination (which/because/although); every sentence stands alone, which reads mechanical.")
    if flesch < 40:
        add("info", "readability", f"Flesch {flesch}: dense. Fine for experts, check the audience.")

    fails = [i for i in issues if i["level"] == "fail"]
    warns = [i for i in issues if i["level"] == "warn"]
    score = max(0, 100 - 20 * len(fails) - 6 * len(warns))
    verdict = "PASS" if not fails and score >= 70 else "NEEDS WORK"

    return {
        "verdict": verdict,
        "score": score,
        "metrics": {
            "words": n_words,
            "sentences": n_sent,
            "paragraphs": len(paragraphs),
            "sentence_len_mean": round(statistics.mean(s_lens), 1),
            "sentence_len_sd": round(sd, 1),
            "short_sentence_pct": round(short_share, 1),
            "long_sentence_pct": round(long_share, 1),
            "longest_sentence": max(s_lens),
            "contractions_per_100w": per_100(contractions),
            "figures_per_1000w": per_1000(figures),
            "hedges_per_100w": per_100(hedges),
            "em_dash_per_1000w": per_1000(em_dash),
            "flesch": flesch,
        },
        "issues": issues,
    }


def main(argv):
    if len(argv) < 2:
        print(__doc__)
        return 2
    path = argv[1]
    as_json = "--json" in argv
    min_words = 400
    if "--min-words" in argv:
        min_words = int(argv[argv.index("--min-words") + 1])
    with open(path, encoding="utf-8") as handle:
        raw = handle.read()
    result = analyse(raw, min_words)
    if as_json:
        print(json.dumps(result, indent=2, ensure_ascii=False))
    else:
        if "error" in result:
            print(result["error"])
            return 2
        m = result["metrics"]
        print(f"{result['verdict']}  score {result['score']}/100")
        print(f"{m['words']} words, {m['sentences']} sentences, {m['paragraphs']} paragraphs")
        print(f"sentence length mean {m['sentence_len_mean']} sd {m['sentence_len_sd']}, "
              f"short {m['short_sentence_pct']}%, long {m['long_sentence_pct']}%, "
              f"longest {m['longest_sentence']}")
        print(f"figures {m['figures_per_1000w']}/1000w, contractions {m['contractions_per_100w']}/100w, "
              f"hedges {m['hedges_per_100w']}/100w, em dashes {m['em_dash_per_1000w']}/1000w, "
              f"Flesch {m['flesch']}")
        for issue in result["issues"]:
            print(f"  [{issue['level']}] {issue['code']}: {issue['text']}")
    return 1 if result.get("verdict") == "NEEDS WORK" else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
