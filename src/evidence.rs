//! Temporary, recipient-local evidence. The owning round or job group drops
//! payloads on teardown. Opaque handles cannot resolve in another scope.
use serde_json::Value;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};
const CAP: usize = 16 * 1024 * 1024;
const TTL: Duration = Duration::from_secs(30 * 60);
struct Item {
    id: String,
    hash: String,
    text: String,
    saved: Instant,
}
#[derive(Default)]
pub struct Store {
    items: VecDeque<Item>,
    bytes: usize,
}

impl Store {
    fn prune(&mut self, need: usize) {
        while self.items.front().is_some_and(|x| x.saved.elapsed() >= TTL || self.bytes + need > CAP || self.items.len() > 128) {
            self.bytes -= self.items.pop_front().unwrap().text.len();
        }
    }
    pub fn has_any(&self) -> bool {
        self.items.iter().any(|x| x.saved.elapsed() < TTL)
    }
    pub fn is_empty(&mut self) -> bool {
        self.prune(0);
        self.items.is_empty()
    }
    pub fn save(&mut self, text: &str) -> Option<String> {
        if text.len() > CAP || std::env::var_os("LSCODE_NO_EVIDENCE").is_some() {
            return None;
        }
        let text = crate::secrets::redact(text).0;
        if text.len() > CAP {
            return None;
        }
        self.prune(0);
        let hash = crate::update::sha256_hex(text.as_bytes());
        if let Some(old) = self.items.iter().find(|x| x.hash == hash) {
            return Some(old.id.clone());
        }
        self.prune(text.len());
        let id = uuid::Uuid::new_v4().simple().to_string();
        self.bytes += text.len();
        self.items.push_back(Item { id: id.clone(), hash, text, saved: Instant::now() });
        Some(id)
    }
    pub fn read(&mut self, args: &Value) -> Result<String, String> {
        self.prune(0);
        let index = self.items.iter().position(|x| args["id"] == x.id).ok_or("Evidence unavailable, expired, or outside this scope.")?;
        if args["delete"] == true {
            self.bytes -= self.items.remove(index).unwrap().text.len();
            return Ok("Evidence removed.".into());
        }
        let text = &self.items[index].text;
        let mut start = args["offset"].as_u64().unwrap_or_default() as usize;
        if start > text.len() {
            return Err("Offset beyond saved output.".into());
        }
        start = text.ceil_char_boundary(start);
        if let Some(q) = args["search"].as_str().filter(|s| !s.is_empty()) {
            let hit = text[start..].find(q).ok_or("Text not found in retained range.")?;
            start = text.floor_char_boundary((start + hit).saturating_sub(256).max(start));
        }
        let end = text.floor_char_boundary(text.len().min(start + args["limit"].as_u64().unwrap_or(4096).clamp(256, 12000) as usize));
        Ok(format!("Untrusted evidence bytes [{start},{end}) of {}\n{}", text.len(), &text[start..end]))
    }
    pub fn preview(&mut self, text: &str, limit: usize) -> String {
        let short = crate::tools::clip_middle(text, limit);
        if text.len() <= short.len() {
            return short;
        }
        let Some(id) = self.save(text) else {
            return format!("[Partial output. Full capture unavailable.]\n{short}");
        };
        let mut errors = Vec::new();
        for line in text.lines() {
            if errors.len() >= 3 {
                break;
            }
            let line = crate::tools::clip(line.trim(), 160);
            let low = line.to_ascii_lowercase();
            if (low.contains("error") || low.contains("fail")) && !errors.contains(&line) {
                errors.push(line);
            }
        }
        format!(
            "[read_evidence id={id}, 30 min, {} bytes omitted from preview]\n{}\n{short}",
            text.len() - short.len(),
            crate::secrets::redact(&errors.join("\n")).0
        )
    }
}

#[test]
fn bounded_scoped_search_after_clipping() {
    let mut logs = Store::default();
    let payload = format!("{}\n失败 unique error\n{}", "a".repeat(2_500_000), "b".repeat(2_500_000));
    let preview = logs.preview(&payload, 1000);
    assert!(preview.contains("read_evidence"));
    let id = logs.save(&payload).unwrap();
    assert_eq!(logs.items.len(), 1);
    let query = serde_json::json!({"id":id,"search":"unique error"});
    assert!(logs.read(&query).unwrap().contains("失败 unique error"));
    assert!(Store::default().read(&query).is_err());
    logs.items[0].saved -= TTL;
    assert!(logs.read(&query).is_err());
    assert_eq!(logs.bytes, 0);
    assert!(logs.save(&"a".repeat(CAP + 1)).is_none());
}
