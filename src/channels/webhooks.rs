//! One-way outbound webhooks & notification formatters:
//! Slack, Discord, Microsoft Teams (Adaptive Card), Google Chat, ntfy, and generic JSON.

use serde_json::{Value, json};

use super::{Config, Notify, NotifyKind, delete_secret, load_secret, record_log, save_secret};
use crate::settings::Settings;

pub fn kind_of(url: &str) -> NotifyKind {
    let lower = url.to_lowercase();
    if lower.contains("hooks.slack.com") {
        NotifyKind::Slack
    } else if lower.contains("discord.com/api/webhooks") || lower.contains("discordapp.com/api/webhooks") {
        NotifyKind::Discord
    } else if lower.contains(".webhook.office.com") || lower.contains("logic.azure.com") || lower.contains("powerplatform.com") {
        NotifyKind::Teams
    } else if lower.contains("chat.googleapis.com") {
        NotifyKind::GoogleChat
    } else if lower.contains("ntfy.sh/") || lower.contains("/ntfy/") {
        NotifyKind::Ntfy
    } else {
        NotifyKind::Json
    }
}

pub fn kind_label(kind: NotifyKind) -> &'static str {
    match kind {
        NotifyKind::Slack => "Slack",
        NotifyKind::Discord => "Discord",
        NotifyKind::Teams => "Microsoft Teams",
        NotifyKind::GoogleChat => "Google Chat",
        NotifyKind::Ntfy => "ntfy",
        NotifyKind::Json => "JSON webhook",
    }
}

pub fn parse_kind(raw: &str, url: &str) -> NotifyKind {
    match raw.trim().to_lowercase().as_str() {
        "slack" => NotifyKind::Slack,
        "discord" => NotifyKind::Discord,
        "teams" | "msteams" | "microsoft_teams" => NotifyKind::Teams,
        "googlechat" | "gchat" | "google_chat" => NotifyKind::GoogleChat,
        "ntfy" => NotifyKind::Ntfy,
        "json" => NotifyKind::Json,
        _ => kind_of(url),
    }
}

pub fn notify_add(name: &str, url: &str) -> Result<NotifyKind, String> {
    notify_add_ex(name, url, None, None, false, "")
}

/// `events`: `None` keeps default task alerts (`done`, `failed`, `budget`); `Some(vec)` stores the exact
/// chosen events (passing `Some(vec![])` stores `["none"]` so an AI-only webhook receives zero automatic alerts!).
pub fn notify_add_ex(
    name: &str,
    url: &str,
    kind_override: Option<&str>,
    events: Option<Vec<String>>,
    allow_ai_send: bool,
    note: &str,
) -> Result<NotifyKind, String> {
    let name = name.trim().to_lowercase();
    if name.is_empty() || name.len() > 32 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("Give the webhook a short name of letters, digits, - or _ (e.g. deploy-alerts).".to_string());
    }
    let url = url.trim();
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return Err("The webhook URL must start with https:// or http://".to_string());
    }
    save_secret(&format!("notify:{name}"), url)?;
    let kind = kind_override.map(|k| parse_kind(k, url)).unwrap_or_else(|| kind_of(url));
    let clean_events: Vec<String> = match events {
        None => Vec::new(),
        Some(list) => {
            let filtered: Vec<String> = list
                .into_iter()
                .map(|e| e.trim().to_lowercase())
                .filter(|e| matches!(e.as_str(), "done" | "failed" | "budget" | "crew" | "schedule"))
                .collect();
            if filtered.is_empty() {
                vec!["none".to_string()]
            } else {
                filtered
            }
        }
    };
    let mut cfg = Config::load();
    cfg.notify.retain(|n| n.name != name);
    cfg.notify.push(Notify {
        name,
        kind,
        events: clean_events,
        allow_ai_send,
        note: note.trim().chars().take(120).collect(),
    });
    cfg.save()?;
    Ok(kind)
}

pub fn notify_set_ai(name: &str, allow_ai_send: bool) -> Result<bool, String> {
    let mut cfg = Config::load();
    let Some(item) = cfg.notify.iter_mut().find(|n| n.name.eq_ignore_ascii_case(name.trim())) else {
        return Ok(false);
    };
    item.allow_ai_send = allow_ai_send;
    cfg.save()?;
    Ok(true)
}

pub fn notify_remove(name: &str) -> Result<bool, String> {
    let mut cfg = Config::load();
    let before = cfg.notify.len();
    cfg.notify.retain(|n| !n.name.eq_ignore_ascii_case(name.trim()));
    delete_secret(&format!("notify:{}", name.trim().to_lowercase()));
    cfg.save()?;
    Ok(cfg.notify.len() != before)
}

/// True when webhook `n` should receive an automatic notification of event `status`.
pub fn matches_event(n: &Notify, status: &str) -> bool {
    if status == "test" {
        return true;
    }
    if n.events.iter().any(|e| e == "none") {
        return false;
    }
    if n.events.is_empty() {
        // Legacy default: task lifecycle notifications only (never blast crew/schedule unless subscribed).
        return matches!(status, "done" | "failed" | "budget");
    }
    n.events.iter().any(|e| e == status)
}

pub fn payload(kind: NotifyKind, status: &str, folder: &str, summary: &str) -> Value {
    let is_direct_msg = status == "message";
    let head = match status {
        "done" => "LS Code finished a task",
        "failed" => "LS Code could not finish a task",
        "budget" => "LS Code stopped at its budget",
        "crew" => "LS Code Crew update",
        "schedule" => "LS Code scheduled task",
        "message" => "LS Code",
        "test" => "LS Code test notification",
        _ => "LS Code update",
    };
    let max_body = if is_direct_msg { 3200 } else { 900 };
    let clipped = crate::tools::clip(summary, max_body);
    let text = if is_direct_msg {
        clipped.clone()
    } else if folder.is_empty() {
        format!("{head}\n{clipped}")
    } else {
        format!("{head} in {folder}\n{clipped}")
    };
    match kind {
        NotifyKind::Slack => json!({ "text": text }),
        NotifyKind::Discord => json!({ "content": text.chars().take(1900).collect::<String>() }),
        NotifyKind::Teams => {
            let mut body_blocks = Vec::new();
            if !is_direct_msg {
                body_blocks.push(json!({ "type": "TextBlock", "text": head, "weight": "Bolder", "size": "Medium", "wrap": true }));
            }
            body_blocks.push(json!({
                "type": "TextBlock",
                "text": if is_direct_msg || folder.is_empty() { clipped.clone() } else { format!("{folder}\n\n{clipped}") },
                "wrap": true
            }));
            json!({
                "type": "message",
                "attachments": [{
                    "contentType": "application/vnd.microsoft.card.adaptive",
                    "contentUrl": Value::Null,
                    "content": {
                        "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                        "type": "AdaptiveCard",
                        "version": "1.4",
                        "body": body_blocks
                    }
                }]
            })
        }
        NotifyKind::GoogleChat => json!({ "text": text }),
        NotifyKind::Ntfy => json!({
            "title": head,
            "message": if is_direct_msg || folder.is_empty() { clipped } else { format!("{folder}\n{clipped}") }
        }),
        NotifyKind::Json => json!({
            "source": "lscode",
            "status": status,
            "folder": folder,
            "summary": crate::tools::clip(summary, 3500)
        }),
    }
}

pub async fn send_one(http: &reqwest::Client, n: &Notify, url: &str, status: &str, folder: &str, summary: &str) -> Result<(), String> {
    let body = payload(n.kind, status, folder, summary);
    let res = if n.kind == NotifyKind::Ntfy {
        let title = body["title"].as_str().unwrap_or("LS Code");
        let msg = body["message"].as_str().unwrap_or(summary);
        let priority = if status == "failed" { "4" } else { "3" };
        http.post(url)
            .header("Title", title)
            .header("Priority", priority)
            .body(msg.to_string())
            .send()
            .await
    } else {
        http.post(url).json(&body).send().await
    };
    match res {
        Ok(r) if r.status().is_success() => Ok(()),
        Ok(r) => Err(format!("HTTP {}", r.status().as_u16())),
        Err(_) => Err("could not reach webhook URL".to_string()),
    }
}

pub async fn send_named(name: &str, status: &str, folder: &str, summary: &str) -> Result<String, String> {
    let cfg = Config::load();
    let Some(n) = cfg.notify.into_iter().find(|n| n.name.eq_ignore_ascii_case(name.trim())) else {
        return Err(format!("No webhook named \"{name}\"."));
    };
    let key = format!("notify:{}", n.name);
    let url = tokio::task::spawn_blocking(move || load_secret(&key))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| format!("Webhook \"{}\" URL is missing from keychain.", n.name))?;
    let http = crate::settings::http_client_cached(Settings::load().proxy_mode, 15, None, Some(20))
        .map_err(|e| e.to_string())?;
    let res = send_one(&http, &n, &url, status, folder, summary).await;
    record_log("webhook", "out", &n.name, &n.name, summary, res.is_ok());
    res.map(|()| format!("{}: sent", n.name))
}

/// Posts to every matching notification webhook concurrently. Returns one line per target.
pub async fn notify_all(status: &str, folder: &str, summary: &str) -> Vec<String> {
    let cfg = Config::load();
    let matching: Vec<Notify> = cfg
        .notify
        .into_iter()
        .filter(|n| matches_event(n, status))
        .collect();
    if matching.is_empty() {
        return Vec::new();
    }
    let Ok(http) = crate::settings::http_client_cached(Settings::load().proxy_mode, 15, None, Some(20)) else {
        return Vec::new();
    };
    let targets = tokio::task::spawn_blocking(move || {
        matching
            .into_iter()
            .map(|n| {
                let url = load_secret(&format!("notify:{}", n.name));
                (n, url)
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();

    futures_util::future::join_all(targets.into_iter().map(|(n, url)| {
        let http = http.clone();
        async move {
            let Some(url) = url else {
                return format!("{}: its address is missing from the keychain", n.name);
            };
            match send_one(&http, &n, &url, status, folder, summary).await {
                Ok(()) => {
                    record_log("webhook", "out", &n.name, &n.name, summary, true);
                    format!("{}: sent", n.name)
                }
                Err(e) => {
                    record_log("webhook", "out", &n.name, &n.name, &e, false);
                    format!("{}: {e}", n.name)
                }
            }
        }
    }))
    .await
}
