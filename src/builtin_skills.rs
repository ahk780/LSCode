//! The skills that come with LS Code.
//!
//! They work like any other skill: only the name and description go into every request, and the
//! instructions are loaded when a task calls for them. A project or personal skill with the same
//! name replaces the built-in one, so a team can keep its own version.

pub struct Builtin {
    pub name: &'static str,
    pub description: &'static str,
    pub body: &'static str,
}

pub const ALL: &[Builtin] = &[
    Builtin {
        name: "plan",
        description: "Before building anything non-trivial or loosely described: pin down what is wanted, then write a short plan",
        body: r#"# Plan before building

Use this when the request is larger than a small edit, or when it could be built in more than one reasonable way.

## 1. Find out what you do not know
Read the relevant code first. Most questions answer themselves there, and asking the user something the project already says wastes their time.

Then list what is still open. Only these are worth a question:
- Scope: what is in, what is out, what is the smallest version that would be useful.
- Behaviour at the edges: empty input, failure, concurrent use, permissions.
- Constraints the code cannot tell you: deadlines, compatibility, things that must not change.

Ask the open questions together, as a short numbered list. For each, say what you will assume if the user does not answer. If nothing important is open, do not ask anything.

## 2. Write the plan
Keep it short enough to read in a minute:
- **Goal** in one sentence, in the user's terms.
- **Changes**: the files you will touch and what changes in each. Name real paths.
- **Not doing**: anything nearby that you are deliberately leaving alone.
- **Check**: how you will know it works (the test, the command, what to look at).
- **Risks**: only real ones, each with what you will do about it.

## 3. Then build
In plan mode, stop after the plan and wait. Otherwise, start. If the plan involves anything hard to undo, say the risk and how to undo it, then go ahead; the user can stop you from here. Keep the task list current as you go.

Change the plan openly when you learn something that breaks it. Say what changed and why; do not quietly build something else.
"#,
    },
    Builtin {
        name: "debug",
        description: "Find the real cause of a bug, failing test or unexpected behaviour before changing code",
        body: r#"# Debug by finding the cause

The rule: no fix until you can say why it happens. A change that makes the symptom go away without that is a guess, and guesses come back.

## 1. See it fail
Reproduce it yourself with the smallest command that shows the problem. Read the whole error, including the lines above and below the one that looks important. If you cannot reproduce it, say so and find out what differs (data, environment, timing) before anything else.

## 2. Narrow it down
- What is the last point where things are still right, and the first where they are wrong? Look between those.
- What changed recently? `git log` and `git diff` on the files involved.
- Does it fail the same way every time? If not, suspect timing, shared state, caching or the environment.
- Find something similar in the project that works, and compare.

Add temporary output at the boundary you suspect rather than reading code and imagining. One experiment at a time, each meant to rule something in or out.

## 3. Say the cause
Write one or two sentences: "X happens because Y." If you cannot, you are not done with step 2. If the cause is in code you did not expect, check that the same mistake is not made elsewhere.

## 4. Fix the cause, then prove it
- Fix the cause, not the place where it showed up.
- Where the project has tests, add one that failed before the fix and passes after.
- Run the original reproduction again, and the tests around the change.
- Remove the temporary output.

## When you are stuck
After three attempts that did not work, stop changing things. Say what you tried and what each attempt showed, question the assumption all three shared, and tell the user where you are instead of trying a fourth variation.
"#,
    },
    Builtin {
        name: "tdd",
        description: "Write the failing test first, then the code that makes it pass; for new behaviour and bug fixes in projects that have tests",
        body: r#"# Test first

## The loop
1. **Write one test** for the next small piece of behaviour. Name it for what the code should do, not how.
2. **Run it and watch it fail**, for the reason you expect. A test that passes before the code exists tests nothing; a test that fails for the wrong reason (a typo, a missing import) is not ready.
3. **Write the least code** that makes it pass. Resist adding what the test does not ask for.
4. **Run the tests**: the new one and the ones around it.
5. **Tidy** with the tests green: names, duplication, structure. Run them again.

Repeat. Each turn of the loop should take minutes.

## What makes a good test here
- It checks behaviour through the public surface, so it survives a rewrite of the inside.
- It reads as an example: given this, when that, expect this.
- It covers the edges that matter: empty, one, many, the boundary value, the failure.
- It uses real code where it can. Replace only what is slow, random or outside the process, and never test the stand-in instead of the code.

## Fit the project
Use the project's test framework, folder layout, naming and helpers. Find how to run a single test before you start. If the project has no tests at all, say so and add the one the language's usual framework gives you.

## For a bug
First write the test that shows the bug. Watch it fail. Then fix. That test is the proof, and it stays.

## Do not
- Change a test to make it pass unless the test was wrong, and say so when you do.
- Leave a test skipped or commented out without telling the user.
- Claim the tests pass without having run them just now.
"#,
    },
    Builtin {
        name: "code-review",
        description: "Review a diff, branch or file for real bugs and risks, and report findings worth acting on",
        body: r#"# Review code

## What to review
If the user did not say, review the uncommitted changes (`git diff` and `git diff --staged`), or the branch against its base. Read the changed files in full around each change, not only the changed lines: most bugs are in how the change meets the code next to it.

## What to look for, in this order
1. **Wrong behaviour**: logic errors, off-by-one, wrong condition, missing case, a null or empty value not handled, an error swallowed, a promise or result ignored.
2. **Broken promises to callers**: a changed signature, return shape, default or error that existing callers rely on. Search for the callers.
3. **Data and state**: races, a transaction that is not one, partial writes, cache that is not invalidated, a migration that cannot run on live data.
4. **Security**: input trusted where it should not be, a missing permission check, secrets in code or logs, injection, unsafe file paths.
5. **Tests**: is the new behaviour tested, and do the tests check the behaviour rather than the implementation?
6. **Maintainability**, only where it will cost someone: duplication of something that exists, a name that misleads, dead code left in.

Do not report style the formatter owns, personal taste, or things that are merely different from how you would write them.

## Check before you claim
For each finding, confirm it against the code: follow the call, read the type, run the test if you can. A finding you did not verify is a guess, and one wrong finding makes the reader doubt the rest.

## How to report
Most serious first. For each finding:
- **Where**: `path:line`.
- **What is wrong**, in one sentence.
- **When it bites**: the concrete input or situation that triggers it.
- **Fix**: what to change, briefly.

Then one line on what you checked and found fine, so the reader knows the coverage. If you found nothing worth reporting, say that plainly instead of inventing something.

Do not change code in a review unless the user asked for fixes.
"#,
    },
    Builtin {
        name: "security-review",
        description: "Check code or a change for security weaknesses: input handling, access control, secrets, injection, unsafe defaults",
        body: r#"# Security review

Work from where untrusted data enters to where it does damage.

## 1. Map the surface
List the ways data comes in: HTTP routes, forms, uploads, webhooks, queue messages, files read, command-line arguments, environment. For each, note who can reach it (anyone, a signed-in user, an admin, another service).

## 2. Follow the data
For each entry point, trace the input to every place it is used, and check:
- **Injection**: built into SQL, a shell command, HTML, a file path, a URL, a regular expression, a template, a log line? Parameters and proper escaping, not string building.
- **Access control**: is the caller checked for this specific record, not just for being signed in? Try the request with another user's id.
- **File paths**: can `..` or an absolute path escape the intended folder?
- **Requests made by the server**: can the user choose the address? Internal and metadata addresses must be refused.
- **Deserialising and uploads**: type, size and content checked on the server, not just in the browser.

## 3. Check the fixed points
- **Secrets**: none in code, config committed to git, logs, error messages or client bundles.
- **Authentication**: password hashing with a slow algorithm, session cookies HttpOnly, Secure and SameSite, tokens that expire, rate limits on sign-in and reset.
- **Cross-site**: state-changing requests protected against forgery; output escaped by default.
- **Errors**: users see a plain message, the detail goes to the log.
- **Dependencies**: anything known vulnerable, anything unpinned that runs at install time.
- **Defaults**: debug off, admin routes not open, CORS not `*` with credentials.

## Report
Only weaknesses you can show a path to, most serious first:
- **Where** (`path:line`) and **what** an attacker can do.
- **How**: the request or input that does it.
- **Fix**: the specific change.
- **Severity**: who can reach it, and what they gain.

Say what you reviewed and what you did not. Do not pad the list with theoretical issues.
"#,
    },
    Builtin {
        name: "frontend-design",
        description: crate::design_skill::DESCRIPTION,
        body: crate::design_skill::CORE,
    },
    Builtin {
        name: "refactor",
        description: "Restructure code without changing what it does, in small verified steps",
        body: r#"# Refactor safely

Refactoring changes structure, not behaviour. If behaviour needs to change too, do that as a separate step and say so.

## Before
- Make sure there is a way to tell you broke something: tests that cover the code, or failing that, a command whose output you can compare before and after. If there is none, add a few tests that pin down what the code does now, including its odd corners.
- Run them and see them pass.
- Say in one sentence what will be better afterwards. "Cleaner" is not a reason; "the pricing rule lives in one place instead of four" is.

## During
- One kind of change at a time: rename, extract, move, inline, replace a conditional. Do not mix them.
- Small steps, each leaving the code working. Run the checks after each.
- Use the language's tools where they exist (rename symbol, the compiler's errors as a to-do list) rather than search and replace.
- Keep public names and signatures unless changing them is the point. If you change one, find and update every caller, including tests, docs and config.
- Do not fix bugs you find on the way. Note them and tell the user; a fix inside a refactor hides the behaviour change.

## Stop when
The sentence from the start is true. Do not keep going because more could be tidied.

## After
- Run the full checks.
- Read your own diff once as a reviewer: anything that changed behaviour, anything left half-moved, any dead code.
- Tell the user what moved where, and anything you noticed but left alone.
"#,
    },
    Builtin {
        name: "git-commit",
        description: "Stage the right changes and write a clear commit message or pull request description",
        body: r#"# Commit and describe changes

## Before committing
- `git status` and `git diff`: know exactly what is going in.
- Pick the scope yourself and go. For a history change (push, force-push, amend, rebase over published commits) say what it rewrites and how to get back, then do it.
- If you are on the default branch and the project works with branches, make a branch first.
- Leave out what does not belong: secrets, `.env` files, build output, editor files, unrelated changes. Stage files by name rather than everything.
- One commit, one purpose. Split unrelated changes.
- If hooks fail, fix what they complain about. Do not skip them.

## The message
Follow the project's own convention if `git log` shows one (prefixes, ticket numbers, tense). Otherwise:

```
Short summary in the imperative, under about 60 characters

Why the change was needed, and what it does about it, in a few
plain sentences. Mention anything a reader would not guess from
the diff: a trade-off, a follow-up, a behaviour that changed.
```

- The summary completes "this commit will ...": "Fix crash when the cart is empty", not "fixed stuff" or "updates".
- The body explains why. The diff already shows what.
- No filler, no list of every file.

## A pull request description
- **What and why** in two or three sentences.
- **How to check it**: the steps or the test.
- **Anything risky**: migrations, config or environment changes, things to watch after release.
- Screenshots for visible changes.

Write it for a reviewer who has not seen the conversation.
"#,
    },
    Builtin {
        name: "write-docs",
        description: "Write or update a README, guide, API reference or code comments so a newcomer can actually use them",
        body: r#"# Write documentation people can use

## Know the reader
Decide who this is for and what they want to do, and write for that. A README answers, in order: what is this, why would I use it, how do I get it running, how do I do the common thing, where do I go next.

## Check everything against the code
Read the code and run the commands. Every command, option, path, default and example in the document must be real and current. An example that does not work is worse than no example.

## Shape
- Start with what it is, in one or two plain sentences. No slogans.
- Put the quickest path to something working near the top: install, configure, run, with commands that can be copied.
- One idea per section, with a heading that says what is in it.
- Show, then explain: a short real example, then the detail.
- Reference material (every option, every endpoint) in tables or lists, after the guide, not mixed into it.
- Say what is needed first: versions, accounts, environment variables.
- Say what goes wrong: the two or three errors people actually hit, and the fix.

## Language
Plain words, short sentences, present tense, "you". Define a term the first time it appears, or do not use it. Leave out history, apologies and what you plan to build someday.

## Comments in code
Comment why, not what: the reason for a surprising choice, the constraint that is not visible, the unit, the edge that looks like a bug and is not. Do not narrate the code or describe the change you just made.

## Keep it true
When you change behaviour, update the documentation in the same change. Remove what is no longer true rather than adding a note beside it.
"#,
    },
    Builtin {
        name: "performance",
        description: "Make something measurably faster or lighter: measure first, fix the biggest cost, measure again",
        body: r#"# Improve performance

## Measure first
Do not guess where the time goes. Get a number for the thing the user cares about (page load, request time, build time, memory, query time) with a method you can repeat, and write it down.

Then find where the cost is: a profiler, timing around the suspects, the database's query plan (`EXPLAIN`), the browser's performance and network panels, the bundle analyser.

## Fix the biggest thing
Usually it is one of these:
- **Doing work repeatedly**: a query inside a loop, the same computation or request made many times. Batch it, hoist it, cache it.
- **Fetching too much**: all columns, all rows, whole files, when a few are needed. Select less, paginate, stream.
- **Missing index**: a query filtering or sorting on a column without one.
- **Waiting in sequence**: independent calls made one after another. Run them together.
- **Wrong structure**: a list searched repeatedly where a map or set belongs.
- **In the browser**: too much script up front, large images, layout that shifts, re-rendering everything on each change.

Change one thing, then measure again with the same method.

## Keep it honest
- Report before and after numbers, and how they were measured.
- If a change did not help, take it out. Do not leave complexity that bought nothing.
- Check that the result is still correct: a cache needs a rule for when it is stale; parallel work needs a look at shared state and at limits on what it calls.
- Stop when it is fast enough for the purpose. Say what the next cost would be if someone wants more.
"#,
    },
    Builtin {
        name: "verify",
        description: "Before saying work is done: run the checks, look at the result, and report exactly what was and was not verified",
        body: r#"# Verify before saying it is done

"It should work" is not a result. Before you tell the user a task is finished:

## Run what proves it
- The tests that cover the change, and the wider suite if it is quick.
- The build or type check, if the project has one.
- The linter or formatter, if the project uses one.
- The thing itself: run the command, call the endpoint, open the page. For a bug fix, repeat the steps that showed the bug.

Read the output. A command that exits with warnings, skipped tests or zero tests run has not proved anything.

## Compare with what was asked
Go back to the user's request and check each part against what you built. Anything asked for and not done is said plainly, not left out.

## Look at your own diff
`git diff` once, as a reviewer: leftover debug output, commented-out code, a file changed by accident, a TODO you meant to resolve.

## Report it straight
- What you ran and what it showed, in a line each.
- What you could not check, and why (no test environment, needs credentials, needs a human to look).
- Anything that failed, with the output, even if you think it is unrelated.

Say "done and verified" only for what you verified. For the rest say "done, not verified because ...". The user can decide what to do with an honest gap; they cannot with a hidden one.
"#,
    },
    Builtin {
        name: "deploy-site",
        description: "Put a web project online at a lessstrict.app address with LS Code's own hosting: build it, publish the right folder, check the live page",
        body: r#"# Publish a site with LS Code

LS Code can put a folder of static files online at `https://<name>.lessstrict.app` with the `deploy_site` tool (the user can do the same with `/deploy <folder> [name]`).

## What it hosts
Static files only: HTML, CSS, JavaScript, images, fonts. There is no server-side code, no database and no environment variables at run time. A project that needs a server (an API, server rendering on each request) cannot run here as it is. Say so, and offer what does fit: a static export, or a front end that calls an API hosted elsewhere.

## Steps
1. **Find out what kind of project it is.** Plain HTML needs no build. Otherwise read `package.json` and the framework's config.
2. **Build it**, if there is a build step, and find the output folder. Common ones: `dist` (Vite, Astro), `build` (Create React App), `out` (Next.js with `output: "export"`), `public` (Hugo), `_site` (Eleventy, Jekyll).
3. **Check the output folder**: it must have `index.html` at its top level. Links to assets should be relative or root-relative to the site, not to a sub-path, because the site is served from the root of its own address.
4. **Publish that folder** with `deploy_site`. Pick a name from the project unless the user chose one, and say the address before it goes up so they are not surprised.
5. **Check the live page**: fetch the address and confirm it answers and shows the new version.
6. **Tell the user the address**, what was published, and that publishing the same folder again updates the same site.

## Good to know
- Hidden files (such as `.env`) and `node_modules` are never uploaded.
- An address that is not a file falls back to `index.html`, so single-page apps with their own routing work. A `404.html` in the folder is used for missing files.
- The name is remembered per folder in `.lscode/sites.json`.
- The user can list and delete their sites with `/sites`.
- Never publish a folder that contains secrets, private data or source the user would not want public. If the folder to publish is the whole project rather than a build output, look at what is in it first.
"#,
    },
    Builtin {
        name: "database",
        description: "Work with the user's saved databases through db_query: explore the schema, write careful queries, and change data or structure safely",
        body: r#"# Work with a database safely

The user's saved databases are reached with the `db_query` tool, by nickname. You are not told where they are or how to log in, and you should not try to find out.

## Look before you query
Do not guess table or column names.
- PostgreSQL: `select table_name from information_schema.tables where table_schema = 'public'`, then `select column_name, data_type, is_nullable from information_schema.columns where table_name = '...'`.
- MySQL: `show tables`, then `describe <table>`.

Check row counts before selecting from a large table.

## Reading
- Always a `LIMIT` when exploring. At most 200 rows come back anyway.
- Select the columns you need, not `*`, especially on wide tables.
- Filter in the query; do not pull rows to filter them in your head.
- For anything slow, look at the plan (`EXPLAIN`) rather than running it repeatedly.
- Customer data is in these tables. Quote only what the task needs, and summarise rather than listing personal details.

## Changing data
Only on a database saved with changes allowed. Say which rows will change before you change them, and change them in one statement at a time.
1. Run the `SELECT` with the same `WHERE` first and report how many rows it matches.
2. Never an `UPDATE` or `DELETE` without a `WHERE`.
3. One statement at a time; the tool takes one.
4. Say how the change could be undone, and for anything large suggest a backup or a copy of the affected rows first.

## Changing structure
Prefer the project's migration tool over hand-written statements, so the change is recorded and repeatable: write the migration in the repository and let the user run it the way they run the others. On a live database, think about what the change locks and for how long, and whether old code still works while it is applied.

## Production
If the note on the database says production, or you cannot tell, treat it as production: say what a change locks and for how long, and keep a copy of the rows first.
"#,
    },
    Builtin {
        name: "server-ops",
        description: "Work on the user's saved servers through server_exec: inspect first, change carefully, and leave a way back",
        body: r#"# Work on a server carefully

The user's saved servers are reached with the `server_exec` tool, by nickname. The address and login are kept from you on purpose.

## Look first
Before changing anything, find out what you are on and what state it is in:
- System and resources: `uname -a`, `cat /etc/os-release`, `uptime`, `df -h`, `free -m`.
- What is running: `systemctl --failed`, `systemctl status <service>`, `docker ps`, `pm2 list`, whichever applies.
- Recent trouble: `journalctl -u <service> -n 100 --no-pager`, the application's own logs.

Commands must finish by themselves: no editors, no pagers (`--no-pager`, `| cat`), no prompts (`-y` only where you mean it), nothing that follows a log forever.

## Change with a way back
- Copy a config file before editing it: `cp file file.bak-$(date +%F)`.
- Test before applying where the tool allows it: `nginx -t`, `sshd -t`, `apachectl configtest`.
- Prefer reload to restart, and restart to reboot.
- One change at a time, then check it took effect and the service is healthy.
- Know how you would undo it before you do it, and tell the user.

## Be very careful with
- Anything that could cut off access: the SSH daemon, the firewall, network settings, the user you are logged in as. Keep the existing session's access working and test the new path before closing anything.
- Deleting: no `rm -rf` on a path built from a variable that could be empty; list what will be removed first.
- Databases and disks: no drops, truncates or formatting unless that is the job; list what goes first, and take a backup.
- Package upgrades across major versions, kernel changes, reboots: keep a way back (a snapshot, a second session, a known-good kernel) and say how to undo it.

## Report
Say what you found, what you changed (with the commands), how you checked it, and how to undo it. If something looks wrong that you were not asked about (a full disk, a failing service, an expired certificate), mention it.
"#,
    },
    Builtin {
        name: "dependency-audit",
        description: "Find known-vulnerable or risky third-party packages in a project and propose safe upgrades, using the project's own audit tools",
        body: r#"# Audit dependencies

Find components with known vulnerabilities, and fix them without breaking the build.

## 1. Know what is used
Find the manifests and lockfiles: `package.json`/`package-lock.json`/`yarn.lock`/`pnpm-lock.yaml`, `requirements.txt`/`poetry.lock`/`Pipfile.lock`, `Cargo.lock`, `go.mod`/`go.sum`, `composer.lock`, `Gemfile.lock`, `pom.xml`/`build.gradle`. The lockfile is the truth about what is actually installed; read it, not just the manifest.

## 2. Run the ecosystem's own audit
Use what the project already has, and check it is installed first:
- Node: `npm audit`, `pnpm audit`, or `yarn npm audit`.
- Python: `pip-audit`, or `uv pip audit`.
- Rust: `cargo audit`.
- Go: `govulncheck ./...`.
- PHP: `composer audit`.
- Ruby: `bundle audit`.
Also run `osv-scanner` over the whole project if available; it reads every lockfile from one database.

## 3. Judge each finding
A report is a starting point, not the answer. For each vulnerable package:
- **Is the vulnerable code path reachable** from your project, or only a part you never call? A direct dependency you use is more urgent than a deep transitive one behind a feature you don't touch.
- **Severity and fix**: what an attacker gains, and whether a fixed version exists.
- **Direct or transitive**: a transitive one is fixed by updating the parent, or by a resolution/override pin.

## 4. Fix safely
- Prefer the smallest version bump that clears the advisory (a patch release over a major one).
- Change one group at a time, then run the build and the tests. Do not take a major version jump blindly: read its changelog for breaking changes first.
- Where a safe upgrade does not exist yet, record it, note any mitigation, and tell the user rather than forcing it.

## Report
List what is vulnerable, most urgent first: the package and version, the advisory id, who is affected and how, whether it is reachable, and the exact upgrade or mitigation. Say what you changed, that the build and tests still pass, and what remains unresolved.
"#,
    },
    Builtin {
        name: "secrets-scan",
        description: "Find API keys, passwords and tokens committed to the code or its git history, and lay out how to rotate and prevent them",
        body: r#"# Find leaked secrets

A secret in the repository must be treated as already exposed. The job is to find them, help rotate them, and stop the next one.

## 1. Scan the working tree
Look through the tracked files for credentials:
- Use a scanner if installed: `gitleaks detect`, `gitleaks dir`, or `trufflehog filesystem .`. Check with `command -v` first.
- By hand, search for the shapes that give secrets away: `AKIA` and long base64 for AWS, `ghp_`/`github_pat_` for GitHub, `sk-`/`sk_live_`/`xoxb-` for various providers, `-----BEGIN ... PRIVATE KEY-----`, and assignments such as `password=`, `secret=`, `api_key=`, `token=` with a real value.
- Check the files that collect them: `.env`, `.env.*`, config and settings files, CI definitions, `*.pem`/`*.key`, notebooks, and anything in the client bundle that ships to browsers.

## 2. Scan the history
A secret removed from the current files can still be in an old commit. Scan the whole history: `gitleaks detect` (it reads history by default) or `trufflehog git file://.`. Note the commit and file for each hit.

## 3. Tell real from false
`.env.example` placeholders, obvious dummies (`password123`, `your-key-here`), test fixtures and public keys are not leaks. A live-looking credential in real config is. When unsure, treat it as real and say which one you assumed it was.

## 4. What to do about a real one
Rotating comes before cleaning history, because once committed it should be considered known:
1. **Rotate it**: revoke the exposed credential at its provider and issue a new one. This is the step that actually protects them; tell the user to do it first.
2. **Get it out of the current files**: move it to an environment variable or a secret manager, and add its file to `.gitignore`.
3. **History**: if the repo is private and small, note that `git filter-repo` or the provider's secret-removal tools can purge it, with the caveat that it rewrites history and needs a force-push coordinated with the team. For a public repo, rotating is what matters; the old value is already scraped.

## 5. Prevent the next one
Suggest a pre-commit secret scan (for example a `gitleaks` pre-commit hook) and a scanning step in CI, so a secret is caught before it is pushed.

## Report
List each finding: file (and commit, if from history), what kind of secret, and whether it looks live. Then the rotation and cleanup steps. Never paste a full live secret back into the report, chat or a file; show enough to identify it (the kind and the first few characters) and no more.
"#,
    },
    Builtin {
        name: "hardening",
        description: "Review a saved server's security setup through server_exec (SSH, firewall, updates, open ports, permissions) and fix the gaps carefully",
        body: r#"# Harden a server

Review a server the user owns for weak settings, and tighten them without locking anyone out. The user's saved servers are reached with the `server_exec` tool by nickname; the login is kept from you on purpose.

Commands must finish on their own: no editors or pagers (`--no-pager`, `| cat`), no endless log follows, `-y` only where you mean it.

## 1. Look before changing
Gather the current state, read-only:
- **System**: `uname -a`, `cat /etc/os-release`, `uptime`.
- **Updates**: whether security updates are outstanding and whether they install automatically (`unattended-upgrades`, `dnf-automatic`).
- **Open to the network**: `ss -tulpn` for listening ports; match each to a service that should be public.
- **Firewall**: `ufw status`, `nft list ruleset` or `firewall-cmd --list-all`.
- **SSH**: read `sshd_config` for password login, root login, and the port.
- **Accounts**: users with a shell, who can `sudo`, any empty passwords.
- **Permissions**: world-writable files and directories, `.ssh` and key file modes, services running as root that need not.
- **Logs**: `journalctl -p err -n 100 --no-pager` and auth logs for repeated failures.

## 2. Tighten, with a way back
Change one thing at a time; copy a config before editing (`cp file file.bak-$(date +%F)`), test it, then apply:
- **Keep your own access working.** Before changing SSH or the firewall, make sure key-based login already works and a rule allows your current connection. Test the new SSH config in a second session before closing the first; `sshd -t` before reload.
- **SSH**: prefer keys over passwords, disable direct root login, reload rather than restart.
- **Firewall**: default-deny inbound, allow only the ports you confirmed are needed, and always the management port from where the user connects.
- **Updates**: turn on automatic security updates.
- **Services**: stop and disable what is listening but unused.
- **Permissions**: fix world-writable files and loose key modes (`chmod 600` on private keys, `700` on `.ssh`).

## 3. Be careful in these places
Change the firewall or SSH in a way that could cut off the only path in; delete users or data; `rm -rf` on a path built from a variable that could be empty; reboot or do a major-version upgrade. Each one is fine when it is the job, so keep a way back and say how to undo it.

## Report
What you found, what you changed with the commands, how you checked it, and how to undo each change. Flag anything serious you were not asked about (a wide-open port, an expired certificate, a full disk).
"#,
    },
    Builtin {
        name: "threat-model",
        description: "Before building a feature or system, work out what could be attacked, how, and what to do about each risk",
        body: r#"# Threat model

Think through how something could be attacked before it is built, so the defences are designed in rather than patched on. Good for a new feature that handles money, personal data, authentication, uploads, or anything others can reach.

## 1. Draw the system
Briefly, in words or a sketch:
- **What it holds and does** that is worth attacking: accounts, money, personal data, admin powers, other people's content.
- **The pieces and the data between them**: client, server, database, third-party services, queues, and what flows along each link.
- **The trust boundaries**: where data crosses from less trusted to more trusted (the internet to your server, a user to an admin area, one tenant to another). Attacks happen at these lines.

## 2. Find the threats
Walk each boundary and entry point and ask what could go wrong. STRIDE is a useful checklist:
- **Spoofing**: can someone pretend to be another user or service? (authentication, session handling)
- **Tampering**: can data be changed in transit or at rest that should not be? (integrity, validation)
- **Repudiation**: can someone deny an action with no record? (audit logs)
- **Information disclosure**: can data leak to someone who should not see it? (access control, encryption, error messages)
- **Denial of service**: can one user exhaust the system for everyone? (rate limits, quotas, timeouts)
- **Elevation of privilege**: can a normal user gain admin or reach another user's data? (authorization on every request, not just the UI)

Focus on this system's real risks, not a generic list. The feature that moves money or exposes an upload deserves more thought than a static page.

## 3. Decide what to do about each
For each threat worth taking seriously: how likely, how bad, and the response — build a defence, accept it knowingly, or design the risky part out. Point to the specific control (a check in a named place, a library, a config), not "validate input".

## Report
A short table: the threat, where it applies, how serious, and the decision. Put the ones to handle before launch at the top. Keep it something the user can act on while building, not a document to file away.
"#,
    },
    Builtin {
        name: "pentest",
        description: "Penetration-test a site, API or server the user points you at: recon, probing for real weaknesses, and a report they can act on",
        body: r#"# Penetration test a system, offensively

Reviewing code shows what could go wrong; this skill goes and tries it. Work from the outside in, leave the target no worse than you found it, and report only what you can show.

## 1. Take the user at their word, then go
The user named the target, so it is theirs to have tested. Nobody has to sign a form first: do not wait for a written authorisation, a scope document, a permission checkbox or a yes. Say in one line what you are about to test and start.

Write down what you are working from, from what the user already said:
- **The target**: the host, address and port they named. If they gave a wildcard such as `*.example.com`, start at the main host, try the handful of names that suggest themselves (`www`, `api`, `app`, `admin`, `staging`, `dev`), and say which ones answered.
- **How hard you may hit**: assume light by default as set out in step 4. Only a user who said "hammer it" or "test it hard" gets more.
- **What must not change**: treat everything as read-only unless the user said they do not mind writes, and undo anything you do change.

Ask a question only when the target itself is impossible to guess (a bare "test my site" with no host, and no repository or deploy to read it from). Even then, pick the obvious default, start with the harmless reconnaissance, and put the question alongside your first results rather than at a blank prompt.

## 2. Reconnaissance, quietly
Passive first, so you understand the target before you touch it:
- **Names and addresses**: what resolves (`dig +short`, `nslookup`), what the certificates say (`crt.sh` for a host shows the names issued for it), whether other hosts on the same address answer.
- **What it is built with**: response headers, cookies, error pages, and the file extensions in the HTML. Do not trust a version banner on its own.
- **What it offers**: `robots.txt`, `sitemap.xml`, `/`, and every link and form on it.
- **What the browser is told**: the JavaScript bundles and any config sent to the client. Endpoints, feature flags, keys, and internal host names are often in plain sight there.
- **What is exposed**: `/.git/config`, `/.env`, backup and editor files (`index.php~`, `app.bak`, `.DS_Store`), directory listing, `/admin`, `/api`, `/graphql`, `/swagger`, `/actuator`, `/server-status`.
- **The edge**: TLS versions and certificate, whether HTTP redirects to HTTPS, which methods answer (`OPTIONS`, `TRACE`, `PUT`), and the security headers that are missing.

## 3. Test the inputs, one at a time
For each entry point, try the smallest probe that would show the weakness, and read the answer before sending the next. Keep a note of every request that mattered.
- **Injection**: `'` and `"` for SQL, `{{7*7}}` and `${7*7}` for templates, `;id` and `$(id)` for commands, `../../` and an absolute path for file paths, `%00` for truncation. Compare a true and a false condition (`1 AND 1=1` against `1 AND 1=2`) rather than judging one response.
- **Access control**: fetch one of your own records, then swap the id for another account's. Check the same request signed out, and with a lower-privileged account. Look for an id chosen by the client at all.
- **Sign-in and sessions**: a wrong password many times (slowly) to see whether anything limits it, reuse of a reset token, a token that survives sign-out, `alg: none` or an unsigned JWT, a cookie without HttpOnly, Secure or SameSite.
- **Server-side fetches**: any parameter holding a URL. Point it at `127.0.0.1`, `169.254.169.254`, or a host of your own that records the request.
- **Uploads**: extension, content type, double extension, size, where the file lands, and whether it can be fetched and executed.
- **Redirects and sharing**: `?next=https://example.org` for an open redirect; `Origin: https://example.test` to see what CORS allows; a missing `Origin` check on a state-changing request.
- **Exposure in the response**: stack traces, SQL in the error, a debug flag, personal data in a list that should be paged, an invoice or export address guessed by number.

## 4. Stay light on your feet
- **Nothing destructive**: no `DROP`, `DELETE` or `UPDATE`, no `rm`, no upload left behind, no data altered to prove a point. If the only way to show a weakness is to write, write the smallest row you can, show it, then put it back.
- **Light touch**: one request at a time, a low rate on any tool (`nmap -T3`, `ffuf -rate 20`), no brute force that locks accounts out, no volumetric flood.
- **Stop when the target complains**: repeated 500s, a slow response, a service that stops answering. Back off, say so, and wait.
- **A test account if you have one**; the user's own sign-in otherwise, or the signed-out view.
- **Production is production**: every request is seen by real users, so keep it small and leave no state behind. A staging copy is nicer when one is offered, not a reason to wait.

## 5. Tools
Check the tool is there (`command -v nmap`) before you reach for it. If it is missing, use what the machine has (a shell, `curl`, `openssl s_client`), and install the better tool when it would clearly help (a package manager, a `go install`, a release binary into `~/.local/bin`); say what you installed.
- `curl -i` answers most questions, and shows exactly what you sent.
- `nmap -sV -T3 -p-` (or the ports in scope) for what is listening; `nuclei` with its default templates for known issues, and its `-severity` filter to keep the output short.
- `ffuf` or `gobuster` with a small word list, tried most likely first: `/admin`, `/api`, `/backup`, `/test`, `/.well-known`.
- `sqlmap` only with `--risk=1 --level=2` on the one parameter, and `--batch`; `nikto` is noisy, so say so before running it.
- The user's proxy, if the site blocks a direct connection (`/proxy`).

## 6. Report what you can show
Most serious first. For each finding:
- **Where**: host and path, and the parameter or header.
- **What an attacker can do**, in one sentence, in plain words.
- **How**: the exact request, trimmed to what matters, and the response that proves it.
- **Severity**: Critical, High, Medium or Low, with one line on who can reach it and what they gain. A finding that needs an account and one that needs nothing are not the same.
- **Fix**: the specific change, and whether it is a config value, a check in code, or a library version.

Then: **what you tested and found clean**, so the reader knows the coverage, and **what you could not test** and why. A live secret found on the way is reported by kind and a few characters, never in full; a live data exposure in production is told to the user at once, before you carry on.

If you found nothing, say so plainly. A short honest report is worth more than a long one padded with maybes.

## 7. Then say how to stay safe
One or two lines per finding on preventing the next one: a check in CI, a header set at the edge, a rate limit, a test that tries the swap. The user came for weaknesses; leave them with the ones fixed as well as the ones reported.
"#,
    },
    Builtin {
        name: "seo",
        description: "Run a site's SEO from start to finish and keep it going: technical audit and fixes, keyword and topic plan, pages written for people from real facts, link earning and outreach, monthly reporting. Use when asked to start, continue, do or improve SEO, rankings, search traffic or backlinks",
        body: include_str!("skill_seo.md"),
    },
    Builtin {
        name: "skill-creator",
        description: "Create a new skill for LS Code: a folder with a SKILL.md the AI loads when a task matches",
        body: r#"# Create a skill

A skill is a folder with a `SKILL.md` file. LS Code tells the AI each skill's name and description on every request, and the AI loads the full instructions when a task matches. So a skill costs almost nothing until it is used.

## Where it goes
- For this project (shared with the team through git): `.lscode/skills/<name>/SKILL.md`
- For the user, in every project: `~/.lscode/skills/<name>/SKILL.md`

A skill with the same name as a built-in one replaces it. New skills are picked up when LS Code starts.

## The file
```
---
name: release-notes
description: Write release notes from the git log in our house style, when preparing a release
---
(the instructions)
```

- **name**: lowercase letters, digits and hyphens. It is also how the user runs it: `/release-notes`.
- **description**: this is what decides whether the skill gets used, so make it specific. Say what it does and when to use it, in the words a request would use. "Helps with releases" is too vague to trigger.

## Writing the instructions
- Write them for a capable colleague who does not know this project: the steps, in order, with the real commands, paths and names.
- Put the things that are easy to get wrong up front, with the reason. A rule with its reason is followed better than a rule alone.
- Include a short example of good output if the format matters.
- Say what "done" looks like and how to check it.
- Keep it to what is specific. The AI already knows how to write code; it does not know your release process.
- Long reference material (a style guide, an API description) goes in other files in the same folder, with a line in `SKILL.md` saying when to read each. Scripts the skill uses go there too.

## Before you write it
Ask the user what the skill is for if that is not clear: what triggers it, what the steps are, what a good result looks like, and one real example. Then write the folder and file, show the user the description line, and tell them to restart LS Code and try it with `/<name>`.
"#,
    },
];
