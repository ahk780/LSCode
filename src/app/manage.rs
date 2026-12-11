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
        "skills" => json!(crate::skills::discover_all(cwd).iter().map(|k| json!({
            "name": k.name,
            "about": k.description,
            "origin": k.origin,
            "on": crate::skills::is_on(k, settings),
            "builtin": k.builtin.is_some(),
            "path": if k.dir.as_os_str().is_empty() { String::new() } else { k.dir.join("SKILL.md").display().to_string() },
            "parts": crate::skills::parts_of(k),
            "tokens": crate::skills::approx_prompt_tokens(k),
        })).collect::<Vec<_>>()),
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
        "channels" => {
            let c = crate::channels::Config::load();
            json!({
                "telegram": c.telegram.as_ref().map(|t| json!({ "bot": t.bot, "chat": t.chat_name, "paired": t.chat_id.is_some(), "folder": t.folder, "code": t.pair_code.clone().filter(|_| t.chat_id.is_none() && t.pair_expires > crate::history::now()) })),
                "notify": c.notify.iter().map(|n| json!({ "name": n.name, "kind": format!("{:?}", n.kind) })).collect::<Vec<_>>(),
            })
        }
        "crews" => crate::crew::data(),
        "browser" => {
            // Servers that bring a browser of their own. While one is on, the AI may work in that
            // one, which has none of the extensions and sign-ins set up here.
            let saved = crate::mcp::McpConfig::load();
            let separate: Vec<&str> = ["playwright", "chrome-devtools"].into_iter().filter(|n| saved.servers.get(*n).is_some_and(|s| !settings.mcp_is_off(n, s.disabled))).collect();
            json!({ "extensions": crate::browser::own_extensions(), "profile": crate::browser::own_profile().display().to_string(), "separate": separate })
        }
        "schedules" => json!(crate::schedule::load().iter().enumerate().map(|(i, j)| json!({ "n": i + 1, "when": crate::schedule::describe_when(&j.when), "folder": j.folder, "task": j.task, "mode": j.mode.label(), "last": j.last_result, "ran": j.last_run, "running": j.running, "run": crate::schedule::saved_run(j) })).collect::<Vec<_>>()),
        "hooks" => match crate::hooks::Hooks::load() {
            Ok(h) => json!({ "after_edit": h.after_edit, "on_finish": h.on_finish }),
            Err(e) => json!({ "after_edit": [], "on_finish": [], "error": e }),
        },
        "memory" => json!({ "project": crate::memory::facts(crate::memory::Scope::Project, cwd), "personal": crate::memory::facts(crate::memory::Scope::Personal, cwd) }),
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
        "telegram" | "notify" => "channels",
        "schedule" => "schedules",
        "crew" => "crews",
        "hooks" => "hooks",
        "memory" => "memory",
        "runbook" => "runbooks",
        "lock" | "remote" => "remote",
        "proxy" => "proxy",
        "skill" => "skills",
        "mcp" => "mcp",
        "provider" => "providers",
        "local" => "local",
        "sub" => "subscriptions",
        "team" => "team",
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
    })
    .await?;
    Ok(crate::providers::added_note(&p))
}

/// Carries out one change. `mode` is the session's permission mode, which a new scheduled task
/// takes over; `models` are the account's models, which a crew robot's model is checked against.
pub async fn act(msg: &Value, cwd: &Path, mode: PermissionMode, models: &[crate::api::ModelInfo]) -> Result<String, String> {
    if text(msg, "what") == "telegram_connect" {
        let (bot, code) = crate::channels::telegram_connect(msg.get("token").and_then(Value::as_str).unwrap_or("").trim(), cwd).await?;
        return Ok(format!("Connected to @{bot}. Open the bot in Telegram and send it this code to pair your chat: {code}"));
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
        "telegram_off" => match crate::channels::telegram_off()? {
            true => Ok("Telegram is disconnected. The bot's token is removed from this computer.".to_string()),
            false => Err("Telegram was not connected.".to_string()),
        },
        "notify_add" => {
            let kind = crate::channels::notify_add(name, msg.get("url").and_then(Value::as_str).unwrap_or("").trim())?;
            Ok(format!("\"{name}\" is saved ({kind:?}). It gets a message whenever a task finishes."))
        }
        "notify_remove" => match crate::channels::notify_remove(name)? {
            true => Ok(format!("\"{name}\" is removed.")),
            false => Err(format!("There is no notification called {name}.")),
        },
        what if what.starts_with("crew_") => crate::crew::act(msg, cwd, models),
        "schedule_add" => {
            let when = text(msg, "when");
            let task = text(msg, "task");
            if task.is_empty() {
                return Err("Say what the task is.".to_string());
            }
            let words: Vec<&str> = when.split_whitespace().collect();
            let (timing, used) = crate::schedule::parse_when(&words)?;
            if used != words.len() {
                return Err("Give the time as: every 2h, every 30m, daily 09:00, weekdays 9:30, once 18:30 or once 2026-12-01 18:30.".to_string());
            }
            let job = crate::schedule::add(timing, cwd, task, mode)?;
            Ok(format!("Scheduled {}: it runs in {} with the {} mode. {}", crate::schedule::describe_when(&job.when), cwd.display(), mode.label(), crate::schedule::caution(mode)))
        }
        "schedule_remove" => crate::schedule::remove(msg["n"].as_u64().unwrap_or(0) as usize).map(|j| format!("Removed: {}", crate::tools::clip(&j.task, 80))),
        "schedule_run" => crate::schedule::run_now(msg["n"].as_u64().unwrap_or(0) as usize).map(|j| format!("Starting now, in the background: {}", crate::tools::clip(&j.task, 80))),
        "hooks_save" => {
            let list = |key: &str| -> Vec<String> { msg[key].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).take(20).collect()).unwrap_or_default() };
            let body = serde_json::to_string_pretty(&json!({ "after_edit": list("after_edit"), "on_finish": list("on_finish") })).map_err(|e| e.to_string())?;
            crate::settings::ensure_home().map_err(|e| e.to_string())?;
            std::fs::write(crate::hooks::Hooks::path(), body).map_err(|e| format!("The hooks could not be saved: {e}"))?;
            Ok("Hooks saved. They run from the next file change and the next finished task.".to_string())
        }
        "memory_add" => {
            let scope = if text(msg, "scope") == "personal" { crate::memory::Scope::Personal } else { crate::memory::Scope::Project };
            match crate::memory::add(scope, cwd, text(msg, "fact"))? {
                true => Ok("Remembered. New conversations start knowing it.".to_string()),
                false => Ok("That was already remembered.".to_string()),
            }
        }
        "memory_forget" => {
            let scope = if text(msg, "scope") == "personal" { crate::memory::Scope::Personal } else { crate::memory::Scope::Project };
            crate::memory::forget(scope, cwd, msg["number"].as_u64().unwrap_or(0) as usize).map(|f| format!("Forgotten: {}", crate::tools::clip(&f, 80)))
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

        // Memory, per project and for the user.
        assert!(go(json!({ "what": "memory_add", "scope": "project", "fact": "Tests run with cargo test" })).is_ok());
        assert!(go(json!({ "what": "memory_add", "scope": "personal", "fact": "Prefers short answers" })).is_ok());
        assert_eq!(see("memory")["project"][0], "Tests run with cargo test");
        assert_eq!(see("memory")["personal"][0], "Prefers short answers");
        assert!(go(json!({ "what": "memory_forget", "scope": "project", "number": 1 })).is_ok());
        assert_eq!(see("memory")["project"].as_array().unwrap().len(), 0);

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
