//! Discover large connector catalogs without changing any invocation gate.
use crate::api::ToolDef;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

pub fn defer(defs: &mut Vec<ToolDef>, selected: &HashSet<String>) {
    let connector = |d: &ToolDef| d.name.starts_with("mcp__") || d.name.starts_with("plugin__");
    let mut counts = BTreeMap::new();
    let mut bytes = 0;
    for d in defs.iter().filter(|d| connector(d)) {
        bytes += serde_json::to_vec(d).map(|v| v.len()).unwrap_or(0);
        *counts.entry(d.name.split("__").nth(1).unwrap_or("other").to_string()).or_insert(0) += 1;
    }
    if bytes < 24000 {
        return;
    }
    defs.retain(|d| !connector(d) || selected.contains(&d.name));
    defs.push(ToolDef{name:"tool_search".into(),
        description:format!("Find and enable matching connector tools and their input schemas by name, server or keywords. Available counts: {}. Use query * to page through all tools.",json!(counts)),
        parameters:json!({"type":"object","properties":{"query":{"type":"string"},"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":10}},"required":["query"]})});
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
}
