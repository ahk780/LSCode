//! The secret firewall: keys, tokens and passwords are hidden from what the model reads.
//!
//! Tool results (file contents, command output, search hits) pass through `guard` before they join
//! the conversation, so a secret sitting in a `.env` file or printed by a command never leaves the
//! computer. The files themselves are not changed. `/secrets off` turns this off.

use std::sync::LazyLock;

use regex::{Regex, RegexSet};

/// What stands in for a hidden value. A file change that contains it is refused, so the placeholder
/// can never be written over the real secret.
pub const HIDDEN: &str = "[hidden secret]";

const SHAPE_PATTERNS: &[&str] = &[
    // PEM private keys, whole block.
    r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----",
    // Provider keys with a recognisable prefix.
    r"\bsk-(?:or-v1-|ant-|proj-)?[A-Za-z0-9_\-]{20,}",
    r"\bgh[pousr]_[A-Za-z0-9]{30,}",
    r"\bgithub_pat_[A-Za-z0-9_]{40,}",
    r"\bglpat-[A-Za-z0-9_\-]{20,}",
    r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b",
    r"\bxox[baprs]-[A-Za-z0-9\-]{10,}",
    r"\bxapp-\d+-[A-Za-z0-9_\-]{20,}",
    r"\bAIza[0-9A-Za-z_\-]{35}",
    r"\blsk_[A-Za-z0-9_]{20,}",
    r"\bcfut_[A-Za-z0-9]{30,}",
    // Telegram bot tokens.
    r"\b[0-9]{8,10}:AA[A-Za-z0-9_\-]{33}",
    // Discord bot tokens (base64 user ID . timestamp . HMAC).
    r"\b[MN][A-Za-z0-9_\-]{23,28}\.[A-Za-z0-9_\-]{6}\.[A-Za-z0-9_\-]{27,40}\b",
    // JSON web tokens.
    r"\beyJ[A-Za-z0-9_\-]{10,}\.eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}",
];

const ASSIGNMENT_PATTERN: &str = r#"(?m)^((?:\s*\d+ \| )?\s*(?:export\s+|set\s+|\$env:)?[A-Z0-9_]*(?:SECRET|TOKEN|PASSWORD|PASSWD|API_?KEY|PRIVATE_?KEY|ACCESS_?KEY|CREDENTIALS?|AUTH)[A-Z0-9_]*\s*[=:]\s*["']?)([^\s"'(){}\[\]<>$]{8,})"#;
const URL_PASSWORD_PATTERN: &str = r"([a-z][a-z0-9+.\-]*://[^\s:/@]+:)([^\s@/]{4,})(@)";

/// Single-pass DFA check across all patterns so clean outputs skip cloning and 14 regex walks.
static ANY_SECRET: LazyLock<RegexSet> = LazyLock::new(|| {
    let mut all: Vec<&str> = Vec::with_capacity(SHAPE_PATTERNS.len() + 2);
    all.extend_from_slice(SHAPE_PATTERNS);
    all.push(ASSIGNMENT_PATTERN);
    all.push(URL_PASSWORD_PATTERN);
    RegexSet::new(all).expect("pattern set")
});

/// Whole matches that are secrets by their shape.
static SHAPES: LazyLock<Vec<Regex>> = LazyLock::new(|| SHAPE_PATTERNS.iter().map(|p| Regex::new(p).expect("pattern")).collect());

/// `NAME=value` lines where the name says the value is secret (env files, shell exports, printed
/// environments). The optional start covers the line numbers that file reads carry.
static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(ASSIGNMENT_PATTERN).expect("pattern"));

/// The password inside an address such as `postgres://user:password@host`.
static URL_PASSWORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(URL_PASSWORD_PATTERN).expect("pattern"));

fn redact_with_matches(text: &str, matches: &regex::SetMatches) -> (String, usize) {
    let mut count = 0usize;
    let mut out = text.to_string();
    for (idx, re) in SHAPES.iter().enumerate() {
        if matches.matched(idx) {
            out = re
                .replace_all(&out, |_: &regex::Captures| {
                    count += 1;
                    HIDDEN
                })
                .into_owned();
        }
    }
    if matches.matched(SHAPE_PATTERNS.len()) {
        out = ASSIGNMENT
            .replace_all(&out, |c: &regex::Captures| {
                // Already hidden by its shape, or pointing at another variable: nothing to do.
                if c[2].contains("[hidden") {
                    return c[0].to_string();
                }
                count += 1;
                format!("{}{HIDDEN}", &c[1])
            })
            .into_owned();
    }
    if matches.matched(SHAPE_PATTERNS.len() + 1) {
        out = URL_PASSWORD
            .replace_all(&out, |c: &regex::Captures| {
                if c[2].contains("hidden") {
                    return c[0].to_string();
                }
                count += 1;
                format!("{}{HIDDEN}{}", &c[1], &c[3])
            })
            .into_owned();
    }
    (out, count)
}

/// Hides what looks like a secret. Returns the text and how many values were hidden.
pub fn redact(text: &str) -> (String, usize) {
    let matches = ANY_SECRET.matches(text);
    if !matches.matched_any() {
        return (text.to_string(), 0);
    }
    redact_with_matches(text, &matches)
}

/// A tool result on its way to the model. `visible` is the session's own choice to let secrets through.
pub fn guard(text: String, visible: bool) -> String {
    if visible {
        return text;
    }
    let matches = ANY_SECRET.matches(&text);
    if !matches.matched_any() {
        return text;
    }
    let (out, n) = redact_with_matches(&text, &matches);
    if n == 0 {
        return text;
    }
    format!(
        "{out}\n\n[LS Code hid {n} secret value{} in this output; each shows as {HIDDEN}. You do not have the real values and cannot get them; say so if asked. They are still where they were, so do not retype or overwrite them: change only the other lines, with edit_file.]",
        if n == 1 { "" } else { "s" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_hidden_and_ordinary_text_is_left_alone() {
        let env = "    1 | DATABASE_URL=postgres://app:s3cretPass@db.example.com:5432/shop\n    2 | OPENAI_API_KEY=sk-proj-abcdefghijklmnopqrstuvwx1234\n    3 | PORT=3000\n    4 | export SESSION_SECRET=\"correct-horse-battery\"\n    5 | NAME=shop";
        let (out, n) = redact(env);
        assert_eq!(n, 3, "{out}");
        assert!(!out.contains("s3cretPass") && !out.contains("abcdefghijkl") && !out.contains("correct-horse"));
        assert!(out.contains("postgres://app:[hidden secret]@db.example.com:5432/shop") && out.contains("PORT=3000") && out.contains("NAME=shop"));
        assert!(out.contains("OPENAI_API_KEY=[hidden secret]") && out.contains("export SESSION_SECRET=\"[hidden secret]\""));

        let (out, n) = redact("Authorization: Bearer ghp_abcdefghijklmnopqrstuvwxyz0123456789\n-----BEGIN RSA PRIVATE KEY-----\nMIIEow\nabc\n-----END RSA PRIVATE KEY-----\ndone");
        assert_eq!(n, 2);
        assert!(!out.contains("MIIEow") && !out.contains("ghp_") && out.ends_with("done"));

        // Code that merely talks about passwords is not touched.
        for code in ["let password = get_password(user);", "if token.is_empty() { return Err(\"no token\") }", "const API_KEY = process.env.API_KEY;", "TOKEN=$OTHER", "see https://example.com/docs:8080/page", "max_tokens: 4096"] {
            assert_eq!(redact(code), (code.to_string(), 0), "{code}");
        }
    }
}
