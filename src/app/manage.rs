//! What the window's settings show and change beyond a session's own switches: the saved
//! servers, databases, channels, schedules, hooks, memory, saved tasks, skills, MCP servers, the
//! proxy and remote control. Each is read as plain data for the page (`data`) and changed through
//! one door (`act`), which answers with a sentence for the user. A password, token or address
//! with a password in it goes in through that door and never comes back out through `data`.

use std::path::Path;

use serde_json::{Value, json};

use crate::settings::{PermissionMode, Settings};

fn text<'a>(msg: &'a Value, key: &str) -> &'a str {
    msg.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

/// One part of the settings, as the page shows it.
pub fn data(what: &str, cwd: &Path, settings: &Settings, remote_available: bool, in_service: bool) -> Value {
    match what {
        "skills" => {
            let telemetry = crate::skills::load_telemetry();
            let list: Vec<Value> = crate::skills::discover_all(cwd)
                .iter()
                .map(|k| {
                    let t = telemetry.get(&k.name.to_ascii_lowercase());
                    json!({
                        "name": k.name,
                        "about": k.description,
                        "origin": k.origin,
                        "on": crate::skills::is_on(k, settings),
                        "builtin": k.builtin.is_some(),
                        "path": if k.dir.as_os_str().is_empty() { String::new() } else { k.dir.join("SKILL.md").display().to_string() },
                        "parts": crate::skills::parts_of(k),
                        "tokens": crate::skills::approx_prompt_tokens(k),
                        "uses": t.map(|x| x.uses).unwrap_or(0),
                        "successes": t.map(|x| x.successes).unwrap_or(0),
                        "failures": t.map(|x| x.failures).unwrap_or(0),
                        "tool_errors": t.map(|x| x.tool_errors).unwrap_or(0),
                        "last_error": t.map(|x| x.last_error.as_str()).unwrap_or(""),
                    })
                })
                .collect();
            let proposals: Vec<_> = crate::skills::list_proposals(false).into_iter().filter(|p|p.applies_to(cwd)).collect();
            let snapshots: Vec<_> = crate::skills::list_snapshots(None).into_iter().take(20).collect();
            let audit = crate::skills::audit_skills(cwd);
            json!({
                "skills": list,
                "proposals": proposals,
                "snapshots": snapshots,
                "audit": audit,
            })
        }
        "mcp" => {
            let (saved, error) = match crate::mcp::McpConfig::read() {
                Ok(cfg) => (cfg, None),
                Err(e) => (crate::mcp::McpConfig::default(), Some(e)),
            };
            json!({
                "error": error,
                "servers": saved.servers.iter().map(|(name, s)| {
                    let target = s.url.clone().or_else(|| s.command.as_ref().map(|c| {
                        if s.args.is_empty() { c.clone() } else { format!("{c} {}", s.args.join(" ")) }
                    })).unwrap_or_default();
                    json!({
                        "name": name,
                        "target": target,
                        "off": settings.mcp_is_off(name, s.disabled),
                        "web": s.url.is_some(),
                        "signed_in": s.url.as_deref().is_some_and(|u| crate::mcp_auth::saved(name, u).is_some()),
                        "cwd": s.cwd,
                        "env_keys": s.env.keys().collect::<Vec<_>>(),
                        "header_keys": s.headers.keys().collect::<Vec<_>>(),
                        "disabled_tools": s.disabled_tools,
                    })
                }).collect::<Vec<_>>(),
                "catalog": crate::mcp::CATALOG.iter().map(|e| json!({
                    "name": e.name,
                    "category": e.category,
                    "about": e.about,
                    "needs": e.needs,
                    "added": saved.servers.contains_key(e.name),
                    "key": e.header.is_some() || e.target.iter().any(|t| t.contains("{key}")),
                    "web": e.target.first().is_some_and(|t| t.starts_with("http://") || t.starts_with("https://")),
                })).collect::<Vec<_>>(),
            })
        }
        "mcp_import_scan" => json!(crate::mcp::scan_external_configs(cwd)),
        "servers" => json!(crate::servers::Vault::load().servers.iter().map(|(name, s)| json!({ "name": name, "where": format!("{}@{}{}", s.user, s.host, if s.port == 22 { String::new() } else { format!(":{}", s.port) }), "key": s.key_file.is_some(), "trusted": s.policy == crate::servers::Policy::Trusted, "note": s.note })).collect::<Vec<_>>()),
        "dbs" => json!(crate::dbs::Vault::load().dbs.iter().map(|(name, d)| json!({ "name": name, "kind": d.kind.label(), "read_only": d.read_only, "note": d.note })).collect::<Vec<_>>()),
        "channels" => crate::channels::view(cwd),
        "plugins" => crate::plugins::view(cwd),
        "workflows" => crate::workflows::view(cwd),
        "marketplace" => crate::marketplace::view_summary(cwd),
        "crews" => crate::crew::data(),
        "browser" => {
            // Servers that bring a browser of their own. While one is on, the AI may work in that
            // one, which has none of the extensions and sign-ins set up here.
            let saved = crate::mcp::McpConfig::load();
            let separate: Vec<&str> = ["playwright", "chrome-devtools"].into_iter().filter(|n| saved.servers.get(*n).is_some_and(|s| !settings.mcp_is_off(n, s.disabled))).collect();
            json!({ "extensions": crate::browser::own_extensions(), "profile": crate::browser::own_profile().display().to_string(), "separate": separate })
        }
        "schedules" => {
            let now = crate::history::now();
            json!(crate::schedule::load().iter().enumerate().map(|(i, j)| {
                let next_runs: Vec<String> = crate::schedule::next_fire_times(&j.when, now, j.timezone.as_deref(), 3)
                    .into_iter()
                    .filter_map(|ts| {
                        use chrono::TimeZone;
                        let off = crate::schedule::resolve_tz_offset_at(j.timezone.as_deref(), ts);
                        off.timestamp_opt(ts as i64, 0).single().map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
                    })
                    .collect();
                json!({
                    "n": i + 1,
                    "id": j.id,
                    "name": j.name,
                    "when": crate::schedule::describe_when(&j.when),
                    "folder": j.folder,
                    "task": j.task,
                    "script": j.script,
                    "max_runs": j.max_runs,
                    "run_count": j.run_count,
                    "paused_all": crate::schedule::is_all_paused(),
                    "mode": j.mode.label(),
                    "enabled": j.enabled,
                    "timezone": j.timezone,
                    "max_retries": j.max_retries,
                    "deliver_to": j.deliver_to,
                    "on_success": j.on_success,
                    "on_failure": j.on_failure,
                    "next_runs": next_runs,
                    "recent_runs": j.recent_runs,
                    "last": j.last_result,
                    "ran": j.last_run,
                    "running": j.running,
                    "run": crate::schedule::saved_run(j),
                })
            }).collect::<Vec<_>>())
        }
        "hooks" => match crate::hooks::Hooks::load() {
            Ok(h) => json!({
                "path": crate::hooks::Hooks::path().display().to_string(),
                "before_shell": h.before_shell,
                "before_edit": h.before_edit,
                "after_edit": h.after_edit,
                "on_compact": h.on_compact,
                "on_finish": h.on_finish,
            }),
            Err(e) => json!({
                "path": crate::hooks::Hooks::path().display().to_string(),
                "before_shell": [],
                "before_edit": [],
                "after_edit": [],
                "on_compact": [],
                "on_finish": [],
                "error": e,
            }),
        },
        "memory" => json!({
            "project": crate::memory::facts(crate::memory::Scope::Project, cwd),
            "personal": crate::memory::facts(crate::memory::Scope::Personal, cwd),
            "user": crate::memory::facts(crate::memory::Scope::UserProfile, cwd),
        }),
        "rules" => {
            let set = crate::rules::RuleSet::load(cwd);
            json!({
                "empty": set.is_empty(),
                "user_path": crate::rules::user_path().display().to_string(),
                "project_path": crate::rules::project_path(cwd).display().to_string(),
                "user": set.user_rules(),
                "project": set.project_rules(),
            })
        }
        "runbooks" => json!(crate::runbooks::list(cwd).iter().map(|r| json!({ "name": r.name, "about": r.about, "personal": r.personal })).collect::<Vec<_>>()),
        "remote" => json!({ "available": remote_available, "enabled": Settings::load().remote_enabled, "locked": crate::lock::load().is_some(), "service": in_service }),
        "proxy" => json!({ "address": crate::settings::proxy_address().map(|p| crate::settings::mask_proxy(&p)), "mode": settings.proxy_mode }),
        "custom" => {
            let cmds: Vec<Value> = crate::custom::commands(cwd)
                .into_iter()
                .map(|c| json!({ "name": c.name, "about": c.description, "hint": c.argument_hint, "origin": c.origin, "path": c.path.display().to_string() }))
                .collect();
            let agents: Vec<Value> = crate::custom::agents(cwd)
                .into_iter()
                .map(|a| json!({ "name": a.name, "about": a.description, "model": a.model, "read_only": a.read_only, "origin": a.origin, "path": a.path.display().to_string() }))
                .collect();
            json!({ "commands": cmds, "agents": agents })
        }
        _ => Value::Null,
    }
}

/// Which part of the settings an action belongs to, so the page can be shown that part afresh.
pub fn part_of(action: &str) -> &'static str {
    match action.split('_').next().unwrap_or("") {
        "server" => "servers",
        "db" => "dbs",
        "telegram" | "notify" | "wa" | "channel" | "channels" | "discord" | "slack" | "matrix" | "mattermost" | "signal" | "teams" | "gchat" | "irc" | "zulip" => "channels",
        "schedule" => "schedules",
        "crew" => "crews",
        "hooks" => "hooks",
        "memory" => "memory",
        "rule" => "rules",
        "runbook" => "runbooks",
        "lock" | "remote" => "remote",
        "proxy" => "proxy",
        "skill" => "skills",
        "mcp" => "mcp",
        "provider" => "providers",
        "local" => "local",
        "sub" => "subscriptions",
        "team" => "team",
        "mkt" => "marketplace",
        "plugin" => "plugins",
        "workflow" => "workflows",
        _ => "",
    }
}

/// The user's own AI providers, for the page.
pub fn providers(allowed: bool) -> Value {
    let mut v = crate::providers::view();
    v["allowed"] = json!(allowed);
    v
}

/// Local AI models on this device (LM Studio, Ollama, GGUF / llama.cpp).
pub fn local(allowed: bool, reason: &str) -> Value {
    crate::local::view(allowed, reason)
}

/// Connected AI subscriptions (Claude Code, Google AI / Gemini CLI, Antigravity CLI).
pub fn subscriptions() -> Value {
    crate::subscriptions::view()
}

/// Adds a provider with what the page sent, then the models named with it (for a provider whose
/// models are added one by one). Says what happened, in words for the user.
pub async fn provider_add(msg: &Value) -> Result<String, String> {
    let p = crate::providers::add(crate::providers::Adding {
        preset: text(msg, "preset").to_string(),
        name: text(msg, "name").to_string(),
        base: text(msg, "base").to_string(),
        key: text(msg, "key").to_string(),
        context: text(msg, "context").trim().replace([',', ' ', '_'], "").parse::<u64>().ok(),
        signed_in: msg["signed_in"].as_bool().unwrap_or(false),
        // Sent by a custom provider's Change key form only: a new one never takes a saved one's place.
        replace_id: Some(text(msg, "replace_id").to_string()).filter(|id| !id.is_empty()),
    })
    .await?;
    Ok(crate::providers::added_note(&p))
}

/// Carries out one change. `mode` is the session's permission mode, which a new scheduled task
/// takes over; `models` are the account's models, which a crew robot's model is checked against.
pub async fn act(msg: &Value, cwd: &Path, mode: PermissionMode, models: &[crate::api::ModelInfo]) -> Result<String, String> {
    match text(msg, "what") {
        "wa_start_link" => {
            let fresh = msg["fresh"].as_bool().unwrap_or(false);
            crate::daemon::channel_rpc(
                "wa_start_link",
                json!({ "folder": cwd.display().to_string(), "fresh": fresh }),
                true,
            )
            .await?;
            return Ok(if fresh { "Starting a fresh WhatsApp QR session…".to_string() } else { "Starting WhatsApp connection…".to_string() });
        }
        "wa_request_pair_code" => {
            let phone = text(msg, "phone");
            crate::daemon::channel_rpc(
                "wa_request_pair_code",
                json!({ "phone": phone, "folder": cwd.display().to_string() }),
                true,
            )
            .await?;
            return Ok("Requested 8-digit WhatsApp pairing code. Watch the code box below.".to_string());
        }
        "wa_list_groups" => {
            let _ = crate::daemon::channel_rpc("wa_list_groups", json!({}), false).await;
            return Ok("Refreshing your WhatsApp groups…".to_string());
        }
        "wa_disconnect" => {
            if crate::daemon::channel_rpc("wa_disconnect", json!({}), false).await.is_err() {
                crate::channels::whatsapp::wipe_and_disable()?;
            }
            return Ok("WhatsApp is unlinked and local auth keys were removed.".to_string());
        }
        "telegram_off" => {
            let had = crate::channels::telegram_off()?;
            let _ = crate::daemon::channel_rpc("reload", json!({}), false).await;
            return if had {
                Ok("Telegram is disconnected. The bot's token is removed from this computer.".to_string())
            } else {
                Err("Telegram was not connected.".to_string())
            };
        }
        "discord_off" => {
            let had = crate::channels::discord::disconnect()?;
            let _ = crate::daemon::channel_rpc("reload", json!({}), false).await;
            return if had { Ok("Discord disconnected and bot token removed.".to_string()) } else { Err("Discord was not connected.".to_string()) };
        }
        "slack_off" => {
            let had = crate::channels::slack::disconnect()?;
            let _ = crate::daemon::channel_rpc("reload", json!({}), false).await;
            return if had { Ok("Slack disconnected and tokens removed.".to_string()) } else { Err("Slack was not connected.".to_string()) };
        }
        "matrix_off" => {
            let had = crate::channels::matrix::disconnect()?;
            let _ = crate::daemon::channel_rpc("reload", json!({}), false).await;
            return if had { Ok("Matrix disconnected and access token removed.".to_string()) } else { Err("Matrix was not connected.".to_string()) };
        }
        "mattermost_off" => {
            let had = crate::channels::mattermost::disconnect()?;
            let _ = crate::daemon::channel_rpc("reload", json!({}), false).await;
            return if had { Ok("Mattermost disconnected and token removed.".to_string()) } else { Err("Mattermost was not connected.".to_string()) };
        }
        "signal_off" => {
            let had = crate::channels::signal::disconnect()?;
            let _ = crate::daemon::channel_rpc("reload", json!({}), false).await;
            return if had { Ok("Signal disconnected.".to_string()) } else { Err("Signal was not connected.".to_string()) };
        }
        "teams_off" => {
            let had = crate::channels::teams::disconnect()?;
            return if had { Ok("Microsoft Teams disconnected.".to_string()) } else { Err("Microsoft Teams was not connected.".to_string()) };
        }
        "gchat_off" => {
            let had = crate::channels::gchat::disconnect()?;
            return if had { Ok("Google Chat disconnected.".to_string()) } else { Err("Google Chat was not connected.".to_string()) };
        }
        "irc_off" => {
            let had = crate::channels::irc::disconnect()?;
            let _ = crate::daemon::channel_rpc("reload", json!({}), false).await;
            return if had { Ok("IRC disconnected.".to_string()) } else { Err("IRC was not connected.".to_string()) };
        }
        "zulip_off" => {
            let had = crate::channels::zulip::disconnect()?;
            let _ = crate::daemon::channel_rpc("reload", json!({}), false).await;
            return if had { Ok("Zulip disconnected and API key removed.".to_string()) } else { Err("Zulip was not connected.".to_string()) };
        }
        "wa_cloud_save" => {
            crate::channels::whatsapp::save_cloud_api(text(msg, "phone_id"), msg.get("token").and_then(Value::as_str).unwrap_or(""), cwd)?;
            let _ = crate::daemon::channel_rpc("reload", json!({}), false).await;
            return Ok("WhatsApp Business Cloud API saved. Add allowed outbound numbers below.".to_string());
        }
        "channel_save_policy" => {
            let ch = text(msg, "channel");
            crate::channels::save_policy(ch, msg)?;
            let _ = crate::daemon::channel_rpc("reload", json!({}), false).await;
            return Ok(format!("Saved {ch} settings."));
        }
        "telegram_connect" => {
            let (bot, code) = crate::channels::telegram_connect(msg.get("token").and_then(Value::as_str).unwrap_or("").trim(), cwd).await?;
            let _ = crate::daemon::channel_rpc("reload", json!({}), true).await;
            return Ok(format!("Connected to @{bot}. Open the bot in Telegram and send it this code to pair your chat: {code}"));
        }
        "discord_connect" => {
            let (bot_name, _) = crate::channels::discord::connect(msg.get("token").and_then(Value::as_str).unwrap_or("").trim(), cwd).await?;
            let _ = crate::daemon::channel_rpc("reload", json!({}), true).await;
            return Ok(format!("Connected Discord bot {bot_name}. Gateway listener is starting now."));
        }
        "slack_connect" => {
            let bot = msg.get("bot_token").and_then(Value::as_str).unwrap_or("").trim();
            let app = msg.get("app_token").and_then(Value::as_str).unwrap_or("").trim();
            let (bot_name, team) = crate::channels::slack::connect(bot, app, cwd).await?;
            let _ = crate::daemon::channel_rpc("reload", json!({}), true).await;
            return Ok(format!("Connected Slack bot {bot_name} in {team} via Socket Mode."));
        }
        "matrix_connect" => {
            let hs = text(msg, "homeserver");
            let tok = msg.get("token").and_then(Value::as_str).unwrap_or("").trim();
            let uid = crate::channels::matrix::connect(hs, tok, cwd).await?;
            let _ = crate::daemon::channel_rpc("reload", json!({}), true).await;
            return Ok(format!("Connected Matrix as {uid}."));
        }
        "mattermost_connect" => {
            let url = text(msg, "server_url");
            let tok = msg.get("token").and_then(Value::as_str).unwrap_or("").trim();
            let user = crate::channels::mattermost::connect(url, tok, cwd).await?;
            let _ = crate::daemon::channel_rpc("reload", json!({}), true).await;
            return Ok(format!("Connected Mattermost as @{user}."));
        }
        "signal_connect" => {
            let url = text(msg, "api_url");
            let phone = text(msg, "phone");
            let p = crate::channels::signal::connect(url, phone, cwd).await?;
            let _ = crate::daemon::channel_rpc("reload", json!({}), true).await;
            return Ok(format!("Connected Signal ({p})."));
        }
        "teams_connect" => {
            let bot = text(msg, "bot_name");
            let hmac = msg.get("hmac_secret").and_then(Value::as_str).unwrap_or("").trim();
            let url = msg.get("webhook_url").and_then(Value::as_str).unwrap_or("").trim();
            let name = crate::channels::teams::connect(bot, hmac, url, cwd)?;
            return Ok(format!("Connected Microsoft Teams (@{name}). Point Outgoing Webhook to /v1/channels/teams/events."));
        }
        "gchat_connect" => {
            let space = text(msg, "space_name");
            let tok = msg.get("verify_token").and_then(Value::as_str).unwrap_or("").trim();
            let url = msg.get("webhook_url").and_then(Value::as_str).unwrap_or("").trim();
            let name = crate::channels::gchat::connect(space, tok, url, cwd)?;
            return Ok(format!("Connected Google Chat ({name}). Point App Webhook to /v1/channels/gchat/events."));
        }
        "irc_connect" => {
            let server = text(msg, "server");
            let port = msg.get("port").and_then(Value::as_u64).unwrap_or(6697) as u16;
            let use_tls = msg.get("use_tls").and_then(Value::as_bool).unwrap_or(true);
            let nick = text(msg, "nick");
            let chans: Vec<String> = text(msg, "channels").split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
            let pw = msg.get("password").and_then(Value::as_str).unwrap_or("").trim();
            let who = crate::channels::irc::connect(server, port, use_tls, nick, chans, pw, cwd)?;
            let _ = crate::daemon::channel_rpc("reload", json!({}), true).await;
            return Ok(format!("Connected IRC ({who})."));
        }
        "zulip_connect" => {
            let site = text(msg, "site_url");
            let email = text(msg, "bot_email");
            let key = msg.get("api_key").and_then(Value::as_str).unwrap_or("").trim();
            let name = crate::channels::zulip::connect(site, email, key, cwd).await?;
            let _ = crate::daemon::channel_rpc("reload", json!({}), true).await;
            return Ok(format!("Connected Zulip as {name}."));
        }
        "channel_test_send" => {
            let channel = text(msg, "channel").to_lowercase();
            let target = text(msg, "target").to_string();
            let file_opt = msg
                .get("file")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let raw_body = msg
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let body = if raw_body.is_empty() && file_opt.is_none() {
                "Test message from LS Code Channels — connection verified!".to_string()
            } else {
                raw_body.to_string()
            };
            let mut payload = json!({ "channel": channel, "target": target, "message": body, "bypass_policy": true });
            if let Some(ref f) = file_opt {
                payload["file"] = json!(f);
            }
            match crate::daemon::channel_rpc("send_outbound", payload, true).await {
                Ok(_) => {
                    let kind = if file_opt.is_some() { "test attachment" } else { "test message" };
                    return Ok(format!("Sent {kind} via {channel} to {target}."));
                }
                Err(e) => return Err(e),
            }
        }
        "notify_test" => {
            let folder = cwd.display().to_string();
            let name = text(msg, "name");
            if !name.is_empty() {
                let r = crate::channels::webhooks::send_named(name, "test", &folder, "If you can read this, your LS Code webhook works.").await?;
                return Ok(r);
            }
            let lines = crate::channels::notify_all("test", &folder, "If you can read this, your LS Code webhooks work.").await;
            return Ok(if lines.is_empty() { "No webhooks configured yet.".to_string() } else { lines.join(" · ") });
        }
        "channel_pair_approve" => {
            let id = text(msg, "id");
            let also_outbound = msg["also_outbound"].as_bool().unwrap_or(false);
            if let Ok(v) = crate::daemon::channel_rpc("pair_approve", json!({ "id": id, "also_outbound": also_outbound }), false).await {
                let sname = v.get("sender_name").and_then(Value::as_str).unwrap_or("sender");
                let sid = v.get("sender_id").and_then(Value::as_str).unwrap_or("");
                let ch = v.get("channel").and_then(Value::as_str).unwrap_or("channel");
                return Ok(format!("Approved {sname} ({sid}) on {ch}."));
            }
            let pair = crate::channels::approve_pair(id, also_outbound)?;
            return Ok(format!("Approved {} ({}) on {}.", pair.sender_name, pair.sender_id, pair.channel));
        }
        "channel_pair_deny" => {
            let id = text(msg, "id");
            if crate::daemon::channel_rpc("pair_deny", json!({ "id": id }), false).await.is_err() {
                crate::channels::deny_pair(id)?;
            }
            return Ok("Pairing request dismissed.".to_string());
        }
        "channels_clear_log" => {
            if crate::daemon::channel_rpc("clear_log", json!({}), false).await.is_err() {
                crate::channels::clear_log();
            }
            return Ok("Activity log cleared.".to_string());
        }
        "channels_clear_media" => {
            let n = crate::channels::media::clear_all_media();
            return Ok(if n == 0 {
                "Media cache is already empty.".to_string()
            } else {
                format!("Cleared {n} cached channel media file{}.", if n == 1 { "" } else { "s" })
            });
        }
        _ => {}
    }
    #[cfg(test)]
    if crate::settings::TEST_HOME.with(|h| h.borrow().is_some()) {
        return act_sync(msg, cwd, mode, models);
    }
    let (msg, cwd, models) = (msg.clone(), cwd.to_path_buf(), models.to_vec());
    tokio::task::spawn_blocking(move || act_sync(&msg, &cwd, mode, &models)).await.unwrap_or_else(|e| Err(format!("Could not complete the change: {e}")))
}

fn act_sync(msg: &Value, cwd: &Path, mode: PermissionMode, models: &[crate::api::ModelInfo]) -> Result<String, String> {
    let name = text(msg, "name");
    match text(msg, "what") {
        // The user's own providers. Adding one, asking it again and signing in take a while and are started elsewhere.
        "provider_remove" => match crate::providers::remove(name)? {
            true => Ok("Provider removed. Its key was deleted from your keychain.".to_string()),
            false => Err(format!("There is no provider called {name}.")),
        },
        "provider_model_add" => crate::providers::add_model(name, text(msg, "model")).map(|_| String::new()),
        "provider_model_remove" => crate::providers::remove_model(name, text(msg, "model")).map(|()| String::new()),
        "provider_pick" => crate::providers::set_pick(name, msg["on"].as_bool().unwrap_or(false)).map(|()| String::new()),
        "browser_open" => {
            crate::browser::open_for_setup(text(msg, "url"))?;
            Ok("LS Code's browser is open. Add extensions and sign in there; what you set up stays for every AI that works in this browser.".to_string())
        }
        "server_add" => {
            crate::servers::add(crate::servers::NewServer { name: name.to_string(), host: text(msg, "host").to_string(), port: text(msg, "port").to_string(), user: text(msg, "user").to_string(), secret: msg.get("secret").and_then(Value::as_str).unwrap_or("").to_string(), key_file: text(msg, "key_file").to_string(), note: text(msg, "note").to_string() }).map_err(|e| format!("{e:#}"))?;
            Ok(format!("Server \"{name}\" is saved. Its login stays in this computer's keychain; the AI only ever sees the nickname. Commands on it are shown to you first unless you mark it trusted."))
        }
        "server_remove" => match crate::servers::remove(name).map_err(|e| format!("{e:#}"))? {
            true => Ok(format!("Server \"{name}\" is removed.")),
            false => Err(format!("There is no saved server called {name}.")),
        },
        "server_policy" => {
            let trusted = msg["trusted"].as_bool().unwrap_or(false);
            match crate::servers::set_policy(name, if trusted { crate::servers::Policy::Trusted } else { crate::servers::Policy::Ask }).map_err(|e| format!("{e:#}"))? {
                true => Ok(if trusted { format!("Commands on \"{name}\" now run without asking.") } else { format!("Commands on \"{name}\" are shown to you first again.") }),
                false => Err(format!("There is no saved server called {name}.")),
            }
        }
        "db_add" => {
            let kind = crate::dbs::add(name, msg.get("url").and_then(Value::as_str).unwrap_or(""), msg["read_only"].as_bool().unwrap_or(true), text(msg, "note"))?;
            Ok(format!("{} database \"{}\" is saved. Its address and password stay in this computer's keychain; the AI only ever sees the nickname.", kind.label(), name.to_lowercase()))
        }
        "db_remove" => match crate::dbs::remove(name)? {
            true => Ok(format!("Database \"{name}\" is removed.")),
            false => Err(format!("There is no saved database called {name}.")),
        },
        "telegram_code" => {
            let (bot, code) = crate::channels::telegram_new_code()?;
            Ok(format!("Send this code to @{bot} in Telegram to pair your chat: {code}"))
        }
        "channel_contact_add" => {
            let ch = text(msg, "channel");
            let list = text(msg, "list");
            let id = text(msg, "id");
            let label = text(msg, "label");
            let note = text(msg, "note");
            let mode = text(msg, "mode");
            crate::channels::add_contact(ch, list, id, label, note, mode)?;
            Ok(format!("Saved {id} in {ch} {list} list."))
        }
        "channel_contact_remove" => {
            let ch = text(msg, "channel");
            let list = text(msg, "list");
            let id = text(msg, "id");
            crate::channels::remove_contact(ch, list, id)?;
            Ok(format!("Removed {id} from {ch}."))
        }
        "channel_sender_owner" => {
            let ch = text(msg, "channel");
            let id = text(msg, "id");
            let owner = msg["owner"].as_bool().unwrap_or(false);
            if crate::channels::set_sender_owner(ch, id, owner)? {
                Ok(if owner {
                    format!("Granted owner cockpit permissions to {id} on {ch}.")
                } else {
                    format!("Removed owner cockpit permissions from {id} on {ch}.")
                })
            } else {
                Err(format!("Sender {id} was not found in {ch} allowed senders."))
            }
        }
        "notify_add" => {
            let events = msg
                .get("events")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>());
            let kind_opt = msg.get("kind").and_then(Value::as_str).filter(|s| !s.trim().is_empty() && *s != "auto");
            let allow_ai = msg["allow_ai_send"].as_bool().unwrap_or(false);
            let note = text(msg, "note");
            let kind = crate::channels::webhooks::notify_add_ex(
                name,
                msg.get("url").and_then(Value::as_str).unwrap_or("").trim(),
                kind_opt,
                events,
                allow_ai,
                note,
            )?;
            Ok(format!("\"{name}\" saved ({}).", crate::channels::webhooks::kind_label(kind)))
        }
        "notify_toggle_ai" => {
            let allow = msg["allow"].as_bool().unwrap_or(false);
            crate::channels::webhooks::notify_set_ai(name, allow)?;
            Ok(if allow { format!("AI can now send to webhook \"{name}\" (with confirmation).") } else { format!("Disabled AI sending for webhook \"{name}\".") })
        }
        "notify_remove" => match crate::channels::notify_remove(name)? {
            true => Ok(format!("\"{name}\" is removed.")),
            false => Err(format!("There is no notification called {name}.")),
        },
        what if what.starts_with("crew_") => {
            if matches!(what, "crew_create" | "crew_change" | "crew_robot_model") && !models.is_empty() {
                let mut live = models.to_vec();
                crate::subscriptions::extend(&mut live);
                crate::crew::act(msg, cwd, &live)
            } else {
                crate::crew::act(msg, cwd, models)
            }
        }
        "schedule_add" => {
            let when = text(msg, "when");
            let task = text(msg, "task");
            let script = msg.get("script").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            if task.is_empty() && script.is_none() {
                return Err("Say what the task is (or give a script command).".to_string());
            }
            let tz = msg.get("timezone").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            let timing = if let Some(cron_expr) = msg.get("cron").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                let exp = crate::schedule::expand_cron_macro(cron_expr).to_string();
                crate::schedule::parse_cron_expr(&exp)?;
                crate::schedule::When::Cron { expr: exp, tz: tz.clone() }
            } else {
                let words: Vec<&str> = when.split_whitespace().collect();
                let (t, used) = crate::schedule::parse_when(&words)?;
                if used != words.len() {
                    return Err("Give the time as: every 2h, daily 09:00, weekdays 9:30, once 18:30, in 30m, @daily, or cron \"0 9 * * 1-5\".".to_string());
                }
                t
            };
            let opts = crate::schedule::JobOptions {
                name: text(msg, "name").to_string(),
                timezone: tz,
                max_retries: msg.get("max_retries").and_then(Value::as_u64).unwrap_or(0) as u32,
                retry_backoff_secs: msg.get("retry_backoff_secs").and_then(Value::as_u64).unwrap_or(30),
                deliver_to: msg.get("deliver_to").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default(),
                on_success: msg.get("on_success").and_then(|v| serde_json::from_value(v.clone()).ok()),
                on_failure: msg.get("on_failure").and_then(|v| serde_json::from_value(v.clone()).ok()),
                script,
                max_runs: msg.get("max_runs").and_then(Value::as_u64).filter(|&n| n > 0).map(|n| n as u32),
                ..Default::default()
            };
            let job = crate::schedule::add_with_options(timing, cwd, task, mode, opts)?;
            Ok(format!("Scheduled {}: it runs in {} with the {} mode. {}", crate::schedule::describe_when(&job.when), cwd.display(), mode.label(), crate::schedule::caution(mode)))
        }
        "schedule_edit" => {
            let target = msg.get("id").and_then(Value::as_str).map(str::to_string)
                .unwrap_or_else(|| msg["n"].as_u64().unwrap_or(0).to_string());
            let tz = msg.get("timezone").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            let when = if let Some(cron_expr) = msg.get("cron").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                let exp = crate::schedule::expand_cron_macro(cron_expr).to_string();
                crate::schedule::parse_cron_expr(&exp)?;
                Some(crate::schedule::When::Cron { expr: exp, tz: tz.clone() })
            } else {
                let w = text(msg, "when");
                if w.is_empty() {
                    None
                } else {
                    let words: Vec<&str> = w.split_whitespace().collect();
                    let (t, used) = crate::schedule::parse_when(&words)?;
                    if used != words.len() {
                        return Err("Give the time as: every 2h, daily 09:00, weekdays 9:30, once 18:30, in 30m, @daily, or cron \"0 9 * * 1-5\".".to_string());
                    }
                    Some(t)
                }
            };
            let patch = crate::schedule::JobPatch {
                name: msg.get("name").and_then(Value::as_str).map(str::to_string),
                when,
                task: msg.get("task").and_then(Value::as_str).map(str::to_string),
                script: msg.get("script").map(|v| v.as_str().map(str::to_string)),
                timezone: msg.get("timezone").map(|v| v.as_str().map(str::to_string)),
                max_retries: msg.get("max_retries").and_then(Value::as_u64).map(|n| n as u32),
                max_runs: msg.get("max_runs").map(|v| v.as_u64().filter(|&n| n > 0).map(|n| n as u32)),
                ..Default::default()
            };
            let job = crate::schedule::update_by_id(&target, patch)?;
            Ok(format!("Updated scheduled task {} in place.", job.id))
        }
        "schedule_pause_all" => {
            let paused = msg["paused"].as_bool().unwrap_or(!crate::schedule::is_all_paused());
            crate::schedule::set_all_paused(paused)?;
            Ok(if paused { "Paused all scheduled tasks.".to_string() } else { "Resumed scheduled tasks.".to_string() })
        }
        "schedule_toggle" => {
            let target = msg.get("id").and_then(Value::as_str).map(str::to_string)
                .unwrap_or_else(|| msg["n"].as_u64().unwrap_or(0).to_string());
            let enabled = msg["enabled"].as_bool().unwrap_or(true);
            let job = crate::schedule::set_enabled(&target, enabled)?;
            Ok(format!("{} scheduled task {}.", if enabled { "Resumed" } else { "Paused" }, job.id))
        }
        "schedule_remove" => crate::schedule::remove(msg["n"].as_u64().unwrap_or(0) as usize).map(|j| format!("Removed: {}", crate::tools::clip(&j.task, 80))),
        "schedule_run" => crate::schedule::run_now(msg["n"].as_u64().unwrap_or(0) as usize).map(|j| format!("Starting now, in the background: {}", crate::tools::clip(&j.task, 80))),
        "hooks_save" => {
            let list = |key: &str| -> Vec<String> { msg[key].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).take(20).collect()).unwrap_or_default() };
            let body = serde_json::to_string_pretty(&json!({
                "before_shell": list("before_shell"),
                "before_edit": list("before_edit"),
                "after_edit": list("after_edit"),
                "on_compact": list("on_compact"),
                "on_finish": list("on_finish"),
            })).map_err(|e| e.to_string())?;
            crate::settings::ensure_home().map_err(|e| e.to_string())?;
            std::fs::write(crate::hooks::Hooks::path(), body).map_err(|e| format!("The hooks could not be saved: {e}"))?;
            Ok("Hooks saved. They apply from the next tool call, file change, compaction, and finished task.".to_string())
        }
        "memory_add" => {
            let scope = crate::memory::Scope::from_str(text(msg, "scope"));
            match crate::memory::add(scope, cwd, text(msg, "fact"))? {
                true => Ok("Remembered. New conversations start knowing it.".to_string()),
                false => Ok("That was already remembered.".to_string()),
            }
        }
        "memory_edit" => {
            let scope = crate::memory::Scope::from_str(text(msg, "scope"));
            let number = msg["number"].as_u64().unwrap_or(0) as usize;
            crate::memory::update_by_number(scope, cwd, number, text(msg, "fact"))
        }
        "memory_curate" => {
            let dry_run = msg.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
            let stale_days = msg.get("stale_days").and_then(Value::as_u64);
            let r = crate::memory::curate_all(cwd, &crate::memory::CurateOptions { dry_run, stale_days, ..Default::default() })?;
            Ok(format!("Curated memory: {} → {} facts ({} merged, {} pruned).", r.before, r.after, r.merged, r.pruned))
        }
        "memory_forget" => {
            let scope = crate::memory::Scope::from_str(text(msg, "scope"));
            crate::memory::forget(scope, cwd, msg["number"].as_u64().unwrap_or(0) as usize).map(|f| format!("Forgotten: {}", crate::tools::clip(&f, 80)))
        }
        "rule_add" => {
            let Some(effect) = crate::rules::parse_effect(text(msg, "effect")) else {
                return Err("Choose allow, ask, or deny.".to_string());
            };
            let tool = text(msg, "tool");
            let pattern = text(msg, "pattern");
            let note = msg.get("note").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            let r = crate::rules::add_user_rule(effect, tool, pattern, note)?;
            Ok(format!("Rule added: {:?} {} ({}).", r.effect, r.tool, r.pattern))
        }
        "rule_remove" => {
            let n = msg["number"].as_u64().unwrap_or(0) as usize;
            let r = crate::rules::remove_user_rule(n)?;
            Ok(format!("Rule removed: {:?} {} ({}).", r.effect, r.tool, r.pattern))
        }
        "rule_clear" => {
            let n = crate::rules::clear_user_rules()?;
            Ok(format!("Cleared {n} permission rule{}.", if n == 1 { "" } else { "s" }))
        }
        "runbook_save" => {
            let name = crate::runbooks::check_name(name)?;
            let body = msg.get("text").and_then(Value::as_str).unwrap_or("").trim();
            if body.is_empty() {
                return Err("Write the task this saves.".to_string());
            }
            crate::runbooks::save(cwd, &name, body, msg["personal"].as_bool().unwrap_or(false)).map(|_| format!("Saved task \"{name}\"."))
        }
        "runbook_delete" => crate::runbooks::delete(cwd, name).map(|()| format!("Saved task \"{name}\" is deleted.")),
        "lock_set" => crate::lock::set(msg.get("passphrase").and_then(Value::as_str).unwrap_or("").trim()).map(|()| "Remote control is locked. Enter the same passphrase on your dashboard to see and control this computer's sessions.".to_string()),
        "lock_clear" => {
            crate::lock::clear();
            Ok("The lock is removed.".to_string())
        }
        "proxy_set" => {
            let address = crate::settings::check_proxy(msg.get("address").and_then(Value::as_str).unwrap_or(""))?;
            let shown = crate::settings::mask_proxy(&address);
            Settings::update_file(|f| f.proxy = Some(address)).map_err(|e| e.to_string())?;
            Ok(format!("Proxy saved: {shown}. It only applies inside LS Code."))
        }
        "proxy_forget" => {
            Settings::update_file(|f| f.proxy = None).map_err(|e| e.to_string())?;
            Ok("The proxy address is removed from this computer.".to_string())
        }
        "plugin_toggle" => {
            let id = text(msg, "id");
            let enabled = msg["enabled"].as_bool().unwrap_or(true);
            crate::plugins::set_enabled(id, enabled)?;
            Ok(format!("Plugin \"{id}\" {}.", if enabled { "enabled" } else { "disabled" }))
        }
        "plugin_trust" => {
            let id = text(msg, "id");
            let trusted = msg["trusted"].as_bool().unwrap_or(true);
            crate::plugins::trust_project_plugin(cwd, id, trusted)
        }
        "plugin_create" => {
            let id = text(msg, "id");
            let scope = if msg["project"].as_bool().unwrap_or(false) { "project" } else { "personal" };
            let desc = text(msg, "description");
            let p = crate::plugins::create_scaffold(cwd, scope, id, desc)?;
            Ok(format!("Created plugin \"{id}\" at {}.", p.display()))
        }
        "plugin_install" => {
            let folder = text(msg, "folder");
            let scope = if msg["project"].as_bool().unwrap_or(false) { "project" } else { "personal" };
            let loaded = crate::plugins::install_from_folder(cwd, Path::new(folder), scope)?;
            Ok(format!("Installed plugin \"{}\" ({}).", loaded.manifest.id, loaded.origin))
        }
        "plugin_test" => {
            let id = text(msg, "id");
            let rep = crate::plugins::test_plugin(cwd, id)?;
            let ok = rep["ok"].as_bool().unwrap_or(false);
            let issues = rep["issues"].as_array().map(|a| a.len()).unwrap_or(0);
            if ok {
                Ok(format!("Plugin \"{id}\" validated cleanly ({} hooks, {} tools, {} commands).", rep["hooks"].as_u64().unwrap_or(0), rep["tools"].as_u64().unwrap_or(0), rep["commands"].as_u64().unwrap_or(0)))
            } else {
                Err(format!("Plugin \"{id}\" found {issues} issue(s): {}", rep["issues"]))
            }
        }
        "plugin_remove" => {
            let id = text(msg, "id");
            let removed = crate::plugins::remove_plugin(cwd, id)?;
            Ok(format!("Removed plugin \"{removed}\"."))
        }
        "skill_audit" => {
            let rep = crate::skills::audit_skills(cwd);
            Ok(rep.format_report())
        }
        "skill_prune" => {
            let n = crate::skills::prune_orphan_stats(cwd)?;
            Ok(format!("Pruned {n} orphaned skill telemetry entr{}.", if n == 1 { "y" } else { "ies" }))
        }
        "skill_consolidate" => {
            let keep = text(msg, "keep");
            let merge = text(msg, "merge");
            crate::skills::consolidate_skills(cwd, keep, merge)
        }
        "skill_proposal_approve" => {
            let id = text(msg, "id");
            crate::skills::approve_proposal(cwd, id)
        }
        "skill_proposal_dismiss" => {
            let id = text(msg, "id");
            crate::skills::dismiss_proposal(id)
        }
        "skill_rollback" => {
            let sk_name = text(msg, "name");
            let snap = msg.get("snapshot_id").and_then(Value::as_str);
            crate::skills::rollback_skill(cwd, sk_name, snap)
        }
        "workflow_add" => {
            let slug = text(msg, "slug").to_string();
            let name = text(msg, "name").to_string();
            let source = crate::workflows::WebhookSource::parse(text(msg, "source"));
            let events: Vec<String> = msg
                .get("events")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default();
            let prompt_template = text(msg, "prompt_template").to_string();
            let cooldown_secs = msg.get("cooldown_secs").and_then(Value::as_u64).unwrap_or(0);
            let notify = msg.get("notify").and_then(Value::as_bool).unwrap_or(true);
            let timezone = msg.get("timezone").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            let schedule = if let Some(s) = msg.get("schedule").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                let words: Vec<&str> = s.split_whitespace().collect();
                let (w, _) = crate::schedule::parse_when(&words)?;
                Some(w)
            } else {
                None
            };
            let max_retries = msg.get("max_retries").and_then(Value::as_u64).unwrap_or(0) as u32;
            let conditions = msg.get("conditions").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
            let on_success = msg.get("on_success").and_then(|v| serde_json::from_value(v.clone()).ok());
            let on_failure = msg.get("on_failure").and_then(|v| serde_json::from_value(v.clone()).ok());
            let (wf, secret) = crate::workflows::add(crate::workflows::NewWorkflow {
                slug,
                name,
                source,
                events,
                folder: cwd.to_path_buf(),
                prompt_template,
                mode,
                cooldown_secs,
                notify,
                secret: None,
                schedule,
                timezone,
                conditions,
                max_retries,
                on_success,
                on_failure,
                ..Default::default()
            })?;
            Ok(format!("Created workflow \"{}\" -> /v1/webhooks/{}. Signing secret: {secret}", wf.name, wf.slug))
        }
        "workflow_toggle" => {
            let target = text(msg, "target");
            let enabled = msg["enabled"].as_bool().unwrap_or(true);
            let wf = crate::workflows::set_enabled(target, enabled)?;
            Ok(format!("Workflow \"{}\" {}.", wf.slug, if enabled { "enabled" } else { "disabled" }))
        }
        "workflow_trigger" => {
            let target = text(msg, "target");
            let ev = msg.get("event").and_then(Value::as_str).unwrap_or("manual");
            let payload = msg.get("payload").cloned().unwrap_or_else(|| json!({}));
            let dry_run = msg.get("dry_run").and_then(Value::as_bool).unwrap_or(true);
            let out = crate::workflows::trigger_manual(target, ev, &payload, dry_run, None);
            if out.accepted {
                Ok(format!("{}{}", out.message, if out.prompt_preview.is_empty() { String::new() } else { format!(" Preview: {}", crate::tools::clip(&out.prompt_preview, 140)) }))
            } else {
                Err(out.message)
            }
        }
        "workflow_rotate_secret" => {
            let target = text(msg, "target");
            let (wf, secret) = crate::workflows::rotate_secret(target, None)?;
            Ok(format!("Rotated secret for \"{}\": {secret}", wf.slug))
        }
        "workflow_remove" => {
            let target = text(msg, "target");
            let wf = crate::workflows::remove(target)?;
            Ok(format!("Removed workflow \"{}\".", wf.slug))
        }
        other => Err(format!("LS Code's window does not know how to do \"{other}\".")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_saved_through_the_window_shows_up_and_secrets_do_not_come_back() {
        let home = std::env::temp_dir().join(format!("lscode-manage-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));
        let cwd = home.join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let go = |msg: Value| rt.block_on(act(&msg, &cwd, PermissionMode::Ask, &[]));
        let settings = Settings::default();
        let see = |what: &str| data(what, &cwd, &settings, true, false);

        // Memory, per project, personal, and USER.md user profile.
        assert!(go(json!({ "what": "memory_add", "scope": "project", "fact": "Tests run with cargo test" })).is_ok());
        assert!(go(json!({ "what": "memory_add", "scope": "personal", "fact": "Prefers short answers" })).is_ok());
        assert!(go(json!({ "what": "memory_add", "scope": "user", "fact": "Senior Rust engineer" })).is_ok());
        assert_eq!(see("memory")["project"][0], "Tests run with cargo test");
        assert_eq!(see("memory")["personal"][0], "Prefers short answers");
        assert_eq!(see("memory")["user"][0], "Senior Rust engineer");
        assert!(go(json!({ "what": "memory_forget", "scope": "project", "number": 1 })).is_ok());
        assert_eq!(see("memory")["project"].as_array().unwrap().len(), 0);

        // Declarative permission rules: add, inspect, remove, clear.
        assert_eq!(see("rules")["empty"], json!(true));
        assert!(go(json!({ "what": "rule_add", "effect": "deny", "tool": "read", "pattern": "*.env*", "note": "Keep secrets out" })).is_ok());
        assert_eq!(see("rules")["empty"], json!(false));
        assert_eq!(see("rules")["user"][0]["tool"], "read");
        assert_eq!(see("rules")["user"][0]["effect"], "deny");
        assert!(go(json!({ "what": "rule_remove", "number": 1 })).is_ok());
        assert_eq!(see("rules")["user"].as_array().unwrap().len(), 0);
        assert_eq!(part_of("rule_add"), "rules");

        // Hooks: empty lines are dropped, and the file reads back.
        assert!(go(json!({ "what": "hooks_save", "after_edit": ["cargo fmt", "  "], "on_finish": [] })).is_ok());
        assert_eq!(see("hooks")["after_edit"], json!(["cargo fmt"]));

        // A saved task.
        assert!(go(json!({ "what": "runbook_save", "name": "release", "text": "Build and tag a release.", "personal": false })).is_ok());
        assert_eq!(see("runbooks")[0]["name"], "release");
        assert!(go(json!({ "what": "runbook_save", "name": "bad name!", "text": "x" })).is_err());
        assert!(go(json!({ "what": "runbook_delete", "name": "release" })).is_ok());

        // A schedule: the time is read strictly, and the task is needed.
        assert!(go(json!({ "what": "schedule_add", "when": "daily 09:00", "task": "Run the tests" })).unwrap().contains("Scheduled"));
        assert_eq!(see("schedules")[0]["task"], "Run the tests");
        assert!(go(json!({ "what": "schedule_add", "when": "sometime soon", "task": "x" })).is_err());
        assert!(go(json!({ "what": "schedule_add", "when": "daily 09:00 extra", "task": "x" })).is_err());
        assert!(go(json!({ "what": "schedule_add", "when": "daily 09:00", "task": "" })).is_err());
        assert!(go(json!({ "what": "schedule_remove", "n": 1 })).is_ok());

        // The proxy: its password is never shown again.
        assert!(go(json!({ "what": "proxy_set", "address": "10.0.0.5:8080:sam:hunter2pw" })).unwrap().contains("sam:****@"));
        let shown = see("proxy").to_string();
        assert!(shown.contains("sam:****@10.0.0.5:8080") && !shown.contains("hunter2pw"), "{shown}");
        assert!(go(json!({ "what": "proxy_set", "address": "not a proxy" })).is_err());
        assert!(go(json!({ "what": "proxy_forget" })).is_ok());
        assert!(see("proxy")["address"].is_null());

        // MCP: secrets in env/headers are never echoed back through data("mcp").
        crate::mcp::add_server("secret-srv", &["API_TOKEN=super-secret-value".to_string(), "npx".to_string(), "srv".to_string()]).unwrap();
        let mcp_view = see("mcp").to_string();
        assert!(mcp_view.contains("API_TOKEN") && !mcp_view.contains("super-secret-value"), "{mcp_view}");
        assert!(crate::mcp::remove_server("secret-srv").unwrap());

        // Unknown parts and actions are answered, not obeyed.
        assert!(see("nothing").is_null());
        assert!(go(json!({ "what": "format_disk" })).is_err());
        assert_eq!((part_of("server_add"), part_of("telegram_off"), part_of("notify_add"), part_of("lock_set")), ("servers", "channels", "channels", "remote"));
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&home);
    }
}
