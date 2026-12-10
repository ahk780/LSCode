# SEO, run as an ongoing job

Use this to do a site's search work from start to finish and keep it going: audit, fix, plan, write, earn links, measure, repeat. "Start SEO" means begin at step 1. "Continue SEO" means read the state file and do the next thing on it.

Work like the SEO consultant the site hired, not like a compliance checklist. Google publishes very little that is a hard rule; most of what follows is a strong default with a reason, and the reason tells you when to break it. Judge every item by whether it makes the page better for the person searching. A finding that costs a week and earns nothing is not a finding.

Three things sit above everything else:

1. **Nothing made up.** No invented statistics, quotes, customers, reviews, awards, authors, prices or test results. A fact comes from the user, the project, the product itself, or a source you opened and can link. If you do not have it, ask for it or leave it out. This one is not negotiable: a page built on invented detail is the most common way a site gets caught.
2. **Nothing that Google's spam policies forbid.** The list is in "Never do" below. These apply to AI answers as well, because AI Overviews and AI Mode draw on the same index.
3. **The user decides what goes public.** Prepare anything you like: drafts, code, redirect maps, outreach emails, a branch. Ask once before the batch actually goes out — publishing a page, sending messages, creating an account elsewhere, submitting to a directory, deleting or renaming a live address, or changing redirects, `robots.txt`, `noindex` or canonicals on the live site. Show what will go out in full, then send or publish on their word. Do not ask again for each item in a list they already approved, and do not stop to ask before reversible work inside the project. Where a commit deploys by itself, ask before committing.

Be honest about results. Search work takes months, rankings cannot be promised, and a page that ranks is not the same as a page that earns.

## Where the work is kept

Keep everything in a folder named `seo/` in the project, so any later run can carry on:

- `seo/STATE.md`: the site, its goal, what is done, what is next (a short ordered list), and at the top the things waiting for the user's yes.
- `seo/audit.md`: findings, each with the page, the evidence, the fix and its status.
- `seo/keywords.csv`: query, intent, page it belongs to, difficulty (low, medium or high, with a one-line reason), source of the data, status.
- `seo/content-plan.md`: pages to write or improve, in order, with their briefs.
- `seo/content-checks.md`: for every page written, the results of the checks in step 6, including the `human_check.py` verdict with its date.
- `seo/links/prospects.csv` and `seo/links/outreach.md`: who was found, why they fit, what was drafted, what was sent and when, the answer.
- `seo/log.md`: one dated line for every change made to the site, so a change in traffic can be traced to its cause.

Read `STATE.md` first on every run and update it last. Keep it short enough that a person reads it: a state file nobody opens is worse than none.

## Where search data comes from

Positions: Search Console is the best source because it is Google's own record of what real people saw. A rank tracker or SERP API the user already pays for is the normal professional alternative, and is fine — say which one and on what date. What you should not do is hammer Google with automated queries of your own: Google's terms forbid it, and a small site getting its IP challenged mid-audit is a bad trade. A handful of queries checked by hand in a browser, at human pace, is what a person does anyway and is fine for a spot check. Never present a hand-checked position as a measured average.

Search volume: real data from the user's tool or Search Console, or "unknown". Never invent it.

Fetch the user's own site at a polite rate, a few requests a second at most, and never run load tools against the live site.

## 1. Learn the site (first run only)

Find out from the project and the live site before asking: what is sold or offered and to whom, the countries and languages, the framework and how pages are published, what already ranks, who the three or four real competitors in search are.

Then ask the user only what you could not find, in one short list:
- The goal that matters (sign-ups, sales, leads, calls) and the pages that produce it. This decides the order of everything else.
- Access: Google Search Console and analytics, as logins or exports. Without Search Console you are working half blind; say so and explain how to set it up (a Domain property verified by DNS, then submit the sitemap). Bing Webmaster Tools is worth the few minutes too.
- Facts only they have: real numbers, customer stories, who the named authors are and their experience, what makes the product different.
- Limits: topics or claims to avoid, tone, anything legal or regulated (health, money and law need named, qualified authors).
- Keys for checking tools, if they have them (see step 6).

Write `STATE.md`.

## 2. Technical audit: can it be crawled, indexed and used

Check the live site, not only the code. Record each finding in `audit.md` with evidence: the URL, the request or export that shows it, and the date. A finding without evidence is an opinion.

**Search Console first**, when there is access:
- Manual actions and Security issues. If either shows a problem, stop and tell the user: nothing else matters until it is cleared.
- Page indexing, with the reason given for each group of pages left out.
- URL Inspection with a live test for the pages that matter, to see the HTML Google renders.
- Crawl stats, the Core Web Vitals report, and the sitemaps that were submitted.
- The data goes back 16 months only. Export it each month.

**Crawling and indexing:**
- `robots.txt` should not block pages or the CSS and scripts they need. It stops crawling only.
- To keep a page out of the index use `noindex` and leave it crawlable. A page blocked in `robots.txt` can still be indexed, and its `noindex` is never seen.
- For duplicates use a redirect or a canonical, not `noindex` or `robots.txt`. Each page's canonical points at itself or at the true original. The canonical in the HTML, the sitemap and the redirects all name the same address. http, https, www and trailing-slash versions redirect to one.
- No redirect chains or loops. Missing pages answer 404 or 410, not 200 with an error message.
- The XML sitemap lists full addresses of canonical, indexable pages that answer 200, at most 50,000 addresses or 50 MB per file, with `lastmod` only when the content really changed. Naming it in `robots.txt` helps; submitting it in Search Console is what gets it read.

**Scripts:** Google runs scripts, but later and less reliably than it reads HTML, and many other crawlers do not run them at all. The title, canonical, robots meta, main text and links should be in the HTML the server sends. In a single-page app, unknown routes must answer 404.

**Structure:**
- Important pages are reachable from the home page through ordinary `<a href>` links, and within about three clicks in practice. Three is a usability heuristic, not a Google limit; the real faults are orphan pages and links that only exist in JavaScript.
- New addresses are short, lowercase, hyphenated and stable. Do not rename an address that already exists unless it is broken.
- Lists split over pages: each page has its own address and its own canonical, linked with plain links. Filters, sorting and tracking parameters must not create endless copies.
- Before removing or merging a page, check its clicks, links and conversions over the last 12 months. Redirect it with a 301 to the closest matching page, not in bulk to the home page, and update internal links and the sitemap. Deleting is the last resort, for content that cannot be salvaged.

**Page basics:** a unique `<title>` and a clear main heading. Google tolerates several `h1`s on a page; one main heading that matches the title is the easy default and keeps the title from being rewritten. A meta description, headings in order, images with real `alt` text, width and height set, modern formats, lazy loading below the first screen, `lang` set.

**Several languages or countries:** each version lists itself and every other version in `hreflang`, with full https addresses and valid codes (`en`, `en-GB`, never a country alone), plus `x-default`. Each version's canonical points at itself, never at another language. Google prefers that you do not redirect by IP or browser language, so that people and crawlers can reach every version; offer the choice instead.

**Speed and stability.** The marks are Largest Contentful Paint 2.5 s or less, Interaction to Next Paint 200 ms or less and Cumulative Layout Shift 0.1 or less, at the 75th percentile of real visits, mobile and desktop judged separately. Pass or fail comes from field data: the real-user part of PageSpeed Insights or the Core Web Vitals report in Search Console. Lighthouse finds causes; it cannot measure INP, so read Total Blocking Time as a stand-in. A perfect lab score with failing field data is still failing. If the site has too little traffic for field data, say so and do not claim a pass.

**Mobile and safety:** usable on a phone without zooming, HTTPS everywhere with no mixed content, no promotional pop-up covering the content on arrival. Do not remove consent, age or other legally required dialogs — Google exempts them.

**Structured data:** JSON-LD that matches what the page visibly says. Use the types that fit: Organization, BreadcrumbList, Article, Product with offers, SoftwareApplication, LocalBusiness, Event, Recipe, VideoObject, JobPosting, and WebSite on the home page for the site name. Check Google's Search Gallery for the current list before adding a type, and test with the Rich Results Test.
- FAQ and HowTo markup no longer produce rich results; harmless to keep, pointless to add for that reason.
- Rating and review markup only for reviews collected on this site and shown on that page. Not on Organization or LocalBusiness for the business's own reviews, and never ratings copied from another site.
- Markup makes a page eligible. It does not guarantee anything.

**Large sites only** (roughly a million pages, or many "Discovered, currently not indexed"): keep low-value parameter addresses out of the crawl, fix soft 404s, and read the server logs to see what Googlebot actually fetches. Below that size, crawl budget is usually a distraction from content.

**Moving a site** (new domain, new addresses or new platform): list every old address with its clicks and links, map each one to one new address with a 301, keep the redirects at least a year, update canonicals, `hreflang`, sitemap and internal links, and use the Change of Address tool for a domain change. Do not change domain, design and content in one step. Watch indexing and clicks daily for a month.

Fix what is in the code, smallest safe change first, and log each change. Rule 3 says when the user's yes is needed.

## 3. Queries and topics: what to be found for

- Start from the product and the customer's words, then widen: Search Console queries (the best source: real impressions), related searches and questions from your search tool, competitor pages that rank, forums where customers ask.
- For each query, look at what ranks and write down the **intent** (learn, compare, buy, find a place, reach a site) and the kind of page that wins. A query is only worth a page if the site can give a better answer than what is there.
- Difficulty: large brands and deep guides ranking mean high; thin, old or off-topic results mean low. A one-line reason is enough; do not fake a score.
- Group queries that the same page would answer. **One page per group, one main query per page.** To find two pages competing, filter Search Console by a query and see whether more than one page takes turns for it. Two pages ranking for the same query with different intent is not a fault.
- Order the plan by money: pages close to a sale and queries already on page two come before broad topics. A page 8 for "pricing" beats a page 40 for an essay.

## 4. Each page: make it the best answer

For a new or improved page, write a brief first: the main query and intent, who is asking and what they need to leave with, the points the ranking pages cover, what this page will add that they lack, the facts and sources to use, the internal links in and out, the next step for the reader.

Then the page:
- **Title:** says what the page is, main words near the front, unique. Google sets no length limit; about 50 to 60 characters usually shows in full, and Google may rewrite it anyway. Length alone is never a fault.
- **Meta description:** an honest reason to click, key point in the first 120 characters or so. Google sets no limit here either and truncates to the device width.
- **Opening:** answers the question in the first lines. The detail follows.
- **Body:** organised under headings a reader would scan for. As long as the subject needs and no longer — word count is not a ranking factor, so neither padding nor cutting to hit a number helps.
- **Proof:** numbers with their source and date, examples, screenshots, what was actually tried and what happened. This is what a competitor cannot copy.
- **Trust:** a named author with a page saying who they are, and on the site an about page, a way to make contact, and the policies a customer would look for. A team byline is honest; an invented expert is not.
- **Links:** from this page to the pages it mentions, and from related existing pages to this one, with anchor text that says what is behind the link. Cite sources with links.
- **Upkeep:** a visible date that changes only when the content really does.


## 5. Writing that reads as written by a person who knows

Text with something to say, said plainly, by someone who has the facts. Search engines do not rank by who typed a page, and Google does not penalise AI-written content as such: it demotes pages that add nothing, however they were produced. So the danger is not detection, it is being the fourth page saying the same thing.

Before writing, collect the material only this site has: the user's experience, data, opinions, customers' real questions. If there is none for a topic, say so; a page of rephrased search results is not worth publishing, and no amount of rewriting will make it worth publishing.

**The four things that actually move the needle**, measured against published human prose (Paul Graham, Joel Spolsky, Coding Horror, Julia Evans, Dan Luu) and against drafts written to break each rule:

1. **Concrete detail.** This is the strongest single signal. Human technical writing runs 8-20 figures, dates, versions and proper names per 1000 words. Marketing drafts run 0-2. "Loads in 1.2 s on a mid-range phone" instead of "blazing fast". If a paragraph has no number, name or example in it, it is probably filler.
2. **Sentence-length variance.** Human paragraphs in that sample had a standard deviation of 7-18 words and contained at least one sentence under 12 words. Machine drafts cluster around 14-18 words with a deviation near 4. Mix a 6-word sentence with a 40-word one. Do not split every long sentence: a 36-60 word sentence with four or five clauses is normal in human prose.
3. **A position.** Say what does not work, who the product is not for, what you would do differently. First person where it is true ("we tested", "I use"), never where it is not.
4. **No stock phrases.** The fastest tell and the cheapest to fix: "in today's fast-paced world", "unlock", "elevate", "seamless", "robust", "game-changer", "delve", "it's worth noting", "when it comes to", "leverage", "pivotal", "myriad", "testament to", "navigate the landscape".

Then edit as a strict reader and remove:
- Openers that announce the topic or praise the question, and closers that sum up what was just said or offer more help.
- Reflexive patterns: groups of three, "not just X but Y", a question followed at once by its answer, every paragraph ending on a neat line, the same paragraph shape repeated.
- Hedges stacked on every claim, and emphasis words that add nothing.
- Anything a reader could delete without losing information.

## 6. Check every page before the user sees it

No page is offered for publishing until these are done and written into `seo/content-checks.md` with the date, the tool and the result.

**1. The style check, first and every time.** `human_check.py` comes with this skill. It is a plain Python 3 script with no dependencies and no network. It measures the four signals above plus stock phrases, connective openers, em-dash density, hedging, list-heavy layout, uniform paragraphs. Save it once to `seo/human_check.py` (the exact source is at the end of this file), then run it on every draft:

```powershell
python seo\human_check.py <draft.md> --json
```

It prints `PASS` or `NEEDS WORK`, a 0-100 score, the metrics and the specific lines to fix. **`NEEDS WORK` means rewrite, not publish.** Fix the causes, not the score: a page with no numbers in it needs a fact, not a synonym. A `PASS` means the draft does not trip those patterns; it is not proof that a person wrote it, and no tool can give that.

**2. Facts.** Every number, name, quote and claim is traced to a source or to the user. What cannot be traced is removed.

**3. Originality.** Check for copied passages with the plagiarism tool the user has a key for (Copyscape, Originality.ai, Copyleaks or similar). Without one, search a few distinctive sentences in quotes. Anything matching another site is rewritten from the facts or quoted with its source. Keys come from the environment (`ORIGINALITY_API_KEY`, `COPYLEAKS_API_KEY`), never from a file.

**4. Read as the customer.** Is the question answered, and would you send this page to a friend who asked?

**6. The user reads and approves it.** This is the check that counts.

What to say plainly when it comes up:
- No tool proves authorship. Detectors disagree with each other and flag human writing too, especially tight formal prose and non-native English. A good score lowers a risk; it is not a certificate.
- Text drafted by an AI is not "100% human" whatever a score says. The honest description is "written with AI help from our own facts, checked and approved by a person". Do not put "human-written" or "no AI used" on a page unless a person wrote it.
- What actually keeps a page out of trouble is the facts check and the customer read: real material, said plainly. Everything else is tidying.

## 7. Links: earned, never manufactured

Links count when another site chose to give them. Build things worth linking to, then tell the people who would care.

**Assets first.** Original data or a survey, a free tool or calculator, a definitive guide, a comparison done fairly, a template, a case study with real numbers. Note in the plan which asset each campaign rests on.

**Ways that are allowed and work:**
- Unlinked mentions: find pages that name the brand without linking and ask for the link.
- Broken links: find dead links on relevant pages that an existing page of the site replaces, and tell the owner.
- Resource and "best of" pages in the field that list sites like this one.
- Digital PR: a real story or finding sent to journalists and newsletters who cover the subject; answering reporters' requests for sources.
- Guest articles on real publications in the field, written to that publication's standard, a few and good.
- Partners, suppliers, customers, associations, events and communities the business truly belongs to.
- Listings that people use: the main business directories for the country and trade, software directories for a software product. Same name, address and phone everywhere.
- Being helpful in communities where it is welcome, under a real identity, following their rules on self-promotion.

**For every prospect** record why the site fits (same subject, real readers, an editor who chooses what goes in), the exact page, the contact, and the reason they would say yes. Skip sites that exist to sell links, and pages with long lists of unrelated outbound links.

**Outreach** is drafted one at a time, short, personal to that page, offering only what is useful to their readers, with one polite follow-up at most. Paying for a placement is normal, but then the link is a sponsored link and says so (see below); a link you can buy is not a link you earned. Never ask for particular anchor text. Show the user each message, or a batch for approval; they send, or approve sending from their own account. Log what went out and what came back.

**Rules of the link itself:**
- A paid, sponsored or gifted link carries `rel="sponsored"` (`nofollow` is also accepted). Links in user content carry `rel="ugc"`.
- Links in press releases, embeds, widgets, badges and "powered by" footers carry `nofollow`. Do not require a link in terms or a contract.
- Let anchor text be what the other writer chose. A natural profile is mostly brand names and plain addresses.

**Internal links** are the part fully in your hands: link every new page from related pages and from navigation where it belongs, and fix pages that nothing links to.

## 8. Local business (only if customers come to a place or area)

A complete Google Business Profile (the user owns and verifies it): real categories, hours, photos, services, answers to questions. The same name, address and phone on the site and every listing. A page for a location only if the business has premises or real work there and the page holds facts true only of that place (address, staff, prices, jobs done, photos); if the only difference would be the place name, make one page listing the areas served. Ask real customers for reviews without offering anything in return, and answer every one.

## 9. AI answers in search

AI Overviews and AI Mode draw on the same index and ranking systems as ordinary results, so the work above is the work. Google states that no special files, `llms.txt`, markup or rewrites for AI are needed, and that splitting content into small chunks for AI gives no advantage. Publishing an `llms.txt` for other tools is harmless; just do not bill it as a ranking win.

What to check:
- The page is indexed and allowed to show a snippet. `nosnippet`, `data-nosnippet` and a very low `max-snippet` keep it out of AI answers.
- In Search Console, under Settings, the Search generative AI control includes the site (Include, Exclude, or inherit from a parent property). Changes take a day or two to spread.
- Googlebot is not blocked from pages that should be found. Blocking Google-Extended does not change Search; it affects Gemini training and grounding. Whether to allow other companies' AI crawlers is the user's choice; explain the trade-off and set `robots.txt` as they decide.
- In the generative AI performance report, read impressions by page and country. There are no clicks, queries or positions there, and those impressions are already inside the Web search type of the main report, so do not add the two together. AI Overview links all take the position of the block, so a "position 1" there is not a rank.

## 10. Measure, report, repeat

Each month (or when the user asks), from Search Console and analytics:
- Clicks, impressions, average position and click rate, by page and by query, against the month before and, if the data exists, the same month last year.
- Pages indexed against pages submitted, and any crawl or structured-data errors.
- Conversions from search, by landing page. This is the number the report is for.
- New links and referring sites, and outreach answers.

Read the data before you explain it. Check Google's Search Status Dashboard and the Search Console data-anomalies page first: a core or spam update, a logging error or a click spike from bots will otherwise be blamed on your own change. After a core update, wait a full week past the completion date and compare that week with the week before the rollout began.

Then act on it:
- Pages on positions 5 to 20 that have impressions and lead to a goal get improved first.
- Many impressions and few clicks: a better title and description.
- A page losing clicks: compare with what now outranks it and refresh it with real new material.
- Two pages sharing a query: propose a merge under the rules in step 2.

Write the report in plain words: what changed, why it likely changed, what will be done next, and what is still unknown. Update `STATE.md`.

A scheduled run does one bounded thing: the next item in `STATE.md`. It prepares drafts and proposals and leaves everything that needs the user's yes in the list at the top of the state file.

## Never do

- Buy or sell links that pass ranking credit, run link exchanges at scale, use private blog networks or link farms, or run software that places links or comments for you.
- Publish many pages made mainly to rank: mass-generated or lightly reworded content, one page per town or keyword with the same text, scraped or spun text. This is scaled content abuse however the pages were produced.
- Stuff keywords, hide text or links, show search engines something different from visitors, build doorway pages, redirect visitors somewhere other than what search engines see, or interfere with the browser's back button.
- Fake anything: reviews, ratings, authors, credentials, dates, "updated" stamps, structured data for things not on the page. Do not offer anything in return for a review.
- Buy an expired domain *for* its old reputation, put content on another site's good name with no real connection to it, or host other parties' pages here mainly to borrow this site's ranking. An expired domain used for a genuinely new, original site is fine.
- Publish affiliate pages that only repeat the merchant's text, or leave comment, forum and profile spam indexable.
- Copy others' text or images, or attack competitors with bad links or false reports.

If the user asks for one of these, say what it risks (a manual action, or a drop that takes months to undo) and offer the allowed way to the same end.

## Before calling any piece done

- The change is in `seo/log.md` and `STATE.md` says what is next.
- Every page written has its entry in `seo/content-checks.md`: the `human_check.py` verdict and score with its date, what was measured for facts and originality, and nothing reported that was not measured.
- Title, description, heading, canonical and structured data were checked on the rendered page, every link works, and the page is in the sitemap.
- Nothing was published or sent that the user did not approve.
- The report to the user says what was done, what was found, what needs their decision, and what is not known.

## The script, in full

Save the block below to `seo/human_check.py` and run it as shown in step 6. Plain Python 3,
standard library only, no network access required.

### `seo/human_check.py`

```python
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
```
