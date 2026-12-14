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
    // Stripe secret and restricted keys and webhook signing secrets (the publishable pk_ keys are public).
    r"\b(?:sk|rk)_(?:live|test)_[0-9A-Za-z]{20,}\b",
    r"\bwhsec_[0-9A-Za-z]{24,}\b",
    // npm tokens, PyPI tokens (pypi.org and test.pypi.org macaroons both start "AgE"), Hugging Face tokens.
    r"\bnpm_[0-9A-Za-z]{36,}\b",
    r"\bpypi-AgE[A-Za-z0-9_\-]{30,}",
    r"\bhf_(?:oauth_)?[A-Za-z0-9]{30,}\b",
    // Telegram bot tokens.
    r"\b[0-9]{8,10}:AA[A-Za-z0-9_\-]{33}",
    // Discord bot tokens (base64 user ID . timestamp . HMAC).
    r"\b[MN][A-Za-z0-9_\-]{23,28}\.[A-Za-z0-9_\-]{6}\.[A-Za-z0-9_\-]{27,40}\b",
    // JSON web tokens.
    r"\beyJ[A-Za-z0-9_\-]{10,}\.eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}",
];

// Groups: 1 everything before the value, 2 a quote before the name, 3 the name, 4 a quote before the
// value, 5 the value, 6 the character right after it when that is a bracket or a quote.
const ASSIGNMENT_PATTERN: &str = r#"(?m)^((?:\s*\d+ \| )?\s*(?:-\s+)?(?:export\s+|set\s+|\$env:)?(?://\S*?/:)?(["']?)([A-Za-z0-9_.\-]*?(?i:secret|token|passw|passphrase|api[_\-]?key|private[_\-]?key|access[_\-]?key|cred|auth)[A-Za-z0-9_.\-]*)["']?[ \t]*(?:=>|:=|[=:])[ \t]*(["']?))([^\s"'(){}\[\]<>$]{8,})([(\["']?)"#;
const URL_PASSWORD_PATTERN: &str = r"([a-z][a-z0-9+.\-]*://[^\s:/@]+:)([^\s@/]{4,})(@)";
// Groups: 1 everything before the value, 2 the name, 3 the value.
const JSON_PATTERN: &str = r#"("([A-Za-z0-9_.\-]*?(?i:secret|token|passw|passphrase|api[_\-]?key|private[_\-]?key|access[_\-]?key|cred|auth)[A-Za-z0-9_.\-]*)"[ \t]*:[ \t]*")((?:[^"\\\s]|\\\S){8,})""#;
// Groups: 1 everything before the value, 2 the value. After a quote the word must touch both the
// quote and the equals sign, so a string such as `"password = form.password"` is left alone.
const CONN_PASSWORD_PATTERN: &str = r#"(?i)((?:;[ \t]*(?:password|pwd)[ \t]*|["']password)=[ \t]*)([^;"'\s\[{$<*][^;"'\r\n]{3,})"#;

/// Single-pass DFA check across all patterns so clean outputs skip cloning and every regex walk.
static ANY_SECRET: LazyLock<RegexSet> = LazyLock::new(|| {
    let mut all: Vec<&str> = Vec::with_capacity(SHAPE_PATTERNS.len() + 4);
    all.extend_from_slice(SHAPE_PATTERNS);
    all.push(ASSIGNMENT_PATTERN);
    all.push(URL_PASSWORD_PATTERN);
    all.push(JSON_PATTERN);
    all.push(CONN_PASSWORD_PATTERN);
    RegexSet::new(all).expect("pattern set")
});

/// Whole matches that are secrets by their shape.
static SHAPES: LazyLock<Vec<Regex>> = LazyLock::new(|| SHAPE_PATTERNS.iter().map(|p| Regex::new(p).expect("pattern")).collect());

/// `NAME=value` and `name: value` lines where the name says the value is secret: env files, shell
/// exports, printed environments, docker-compose `- NAME=value` lists, INI files (~/.aws/credentials,
/// ~/.pypirc), YAML (Kubernetes secrets), `'name' => 'value'` and the `//registry/:_authToken=` lines
/// of .npmrc. The optional start covers the line numbers that file reads carry.
static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(ASSIGNMENT_PATTERN).expect("pattern"));

/// Upper-case environment names, unquoted, as in `.env` files and `export` lines. Their values are
/// hidden whatever they look like, as they always were; names in other cases (which code uses too)
/// go through `secret_name` and `secret_value`.
static ENV_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z0-9_]*(?:SECRET|TOKEN|PASSWORD|PASSWD|API_?KEY|PRIVATE_?KEY|ACCESS_?KEY|CREDENTIALS?|AUTH)[A-Z0-9_]*$").expect("pattern"));

/// The password inside an address such as `postgres://user:password@host`.
static URL_PASSWORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(URL_PASSWORD_PATTERN).expect("pattern"));

/// `"name": "value"` pairs anywhere in a line, so minified JSON (`~/.docker/config.json`) is read too.
static JSON: LazyLock<Regex> = LazyLock::new(|| Regex::new(JSON_PATTERN).expect("pattern"));

/// The password in a connection string: `Server=db;User Id=sa;Password=...;` (.NET) or `;PWD=...;` (ODBC).
static CONN_PASSWORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(CONN_PASSWORD_PATTERN).expect("pattern"));

/// Words in a name that say its value is secret. `key` counts only after one of `KEY_QUALIFIERS`.
const SECRET_WORDS: &[&str] = &["secret", "token", "password", "passwd", "passphrase", "apikey", "privatekey", "accesskey", "secretkey"];
const KEY_QUALIFIERS: &[&str] = &["api", "private", "access", "secret"];
/// Words that make a name only a loose hint: `auth: firebase` is a setting, `"auth": "dXNl..."` a secret.
const LOOSE_WORDS: &[&str] = &["auth", "credential", "credentials", "creds"];
/// A name ending in one of these is about a secret, not the secret: `token_url`, `secretName`,
/// `password_field`, `authDomain`, `credential.helper`, `aws_access_key_id`.
const NOT_SECRET_LAST_WORDS: &[&str] = &[
    "url", "uri", "urls", "endpoint", "path", "file", "dir", "field", "header", "name", "id", "type", "mode", "method", "count", "limit", "size", "length", "len", "ttl", "expiry", "expires", "expiration", "timeout", "lifetime", "budget", "usage", "rate", "window", "cache", "prefix", "suffix", "format", "version", "ref", "enabled", "disabled", "required", "label", "placeholder", "hint", "env", "var", "policy", "scope", "scopes", "location", "store", "helper", "provider", "domain", "host", "server", "realm", "issuer", "audience", "algorithm", "alg", "strategy", "flow", "redirect", "callback", "rule", "rules", "pattern", "regex", "min", "max", "validator", "error", "message", "msg", "text", "title", "description", "example", "kind", "schema",
];
/// Plain words that config files put next to secret-sounding names and that are not secrets.
const NOT_SECRET_VALUES: &[&str] = &["required", "optional", "disabled", "enabled", "redacted", "undefined", "readonly", "writeonly", "sensitive", "inherited", "anonymous", "implicit", "explicit", "internal", "external", "automatic", "nullable", "protected", "credential", "credentials"];

/// What a name says about its value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SecretName {
    /// Nothing, or it is a setting about a secret (`token_url`, `max_tokens`, `author`).
    No,
    /// Only `auth` or `credentials`: a secret unless the value is a plain word.
    Loose,
    /// secret, token, password, passphrase, an API / private / access / secret key.
    Yes,
}

/// The lower-case words of a name: `aws_secret_access_key`, `stripeSecretKey`, `x-api-key`,
/// `_authToken`, `APIKey` all split where a reader would.
fn name_words(name: &str) -> Vec<String> {
    let mut words = Vec::new();
    for part in name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|p| !p.is_empty()) {
        let chars: Vec<char> = part.chars().collect();
        let mut start = 0;
        for i in 1..chars.len() {
            let (prev, cur) = (chars[i - 1], chars[i]);
            let next_lower = chars.get(i + 1).is_some_and(char::is_ascii_lowercase);
            if cur.is_ascii_uppercase() && (!prev.is_ascii_uppercase() || next_lower) {
                words.push(chars[start..i].iter().collect::<String>().to_ascii_lowercase());
                start = i;
            }
        }
        words.push(chars[start..].iter().collect::<String>().to_ascii_lowercase());
    }
    words
}

/// Whether a name holds a secret: one of its words says so and its last word does not make it a
/// setting about the secret.
fn secret_name(name: &str) -> SecretName {
    let words = name_words(name);
    match words.last() {
        Some(last) if !NOT_SECRET_LAST_WORDS.contains(&last.as_str()) => {}
        _ => return SecretName::No,
    }
    let strong = words.iter().enumerate().any(|(i, w)| {
        SECRET_WORDS.contains(&w.as_str())
            // accesstoken, clientsecret, dbpassword
            || ["token", "secret", "password", "passwd"].iter().any(|s| w.len() > s.len() && w.ends_with(s))
            || (w == "key" && i > 0 && KEY_QUALIFIERS.contains(&words[i - 1].as_str()))
    });
    if strong {
        SecretName::Yes
    } else if words.iter().any(|w| LOOSE_WORDS.contains(&w.as_str())) {
        SecretName::Loose
    } else {
        SecretName::No
    }
}

/// Whether the value next to a secret-sounding name is a secret rather than a label, a placeholder, a
/// path or code. `quoted` values are literals; unquoted ones may be code such as
/// `password: hashedPassword,`, `token = self.config.token` or `secret = shared_secret`.
fn secret_value(name: SecretName, value: &str, quoted: bool) -> bool {
    let lower = value.to_ascii_lowercase();
    if name == SecretName::No
        || value.contains("[hidden")
        // `${VAR}`, `{0}`, `<your-key>`, `****`, `%APPDATA%`, and `Token::Expired` / `token == x` read as
        // `Token:` / `token =` followed by more of the operator.
        || value.starts_with(['$', '{', '<', '*', '%', ':', '='])
        || ["~/", "./", "../"].iter().any(|p| value.starts_with(p))
        || NOT_SECRET_VALUES.contains(&lower.as_str())
        // "Password", "API_KEY", "access-token": the name again, not a value.
        || name_words(value).iter().all(|w| SECRET_WORDS.contains(&w.as_str()) || LOOSE_WORDS.contains(&w.as_str()) || KEY_QUALIFIERS.contains(&w.as_str()) || w == "key")
    {
        return false;
    }
    // Placeholders: `lsk_your_key`, `YOUR_API_KEY`, `sk-ant-oat01-…`, `xxxxxxxx`, and constant or
    // environment names such as `NPM_TOKEN_NAME`.
    let first = value.chars().next().unwrap_or(' ');
    if value.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w.eq_ignore_ascii_case("your"))
        || value.contains('…')
        || value.contains("...")
        || value.chars().all(|c| c == first)
        || (value.contains('_') && value.chars().all(|c| c.is_ascii_uppercase() || c == '_'))
    {
        return false;
    }
    // `auth: firebase`, `auth: basic-auth`, `credentials: Inherited`: a setting.
    let plain_word = |v: &str| v.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && v.chars().skip(1).all(|c| c.is_ascii_lowercase() || c == '-');
    if name == SecretName::Loose && plain_word(value) {
        return false;
    }
    if quoted {
        return true;
    }
    if value.ends_with([',', ';']) {
        return false;
    }
    let ident = |s: &str| s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    // A member path: os.environ, req.body.password, v.webhook_token, process.env.API_KEY, Config::default.
    let segments: Vec<&str> = value.split("::").flat_map(|s| s.split('.')).collect();
    if segments.len() > 1 && segments.iter().all(|s| ident(s)) {
        return false;
    }
    // A variable or type name: shared_secret, hashedPassword, HTTPBasicAuth (words, no digits).
    if ident(value) && !value.chars().any(|c| c.is_ascii_digit()) {
        let words = name_words(value);
        if value.contains('_') || (words.len() > 1 && words.iter().all(|w| w.len() >= 3)) {
            return false;
        }
    }
    true
}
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
                let (name, value) = (&c[3], &c[5]);
                let after = c.get(6).map_or("", |m| m.as_str());
                let hide = if c[2].is_empty() && ENV_NAME.is_match(name) {
                    // Already hidden by its shape: nothing to do.
                    !value.contains("[hidden")
                } else {
                    // `token = make_token(user)`, `secret = os.environ["X"]`: code, not a value.
                    !after.starts_with(['(', '[']) && secret_value(secret_name(name), value, !c[4].is_empty())
                };
                if !hide {
                    return c[0].to_string();
                }
                count += 1;
                format!("{}{HIDDEN}{after}", &c[1])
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
    if matches.matched(SHAPE_PATTERNS.len() + 2) {
        out = JSON
            .replace_all(&out, |c: &regex::Captures| {
                if !secret_value(secret_name(&c[2]), &c[3], true) {
                    return c[0].to_string();
                }
                count += 1;
                format!("{}{HIDDEN}\"", &c[1])
            })
            .into_owned();
    }
    if matches.matched(SHAPE_PATTERNS.len() + 3) {
        out = CONN_PASSWORD
            .replace_all(&out, |c: &regex::Captures| {
                // The value runs to the next `;` or quote; spaces before it stay.
                let value = c[2].trim_end();
                if !secret_value(SecretName::Yes, value, true) {
                    return c[0].to_string();
                }
                count += 1;
                format!("{}{HIDDEN}{}", &c[1], &c[2][value.len()..])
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

    #[test]
    fn credential_files_in_other_formats_lose_their_secrets_and_keep_the_rest() {
        // Vendor tokens are put together here so this file does not itself look like it holds one.
        let stripe = format!("sk_{}_51HqLyjWDarjtT1zdp7dcXYZabc123", "live");
        let restricted = format!("rk_{}_51HqLyjWDarjtT1zdp7dcXYZabc123", "test");
        let webhook = format!("whsec_{}", "MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw");
        let npm = format!("npm_{}", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8");
        let pypi = format!("pypi-{}", "AgEIcHlwaS5vcmcCJGE4ZjVmMTY3LWY0NGYtNDk2NC1lNmM5");
        let hf = format!("hf_{}", "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789");
        // (text, values that must be gone, text that must stay with @@ standing for HIDDEN, how many were hidden)
        let cases: Vec<(String, Vec<&str>, Vec<&str>, usize)> = vec![
            // ~/.aws/credentials: the secret key and session token go, not only the key ID.
            (
                "[default]\naws_access_key_id = AKIAIOSFODNN7EXAMPLE\naws_secret_access_key = wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY\naws_session_token = IQoJb3JpZ2luX2VjEXAMPLE0123456789\nregion = us-east-1".into(),
                vec!["AKIAIOSFODNN7EXAMPLE", "wJalrXUtnFEMI", "IQoJb3JpZ2lu"],
                vec!["aws_access_key_id = @@", "aws_secret_access_key = @@", "aws_session_token = @@", "region = us-east-1"],
                3,
            ),
            // docker-compose environment list, as a file read shows it.
            (
                "   12 |     environment:\n   13 |       - POSTGRES_PASSWORD=Sup3rS3cretValue\n   14 |       - JWT_SECRET=a8f5f167f44f4964e6c998dee827110c\n   15 |       - POSTGRES_DB=shop".into(),
                vec!["Sup3rS3cretValue", "a8f5f167"],
                vec!["   13 |       - POSTGRES_PASSWORD=@@", "   14 |       - JWT_SECRET=@@", "   15 |       - POSTGRES_DB=shop"],
                2,
            ),
            // .npmrc: an npm token by its shape, an older token by its name.
            (
                format!("//registry.npmjs.org/:_authToken={npm}\n//npm.pkg.github.com/:_authToken={}-{}\nregistry=https://registry.npmjs.org/", "0f3c2b1a-9d8e", "4f7a-b6c5-d4e3f2a1b0c9"),
                vec!["npm_A1b2", "0f3c2b1a"],
                vec!["//registry.npmjs.org/:_authToken=@@", "//npm.pkg.github.com/:_authToken=@@", "registry=https://registry.npmjs.org/"],
                2,
            ),
            // appsettings.json: a .NET connection string, a JSON pair, a Stripe key.
            (
                format!("{{\n  \"ConnectionStrings\": {{ \"Default\": \"Server=db;Database=app;User Id=sa;Password=P@ssw0rd!2026;\" }},\n  \"DB_PASSWORD\": \"hunter2-prod-Xy9\",\n  \"stripeSecretKey\": \"{stripe}\",\n  \"Logging\": {{ \"LogLevel\": {{ \"Default\": \"Information\" }} }}\n}}"),
                vec!["P@ssw0rd", "hunter2-prod", "sk_live_"],
                vec!["User Id=sa;Password=@@;\" }", "\"DB_PASSWORD\": \"@@\",", "\"stripeSecretKey\": \"@@\",", "\"Default\": \"Information\""],
                3,
            ),
            // A Kubernetes secret.
            (
                "apiVersion: v1\nkind: Secret\nmetadata:\n  name: db-credentials\ndata:\n  username: YWRtaW4=\n  password: UzNjcjN0UGFzc3dvcmQhMjAyNg==".into(),
                vec!["UzNjcjN0"],
                vec!["kind: Secret", "  name: db-credentials", "  username: YWRtaW4=", "  password: @@"],
                1,
            ),
            // ~/.pypirc: a PyPI token by its shape, a password by its name.
            (
                format!("[pypi]\nusername = __token__\npassword = {pypi}\n[testpypi]\nusername = alice\npassword = c0rrect-h0rse-b4ttery"),
                vec!["pypi-AgE", "c0rrect"],
                vec!["username = __token__", "username = alice", "password = @@"],
                2,
            ),
            // ~/.docker/config.json is one line of JSON; the credential store's name is not a secret.
            (
                "{\"auths\":{\"ghcr.io\":{\"auth\":\"dXNlcjpnaHBfQWJDZEVmR2hJaktsTW5PcFFyU3RVdld4WXowMTIzNDU2Nzg=\"}},\"credsStore\":\"desktop\"}".into(),
                vec!["dXNlcjpn"],
                vec!["{\"auths\":{\"ghcr.io\":{\"auth\":\"@@\"}},\"credsStore\":\"desktop\"}"],
                1,
            ),
            // Stripe secret, restricted and webhook keys; the publishable key is public and stays.
            (
                format!("STRIPE_SECRET_KEY={stripe}\nSTRIPE_RESTRICTED={restricted}\nSTRIPE_WEBHOOK_SECRET={webhook}\nSTRIPE_PUBLISHABLE_KEY=pk_live_51HqLyjWDarjtT1zdp7dcXYZ"),
                vec!["sk_live_", "rk_test_", "whsec_"],
                vec!["STRIPE_SECRET_KEY=@@", "STRIPE_RESTRICTED=@@", "STRIPE_WEBHOOK_SECRET=@@", "STRIPE_PUBLISHABLE_KEY=pk_live_51HqLyjWDarjtT1zdp7dcXYZ"],
                3,
            ),
            // A Hugging Face token in a command.
            (format!("huggingface-cli login --token {hf}"), vec!["hf_AbCd"], vec!["huggingface-cli login --token @@"], 1),
            // Java properties, YAML, PHP and Go, in other cases than NAME=value.
            (
                "spring.datasource.password=s3cr3t-Pa55\njwt.secret: 9f86d081884c7d659a2feaa0c55ad015\n    'password' => 'Tr0ub4dor&3',\ndbPassword := \"xK9#mP2vLq\"".into(),
                vec!["s3cr3t-Pa55", "9f86d081", "Tr0ub4dor", "xK9#mP2vLq"],
                vec!["spring.datasource.password=@@", "jwt.secret: @@", "    'password' => '@@',", "dbPassword := \"@@\""],
                4,
            ),
            // Several pairs on one line.
            (
                "{\"access_token\":\"a1b2c3d4e5f6g7h8\",\"token_type\":\"Bearer\",\"refresh_token\":\"z9y8x7w6v5u4t3s2\"}".into(),
                vec!["a1b2c3d4", "z9y8x7w6"],
                vec!["{\"access_token\":\"@@\",\"token_type\":\"Bearer\",\"refresh_token\":\"@@\"}"],
                2,
            ),
        ];
        for (text, gone, kept, count) in &cases {
            let (out, n) = redact(text);
            assert_eq!(n, *count, "{text}\n---\n{out}");
            for g in gone {
                assert!(!out.contains(g), "{g} is still in:\n{out}");
            }
            for k in kept {
                let k = k.replace("@@", HIDDEN);
                assert!(out.contains(&k), "{k} is missing from:\n{out}");
            }
            // What is hidden stays hidden: a second pass finds nothing more.
            assert_eq!(redact(&out), (out.clone(), 0), "{out}");
        }

        // Code, settings about secrets and labels are left alone.
        for code in [
            "password: hashedPassword,",
            "    token = request.headers.get(\"X-Token\")",
            "    api_key = settings.OPENAI_API_KEY",
            "    secret = os.environ[\"APP_SECRET\"]",
            "    password = form.password.data",
            "secret = shared_secret_value",
            "    token: tokenResponse.accessToken",
            "    secret_key: Option<String>,",
            "token_url: https://oauth2.googleapis.com/token",
            "max_tokens: 100000000",
            "secretName: my-app-tls",
            "password_file: /run/secrets/db_password",
            "credentials: ~/.config/gcloud/creds.json",
            "\"author\": \"janedoe-example\"",
            "\"tokenizer\": \"cl100k_base_v2\"",
            "auth: firebase",
            "auth_type: oauth2-client",
            "\"auth\": \"required\"",
            "\"password\": \"Password\"",
            "\"token\": \"ACCESS_TOKEN\"",
            "credential.helper=manager-core",
            "passwordless: required-for-admins",
            "  password: ${DB_PASSWORD}",
            "    token: ${{ secrets.GITHUB_TOKEN }}",
            "Server=db;Database=app;Password=${DB_PASS};",
            "conn = f\"Server=db;Password={password};\"",
            "STRIPE_PUBLISHABLE_KEY=pk_live_51HqLyjWDarjtT1zdp7dcXYZ",
            "  name: db-credentials",
            // Rust paths and comparisons, and a string that only starts like a connection string.
            "            Token::Unreachable => Err(RENEW_UNREACHABLE.to_string()),",
            "token == expected_token_value",
            "            \"    password = form.password.data\",",
            // Placeholders and member paths found in real code.
            "    api_key=\"lsk_your_key\",",
            "\"secret\": \"YOUR_CLIENT_SECRET\"",
            "placeholder='{\"claudeAiOauth\":{\"accessToken\":\"sk-ant-oat01-…\",\"refreshToken\":\"sk-ant-ort01-...\"}}'",
            "    tokenHash: v.blog_webhook_token_hash || \"\",",
            "password: xxxxxxxxxxxx",
            "    secret: NPM_TOKEN_NAME",
        ] {
            assert_eq!(redact(code), (code.to_string(), 0), "{code}");
        }
    }

    #[test]
    fn names_are_read_word_by_word() {
        assert_eq!(name_words("aws_secret_access_key"), ["aws", "secret", "access", "key"]);
        assert_eq!(name_words("stripeSecretKey"), ["stripe", "secret", "key"]);
        assert_eq!(name_words("//registry/:_authToken"), ["registry", "auth", "token"]);
        assert_eq!(name_words("APIKey"), ["api", "key"]);
        assert_eq!(name_words("x-api-key"), ["x", "api", "key"]);
        for name in ["aws_secret_access_key", "stripeSecretKey", "x-api-key", "_authToken", "clientsecret", "DB_PASSWORD", "passphrase", "private_key", "jwt.secret", "aws_session_token"] {
            assert_eq!(secret_name(name), SecretName::Yes, "{name}");
        }
        for name in ["auth", "_auth", "basic_auth", "credentials"] {
            assert_eq!(secret_name(name), SecretName::Loose, "{name}");
        }
        for name in ["author", "tokenizer", "max_tokens", "token_url", "aws_access_key_id", "secretName", "publicKey", "passwordless", "credit", "oauth", "credsStore", "password_field"] {
            assert_eq!(secret_name(name), SecretName::No, "{name}");
        }
    }
}
