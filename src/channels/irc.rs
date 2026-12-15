//! Native Async IRCv3 Two-Way Channel (TCP & TLS via `rustls` + `webpki-roots`, zero extra crates).
//!
//! Connects directly to any IRC network (Libera.Chat, OFTC, self-hosted Ergo/InspIRCd, etc.):
//! - Supports TLS 1.2/1.3 (port 6697 default) and plaintext TCP (port 6667)
//! - Optional server `PASS` / NickServ `IDENTIFY` stored securely in OS keychain (`irc:password`)
//! - Automatic `PING`/`PONG` keepalive, channel `JOIN`, DM & channel mention routing
//! - Shared `PeerBridge` sessions + outbound `PRIVMSG` delivery (chunked safely for IRC 512-byte RFC limit)

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use tokio::sync::{Notify as TokioNotify, mpsc};

use super::session_bridge::{OutMsg, PeerBridge, chunks, format_text_prompt};
use super::{
    ChannelPolicy, ChannelRuntime, Config, InboundDecision, IrcConfig, check_inbound,
    delete_secret, is_dm_owner, load_secret, record_log, save_secret, set_runtime,
};
use crate::daemon::Sessions;

const IRC_CHUNK: usize = 380;

static LIVE_OUT_TX: LazyLock<Mutex<Option<mpsc::UnboundedSender<(String, String)>>>> =
    LazyLock::new(|| Mutex::new(None));

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrcLine {
    pub prefix: Option<String>,
    pub command: String,
    pub params: Vec<String>,
}

impl IrcLine {
    pub fn sender_nick(&self) -> Option<&str> {
        let p = self.prefix.as_deref()?;
        Some(p.split('!').next().unwrap_or(p))
    }
}

/// Parses one RFC 1459 / IRCv3 message line (stripping optional `@tags ` and trailing `\r\n`).
pub fn parse_irc_line(raw: &str) -> Option<IrcLine> {
    let mut s = raw.trim_end_matches(['\r', '\n']);
    if s.is_empty() {
        return None;
    }
    // Skip optional IRCv3 message tags (`@key=val;... `)
    if s.starts_with('@') {
        s = s.split_once(' ')?.1.trim_start();
    }
    let prefix = if let Some(rest) = s.strip_prefix(':') {
        let (p, after) = rest.split_once(' ')?;
        s = after.trim_start();
        Some(p.to_string())
    } else {
        None
    };
    let mut params = Vec::new();
    let (command, mut rest) = match s.split_once(' ') {
        Some((c, r)) => (c.to_ascii_uppercase(), r.trim_start()),
        None => (s.to_ascii_uppercase(), ""),
    };
    if command.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        if let Some(trailing) = rest.strip_prefix(':') {
            params.push(trailing.to_string());
            break;
        }
        match rest.split_once(' ') {
            Some((tok, after)) => {
                params.push(tok.to_string());
                rest = after.trim_start();
            }
            None => {
                params.push(rest.to_string());
                break;
            }
        }
    }
    Some(IrcLine { prefix, command, params })
}

/// Strips `nick:`, `nick,`, or `@nick` prefix from an IRC channel message if directed at `nick`.
pub fn strip_irc_mention(nick: &str, text: &str) -> (bool, String) {
    let trimmed = text.trim();
    let low = trimmed.to_ascii_lowercase();
    let n_low = nick.to_ascii_lowercase();
    for pat in [format!("{n_low}:"), format!("{n_low},"), format!("@{n_low}")] {
        if low.starts_with(&pat) {
            let rest = trimmed[pat.len()..].trim_start_matches([':', ',', ' ']).trim();
            return (true, rest.to_string());
        }
    }
    (false, trimmed.to_string())
}

pub fn connect(
    server: &str,
    port: u16,
    use_tls: bool,
    nick: &str,
    channels: Vec<String>,
    password: &str,
    folder: &Path,
) -> Result<String, String> {
    let host = server.trim().to_string();
    if host.is_empty() || host.contains(char::is_whitespace) {
        return Err("Provide a valid IRC server hostname (e.g. irc.libera.chat).".to_string());
    }
    let nick = nick.trim().to_string();
    if nick.is_empty() || nick.contains(char::is_whitespace) {
        return Err("Provide a valid IRC nickname (no spaces).".to_string());
    }
    let clean_channels: Vec<String> = channels
        .into_iter()
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty())
        .map(|c| if c.starts_with('#') || c.starts_with('&') { c } else { format!("#{c}") })
        .collect();
    if !password.trim().is_empty() {
        save_secret("irc:password", password.trim())?;
    }
    let mut cfg = Config::load();
    let mut policy = cfg
        .irc
        .as_ref()
        .map(|i| i.policy.clone())
        .unwrap_or_else(|| ChannelPolicy::default_with_folder(folder));
    if policy.folder.is_empty() {
        policy.folder = folder.display().to_string();
    }
    cfg.irc = Some(IrcConfig {
        enabled: true,
        server: host.clone(),
        port: if port == 0 { if use_tls { 6697 } else { 6667 } } else { port },
        use_tls,
        nick: nick.clone(),
        channels: clean_channels,
        policy,
    });
    cfg.save()?;
    Ok(format!("{nick}@{host}"))
}

pub fn disconnect() -> Result<bool, String> {
    let mut cfg = Config::load();
    let had = cfg.irc.take().is_some();
    delete_secret("irc:password");
    cfg.save()?;
    *LIVE_OUT_TX.lock().unwrap() = None;
    set_runtime("irc", ChannelRuntime::off());
    Ok(had)
}

fn sanitize_irc_text(line: &str) -> String {
    line.replace(['\r', '\n'], " ").trim().to_string()
}

pub async fn send_to(target: &str, text: &str) -> Result<(), String> {
    let tx = LIVE_OUT_TX.lock().unwrap().clone();
    let Some(sender) = tx else {
        return Err("IRC is not currently connected. Start LS Code background service with IRC enabled.".to_string());
    };
    let ok = sender.send((target.trim().to_string(), text.to_string())).is_ok();
    record_log("irc", "out", target, target, text, ok);
    if ok { Ok(()) } else { Err("IRC outbound queue closed.".to_string()) }
}

enum IrcStream {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Read for IrcStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            IrcStream::Plain(s) => s.read(buf),
            IrcStream::Tls(s) => s.read(buf),
        }
    }
}

impl Write for IrcStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            IrcStream::Plain(s) => s.write(buf),
            IrcStream::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            IrcStream::Plain(s) => s.flush(),
            IrcStream::Tls(s) => s.flush(),
        }
    }
}

fn open_irc_stream(cfg: &IrcConfig) -> Result<IrcStream, String> {
    let addr = format!("{}:{}", cfg.server, cfg.port);
    let tcp = TcpStream::connect(&addr).map_err(|e| format!("Could not connect to IRC {addr}: {e}"))?;
    let _ = tcp.set_read_timeout(Some(Duration::from_millis(250)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(15)));
    if !cfg.use_tls {
        return Ok(IrcStream::Plain(tcp));
    }
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let tls_cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS config error: {e}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let server_name = rustls::pki_types::ServerName::try_from(cfg.server.clone())
        .map_err(|_| format!("Invalid IRC TLS hostname: {}", cfg.server))?;
    let conn = rustls::ClientConnection::new(Arc::new(tls_cfg), server_name)
        .map_err(|e| format!("IRC TLS handshake error: {e}"))?;
    Ok(IrcStream::Tls(Box::new(rustls::StreamOwned::new(conn, tcp))))
}

fn write_raw(stream: &mut IrcStream, line: &str) -> std::io::Result<()> {
    stream.write_all(line.as_bytes())?;
    stream.write_all(b"\r\n")?;
    stream.flush()
}

pub async fn run(sessions: Sessions, wake: Arc<TokioNotify>) {
    let mut bridge = PeerBridge::for_channel("irc");
    let mut backoff = 3u64;
    loop {
        let cfg = Config::load();
        let Some(icfg) = cfg.irc.filter(|i| i.enabled) else {
            *LIVE_OUT_TX.lock().unwrap() = None;
            set_runtime("irc", ChannelRuntime::off());
            tokio::select! {
                _ = wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(8)) => {}
            }
            continue;
        };
        let password = tokio::task::spawn_blocking(|| load_secret("irc:password")).await.ok().flatten();
        set_runtime(
            "irc",
            ChannelRuntime {
                state: "starting".to_string(),
                detail: format!("Connecting to {}:{}…", icfg.server, icfg.port),
                ..Default::default()
            },
        );
        let (in_tx, mut in_rx) = mpsc::unbounded_channel::<IrcLine>();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<(String, String)>();
        let (stop_tx, mut stop_rx) = mpsc::unbounded_channel::<()>();
        *LIVE_OUT_TX.lock().unwrap() = Some(out_tx.clone());

        let io_cfg = icfg.clone();
        let io_task = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let mut stream = open_irc_stream(&io_cfg)?;
            if let Some(ref pw) = password {
                if !pw.is_empty() {
                    let _ = write_raw(&mut stream, &format!("PASS {pw}"));
                }
            }
            write_raw(&mut stream, &format!("NICK {}", io_cfg.nick)).map_err(|e| e.to_string())?;
            write_raw(&mut stream, &format!("USER {} 0 * :LS Code Agent", io_cfg.nick)).map_err(|e| e.to_string())?;
            let mut reader = BufReader::new(stream);
            let mut joined = false;
            loop {
                if stop_rx.try_recv().is_ok() {
                    let _ = write_raw(reader.get_mut(), "QUIT :LS Code stopping");
                    break;
                }
                while let Ok((target, msg)) = out_rx.try_recv() {
                    for part in chunks(&msg, IRC_CHUNK) {
                        for line in part.lines() {
                            let clean = sanitize_irc_text(line);
                            if !clean.is_empty() {
                                let _ = write_raw(reader.get_mut(), &format!("PRIVMSG {target} :{clean}"));
                            }
                        }
                    }
                }
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => return Err("IRC connection closed by server.".to_string()),
                    Ok(_) => {
                        if let Some(parsed) = parse_irc_line(&line) {
                            if parsed.command == "PING" {
                                let tok = parsed.params.first().map(String::as_str).unwrap_or("");
                                let _ = write_raw(reader.get_mut(), &format!("PONG :{tok}"));
                                continue;
                            }
                            if parsed.command == "001" && !joined {
                                joined = true;
                                for ch in &io_cfg.channels {
                                    let _ = write_raw(reader.get_mut(), &format!("JOIN {ch}"));
                                }
                            }
                            if in_tx.send(parsed).is_err() {
                                break;
                            }
                        }
                    }
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                    Err(e) => return Err(format!("IRC read error: {e}")),
                }
            }
            Ok(())
        });

        set_runtime(
            "irc",
            ChannelRuntime {
                state: "connected".to_string(),
                detail: format!("Connected as {} on {}:{}", icfg.nick, icfg.server, icfg.port),
                linked_as: Some(format!("{}@{}", icfg.nick, icfg.server)),
                ..Default::default()
            },
        );

        let mut io_handle = io_task;
        loop {
            tokio::select! {
                _ = wake.notified() => {
                    let _ = stop_tx.send(());
                    break;
                }
                res = &mut io_handle => {
                    if let Ok(Err(e)) = res {
                        set_runtime("irc", ChannelRuntime { state: "error".into(), detail: e, ..Default::default() });
                    }
                    break;
                }
                Some(parsed) = in_rx.recv() => {
                    if parsed.command == "001" {
                        backoff = 3;
                        continue;
                    }
                    if parsed.command != "PRIVMSG" || parsed.params.len() < 2 {
                        continue;
                    }
                    let Some(sender) = parsed.sender_nick().map(str::to_string) else { continue };
                    if sender.eq_ignore_ascii_case(&icfg.nick) {
                        continue;
                    }
                    let target = parsed.params[0].clone();
                    let raw_text = parsed.params[1].clone();
                    let is_group = target.starts_with('#') || target.starts_with('&');
                    let reply_target = if is_group { target.clone() } else { sender.clone() };
                    let (mentioned, clean) = if is_group {
                        strip_irc_mention(&icfg.nick, &raw_text)
                    } else {
                        (true, raw_text.trim().to_string())
                    };
                    let cur = Config::load().irc.unwrap_or_else(|| icfg.clone());
                    let has_prompt = bridge.has_pending_prompt(&reply_target);
                    let decision = check_inbound(
                        "irc",
                        &cur.policy,
                        is_group,
                        false,
                        mentioned,
                        &sender,
                        &sender,
                        is_group.then_some(target.as_str()),
                        &reply_target,
                        &clean,
                        false,
                        has_prompt,
                    );
                    match decision {
                        InboundDecision::Allow { stripped_text } => {
                            record_log("irc", "in", &sender, &sender, &stripped_text, true);
                            let is_owner = is_dm_owner("irc", &cur.policy, is_group, false, &sender);
                            let outs = bridge.handle_message(&sessions, &reply_target, &stripped_text, &cur.policy, None, is_owner).await;
                            dispatch_irc_outs(&out_tx, outs);
                        }
                        InboundDecision::PairRequired { code, send_notice, .. } => {
                            record_log("irc", "blocked", &sender, &sender, &format!("Pairing required ({code})"), false);
                            if send_notice {
                                let _ = out_tx.send((reply_target, format!("Approval required. Pairing code: {code} — approve in LS Code -> Channels -> IRC.")));
                            }
                        }
                        InboundDecision::Drop(_) => {}
                    }
                }
                ev = bridge.ev_rx.recv() => {
                    let Some((peer, sid, event)) = ev else { break };
                    let outs = bridge.handle_event(&peer, &sid, event);
                    dispatch_irc_outs(&out_tx, outs);
                }
            }
        }
        *LIVE_OUT_TX.lock().unwrap() = None;
        tokio::select! {
            _ = wake.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(backoff)) => {}
        }
        backoff = (backoff * 2).min(60);
    }
}

fn dispatch_irc_outs(out_tx: &mpsc::UnboundedSender<(String, String)>, outs: Vec<OutMsg>) {
    for out in outs {
        let peer = out.peer().to_string();
        if let Some(text) = format_text_prompt(&out) {
            let _ = out_tx.send((peer, text));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn irc_line_parser_handles_tags_prefix_privmsg_and_mentions() {
        let line = parse_irc_line("@time=2026-12-15T10:00:00Z :alice!~a@host PRIVMSG #rust :lscode: run tests\r\n").unwrap();
        assert_eq!(line.sender_nick(), Some("alice"));
        assert_eq!(line.command, "PRIVMSG");
        assert_eq!(line.params, vec!["#rust", "lscode: run tests"]);
        let (mentioned, cleaned) = strip_irc_mention("lscode", &line.params[1]);
        assert!(mentioned);
        assert_eq!(cleaned, "run tests");

        let ping = parse_irc_line("PING :irc.libera.chat\r\n").unwrap();
        assert_eq!(ping.command, "PING");
        assert_eq!(ping.params, vec!["irc.libera.chat"]);
    }
}
