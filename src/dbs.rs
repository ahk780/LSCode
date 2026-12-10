//! The database vault: saved databases the model can query by nickname.
//!
//! Like saved servers, the connection details never reach the model. It is given a nickname and a
//! note; LS Code connects from this computer with the address kept in the system keychain, runs the
//! query, and hands back the rows with the host, user and password removed. A database saved as
//! read-only is opened read-only on the server side as well, not just checked here.
//!
//! PostgreSQL and MySQL/MariaDB are supported, with clients built into LS Code.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::settings::home_dir;
use crate::tools::ToolOutput;

const MAX_ROWS: usize = 200;
const MAX_CELL: usize = 300;
const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Postgres,
    Mysql,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Postgres => "PostgreSQL",
            Kind::Mysql => "MySQL",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Db {
    pub kind: Kind,
    /// What the model is told about it.
    #[serde(default)]
    pub note: String,
    /// Only queries that read are allowed, enforced by the database itself.
    pub read_only: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Vault {
    #[serde(default)]
    pub dbs: BTreeMap<String, Db>,
}

static VAULT_CACHE: LazyLock<Mutex<HashMap<PathBuf, (Option<(SystemTime, u64)>, Vault)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn file_stamp(path: &std::path::Path) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

impl Vault {
    fn path() -> PathBuf {
        home_dir().join("databases.json")
    }

    pub fn load() -> Vault {
        let path = Self::path();
        #[cfg(test)]
        if crate::settings::TEST_HOME.with(|h| h.borrow().is_some()) {
            return std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        }
        let stamp = file_stamp(&path);
        if let Ok(cache) = VAULT_CACHE.lock() {
            if let Some((cached_stamp, cached)) = cache.get(&path) {
                if *cached_stamp == stamp {
                    return cached.clone();
                }
            }
        }
        let loaded: Vault = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        if let Ok(mut cache) = VAULT_CACHE.lock() {
            if cache.len() >= 16 {
                cache.clear();
            }
            cache.insert(path, (stamp, loaded.clone()));
        }
        loaded
    }

    fn save(&self) -> Result<(), String> {
        let _ = std::fs::create_dir_all(home_dir());
        let path = Self::path();
        std::fs::write(&path, serde_json::to_string_pretty(self).map_err(|e| e.to_string())?).map_err(|e| format!("could not save the database list: {e}"))?;
        let stamp = file_stamp(&path);
        if let Ok(mut cache) = VAULT_CACHE.lock() {
            cache.insert(path, (stamp, self.clone()));
        }
        Ok(())
    }
}

fn secret_entry(name: &str) -> Option<keyring::Entry> {
    let home = std::env::var("LSCODE_HOME").map(|h| format!("@{h}")).unwrap_or_default();
    keyring::Entry::new("lscode", &format!("db:{name}{home}")).ok()
}

/// The parts of a connection address.
struct Target {
    kind: Kind,
    host: String,
    port: u16,
    user: String,
    password: String,
    database: String,
    /// "disable", "prefer", "require" or "verify-full".
    tls: String,
}

fn parse(url: &str) -> Result<Target, String> {
    const HELP: &str = "Give the address as postgres://user:password@host:5432/database or mysql://user:password@host:3306/database.";
    let u = reqwest::Url::parse(url.trim()).map_err(|_| HELP.to_string())?;
    let kind = match u.scheme() {
        "postgres" | "postgresql" => Kind::Postgres,
        "mysql" | "mariadb" => Kind::Mysql,
        _ => return Err(HELP.to_string()),
    };
    let decode = |s: &str| percent(s);
    let host = u.host_str().ok_or(HELP.to_string())?.trim_matches(['[', ']']).to_string();
    let database = decode(u.path().trim_start_matches('/'));
    if database.is_empty() || u.username().is_empty() {
        return Err(HELP.to_string());
    }
    let param = |names: &[&str]| u.query_pairs().find(|(k, _)| names.contains(&k.as_ref())).map(|(_, v)| v.to_lowercase());
    let tls = match param(&["sslmode", "ssl-mode", "ssl_mode", "ssl"]).as_deref() {
        Some("disable" | "disabled" | "false" | "0") => "disable",
        Some("verify-full" | "verify-ca" | "verify_identity" | "verify_ca") => "verify-full",
        Some("require" | "required" | "true" | "1") => "require",
        // No word about it: PostgreSQL tries encryption and falls back; MySQL connects as its servers usually expect.
        _ if kind == Kind::Postgres => "prefer",
        _ => "disable",
    };
    Ok(Target { kind, host, port: u.port().unwrap_or(if kind == Kind::Postgres { 5432 } else { 3306 }), user: decode(u.username()), password: decode(u.password().unwrap_or("")), database, tls: tls.to_string() })
}

/// Undoes %XX escapes in a part of an address.
fn percent(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn check_name(name: &str) -> Result<String, String> {
    let name = name.trim().to_lowercase();
    if name.is_empty() || name.len() > 30 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("A nickname is up to 30 letters, digits, - or _.".to_string());
    }
    Ok(name)
}

/// Saves a database. Returns its kind.
pub fn add(name: &str, url: &str, read_only: bool, note: &str) -> Result<Kind, String> {
    let name = check_name(name)?;
    let target = parse(url)?;
    secret_entry(&name).ok_or("the system keychain is not available")?.set_password(url.trim()).map_err(|e| format!("could not save to the system keychain: {e}"))?;
    let mut vault = Vault::load();
    vault.dbs.insert(name, Db { kind: target.kind, note: note.trim().chars().take(200).collect(), read_only });
    vault.save()?;
    Ok(target.kind)
}

pub fn remove(name: &str) -> Result<bool, String> {
    let mut vault = Vault::load();
    let had = vault.dbs.remove(name).is_some();
    if let Some(e) = secret_entry(name) {
        let _ = e.delete_credential();
    }
    vault.save()?;
    Ok(had)
}

/// What the model is told: nicknames, kinds and notes, nothing about where they are.
pub fn list_for_model(vault: &Vault) -> String {
    vault
        .dbs
        .iter()
        .map(|(name, d)| format!("{name} ({}, {}){}", d.kind.label(), if d.read_only { "read-only" } else { "changes allowed, with the user's OK" }, if d.note.is_empty() { String::new() } else { format!(": {}", d.note) }))
        .collect::<Vec<_>>()
        .join("\n")
}

/// True when the statement only reads. It errs on the side of "no": anything unsure is treated as a change.
pub fn is_read_query(sql: &str) -> bool {
    // Comments out, then one statement only.
    let mut text = String::new();
    for line in sql.lines() {
        text.push_str(line.split("--").next().unwrap_or(""));
        text.push(' ');
    }
    while let (Some(a), Some(b)) = (text.find("/*"), text.find("*/")) {
        if b < a {
            return false;
        }
        text.replace_range(a..b + 2, " ");
    }
    // A comment that never closes could be hiding anything.
    if text.contains("/*") || text.contains("*/") {
        return false;
    }
    let text = text.trim().trim_end_matches(';').trim().to_lowercase();
    if text.is_empty() || text.contains(';') {
        return false;
    }
    let words: Vec<&str> = text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').filter(|w| !w.is_empty()).collect();
    let reads = matches!(words.first().copied(), Some("select" | "show" | "explain" | "describe" | "desc" | "with" | "values" | "table"));
    const CHANGES: [&str; 22] = ["insert", "update", "delete", "drop", "alter", "create", "truncate", "grant", "revoke", "merge", "call", "copy", "into", "replace", "lock", "vacuum", "reindex", "refresh", "do", "set", "execute", "analyze"];
    reads && !words.iter().any(|w| CHANGES.contains(w))
}

fn cell(v: Option<&str>) -> String {
    match v {
        None => "NULL".to_string(),
        Some(s) => {
            let one_line = s.replace(['\n', '\r'], " ");
            if one_line.chars().count() > MAX_CELL { format!("{}…", one_line.chars().take(MAX_CELL).collect::<String>()) } else { one_line }
        }
    }
}

/// Total characters returned from one SQL query so wide rows never blow up context.
const MAX_TABLE_CHARS: usize = 30_000;

/// Rows as text the model reads easily: a header line, then one line per row.
fn table(columns: &[String], rows: &[Vec<String>], total: usize, affected: Option<u64>) -> String {
    if columns.is_empty() {
        return match affected {
            Some(n) => format!("Done. {n} row{} affected.", if n == 1 { "" } else { "s" }),
            None => "Done.".to_string(),
        };
    }
    let mut out = columns.join(" | ");
    out.push('\n');
    let mut shown = 0usize;
    for r in rows {
        let line = r.join(" | ");
        if shown > 0 && out.len() + line.len() + 1 > MAX_TABLE_CHARS {
            break;
        }
        out.push_str(&line);
        out.push('\n');
        shown += 1;
    }
    if total > shown {
        out.push_str(&format!("({total} rows; the first {shown} are shown. Add a LIMIT or a narrower WHERE to see others.)"));
    } else {
        out.push_str(&format!("({total} row{})", if total == 1 { "" } else { "s" }));
    }
    out
}

#[derive(Debug)]
struct NoVerify(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for NoVerify {
    fn verify_server_cert(&self, _: &rustls::pki_types::CertificateDer<'_>, _: &[rustls::pki_types::CertificateDer<'_>], _: &rustls::pki_types::ServerName<'_>, _: &[u8], _: rustls::pki_types::UnixTime) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, message: &[u8], cert: &rustls::pki_types::CertificateDer<'_>, dss: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, message: &[u8], cert: &rustls::pki_types::CertificateDer<'_>, dss: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Encryption settings, cached once per verify mode so TLS root stores are never rebuilt per query.
fn tls_config(verify: bool) -> Result<rustls::ClientConfig, String> {
    static VERIFY: OnceLock<rustls::ClientConfig> = OnceLock::new();
    static NO_VERIFY: OnceLock<rustls::ClientConfig> = OnceLock::new();
    let slot = if verify { &VERIFY } else { &NO_VERIFY };
    if let Some(cfg) = slot.get() {
        return Ok(cfg.clone());
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().map_err(|e| e.to_string())?;
    let built = if verify {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        builder.with_root_certificates(roots).with_no_client_auth()
    } else {
        builder.dangerous().with_custom_certificate_verifier(Arc::new(NoVerify(provider))).with_no_client_auth()
    };
    let _ = slot.set(built.clone());
    Ok(built)
}

/// Ensures the background Postgres connection driver is always aborted even if the query future is cancelled.
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);
impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

type Rows = (Vec<String>, Vec<Vec<String>>, usize, Option<u64>);

async fn run_postgres(t: &Target, sql: &str, read_only: bool) -> Result<Rows, String> {
    use tokio_postgres::SimpleQueryMessage;
    use tokio_postgres::config::SslMode;
    let mut cfg = tokio_postgres::Config::new();
    cfg.host(&t.host).port(t.port).user(&t.user).password(&t.password).dbname(&t.database).application_name("lscode").connect_timeout(Duration::from_secs(20));
    cfg.ssl_mode(match t.tls.as_str() {
        "disable" => SslMode::Disable,
        "prefer" => SslMode::Prefer,
        _ => SslMode::Require,
    });
    let tls = tokio_postgres_rustls::MakeRustlsConnect::new(tls_config(t.tls == "verify-full")?);
    let (client, connection) = cfg.connect(tls).await.map_err(|e| pg_error(&e))?;
    let _driver = AbortOnDrop(tokio::spawn(connection));
    if read_only {
        // The server itself refuses changes for the rest of this connection.
        client.batch_execute("SET default_transaction_read_only = on").await.map_err(|e| pg_error(&e))?;
    }
    // Stream rows without materializing the entire result set into RAM.
    let stream = client.simple_query_raw(sql).await.map_err(|e| pg_error(&e))?;
    futures_util::pin_mut!(stream);
    let (mut columns, mut rows, mut total, mut affected) = (Vec::new(), Vec::new(), 0usize, None);
    while let Some(msg) = stream.next().await {
        match msg.map_err(|e| pg_error(&e))? {
            SimpleQueryMessage::Row(row) => {
                if columns.is_empty() {
                    columns = row.columns().iter().map(|c| c.name().to_string()).collect();
                }
                total += 1;
                if rows.len() < MAX_ROWS {
                    rows.push((0..row.len()).map(|i| cell(row.get(i))).collect());
                }
            }
            SimpleQueryMessage::CommandComplete(n) => affected = Some(n),
            _ => {}
        }
    }
    Ok((columns, rows, total, affected))
}

/// The database's own words for what went wrong, which is what helps fix a query.
fn pg_error(e: &tokio_postgres::Error) -> String {
    match e.as_db_error() {
        Some(db) => {
            let mut s = db.message().to_string();
            if let Some(d) = db.detail() {
                s.push_str(&format!(" ({d})"));
            }
            if let Some(h) = db.hint() {
                s.push_str(&format!(" Hint: {h}"));
            }
            s
        }
        None => e.to_string(),
    }
}

async fn run_mysql(t: &Target, sql: &str, read_only: bool) -> Result<Rows, String> {
    use mysql_async::prelude::Queryable;
    let mut opts = mysql_async::OptsBuilder::default().ip_or_hostname(t.host.clone()).tcp_port(t.port).user(Some(t.user.clone())).pass(Some(t.password.clone())).db_name(Some(t.database.clone()));
    if t.tls != "disable" {
        opts = opts.ssl_opts(Some(mysql_async::SslOpts::default().with_danger_accept_invalid_certs(t.tls != "verify-full").with_danger_skip_domain_validation(t.tls != "verify-full")));
    }
    let mut conn = mysql_async::Conn::new(opts).await.map_err(|e| e.to_string())?;
    let result = async {
        if read_only {
            conn.query_drop("SET SESSION TRANSACTION READ ONLY").await.map_err(|e| e.to_string())?;
        }
        let mut res = conn.query_iter(sql).await.map_err(|e| e.to_string())?;
        let columns: Vec<String> = res.columns().map(|c| c.iter().map(|c| c.name_str().to_string()).collect()).unwrap_or_default();
        let affected = res.affected_rows();
        let mut total = 0usize;
        let mut rows: Vec<Vec<String>> = Vec::new();
        // Stream rows one at a time, retaining at most MAX_ROWS in memory.
        res.for_each(|row: mysql_async::Row| {
            total += 1;
            if rows.len() < MAX_ROWS {
                rows.push(
                    (0..row.len())
                        .map(|i| match row.as_ref(i) {
                            None | Some(mysql_async::Value::NULL) => "NULL".to_string(),
                            Some(mysql_async::Value::Bytes(b)) => cell(Some(&String::from_utf8_lossy(b))),
                            Some(v) => cell(Some(v.as_sql(true).trim_matches('\''))),
                        })
                        .collect(),
                );
            }
        })
        .await
        .map_err(|e| e.to_string())?;
        Ok((columns, rows, total, Some(affected)))
    }
    .await;
    let _ = conn.disconnect().await;
    result
}

/// Takes out anything that says where the database is or how to get in.
fn redact(text: &str, t: &Target) -> String {
    let mut out = text.to_string();
    for secret in [&t.password, &t.host, &t.user] {
        if secret.len() >= 4 {
            out = out.replace(secret.as_str(), "[hidden]");
        }
    }
    out
}

/// Runs one statement on a saved database.
pub async fn query(name: &str, sql: &str, cancel: &CancellationToken) -> ToolOutput {
    let vault = Vault::load();
    let Some(db) = vault.dbs.get(name).cloned() else { return ToolOutput::err(format!("There is no saved database called \"{name}\".")) };
    let name_owned = name.to_string();
    let url = tokio::task::spawn_blocking(move || secret_entry(&name_owned).and_then(|e| e.get_password().ok())).await.ok().flatten();
    let Some(url) = url else {
        return ToolOutput::err(format!("The address of \"{name}\" is missing from this computer's keychain. The user can save it again with /db add."));
    };
    let target = match parse(&url) {
        Ok(t) => t,
        Err(_) => return ToolOutput::err(format!("The saved address of \"{name}\" cannot be read. The user can save it again with /db add.")),
    };
    // Changes are shut out on the server for read-only databases, and for anything that is meant to be a read.
    let read_only = db.read_only || is_read_query(sql);
    let work = async {
        match target.kind {
            Kind::Postgres => run_postgres(&target, sql, read_only).await,
            Kind::Mysql => run_mysql(&target, sql, read_only).await,
        }
    };
    let outcome = tokio::select! {
        _ = cancel.cancelled() => return ToolOutput::err("Stopped."),
        r = tokio::time::timeout(TIMEOUT, work) => r,
    };
    match outcome {
        Err(_) => ToolOutput::err("The query did not finish within 60 seconds and was stopped. Narrow it with a WHERE or a LIMIT."),
        Ok(Err(e)) => ToolOutput::err(redact(&format!("The database answered with an error: {e}"), &target)),
        Ok(Ok((columns, rows, total, affected))) => ToolOutput { ok: true, content: redact(&table(&columns, &rows, total, affected), &target) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_are_told_from_changes() {
        for q in ["select * from users limit 5", "SELECT count(*)\nFROM orders -- how many\n;", "with t as (select 1) select * from t", "show tables", "EXPLAIN select 1", "/* note */ select 1", "describe users"] {
            assert!(is_read_query(q), "{q}");
        }
        for q in ["delete from users", "select 1; drop table users", "with d as (delete from users returning *) select * from d", "select * into backup from users", "update users set admin = true", "", "explain analyze delete from users", "set role admin", "select 1 /* unclosed"] {
            assert!(!is_read_query(q), "{q}");
        }
    }

    #[test]
    fn addresses_are_understood() {
        let t = parse("postgresql://app:p%40ss%2Fword@db.example.com/shop?schema=public&sslmode=require").unwrap();
        assert_eq!((t.kind, t.host.as_str(), t.port, t.user.as_str(), t.password.as_str(), t.database.as_str(), t.tls.as_str()), (Kind::Postgres, "db.example.com", 5432, "app", "p@ss/word", "shop", "require"));
        let t = parse("mysql://root:secret@127.0.0.1:3307/app").unwrap();
        assert_eq!((t.kind, t.port, t.tls.as_str()), (Kind::Mysql, 3307, "disable"));
        assert_eq!(parse("postgres://u:p@h/db").unwrap().tls, "prefer");
        assert!(parse("sqlite:///x.db").is_err() && parse("postgres://h/db").is_err() && parse("postgres://u:p@h").is_err() && parse("not an address").is_err());
    }

    #[test]
    fn results_read_as_a_small_table_and_hide_the_connection() {
        let t = parse("postgres://appuser:hunter2secret@db.internal.example.com/shop").unwrap();
        let text = table(&["id".into(), "email".into()], &[vec!["1".into(), "a@x.com".into()], vec!["2".into(), "NULL".into()]], 2, None);
        assert_eq!(text, "id | email\n1 | a@x.com\n2 | NULL\n(2 rows)");
        assert_eq!(table(&[], &[], 0, Some(3)), "Done. 3 rows affected.");
        assert!(table(&["n".into()], &[vec!["1".into()]], 500, None).contains("500 rows; the first 1 are shown"));
        let msg = redact("connection to db.internal.example.com failed for user appuser with hunter2secret", &t);
        assert_eq!(msg, "connection to [hidden] failed for user [hidden] with [hidden]");
        assert_eq!(cell(Some("a\nb")), "a b");
    }
}

#[cfg(test)]
mod live {
    use super::*;

    /// Run by hand against a real server: LSCODE_TEST_DB=<address> cargo test live -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn live_query() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let t = parse(&std::env::var("LSCODE_TEST_DB").unwrap()).unwrap();
        let sql = std::env::var("LSCODE_TEST_SQL").unwrap_or_else(|_| "select 1 as connected".to_string());
        let started = std::time::Instant::now();
        let r = tokio::time::timeout(Duration::from_secs(30), async {
            match t.kind {
                Kind::Postgres => run_postgres(&t, &sql, true).await,
                Kind::Mysql => run_mysql(&t, &sql, true).await,
            }
        })
        .await;
        println!("after {:?}: {r:?}", started.elapsed());
    }
}
