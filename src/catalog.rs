//! Discover large connector catalogs without changing any invocation gate.
use crate::api::ToolDef;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

/// Optional heavy or secondary built-in tools deferred behind `tool_search` in compact/local-headless mode.
const COMPACT_DEFERRED: &[&str] = &[
    "browser", "session_search", "design_check", "todo", "delegate", "task",
    "multi_edit", "skill", "generate_image", "generate_video", "deploy_site", "skill_manage",
    "crew", "schedule", "timer", "channel_send", "channel_contacts", "session_control",
];

#[allow(dead_code)]
pub fn defer(defs: &mut Vec<ToolDef>, selected: &HashSet<String>) {
    defer_with_options(defs, selected, false);
}

pub fn defer_with_options(defs: &mut Vec<ToolDef>, selected: &HashSet<String>, compact_builtins: bool) {
    let connector = |d: &ToolDef| d.name.starts_with("mcp__") || d.name.starts_with("plugin__");
    let mut counts = BTreeMap::new();
    let mut conn_bytes = 0;
    for d in defs.iter().filter(|d| connector(d)) {
        conn_bytes += serde_json::to_vec(d).map(|v| v.len()).unwrap_or(0);
        *counts.entry(d.name.split("__").nth(1).unwrap_or("other").to_string()).or_insert(0) += 1;
    }
    let defer_conn = conn_bytes >= 12000;
    let mut total_compact_builtins = 0usize;
    if compact_builtins {
        // Count ALL compact-deferred built-ins (independent of `selected`) so `tool_search`'s
        // description stays byte-identical after loading deferred tools and never busts KV cache.
        for d in defs.iter() {
            if COMPACT_DEFERRED.contains(&d.name.as_str()) {
                total_compact_builtins += 1;
            }
        }
        if total_compact_builtins > 0 {
            counts.insert("builtin".into(), total_compact_builtins);
        }
    }
    if !defer_conn && total_compact_builtins == 0 {
        return;
    }
    let mut core = Vec::with_capacity(defs.len());
    let mut enabled_deferred = Vec::new();
    for d in defs.drain(..) {
        let is_deferrable = (defer_conn && connector(&d)) || (compact_builtins && COMPACT_DEFERRED.contains(&d.name.as_str()));
        if !is_deferrable {
            core.push(d);
        } else if selected.contains(&d.name) {
            enabled_deferred.push(d);
        }
    }
    // Keep core + `tool_search` as a 100% immutable prefix and append enabled deferred tools at the
    // tail in deterministic name order so loading a tool never invalidates earlier tool KV cache.
    if !core.iter().any(|d| d.name == "tool_search") {
        core.push(ToolDef {
            name: "tool_search".into(),
            description: format!("Find and enable deferred tools by name, server or keywords. Catalog: {}. Use query * to browse.", json!(counts)),
            parameters: json!({"type":"object","properties":{"query":{"type":"string"},"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":10}},"required":["query"]}),
        });
    }
    enabled_deferred.sort_by(|a, b| a.name.cmp(&b.name));
    core.extend(enabled_deferred);
    *defs = core;
}

pub fn is_compact_deferred(name: &str) -> bool {
    COMPACT_DEFERRED.contains(&name)
}

pub fn find(mut tools: Vec<ToolDef>, args: &Value) -> Vec<ToolDef> {
    let q = args["query"].as_str().unwrap_or("").to_ascii_lowercase();
    let words = q.split_whitespace().collect::<Vec<_>>();
    tools.retain(|d| q == "*" || (!words.is_empty() && words.iter().all(|w| format!("{} {}", d.name, d.description).to_ascii_lowercase().contains(w))));
    tools.sort_by_key(|d| (!d.name.eq_ignore_ascii_case(&q), !d.name.to_ascii_lowercase().contains(&q), d.name.clone()));
    tools.into_iter().skip(args["offset"].as_u64().unwrap_or_default() as usize).take(args["limit"].as_u64().unwrap_or(5).clamp(1, 10) as usize).collect()
}

#[test]
fn search_exact_ambiguous_offline_and_budget() {
    let tools: Vec<_> = (0..88).map(|i| ToolDef { name: format!("mcp__sample__search_{i}"), description: "abc".repeat(100), parameters: json!({}) }).collect();
    let mut reduced = tools.clone();
    defer(&mut reduced, &HashSet::new());
    assert!(serde_json::to_vec(&reduced).unwrap().len() < serde_json::to_vec(&tools).unwrap().len() / 5);
    assert!(find(vec![], &json!({"query":"sample"})).is_empty());
    assert_eq!(find(tools.clone(), &json!({"query":"sample search"})).len(), 5);
    assert_eq!(find(tools, &json!({"query":"mcp__sample__search_8"}))[0].name, "mcp__sample__search_8");
    let mut mixed = vec![
        ToolDef { name: "read_file".into(), description: "read".into(), parameters: json!({}) },
        ToolDef { name: "browser".into(), description: "open web".into(), parameters: json!({}) },
        ToolDef { name: "session_search".into(), description: "search".into(), parameters: json!({}) },
    ];
    defer_with_options(&mut mixed, &HashSet::new(), true);
    let names: Vec<_> = mixed.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["read_file", "tool_search"]);
}
