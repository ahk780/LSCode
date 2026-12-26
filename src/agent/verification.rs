//! One ledger for native, delegated and automatic checks. Selection is part of
//! the command. A successful filtered run never covers an entire package.
use super::*;
use std::path::Path;

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
pub struct Proof {
    pub id: String,
    pub revision: u64,
    pub cwd: String,
    pub command: String,
    pub files: Vec<String>,
    pub status: String,
    pub detail: String,
    pub inputs: String,
    pub previous: Option<u64>,
    #[serde(default)]
    pub changed: Vec<String>,
}

impl Proof {
    /// Terminal result shared by the CLI, event metrics and waiting SDK clients.
    /// Completion alone gives no credit, nor can passes from different revisions combine.
    pub fn verified(status: &str, rows: &[Self]) -> bool {
        status == "done"
            && rows.first().is_some_and(|first| {
                rows.iter()
                    .all(|r| r.status == "passed" && r.revision == first.revision)
            })
    }
}

#[derive(Default)]
pub(super) struct Checks {
    revision: u64,
    files: Vec<PathBuf>,
    rows: Vec<Proof>,
    required: Vec<(PathBuf, String, String)>,
    initial: HashMap<PathBuf, String>,
    last_pass: HashMap<(String, String), HashMap<PathBuf, String>>,
    /// The words a check was last run with in this task, by folder and name: the spelling the
    /// user's rules let through, which is the one to use when the check is run again.
    said: HashMap<(String, String), String>,
}

/// The name a check goes by in the ledger.
///
/// A run of a project's whole test suite has one name, however it is spelled:
/// `python -B -m unittest -q` is `python -m unittest discover`. Only the exact words of the check
/// LS Code would have run itself used to count. A task that allowed one test command, which the
/// model ran after its edit and which passed, still ended "failed": LS Code then wanted its own
/// spelling of the same tests, nobody had allowed that one, and the check was "blocked".
///
/// A run that leaves something out (a file, a test name, a filter, one package) keeps its own
/// words as its name, as before: it never stands for the whole suite.
fn key(cmd: &str) -> String {
    let cmd = cmd.trim();
    whole_suite(cmd).map(str::to_string).unwrap_or_else(|| cmd.to_string())
}

/// The name shared by the spellings of a whole, unfiltered run of a test suite. None for anything else.
fn whole_suite(cmd: &str) -> Option<&'static str> {
    // One plain command: nothing joined on, piped, redirected or substituted.
    if cmd.contains(['&', ';', '|', '>', '<', '`', '$', '\n', '\r', '(', ')', '%']) {
        return None;
    }
    let words: Vec<&str> = cmd.split_whitespace().map(|w| w.trim_matches(['"', '\''])).collect();
    let (first, rest) = words.split_first()?;
    let exe = normalize_exec_basename(first);
    // `(flag, value)` pairs and single switches that change how a run is shown or paced, never what runs.
    let only = |args: &[&str], single: &[&str], with_value: &[&str], prefixed: &[&str]| -> bool {
        let mut i = 0;
        while i < args.len() {
            let a = args[i];
            if single.contains(&a) || prefixed.iter().any(|p| a.strip_prefix(p).is_some_and(|v| !v.is_empty())) {
                i += 1;
            } else if with_value.contains(&a) && args.get(i + 1).is_some_and(|v| !v.starts_with('-')) {
                i += 2;
            } else {
                return false;
            }
        }
        true
    };
    const PYTEST_SINGLE: [&str; 19] = ["-q", "-qq", "-v", "-vv", "-x", "--exitfirst", "-s", "-l", "--showlocals", "-ra", "-rA", "-rf", "-rs", "--no-header", "--no-summary", "--disable-warnings", "--disable-pytest-warnings", "--strict-markers", "--strict-config"];
    const PYTEST_PREFIXED: [&str; 5] = ["--tb=", "--color=", "--maxfail=", "--durations=", "--capture="];
    let pytest = |args: &[&str]| only(args, &PYTEST_SINGLE, &["--tb", "--color", "--maxfail", "--durations", "--capture"], &PYTEST_PREFIXED);
    match exe.as_str() {
        "npm" => matches!(rest, ["test"] | ["t"] | ["run", "test"] | ["run-script", "test"]).then_some("npm test"),
        "pnpm" => matches!(rest, ["test"] | ["t"] | ["run", "test"]).then_some("pnpm test"),
        "yarn" => matches!(rest, ["test"] | ["run", "test"]).then_some("yarn test"),
        "bun" => matches!(rest, ["test"] | ["run", "test"]).then_some("bun run test"),
        "mvn" | "mvnw" => matches!(
            rest,
            ["test"]
                | ["-q", "test"]
                | ["test", "-q"]
                | ["--quiet", "test"]
                | ["-B", "test"]
                | ["test", "-B"]
                | ["--batch-mode", "test"]
                | ["-B", "-q", "test"]
                | ["-q", "-B", "test"]
                | ["--batch-mode", "-q", "test"]
        )
        .then_some("mvn -B test"),
        "gradle" | "gradlew" => (rest.first() == Some(&"test")
            && only(&rest[1..], &["-q", "--quiet", "--info", "--no-daemon", "--rerun-tasks"], &["--console"], &["--console="]))
        .then_some("gradle test"),
        "deno" => (rest.first() == Some(&"test")
            && only(
                &rest[1..],
                &["-q", "--quiet", "-A", "--allow-all", "--allow-read", "--allow-write", "--allow-env", "--allow-net", "--allow-run", "--no-check"],
                &[],
                &["--allow-"],
            ))
        .then_some("deno test"),
        "uv" => (rest.len() >= 2 && rest[0] == "run" && rest[1] == "pytest" && pytest(&rest[2..])).then_some("pytest"),
        "tsc" => matches!(rest, ["--noEmit"] | ["--noEmit", "--pretty", "false"]).then_some("tsc --noEmit"),
        "npx" => matches!(rest, ["tsc", "--noEmit"] | ["--no-install", "tsc", "--noEmit"]).then_some("tsc --noEmit"),
        "dotnet" => (rest.first() == Some(&"test") && only(&rest[1..], &["--nologo"], &["-v", "--verbosity"], &["--verbosity=", "-v:"])).then_some("dotnet test"),
        "cargo" => {
            if rest.first() == Some(&"check") {
                let flags = &rest[1..];
                if flags.contains(&"--all-targets")
                    && only(
                        flags,
                        &["--all-targets", "--locked", "--offline", "--frozen", "-q", "--quiet", "-v", "--verbose"],
                        &["-j", "--jobs", "--color", "--message-format"],
                        &["--jobs=", "--color=", "--message-format=", "-j"],
                    )
                {
                    return Some("cargo check --all-targets");
                }
                return None;
            }
            if rest.first() != Some(&"test") {
                return None;
            }
            let mut parts = rest[1..].splitn(2, |a| *a == "--");
            let (cargo, harness) = (parts.next().unwrap_or(&[]), parts.next().unwrap_or(&[]));
            (only(cargo, &["--locked", "--offline", "--frozen", "-q", "--quiet", "-v", "--verbose", "--no-fail-fast"], &["-j", "--jobs", "--color"], &["--jobs=", "--color=", "-j"])
                && only(harness, &["--nocapture", "--no-capture", "--show-output", "-q", "--quiet"], &["--test-threads", "--color"], &["--test-threads=", "--color="]))
            .then_some("cargo test")
        }
        "go" => {
            if rest.first() != Some(&"test") {
                return None;
            }
            let (places, flags): (Vec<&str>, Vec<&str>) = rest[1..].iter().partition(|a| !a.starts_with('-'));
            // A value that follows its flag (`-timeout 30s`) is not a place to test.
            let mut values = 0;
            let mut i = 1;
            while i < rest.len() {
                if ["-timeout", "-p", "-parallel"].contains(&rest[i]) && rest.get(i + 1).is_some_and(|v| !v.starts_with('-') && *v != "./...") {
                    values += 1;
                    i += 1;
                }
                i += 1;
            }
            let all = places.iter().filter(|p| **p == "./...").count() == 1 && places.len() == 1 + values;
            (all && flags.iter().all(|f| ["-v", "-race", "-cover", "-failfast", "-count=1", "-timeout", "-p", "-parallel"].contains(f) || ["-timeout=", "-p=", "-parallel="].iter().any(|p| f.starts_with(p)))).then_some("go test ./...")
        }
        "pytest" | "py.test" => pytest(rest).then_some("pytest"),
        _ if exe == "python" || exe == "py" || exe.strip_prefix("python").is_some_and(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || c == '.')) => {
            // The launcher's version (`py -3.12`) and switches that change nothing about which tests
            // run. `-O` is not among them: it takes the `assert`s out.
            let at = rest.iter().position(|a| *a == "-m")?;
            let quiet_switch = |a: &&str| {
                a.strip_prefix('-').is_some_and(|f| !f.is_empty() && (f.chars().all(|c| c.is_ascii_digit() || c == '.') || f.chars().all(|c| matches!(c, 'B' | 'u' | 'E' | 's' | 'I' | 'q'))))
            };
            if !rest[..at].iter().all(quiet_switch) {
                return None;
            }
            match rest.get(at + 1).copied()? {
                "pytest" => pytest(&rest[at + 2..]).then_some("pytest"),
                "unittest" => {
                    let mut args = &rest[at + 2..];
                    let discover = args.first() == Some(&"discover");
                    if discover {
                        args = &args[1..];
                    }
                    let mut i = 0;
                    while i < args.len() {
                        match (args[i], args.get(i + 1).copied()) {
                            ("-q" | "--quiet" | "-v" | "--verbose" | "-b" | "--buffer" | "-f" | "--failfast" | "-c" | "--catch" | "--locals", _) => i += 1,
                            // Saying the default out loud: from here, the usual file names.
                            ("-s" | "--start-directory" | "-t" | "--top-level-directory", Some("." | "./")) if discover => i += 2,
                            ("-p" | "--pattern", Some("test*.py")) if discover => i += 2,
                            _ => return None,
                        }
                    }
                    Some("python -m unittest discover")
                }
                _ => None,
            }
        }
        _ => None,
    }
}

// Some runners (unittest and node:test in particular) exit successfully when
// every case was skipped. Count executed tests, not discovered suites. A
// workspace may also contain an empty target alongside a non-empty target.
fn empty_suite(output: &str) -> bool {
    // A word boundary also occurs inside a package version. The last zero in
    // npm's "> package@1.0.0 test" banner is not a count of executed tests.
    static PASSES: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?im)(?:^|[^\w.@])[1-9]\d* passed\b|\bpass(?:ed)?\s*:?\s+[1-9]\d*\b|^ok\s+\S+\s+(?:[0-9.]+s|\(cached\))").unwrap()
    });
    static ZERO: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?im)(?:^|[^\w.@])0 (?:tests?|passed)\b|\b(?:no tests? (?:ran|found|collected|files|to run)|tests(?: run)?\s*:?\s+0|pass(?:ed)?\s*:?\s+0)\b").unwrap()
    });
    static PY_COUNTS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?im)^\s*Ran (\d+) tests?\b|^\s*OK \(skipped=(\d+)\)").unwrap()
    });
    static SKIPPED: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?im)^\s*(?:=+\s*)?[1-9]\d* skipped(?:\s+in\s+|\s*$)").unwrap()
    });
    static SUREFIRE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?im)\bTests run:\s*(\d+),\s*Failures:\s*0,\s*Errors:\s*0(?:,\s*Skipped:\s*(\d+))?").unwrap()
    });
    if PASSES.is_match(output) {
        return false;
    }
    let mut surefire_seen = false;
    let mut surefire_ran = 0u64;
    let mut surefire_skipped = 0u64;
    for c in SUREFIRE.captures_iter(output) {
        surefire_seen = true;
        let total = c.get(1).and_then(|m| m.as_str().parse::<u64>().ok()).unwrap_or(0);
        let skip = c.get(2).and_then(|m| m.as_str().parse::<u64>().ok()).unwrap_or(0);
        surefire_ran = surefire_ran.saturating_add(total);
        surefire_skipped = surefire_skipped.saturating_add(skip);
    }
    if surefire_seen {
        return surefire_ran <= surefire_skipped;
    }
    let mut ran = 0u64;
    let mut skipped = 0u64;
    for m in PY_COUNTS.captures_iter(output) {
        if let Some(n) = m.get(1) {
            ran = ran.saturating_add(n.as_str().parse::<u64>().unwrap_or(0));
        } else if let Some(n) = m.get(2) {
            skipped = skipped.saturating_add(n.as_str().parse::<u64>().unwrap_or(0));
        }
    }
    ran <= skipped && (skipped != 0 || ZERO.is_match(output) || SKIPPED.is_match(output))
}

/// Whether a check could not run at all because its program is not installed here: the shell
/// cannot find the program (`pytest: command not found`, "'pytest' is not recognized ..."), or
/// Python has no module of the name it was asked to run (`python -m pytest` and "No module named
/// pytest"). Such a run says nothing about the change, so it is not a failed check; no fix of the
/// code could make it pass. A module of the project's own that is missing is still a failure: only
/// the module named after `-m` counts.
fn runner_missing(cmd: &str, output: &str) -> bool {
    // The command itself, after a leading `cd somewhere &&` and any VAR=value settings.
    let cmd = cmd.rsplit("&&").next().unwrap_or(cmd);
    let words: Vec<&str> = cmd.split_whitespace().skip_while(|w| !w.starts_with('-') && w.contains('=')).collect();
    let Some(first) = words.first() else { return false };
    let name = first.trim_matches(['"', '\'', '&', ' ']).rsplit(['/', '\\']).next().unwrap_or("").to_ascii_lowercase();
    let program = name.strip_suffix(".exe").unwrap_or(&name);
    if program.is_empty() {
        return false;
    }
    let said = output.to_ascii_lowercase();
    let unknown = [
        format!("{program}: command not found"),
        format!("{program}: not found"),
        format!("'{program}' is not recognized as an internal or external command"),
        format!("the term '{program}' is not recognized"),
    ];
    if unknown.iter().any(|u| said.contains(u.as_str())) {
        return true;
    }
    if !matches!(program, "python" | "python3" | "py") {
        return false;
    }
    // Windows' stand-in for a Python that is not installed.
    if said.contains("python was not found") {
        return true;
    }
    let Some(module) = words.iter().position(|w| *w == "-m").and_then(|i| words.get(i + 1)) else { return false };
    let top = module.split('.').next().unwrap_or("").to_ascii_lowercase();
    if top.is_empty() {
        return false;
    }
    regex::Regex::new(&format!(r"no module named '?{}'?(?:$|[\s.;,])", regex::escape(&top))).is_ok_and(|re| re.is_match(&said))
}

fn result(ok: bool, blocked: bool, is_test: bool, output: &str) -> &'static str {
    if blocked {
        return "blocked";
    }
    if !ok {
        return "failed";
    }
    // A command launched in the background has not exited yet (and may fail seconds later),
    // so neither a test nor a static check may be marked verified from its launch notice.
    if output.trim_start().starts_with(tools::SHELL_BACKGROUND_PREFIX) {
        return "pending";
    }
    if !is_test {
        return "passed";
    }

    // npm echoes both the package and the command, including any counts in
    // the command's arguments. Neither line is output from the test itself.
    static ECHO: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?m)^> (?:\S+@\S+ [^\n]+|(?:pre|post)?test(?::\S+)?\r?$)(?:\n> [^\n]*)?",
        )
        .unwrap()
    });
    // A wrapper can exit successfully after a node:test or TAP failure.
    // Look for the summary before considering passes or zero executed cases.
    static NODE_FAILURE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?m)^[ \t]*(?:#|ℹ)[ \t]+fail[ \t]+[1-9]\d*[ \t]*\r?$").unwrap()
    });
    let report = ECHO.replace_all(output, "");
    let report = report.trim();
    if report.is_empty() || report == tools::SHELL_NO_OUTPUT {
        "uncovered"
    } else if NODE_FAILURE.is_match(report) {
        "failed"
    } else if empty_suite(report) {
        "empty"
    } else {
        "passed"
    }
}

fn fingerprint(path: &Path) -> String {
    match std::fs::read(path) {
        Ok(bytes) => crate::update::sha256_hex(&bytes),
        Err(err) => format!("{:?}", err.kind()),
    }
}

fn package(root: &Path, p: &Path) -> PathBuf {
    for dir in p.ancestors().skip(1).take_while(|d| d.starts_with(root)) {
        let has_marker = [
            "Cargo.toml",
            "package.json",
            "pyproject.toml",
            "setup.py",
            "conftest.py",
            "go.mod",
            "pytest.ini",
            "pom.xml",
            "build.gradle",
            "build.gradle.kts",
            "gradlew",
            "gradlew.bat",
            "deno.json",
            "deno.jsonc",
            "CMakeLists.txt",
            "Justfile",
            "Makefile",
            "justfile",
            ".lscode/checks.json",
        ]
        .iter()
        .any(|f| dir.join(f).is_file())
            || std::fs::read_dir(dir).ok().into_iter().flatten().flatten().any(|e| {
                let n = e.file_name().to_string_lossy().to_ascii_lowercase();
                n.ends_with(".csproj") || n.ends_with(".sln")
            });
        if has_marker {
            return dir.into();
        }
    }
    root.into()
}

fn no_exec(prompt: &str) -> bool {
    let prompt = prompt.to_lowercase();
    [
        "do not run",
        "don't run",
        "don’t run",
        "no execution",
        "without running",
        "do not execute",
        "don't execute",
        "skip tests",
        "no commands",
    ]
    .iter()
    .any(|s| prompt.contains(s))
}

impl Checks {
    pub(super) fn edited(&mut self, root: &Path, path: PathBuf) {
        if self.files.contains(&path) && self.initial.iter().all(|(p, h)| fingerprint(p) == *h) {
            return;
        }
        self.revision += 1;
        if !self.files.contains(&path) {
            self.files.push(path);
        }
        self.required.clear();
        self.initial.clear();
        for row in &mut self.rows {
            if row.status == "passed" {
                row.previous = Some(row.revision);
                row.status = "stale".into();
            }
        }
        let mut dirs = Vec::new();
        for p in &self.files {
            let dir = package(root, p);
            if !dirs.contains(&dir) {
                dirs.push(dir.clone());
            }
            self.initial.insert(p.clone(), fingerprint(p));
        }
        // Walk declared dependent packages once, including cycles. An invalid
        // declaration must remain visible even if the direct package passed.
        let mut index = 0;
        while index < dirs.len() {
            let dir = dirs[index].clone();
            index += 1;
            let spec = config(&dir);
            let Some(deps) = spec.get("dependents") else {
                continue;
            };
            let Some(list) = deps.as_array() else {
                self.required
                    .push((dir, "Invalid dependents list".into(), "uncovered".into()));
                continue;
            };
            for (slot, value) in list.iter().enumerate() {
                let target = value
                    .as_str()
                    .map(str::trim)
                    .filter(|p| !p.is_empty() && Path::new(p).is_relative())
                    .map(|dep| tools::resolve(root, dep))
                    .filter(|target| {
                        target.starts_with(root) && target.is_dir() && tools::inside(root, target)
                    });
                let Some(target) = target else {
                    self.required.push((
                        dir.clone(),
                        format!(
                            "Missing or invalid dependent #{}: {}",
                            slot + 1,
                            tools::clip(&value.to_string(), 160)
                        ),
                        "uncovered".into(),
                    ));
                    continue;
                };
                if !dirs.contains(&target) {
                    if dirs.len() >= 256 {
                        self.required.push((
                            dir.clone(),
                            "Dependency coverage limit reached".into(),
                            "uncovered".into(),
                        ));
                        break;
                    }
                    dirs.push(target);
                }
            }
        }
        for dir in dirs {
            let plan = detect_verification_plan_single(&dir);
            let spec = config(&dir);
            if dir.join(".lscode/checks.json").is_file() && !spec.is_object() {
                self.required.push((
                    dir,
                    "Invalid .lscode/checks.json".into(),
                    "uncovered".into(),
                ));
                continue;
            }
            for name in [
                "Cargo.lock",
                "package-lock.json",
                "pnpm-lock.yaml",
                "yarn.lock",
                "bun.lock",
                "bun.lockb",
                "poetry.lock",
                "npm-shrinkwrap.json",
                "setup.py",
                "conftest.py",
                "pytest.ini",
                "pom.xml",
                "build.gradle",
                "build.gradle.kts",
                "deno.json",
                "deno.jsonc",
                "CMakeLists.txt",
                "Makefile",
                "justfile",
                "Justfile",
                "uv.lock",
                "pyproject.toml",
                "package.json",
                "Cargo.toml",
                "go.sum",
                "go.mod",
                "tsconfig.json",
                ".lscode/checks.json",
            ] {
                let p = dir.join(name);
                self.initial
                    .entry(p.clone())
                    .or_insert_with(|| fingerprint(&p));
            }
            for (field, detected) in [("static", plan.static_check), ("test", plan.test_cmd)] {
                if let Some(value) = spec.get(field) {
                    if let Some(cmd) = value.as_str().filter(|c| !c.trim().is_empty()) {
                        self.required.push((
                            dir.clone(),
                            cmd.into(),
                            format!("configured {field}"),
                        ));
                    } else if !value.is_null() {
                        self.required.push((
                            dir.clone(),
                            format!("Invalid {field} definition"),
                            "uncovered".into(),
                        ));
                    }
                } else if let Some((cmd, label)) = detected {
                    self.required.push((dir.clone(), cmd, label.into()));
                }
            }
            let local: Vec<_> = self
                .files
                .iter()
                .filter(|p| package(root, p) == dir)
                .collect();
            if local
                .iter()
                .any(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("sql")))
            {
                if let Some(command) = spec["sql"].as_str().filter(|c| !c.trim().is_empty()) {
                    self.required
                        .push((dir.clone(), command.into(), "configured".into()));
                } else {
                    self.required.push((
                        dir.clone(),
                        "Local SQL validation missing".into(),
                        "uncovered".into(),
                    ));
                }
            }
            for file in local {
                if matches!(
                    file.extension().and_then(|e| e.to_str()),
                    Some(
                        "html"
                            | "htm"
                            | "css"
                            | "scss"
                            | "tsx"
                            | "jsx"
                            | "vue"
                            | "svelte"
                            | "astro"
                    )
                ) && file.is_file()
                {
                    self.required.push((
                        dir.clone(),
                        format!("design_check {}", tools::display_path(root, file)),
                        "design".into(),
                    ));
                }
            }
            if !self.required.iter().any(|(d, _, _)| *d == dir) {
                self.required
                    .push((dir, "No package check defined".into(), "uncovered".into()));
            }
        }
        // Extra successful commands are informational, never obligations for the next revision.
        // A failed or refused command remains until the same selection succeeds.
        self.rows.retain(|r| {
            !matches!(
                r.status.as_str(),
                "stale" | "pending" | "skipped" | "uncovered"
            ) || self.required.iter().any(|(dir, c, _)| {
                tools::display_path(root, dir) == r.cwd && key(c) == key(&r.command)
            })
        });
        for r in &mut self.rows {
            if let Some(prev) = self.last_pass.get(&(r.cwd.clone(), key(&r.command).into())) {
                r.changed = changed_paths(root, prev, &self.initial);
            }
        }
        for (d, c, _) in self.required.clone() {
            if !self
                .rows
                .iter()
                .any(|r| r.cwd == tools::display_path(root, &d) && key(&r.command) == key(&c))
            {
                self.record(root, &d, &c, "pending", "Waiting for verification.");
            }
        }
    }

    fn is_test(&self, dir: &Path, cmd: &str) -> bool {
        classify_verification_shell_cmd(cmd) == VerifyKind::TestRun
            || self
                .required
                .iter()
                .any(|(d, c, label)| d == dir && key(c) == key(cmd) && label.ends_with(" test"))
    }

    fn current(&self, root: &Path, dir: &Path, cmd: &str) -> Option<&Proof> {
        let cwd = tools::display_path(root, dir);
        self.rows
            .iter()
            .find(|r| r.cwd == cwd && key(&r.command) == key(cmd) && r.revision == self.revision)
    }

    fn record_result(
        &mut self,
        root: &Path,
        dir: &Path,
        cmd: &str,
        output: &ToolOutput,
        blocked: bool,
    ) -> &'static str {
        let status = if !output.ok && !blocked && runner_missing(cmd, &output.content) {
            "unavailable"
        } else {
            result(output.ok, blocked, self.is_test(dir, cmd), &output.content)
        };
        // A runner that is not installed is not a way to say the words of this check: another
        // spelling of it is not to be swapped for one that cannot run.
        if !blocked && status != "unavailable" {
            self.said.insert((tools::display_path(root, dir), key(cmd)), cmd.trim().to_string());
        }
        let missing;
        let detail = if status == "uncovered" {
            "The test command exited successfully without reporting results. Enable test output to verify this check."
        } else if status == "pending" {
            "Started in the background; cannot be marked verified until it finishes in the foreground."
        } else if status == "unavailable" {
            missing = format!(
                "Not run: its program is not installed here, so this says nothing about the change. Use a runner the project has.\n{}",
                tools::clip_tail_heavy(&output.content, 600)
            );
            &missing
        } else {
            &output.content
        };
        self.record(root, dir, cmd, status, detail);
        status
    }

    fn record(&mut self, root: &Path, dir: &Path, cmd: &str, status: &str, detail: &str) {
        let cwd = tools::display_path(root, dir);
        let files = self
            .files
            .iter()
            .filter(|p| package(root, p) == dir)
            .map(|p| tools::display_path(root, p))
            .collect::<Vec<_>>();
        let files = if files.is_empty() {
            self.files
                .iter()
                .map(|p| tools::display_path(root, p))
                .collect()
        } else {
            files
        };
        let mut inputs: Vec<_> = self.initial.iter().collect();
        inputs.sort_by_key(|(p, _)| *p);
        let digest = crate::update::sha256_hex(format!("{inputs:?}").as_bytes());
        let i = self
            .rows
            .iter()
            .position(|r| r.cwd == cwd && key(&r.command) == key(cmd));
        let mut row = Proof {
            id: format!(
                "check-{}",
                &crate::update::sha256_hex(format!("{cwd}\0{}", key(cmd)).as_bytes())[..16]
            ),
            revision: self.revision,
            cwd,
            command: cmd.into(),
            files,
            status: status.into(),
            detail: crate::secrets::redact(&tools::clip_tail_heavy(detail, 900)).0,
            inputs: digest,
            previous: None,
            changed: vec![],
        };
        let selector = (row.cwd.clone(), key(cmd).to_owned());
        if let Some(previous) = self.last_pass.get(&selector) {
            row.changed = changed_paths(root, previous, &self.initial);
        }
        if status == "passed" {
            self.last_pass.insert(selector, self.initial.clone());
        }
        if let Some(i) = i {
            row.previous = if self.rows[i].status == "passed" {
                Some(self.rows[i].revision)
            } else {
                self.rows[i].previous
            };
            self.rows[i] = row;
        } else {
            self.rows.push(row);
        }
    }

    /// Removes obsolete non-required ad-hoc failures from earlier revisions (`r.revision < self.revision`)
    /// when a required check of the same verification kind (`StaticCheck` or `TestRun`) in the same
    /// package has subsequently PASSED at `self.revision`.
    ///
    /// Invariants preserved:
    /// - Required checks are NEVER dropped.
    /// - Failures on the current revision (`r.revision == self.revision`) are NEVER dropped.
    /// - An earlier `TestRun` failure is never cleared by a `StaticCheck` passing (and vice versa).
    pub(super) fn prune_superseded_adhoc(&mut self, root: &Path) {
        let mut passed_required: std::collections::HashSet<(String, VerifyKind)> = std::collections::HashSet::new();
        let mut required_keys: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
        for (dir, cmd, label) in &self.required {
            let cwd = tools::display_path(root, dir);
            let k = key(cmd);
            required_keys.insert((cwd.clone(), k.clone()));
            let passed_now = self
                .rows
                .iter()
                .any(|r| r.cwd == cwd && key(&r.command) == k && r.revision == self.revision && r.status == "passed");
            if passed_now {
                let kind = if label.ends_with(" test") || classify_verification_shell_cmd(cmd) == VerifyKind::TestRun {
                    VerifyKind::TestRun
                } else if label == "design" || label.ends_with(" check") || label == "configured static" || classify_verification_shell_cmd(cmd) == VerifyKind::StaticCheck {
                    VerifyKind::StaticCheck
                } else {
                    VerifyKind::None
                };
                if kind != VerifyKind::None {
                    passed_required.insert((cwd, kind));
                }
            }
        }
        let cur_rev = self.revision;
        self.rows.retain(|r| {
            // Never prune required checks, LSP diagnostics, passing rows, or anything from the current revision.
            if r.revision >= cur_rev
                || r.status == "passed"
                || r.command == "LSP diagnostics"
                || required_keys.contains(&(r.cwd.clone(), key(&r.command)))
            {
                return true;
            }
            // Obsolete ad-hoc failure from an earlier revision: superseded once the matching required
            // check kind for the same package passed at the current revision.
            let kind = classify_verification_shell_cmd(&r.command);
            match kind {
                VerifyKind::StaticCheck | VerifyKind::TestRun => !passed_required.contains(&(r.cwd.clone(), kind)),
                VerifyKind::None => {
                    // Legacy/non-verification ad-hoc row from an older revision: clear once any required
                    // check in the same package has passed at the current revision.
                    !(passed_required.contains(&(r.cwd.clone(), VerifyKind::StaticCheck))
                        || passed_required.contains(&(r.cwd.clone(), VerifyKind::TestRun)))
                }
            }
        });
    }
}

fn changed_paths(
    root: &Path,
    previous: &HashMap<PathBuf, String>,
    current: &HashMap<PathBuf, String>,
) -> Vec<String> {
    let mut names = previous
        .keys()
        .chain(current.keys())
        .filter(|p| previous.get(*p) != current.get(*p))
        .map(|p| tools::display_path(root, p))
        .collect::<Vec<_>>();
    names.sort();
    names.dedup();
    names
}

fn config(dir: &Path) -> Value {
    std::fs::read(dir.join(".lscode/checks.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// True when `cmd` pipes output through a top-level single `|` outside quotes without enabling
/// `pipefail` or explicitly checking `$LASTEXITCODE` / `$PIPESTATUS`, which masks a failing
/// verifier's non-zero exit code behind `head`/`tail`/`Select-Object`'s exit code 0.
fn has_unpropagated_pipe(cmd: &str) -> bool {
    let low = cmd.to_ascii_lowercase();
    if low.contains("pipefail") || low.contains("pipestatus") || low.contains("$lastexitcode") {
        return false;
    }
    let bytes = cmd.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if !in_single && b == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if !in_double && b == b'\'' {
            in_single = !in_single;
        } else if !in_single && b == b'"' {
            in_double = !in_double;
        } else if !in_single && !in_double && b == b'|' {
            if bytes.get(i + 1) == Some(&b'|') {
                i += 2;
                continue;
            }
            return true;
        }
        i += 1;
    }
    false
}

/// Extracts an optional leading directory change (`cd dir && cmd`, `cd dir; cmd`,
/// `Set-Location dir; cmd`, or PowerShell `Push-Location "dir"; try { cmd ... } finally { Pop-Location }`).
fn split_leading_dir_change<'a>(cwd: &Path, cmd: &'a str) -> (PathBuf, &'a str) {
    let s = cmd.trim();
    let low = s.to_ascii_lowercase();
    if let Some(after_push) = ["push-location ", "pushd "].iter().find_map(|p| low.strip_prefix(p).map(|_| &s[p.len()..])) {
        if let Some((dir_tok, rest)) = after_push.split_once(';') {
            let dir = tools::resolve(cwd, dir_tok.trim().trim_matches(['\'', '"']));
            let rest = rest.trim();
            if let Some(try_idx) = rest.to_ascii_lowercase().find("try {") {
                let inside = &rest[try_idx + 5..];
                if let Some(end_brace) = inside.find('}') {
                    let mut inner = inside[..end_brace].trim();
                    if let Some((before_ec, _)) = inner.split_once(";$lscode_ec").or_else(|| inner.split_once("; $lscode_ec")) {
                        inner = before_ec.trim();
                    }
                    if !inner.is_empty() {
                        return (dir, inner);
                    }
                }
            }
            if !rest.is_empty() {
                return (dir, rest);
            }
        }
    }
    let Some(prefix_len) = ["set-location ", "chdir ", "cd ", "sl "]
        .iter()
        .find_map(|p| low.starts_with(p).then_some(p.len()))
    else {
        return (cwd.to_path_buf(), s);
    };
    let mut after = s[prefix_len..].trim_start();
    for switch in ["-literalpath ", "-path ", "/d "] {
        if after.to_ascii_lowercase().starts_with(switch) {
            after = after[switch.len()..].trim_start();
        }
    }
    let (dir_str, tail) = match after.chars().next() {
        Some(q @ ('"' | '\'')) => {
            let Some(end) = after[1..].find(q) else { return (cwd.to_path_buf(), s) };
            (&after[1..1 + end], &after[end + 2..])
        }
        Some(_) => {
            let end = after.find(['&', ';', '\n']).unwrap_or(after.len());
            (after[..end].trim(), &after[end..])
        }
        None => return (cwd.to_path_buf(), s),
    };
    let tail = tail.trim_start();
    let Some(rest) = tail.strip_prefix("&&").or_else(|| tail.strip_prefix(';')) else {
        return (cwd.to_path_buf(), s);
    };
    let rest = rest.trim();
    if dir_str.is_empty() || rest.is_empty() {
        return (cwd.to_path_buf(), s);
    }
    (tools::resolve(cwd, dir_str), rest)
}

impl Engine {
    pub(super) fn report_checks(&self, checks: &Checks) {
        let mut rows = checks.rows.clone();
        for r in &mut rows {
            r.command = crate::secrets::redact(&r.command).0;
        }
        self.emit(Event::Verification(rows));
    }

    pub(super) fn note_check(&mut self, checks: &mut Checks, cmd: &str, output: &ToolOutput) {
        if checks.files.is_empty() {
            return;
        }
        // Strip leading `# comment` lines models often prepend to shell commands.
        let cmd = cmd
            .lines()
            .skip_while(|l| {
                let t = l.trim();
                t.is_empty() || t.starts_with('#')
            })
            .collect::<Vec<_>>()
            .join("\n");
        let cmd = cmd.trim();
        let (dir, cmd) = split_leading_dir_change(&self.cwd, cmd);
        let is_required = checks
            .required
            .iter()
            .any(|(d, c, _)| d == &dir && key(c) == key(cmd));
        if !is_required && !is_pure_verification_shell_cmd(cmd) {
            return;
        }
        // Never record an exit-0 piped command (`pytest | head`, `tsc | Select-Object`) as a pass:
        // without `pipefail`, the exit status belongs to the downstream filter, not the verifier.
        if output.ok && !is_required && has_unpropagated_pipe(cmd) {
            return;
        }
        let state = checks.record_result(&self.cwd, &dir, cmd, output, self.last_tool_rejected);
        if state == "passed" {
            self.turn_verify_cmds.push(tools::clip(cmd, 120));
        }
        self.report_checks(checks);
    }

    /// The words to run a required check with. Its own, when those may be run. Otherwise another
    /// spelling of the same whole test run that may: the one the model used in this task, or one a
    /// permission rule of the user's allows by name. When none may be run either, its own again,
    /// and what follows asks or says no as it always did.
    fn words_to_run(&self, checks: &Checks, dir: &Path, cmd: String, label: &str) -> String {
        let may = |c: &str| {
            let rule = self.rules.evaluate("shell", c).map(|m| m.effect);
            rule != Some(crate::rules::Effect::Deny)
                && !(guard_holds(self.settings.guard_off, self.mode) && crate::guard::command(c, dir).is_some())
                && (self.mode == PermissionMode::Full
                    || rule == Some(crate::rules::Effect::Allow)
                    || (!label.starts_with("configured") && command_key(c).is_some_and(|k| self.allowed_commands.contains(&k))))
        };
        if may(&cmd) {
            return cmd;
        }
        let name = key(&cmd);
        let said = checks.said.get(&(tools::display_path(&self.cwd, dir), name.clone())).cloned();
        let ruled = self
            .rules
            .user_rules()
            .iter()
            .chain(self.rules.project_rules())
            .filter(|r| r.effect == crate::rules::Effect::Allow && (r.tool.eq_ignore_ascii_case("shell") || r.tool == "*"))
            .map(|r| r.pattern.trim().to_string());
        said.into_iter().chain(ruled).find(|c| *c != cmd && key(c) == name && may(c)).unwrap_or(cmd)
    }

    pub(super) async fn verify_changes(
        &mut self,
        checks: &mut Checks,
        allow_nudge: bool,
        cancel: &CancellationToken,
    ) -> Option<VerifyOutcome> {
        if checks.files.is_empty() {
            return None;
        }
        // Files changed after the last edit by other means (a command deleted a scratch file, a
        // formatter ran): the checks are worked out again for the files as they are now. What the
        // checks below find changed afterwards was then really changed while they ran, and is not
        // blamed on a deletion that happened before them.
        if checks.initial.iter().any(|(p, h)| fingerprint(p) != *h) {
            checks.edited(&self.cwd, checks.files[0].clone());
        }
        self.last_checks = checks.files.clone();
        let skip = self.settings.verify_on_finish_off || no_exec(&self.turn_prompt);
        let mut need_permission: Vec<(PathBuf, String)> = Vec::new();
        for (idx, (dir, cmd, label)) in checks.required.clone().into_iter().enumerate() {
            if cancel.is_cancelled() {
                break;
            }
            if let Some(row) = checks.current(&self.cwd, &dir, &cmd) {
                // A new edit invalidates these rows. A manual rerun of this
                // exact command can also replace them via note_check.
                if matches!(
                    row.status.as_str(),
                    "passed" | "failed" | "blocked" | "empty" | "uncovered" | "unavailable"
                ) {
                    continue;
                }
            }
            if skip || label == "uncovered" {
                checks.record(
                    &self.cwd,
                    &dir,
                    &cmd,
                    if skip { "skipped" } else { "uncovered" },
                    "No automatic execution.",
                );
                continue;
            }
            if label == "design" {
                let file = tools::resolve(&self.cwd, &cmd["design_check ".len()..]);
                let report = crate::design_check::check(&file, &self.cwd);
                checks.record(
                    &self.cwd,
                    &dir,
                    &cmd,
                    if report.files == 0 {
                        "unavailable"
                    } else if report.has_errors() {
                        "failed"
                    } else {
                        "passed"
                    },
                    &crate::design_check::render(&report),
                );
                continue;
            }
            // The same check in words that may be run, when its usual words may not.
            let cmd = self.words_to_run(checks, &dir, cmd, &label);
            let rule = self.rules.evaluate("shell", &cmd).map(|m| m.effect);
            if rule == Some(crate::rules::Effect::Deny) || !dir.starts_with(&self.cwd) {
                checks.record(&self.cwd, &dir, &cmd, "blocked", "Denied by policy.");
                continue;
            }
            let guarded = guard_holds(self.settings.guard_off, self.mode)
                && crate::guard::command(&cmd, &dir).is_some();
            let allowed = !guarded
                && (self.mode == PermissionMode::Full
                    || rule == Some(crate::rules::Effect::Allow)
                    || (!label.starts_with("configured")
                        && command_key(&cmd).is_some_and(|k| self.allowed_commands.contains(&k))));
            if !allowed {
                need_permission.push((dir, cmd));
                continue;
            }
            if let Ok(h) = crate::hooks::Hooks::load()
                && !h.before_shell.is_empty()
                && let Err(reason) = crate::hooks::before_shell(&h, &dir, &cmd, cancel).await
            {
                checks.record(&self.cwd, &dir, &cmd, "blocked", &reason);
                continue;
            }
            let id = format!("verify-{}-{idx}", self.totals.requests);
            self.emit(Event::ToolStarted {
                id: id.clone(),
                summary: format!("Verify ({label}): {}", tools::clip(&cmd, 72)),
                detail: Some(format!("{}\n{cmd}", dir.display())),
                access: Access::Shell,
            });
            let ctx = ToolContext {
                cwd: dir.clone(),
                api: self.api.clone(),
                cancel: cancel.clone(),
                jobs: self.jobs.clone(),
                proxy: self.settings.proxy_mode,
                progress: None,
            };
            let out =
                tools::execute("shell", &json!({"command":cmd,"timeout_ms":90000}), &ctx).await;
            let status = checks.record_result(&self.cwd, &dir, &cmd, &out, false);
            self.emit(Event::ToolFinished {
                id,
                ok: status == "passed",
                output: tools::clip_tail_heavy(&out.content, 4000),
            });
            if status == "passed" {
                self.turn_verify_cmds.push(tools::clip(&cmd, 120));
            }
        }
        if !need_permission.is_empty() {
            if allow_nudge && !cancel.is_cancelled() {
                let items: Vec<String> = need_permission
                    .iter()
                    .map(|(d, c)| {
                        if d == &self.cwd {
                            format!("• `{c}`")
                        } else {
                            format!("• `{c}` in `{}`", d.display())
                        }
                    })
                    .collect();
                let prompt = if items.len() == 1 {
                    let (d, c) = &need_permission[0];
                    format!(
                        "[Mandatory completion check] Run `{c}` in {} with permission and fix any errors before finishing.",
                        d.display()
                    )
                } else {
                    format!(
                        "[Mandatory completion check] Run these required checks with permission and fix any errors before finishing:\n{}",
                        items.join("\n")
                    )
                };
                return Some(VerifyOutcome::NudgeModel(prompt));
            }
            for (dir, cmd) in need_permission {
                checks.record(&self.cwd, &dir, &cmd, "blocked", "Permission required.");
            }
        }
        for (d, c, _) in checks.required.clone() {
            if checks.current(&self.cwd, &d, &c).is_none() {
                checks.record(&self.cwd, &d, &c, "pending", "Waiting for prior checks.");
            }
        }
        let changes: Vec<_> = checks
            .initial
            .iter()
            .filter(|(p, h)| fingerprint(p) != **h)
            .map(|(p, _)| p.clone())
            .collect();
        if !changes.is_empty() {
            for r in &mut checks.rows {
                if r.status == "passed" {
                    r.status = "stale".into();
                    r.detail = format!("Inputs changed during verification: {changes:?}");
                }
            }
            // Re-read changed manifests as they may now require a different command.
            checks.edited(&self.cwd, checks.files[0].clone());
        }
        let errors = self.lsp.new_errors(&checks.files).await;
        checks.rows.retain(|r| r.command != "LSP diagnostics");
        if !errors.is_empty() {
            checks.record(
                &self.cwd,
                &self.cwd,
                "LSP diagnostics",
                "failed",
                &errors.join("\n"),
            );
        }
        // Clear obsolete non-required ad-hoc failures from *earlier* revisions once a required
        // check of the same kind (StaticCheck / TestRun) in the same package has passed at the
        // current revision. Failures on the current revision or required checks are never dropped.
        checks.prune_superseded_adhoc(&self.cwd);
        self.report_checks(checks);
        let failed = checks
            .rows
            .iter()
            // Nothing about the change can fix a check that could not run (its program is not
            // installed, or there was nothing for it to look at): that leaves the work unverified,
            // which is said, but it is not a failure to be fixed.
            .filter(|r| {
                r.status != "passed" && !matches!(r.status.as_str(), "skipped" | "uncovered" | "unavailable")
            })
            .map(|r| {
                let single_cmd = tools::clip(&r.command.replace(['\r', '\n'], " "), 140);
                let scope = if r.cwd == "." { String::new() } else { format!("{}: ", r.cwd) };
                format!(
                    "• {scope}{single_cmd} [{}] {}",
                    r.status,
                    tools::clip_tail_heavy(&r.detail, 400)
                )
            })
            .collect::<Vec<_>>();
        let partial = checks.rows.iter().any(|r| r.status != "passed");
        let blocking = !failed.is_empty()
            || checks
                .rows
                .iter()
                .any(|r| matches!(r.status.as_str(), "failed" | "blocked" | "stale" | "empty" | "pending"));
        self.unverified = partial;
        self.unverified_blocking = blocking;
        self.unverified_detail = if !failed.is_empty() {
            Some(tools::clip(&failed.join("; "), 240))
        } else if partial {
            let names: Vec<String> = checks
                .rows
                .iter()
                .filter(|r| r.status != "passed")
                .map(|r| format!("{} [{}]", r.command, r.status))
                .collect();
            Some(tools::clip(&names.join(", "), 240))
        } else {
            None
        };
        if !failed.is_empty() {
            let summary = tools::clip(&failed.join("\n"), 1500);
            return Some(VerifyOutcome::Failed {
                feedback: format!(
                    "[Mandatory completion check] Unresolved checks:\n{summary}\nFix the errors and rerun the same checks. Respect denied operations."
                ),
                summary,
            });
        }
        if partial {
            return Some(VerifyOutcome::Passed(
                "Unverified. Some checks were skipped, unavailable or reported no results. See Diffs & files.".into(),
            ));
        }
        Some(VerifyOutcome::Passed(format!(
            "Mandatory completion check passed ({} checks).",
            checks.rows.len()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_check_whose_program_is_not_installed_could_not_run_and_did_not_fail() {
        // The module after -m is missing: the runner is not installed.
        assert!(runner_missing("python -m pytest tests/ -v", "Exit code 1.\nC:\\Python314\\python.exe: No module named pytest"));
        assert!(runner_missing("python3 -m pytest", "/usr/bin/python3: No module named pytest\n"));
        assert!(runner_missing("cd api && PYTHONPATH=. python -m pytest -q", "python: No module named pytest"));
        assert!(runner_missing("py -3 -m pytest", "No module named 'pytest'"));
        assert!(runner_missing("python -m pytest", "No module named pytest.__main__; 'pytest' is a package and cannot be directly executed"));
        // The program itself is missing, in the words of sh, cmd and PowerShell, and Windows' stand-in for Python.
        assert!(runner_missing("pytest -q", "bash: pytest: command not found"));
        assert!(runner_missing("jest", "sh: 1: jest: not found"));
        assert!(runner_missing("pytest", "'pytest' is not recognized as an internal or external command,\noperable program or batch file."));
        assert!(runner_missing("pytest", "pytest : The term 'pytest' is not recognized as the name of a cmdlet, function, script file, or operable program."));
        assert!(runner_missing("python -m unittest", "Python was not found; run without arguments to install from the Microsoft Store"));
        // A failure of the project itself stays a failure: a module of its own, or of a test, is missing.
        assert!(!runner_missing("python -m pytest", "E   ModuleNotFoundError: No module named 'shopkit'"));
        assert!(!runner_missing("python -m pytest", "ModuleNotFoundError: No module named 'pytest_mock'"));
        assert!(!runner_missing("python -m unittest discover", "ImportError: Failed to import test module: test_app\nNo module named 'syncer.v2'"));
        assert!(!runner_missing("npm test", "1 failing\n  AssertionError: expected 2 to equal 3"));
        assert!(!runner_missing("cargo test", "error[E0425]: cannot find value `x` in this scope"));
        // Another program's absence is not this check's: a test that runs `git` and finds it missing fails.
        assert!(!runner_missing("python -m pytest", "FAILED test_vcs.py::test_log - git: command not found"));
        assert!(!runner_missing("", "command not found"));
    }

    #[test]
    fn a_runner_that_is_not_installed_leaves_the_work_unverified_not_failed() {
        let mut c = Checks::default();
        let root = std::env::temp_dir();
        let missing = ToolOutput { ok: false, content: "Exit code 1.\nC:\\Python314\\python.exe: No module named pytest".into() };
        assert_eq!(c.record_result(&root, &root, "python -m pytest -q", &missing, false), "unavailable");
        assert!(c.rows[0].detail.starts_with("Not run: its program is not installed here"), "{}", c.rows[0].detail);
        // Its words are not kept as the spelling to run that check with again.
        assert!(c.said.is_empty());
        let failing = ToolOutput { ok: false, content: "FAILED test_a.py::test_x - assert 1 == 2".into() };
        assert_eq!(c.record_result(&root, &root, "python -m pytest -q", &failing, false), "failed");
    }

    #[test]
    fn a_whole_run_of_the_tests_has_one_name_and_a_part_of_them_keeps_its_own() {
        let same = |name: &str, spellings: &[&str]| {
            for s in spellings {
                assert_eq!(key(s), name, "{s}");
            }
        };
        same(
            "python -m unittest discover",
            &[
                "python -m unittest discover",
                "python -m unittest",
                "python -B -m unittest -q",
                "python3 -m unittest -v",
                "py -3 -B -m unittest discover -q",
                "C:\\Python312\\python.exe -Bu -m unittest --failfast",
                "python -m unittest discover -s . -p test*.py",
                "  python -B -m unittest -q  ",
            ],
        );
        same("pytest", &["pytest", "pytest -q", "python -m pytest -x --tb=short", "py.test -ra", "pytest --maxfail=1 -q"]);
        same("cargo test", &["cargo test", "cargo test --locked", "cargo test -q -- --nocapture", "cargo test --locked -- --test-threads=1", "cargo test -j 4"]);
        same("go test ./...", &["go test ./...", "go test -v ./...", "go test ./... -race -count=1", "go test -timeout 60s ./..."]);
        same("npm test", &["npm test", "npm run test", "npm t"]);
        same("pnpm test", &["pnpm test", "pnpm run test"]);
        // Anything that leaves tests out, changes what is built, hides the result or is more than
        // one command is its own check: it never stands for the whole suite.
        for part in [
            "python -m unittest test_memo",
            "python -m unittest test_memo.TestCache.test_one",
            "python -m unittest -k cache",
            "python -m unittest discover -s tests/unit",
            "python -m unittest discover -p '*_fast.py'",
            "python -O -m unittest",
            "python -c \"import unittest\"",
            "python run.py -m unittest",
            "pytest tests/test_a.py",
            "pytest -k cache",
            "pytest -m slow",
            "pytest --lf",
            "pytest --deselect tests/test_a.py::test_x",
            "cargo test parse",
            "cargo test -p core",
            "cargo test --lib",
            "cargo test --no-run",
            "cargo test --features x",
            "cargo test --workspace",
            "cargo test -- --ignored",
            "cargo test -- parse",
            "go test ./pkg/...",
            "go test -run TestOne ./...",
            "go test -short ./...",
            "go test .",
            "npm test -- --watch=false",
            "npm run test:unit",
            "python -m unittest -q || true",
            "python -m unittest -q; echo done",
            "cd sub && python -m unittest",
            "python -m unittest -q > out.txt",
            "python -m unittest -q | tail -1",
        ] {
            assert_eq!(key(part), part, "{part}");
        }
    }
    #[test]
    fn silent_tests_are_inconclusive_but_quiet_static_checks_can_pass() {
        for output in [
            "",
            " \r\n\t",
            tools::SHELL_NO_OUTPUT,
            "\n> lessstrict@1.0.0 test\n> node test.js\n",
            "> @scope/pkg@2.10.0 test:unit\r\n> node test-0.cjs \"1 passed\"\r\n \t",
            "> test\n> node test-0.cjs \"0 tests\"",
        ] {
            assert_eq!(result(true, false, true, output), "uncovered", "{output}");
            assert_eq!(result(true, false, false, output), "passed");
            assert_eq!(result(false, false, true, output), "failed");
            assert_eq!(result(true, true, true, output), "blocked");
        }
        let root = std::env::temp_dir();
        let mut c = Checks::default();
        for (output, expected) in [
            ("1 passed", "passed"),
            (tools::SHELL_NO_OUTPUT, "uncovered"),
            ("all passed", "passed"),
        ] {
            let status = c.record_result(&root, &root, "npm test", &ToolOutput::ok(output), false);
            assert_eq!(status, expected);
            assert_eq!(c.rows.len(), 1);
            assert_eq!(Proof::verified("done", &c.rows), expected == "passed");
            if status == "uncovered" {
                assert!(c.rows[0].detail.contains("without reporting results"));
            }
        }
    }

    #[test]
    fn node_failure_summary_overrides_successful_wrapper_and_passes() {
        for output in [
            "# tests 1\n# pass 0\n# fail 1",
            "ℹ tests 3\r\nℹ pass 1\r\nℹ fail 2\r\nℹ skipped 0",
            "> pkg@1.0.0 test\n> node wrap.js\n# pass 1\n# fail 1\nall passed",
        ] {
            assert_eq!(result(true, false, true, output), "failed", "{output}");
            assert_eq!(result(true, true, true, output), "blocked");
        }
        for (output, expected) in [
            ("# tests 1\n# pass 1\n# fail 0", "passed"),
            ("# pass 0\n# fail 0\n# skipped 1", "empty"),
            ("runner output\n> 0 tests", "empty"),
            ("> test\n> node run.js '1 passed'\n# pass 0", "empty"),
            ("> test\n> node run.js '0 tests'\nall passed", "passed"),
            ("ok 1 - should fail 1 validation\n# pass 1", "passed"),
        ] {
            assert_eq!(result(true, false, true, output), expected, "{output}");
        }
    }

    #[test]
    fn npm_versions_are_not_test_counts() {
        let output = "> lessstrict@1.0.0 test\r\n> tsx scripts/test-transcript.ts\r\n\r\ntranscript merge tests: all passed";
        assert_eq!(result(true, false, true, output), "passed");
        assert_eq!(result(false, false, true, output), "failed");
        assert_eq!(result(true, true, true, output), "blocked");
        assert_eq!(
            result(
                true,
                false,
                true,
                "> @org/pkg@12.10.0 test:unit\nassertions OK"
            ),
            "passed"
        );
        for counts in [
            "0 tests",
            "Ran 0 tests",
            "0 passed",
            "# tests 1\n# pass 0\n# skipped 1",
        ] {
            let empty = format!("{output}\n{counts}");
            assert_eq!(result(true, false, true, &empty), "empty", "{empty}");
        }
        assert_eq!(result(true, false, true, "v1.0.1 passed\n0 tests"), "empty");
    }

    #[test]
    fn zero_executed_tests_never_count_as_proof() {
        for output in [
            "Ran 0 tests in 0.000s\nOK",
            "1 test suite, 0 tests",
            "Ran 2 tests in 1s\nOK (skipped=2)",
            "# tests 1\n# pass 0\n# skipped 1",
            "running 2 tests\n0 passed; 0 failed; 2 ignored",
            "=== 1 skipped in 0.02s ===",
            "?   pkg   [no test files]",
            "Tests run: 0, Failures: 0",
        ] {
            assert_eq!(result(true, false, true, output), "empty", "{output}");
            assert_eq!(
                result(true, false, false, output),
                "passed",
                "non-test: {output}"
            );
        }
        for output in [
            "Ran 2 tests in 0s\nOK (skipped=1)",
            "0 passed\nrunning 1 test\n1 passed; 0 failed",
            "running 0 tests\n1 passed",
            "# tests 2\n# pass 1\n# skipped 1",
            "? pkg [no test files]\nok  pkg/foo  0.02s",
        ] {
            assert_eq!(result(true, false, true, output), "passed", "{output}");
        }
    }

    #[test]
    fn configured_tests_and_transitive_dependents_cannot_disappear() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        for (dir, deps) in [
            ("a", r#"["b"]"#),
            ("b", r#"["c"]"#),
            ("c", r#"["a", "missing", "", 1]"#),
        ] {
            let cfg = root.join(dir).join(".lscode");
            std::fs::create_dir_all(&cfg).unwrap();
            std::fs::write(
                cfg.join("checks.json"),
                format!(r#"{{"test":"node run.js","sql":"  ","dependents":{deps}}}"#),
            )
            .unwrap();
        }
        let mut c = Checks::default();
        c.edited(&root, root.join("a/step.SQL"));
        assert!(c.is_test(&root.join("a"), "node run.js"));
        assert_eq!(
            c.required
                .iter()
                .filter(|(_, _, k)| k == "configured test")
                .count(),
            3
        );
        assert_eq!(
            c.required
                .iter()
                .filter(|(_, _, k)| k == "uncovered")
                .count(),
            4
        );
        assert!(
            c.rows
                .iter()
                .any(|p| p.command == "Local SQL validation missing")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn checks_cover_mixed_sdks_and_local_overrides() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let ts = root.join("sdk/typescript");
        let py = root.join("sdk/python");
        std::fs::create_dir_all(&ts).unwrap();
        std::fs::create_dir_all(py.join(".lscode")).unwrap();
        std::fs::write(root.join("Cargo.toml"), "").unwrap();
        std::fs::write(
            ts.join("package.json"),
            r#"{"scripts":{"test":"node --test"}}"#,
        )
        .unwrap();
        std::fs::write(py.join("pyproject.toml"), "").unwrap();
        std::fs::write(
            py.join(".lscode/checks.json"),
            r#"{"test":"python -m unittest discover -s tests","static":null}"#,
        )
        .unwrap();
        let mut checks = Checks::default();
        checks.edited(&root, py.join("sdk.py"));
        assert_eq!(checks.required.len(), 1);
        assert_eq!(checks.required[0].1, "python -m unittest discover -s tests");
        checks.edited(&root, ts.join("index.mjs"));
        assert_eq!(checks.required.len(), 2);
        assert!(checks.required.iter().all(|(d, _, _)| d != &root));
        assert!(
            checks
                .required
                .iter()
                .any(|(d, c, _)| d == &ts && key(c) == "npm test")
        );
        checks.edited(&root, py.join("change.sql"));
        assert!(checks.required.iter().any(|(_, _, k)| k == "uncovered"));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn terminal_proof_requires_a_single_completed_revision() {
        let root = std::env::temp_dir();
        let mut c = Checks::default();
        assert!(!Proof::verified("done", &c.rows));
        c.record(&root, &root, "cargo check", "passed", "");
        c.record(&root, &root, "cargo test", "passed", "");
        assert!(Proof::verified("done", &c.rows));
        for status in [
            "steps_refused",
            "failed",
            "cancelled",
            "stopped",
            "budget_reached",
            "timeout",
        ] {
            assert!(!Proof::verified(status, &c.rows));
        }
        c.rows[0].revision += 1;
        assert!(!Proof::verified("done", &c.rows));
        c.rows[1].revision += 1;
        c.rows[1].status = "empty".into();
        assert!(!Proof::verified("done", &c.rows));
    }

    #[test]
    fn order_scope_selection_and_revision() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let sdk = root.join("sdk");
        std::fs::create_dir_all(&sdk).unwrap();
        std::fs::write(root.join("Cargo.toml"), "").unwrap();
        std::fs::write(
            sdk.join("package.json"),
            r#"{"scripts":{"typecheck":"tsc","test":"node test"}}"#,
        )
        .unwrap();
        for first in [true, false] {
            let mut c = Checks::default();
            c.edited(&root, sdk.join("a.ts"));
            assert_eq!(c.required.len(), 2);
            for (cmd, ok) in if first {
                [("npm run typecheck", false), ("npm test", true)]
            } else {
                [("npm test", true), ("npm run typecheck", false)]
            } {
                let output = if ok {
                    ToolOutput::ok("1 passed")
                } else {
                    ToolOutput::err("type error")
                };
                c.record_result(&root, &sdk, cmd, &output, false);
            }
            c.record(&root, &root, "cargo test", "passed", "");
            c.record(&root, &sdk, "npm run typecheck -- a", "passed", "");
            assert_eq!(
                c.current(&root, &sdk, "npm run typecheck").unwrap().status,
                "failed"
            );
            assert_eq!(
                c.current(&root, &sdk, "npm run test").unwrap().status,
                "passed"
            );
            std::fs::write(sdk.join("a.css"), "a { color:red; }").unwrap();
            c.edited(&root, sdk.join("a.css"));
            assert!(c.current(&root, &sdk, "npm test").is_none());
            assert!(c.required.iter().any(|(_, _, label)| label == "design"));
            assert!(!c.rows.iter().any(|r| r.command == "cargo test"));
            let proof = c
                .rows
                .iter()
                .find(|r| key(&r.command) == "npm test")
                .unwrap();
            assert_eq!(proof.status, "stale");
            assert!(proof.changed.iter().any(|p| p.ends_with("a.css")));
            let prev = c.revision;
            c.edited(&root, sdk.join("a.css"));
            assert_eq!(prev, c.revision);
            let lock = sdk.join("package-lock.json");
            let update = format!(r#"{{"v":{first}}}"#);
            std::fs::write(&lock, &update).unwrap();
            c.edited(&root, sdk.join("a.css"));
            assert!(c.revision > prev);
            let current = c.revision;
            std::fs::write(&lock, &update).unwrap();
            c.edited(&root, sdk.join("a.css"));
            assert_eq!(
                current, c.revision,
                "identical content must not trigger an extra check"
            );
        }
        assert_eq!(result(true, false, true, "running 0 tests"), "empty");
        assert_eq!(result(true, true, true, ""), "blocked");
        let bg = format!(
            "{}1. Read more of its output with shell_output, and stop it with shell_stop when the task no longer needs it.\n(no output yet)",
            tools::SHELL_BACKGROUND_PREFIX
        );
        assert_eq!(result(true, false, true, &bg), "pending");
        assert_eq!(result(true, false, false, &bg), "pending");
        let mut c = Checks::default();
        c.edited(&root, root.join("src/lib.rs"));
        let st = c.record_result(&root, &root, "python -B -m unittest", &ToolOutput::ok(bg), false);
        assert_eq!(st, "pending");
        assert!(!Proof::verified("done", &c.rows), "background test must never mark verification passed");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mixed_node_eval_scripts_never_pollute_and_stale_adhoc_failures_are_superseded() {
        // 1. Quote-aware classification & strict Node flag scanning.
        assert_eq!(classify_verification_shell_cmd(r#"node -e "console.log('--test'); console.log('tsc --noEmit')""#), VerifyKind::None);
        assert_eq!(classify_verification_shell_cmd("node script.js --test"), VerifyKind::None);
        assert_eq!(classify_verification_shell_cmd("node script.js -c"), VerifyKind::None);
        assert_eq!(classify_verification_shell_cmd("node --test tests/app.test.js"), VerifyKind::TestRun);
        assert_eq!(classify_verification_shell_cmd("node --check src/index.js"), VerifyKind::StaticCheck);
        assert_eq!(classify_verification_shell_cmd("node -c src/index.js"), VerifyKind::StaticCheck);

        // 2. Mixed compound commands (file-patching `node -e` + `npx tsc`, or `npx tsc; custom probe`) are NOT pure checks.
        let mixed_patch = "node -e \"\nconst fs=require('fs');\nfs.writeFileSync('a.ts','x');\n\"\nnpx tsc --noEmit 2>&1 | Select-Object -First 30";
        assert!(!is_pure_verification_shell_cmd(mixed_patch), "mixed node -e file edit + tsc must not pollute ledger");
        assert!(!is_pure_verification_shell_cmd("npx tsc --noEmit 2>&1 | Select-Object -First 20; node .lscode/run-live-checks.mjs"));
        assert!(is_pure_verification_shell_cmd("npx tsc --noEmit 2>&1 | Select-Object -First 40"));
        assert!(is_pure_verification_shell_cmd("cd packages/web && npm run typecheck"));
        assert!(is_pure_verification_shell_cmd("cargo check && cargo test"));

        // 3. Stale ad-hoc failure from an earlier revision is superseded when required check of the same kind passes at current revision.
        let root = std::env::temp_dir().join(format!("lscode-prune-adhoc-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("package.json"), r#"{"name":"app","scripts":{"typecheck":"tsc --noEmit","test":"node --test"}}"#).unwrap();
        std::fs::write(root.join("a.ts"), "export const x: number = 'bad';\n").unwrap();

        let mut c = Checks::default();
        c.edited(&root, root.join("a.ts")); // rev 1
        // Ad-hoc piped tsc fails at rev 1, and ad-hoc filtered test fails at rev 1.
        c.record_result(&root, &root, "npx tsc --noEmit 2>&1 | Select-Object -First 40", &ToolOutput::err("TS2741"), false);
        c.record_result(&root, &root, "node --test tests/only-one.test.js", &ToolOutput::err("1 failed"), false);

        // Model fixes a.ts -> rev 2.
        std::fs::write(root.join("a.ts"), "export const x: number = 1;\n").unwrap();
        c.edited(&root, root.join("a.ts")); // rev 2
        // Required static check passes at rev 2, but required test has NOT passed yet!
        c.record_result(&root, &root, "npm run typecheck", &ToolOutput::ok(""), false);
        c.prune_superseded_adhoc(&root);
        assert!(!c.rows.iter().any(|r| r.command.contains("Select-Object")), "stale rev 1 piped tsc should be superseded by passing rev 2 typecheck");
        assert!(c.rows.iter().any(|r| r.command.contains("only-one.test.js") && r.status == "failed"), "stale TestRun failure must NOT be cleared by StaticCheck alone");

        // Now required TestRun passes at rev 2 -> stale rev 1 TestRun is superseded too!
        c.record_result(&root, &root, "npm test", &ToolOutput::ok("3 passed"), false);
        c.prune_superseded_adhoc(&root);
        assert!(c.rows.iter().all(|r| r.status == "passed"), "all obsolete rev 1 failures cleared after rev 2 required checks pass: {:?}", c.rows);

        // 4. An ad-hoc failure on the CURRENT revision (rev 2) is NEVER dropped even though required checks passed!
        c.record_result(&root, &root, "npx tsc --noEmit 2>&1 | Select-Object -First 40", &ToolOutput::err("still failing"), false);
        c.prune_superseded_adhoc(&root);
        assert!(c.rows.iter().any(|r| r.command.contains("Select-Object") && r.status == "failed"), "current-revision failure must NEVER be pruned");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wave3_surefire_multi_lang_keys_powershell_dir_and_pipe_guard() {
        // Maven Surefire non-zero passing count is recognized, while 0 or all-skipped stay empty.
        assert_eq!(result(true, false, true, "Tests run: 5, Failures: 0, Errors: 0, Skipped: 1"), "passed");
        assert_eq!(result(true, false, true, "Tests run: 3, Failures: 0, Errors: 0, Skipped: 3"), "empty");
        assert_eq!(result(true, false, true, "Tests run: 0, Failures: 0, Errors: 0"), "empty");

        // Multi-language canonical check keys.
        assert_eq!(key("mvn -B test"), "mvn -B test");
        assert_eq!(key("mvn test"), "mvn -B test");
        assert_eq!(key("bun test"), "bun run test");
        assert_eq!(key("uv run pytest -q"), "pytest");
        assert_eq!(key("./gradlew test --no-daemon"), "gradle test");
        assert_eq!(key("deno test --allow-read"), "deno test");
        assert_eq!(key("cargo check --all-targets --locked -q"), "cargo check --all-targets");
        assert_eq!(key("npx --no-install tsc --noEmit"), "tsc --noEmit");
        assert_eq!(key("npx tsc --noEmit"), "tsc --noEmit");

        // Unpropagated pipe detection vs pipefail / $LASTEXITCODE.
        assert!(has_unpropagated_pipe("pytest | head -20"));
        assert!(has_unpropagated_pipe("npx tsc --noEmit 2>&1 | Select-Object -First 30"));
        assert!(!has_unpropagated_pipe("set -o pipefail && pytest | head -20"));
        assert!(!has_unpropagated_pipe("cargo test || cargo test -- --nocapture"));
        assert!(!has_unpropagated_pipe(r#"pytest -k "a|b""#));

        // PowerShell / POSIX directory prefix extraction.
        let root = std::env::temp_dir();
        let (d1, c1) = split_leading_dir_change(&root, "Set-Location packages/web; npm test");
        assert_eq!(d1, root.join("packages/web"));
        assert_eq!(c1, "npm test");
        let (d2, c2) = split_leading_dir_change(
            &root,
            r#"Push-Location "api"; try { cargo test; $lscode_ec = $LASTEXITCODE } finally { Pop-Location }; exit $lscode_ec"#,
        );
        assert_eq!(d2, root.join("api"));
        assert_eq!(c2, "cargo test");
    }
}
