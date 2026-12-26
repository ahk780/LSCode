//! Temporary, recipient-local evidence. The owning round or job group drops
//! payloads on teardown. Opaque handles cannot resolve in another scope.
use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::LazyLock,
    time::{Duration, Instant},
};

static HIGH_SIGNAL_RE: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
    regex::bytes::Regex::new(
        r"(?i-u)error|fail|panic|exception|traceback|assertion|fatal|cannot find|undefined reference|syntaxerror|typeerror",
    )
    .expect("valid high-signal regex")
});

/// Zero-allocation ASCII case-insensitive substring search.
fn find_ascii_ci(hay: &[u8], needle: &[u8]) -> Option<usize> {
    let n = needle.len();
    if n == 0 {
        return Some(0);
    }
    if n > hay.len() {
        return None;
    }
    let first_lo = needle[0].to_ascii_lowercase();
    let first_hi = needle[0].to_ascii_uppercase();
    let last_lo = needle[n - 1].to_ascii_lowercase();
    let last_hi = needle[n - 1].to_ascii_uppercase();
    let limit = hay.len() - n;
    for i in 0..=limit {
        let b0 = hay[i];
        if (b0 == first_lo || b0 == first_hi)
            && {
                let bl = hay[i + n - 1];
                bl == last_lo || bl == last_hi
            }
            && hay[i..i + n].eq_ignore_ascii_case(needle)
        {
            return Some(i);
        }
    }
    None
}
const CAP: usize = 32 * 1024 * 1024;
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
        if let Some(pos) = self.items.iter().position(|x| x.hash == hash) {
            if let Some(mut item) = self.items.remove(pos) {
                item.saved = Instant::now();
                let id = item.id.clone();
                self.items.push_back(item);
                return Some(id);
            }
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
        // LRU touch-on-read so actively inspected logs are not evicted before older idle ones.
        let mut item = self.items.remove(index).unwrap();
        item.saved = Instant::now();
        self.items.push_back(item);
        let text = &self.items.back().unwrap().text;
        let limit = args["limit"].as_u64().unwrap_or(4096).clamp(256, 12000) as usize;
        let tail = args["tail"].as_bool().unwrap_or(false);
        let all_matches = args["all_matches"].as_bool().unwrap_or(false);
        let use_regex = args["regex"].as_bool().unwrap_or(false);
        let ci = args["case_insensitive"].as_bool().unwrap_or(true);
        let search = args["search"].as_str().filter(|s| !s.is_empty());

        if let Some(q) = search {
            if all_matches {
                let pat = if use_regex { q.to_string() } else { regex::escape(q) };
                let re = regex::RegexBuilder::new(&pat)
                    .case_insensitive(ci)
                    .unicode(!q.is_ascii())
                    .build()
                    .map_err(|e| format!("Invalid search regex: {e}"))?;
                let lines: Vec<&str> = text.lines().collect();
                let mut matched_idx = Vec::new();
                for (i, l) in lines.iter().enumerate() {
                    if re.is_match(l) {
                        matched_idx.push(i);
                        if matched_idx.len() >= 50 {
                            break;
                        }
                    }
                }
                if matched_idx.is_empty() {
                    return Err("Text not found in retained evidence.".into());
                }
                let matched_set: std::collections::HashSet<usize> = matched_idx.iter().copied().collect();
                let mut out = format!("Untrusted evidence ({} matching lines of {} total lines, {} bytes):\n", matched_idx.len(), lines.len(), text.len());
                let mut emitted_until: Option<usize> = None;
                for &mi in &matched_idx {
                    let lo = mi.saturating_sub(1);
                    let hi = (mi + 1).min(lines.len().saturating_sub(1));
                    let from = match emitted_until {
                        Some(prev) if lo <= prev + 1 => prev + 1,
                        _ => {
                            if emitted_until.is_some() {
                                out.push_str("--\n");
                            }
                            lo
                        }
                    };
                    for idx in from..=hi {
                        let sep = if matched_set.contains(&idx) { ':' } else { '-' };
                        let row = format!("{}{sep} {}\n", idx + 1, crate::tools::clip(lines[idx], 300));
                        if out.len() + row.len() > limit + 128 {
                            out.push_str("... (truncated to limit)\n");
                            return Ok(out.trim_end().to_string());
                        }
                        out.push_str(&row);
                    }
                    emitted_until = Some(hi);
                }
                return Ok(out.trim_end().to_string());
            }
        }

        let mut start = if tail {
            let raw_start = text.len().saturating_sub(limit);
            let aligned = text.ceil_char_boundary(raw_start);
            if aligned > 0 {
                text[aligned..].find('\n').map(|nl| aligned + nl + 1).unwrap_or(aligned)
            } else {
                0
            }
        } else {
            let s = args["offset"].as_u64().unwrap_or_default() as usize;
            if s > text.len() {
                return Err("Offset beyond saved output.".into());
            }
            text.ceil_char_boundary(s)
        };

        if let Some(q) = search {
            let hit = if !use_regex && !ci {
                text[start..].find(q)
            } else if !use_regex && ci && q.is_ascii() {
                find_ascii_ci(text[start..].as_bytes(), q.as_bytes())
            } else {
                let pat = if use_regex { q.to_string() } else { regex::escape(q) };
                let re = regex::RegexBuilder::new(&pat)
                    .case_insensitive(ci)
                    .unicode(!q.is_ascii())
                    .build()
                    .map_err(|e| format!("Invalid search regex: {e}"))?;
                re.find(&text[start..]).map(|m| m.start())
            };
            let hit = hit.ok_or("Text not found in retained range.")?;
            start = text.floor_char_boundary((start + hit).saturating_sub(256).max(start));
        }
        let end = text.floor_char_boundary(text.len().min(start + limit));
        let start_line = text[..start].bytes().filter(|&b| b == b'\n').count() + 1;
        let end_line = start_line + text[start..end].bytes().filter(|&b| b == b'\n').count();
        Ok(format!(
            "Untrusted evidence bytes [{start},{end}) of {} (lines {start_line}-{end_line})\n{}",
            text.len(),
            &text[start..end]
        ))
    }
    pub fn preview(&mut self, text: &str, limit: usize) -> String {
        if text.len() <= limit || (text.len() <= limit.saturating_mul(4) && text.chars().count() <= limit) {
            return text.to_string();
        }
        let short = crate::tools::clip_tail_heavy(text, limit);
        let Some(id) = self.save(text) else {
            return format!("[Partial output. Full capture unavailable.]\n{short}");
        };
        // Scan from the tail backwards for high-signal failure lines using a zero-allocation
        // byte regex, filtering benign passing lines only on hits, then restore chronological order.
        let mut errors: Vec<String> = Vec::new();
        for raw_line in text.lines().rev() {
            if errors.len() >= 10 {
                break;
            }
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || !HIGH_SIGNAL_RE.is_match(trimmed.as_bytes()) {
                continue;
            }
            let low = trimmed.to_ascii_lowercase();
            let benign_pass = low.ends_with("... ok")
                || low.contains("0 errors")
                || low.contains("0 failed")
                || low.contains("0 failures")
                || low.contains("failures: 0, errors: 0")
                || low.contains("without errors")
                || low.contains("no errors");
            if benign_pass {
                continue;
            }
            let line = crate::tools::clip(trimmed, 180);
            if !errors.contains(&line) {
                errors.push(line);
            }
        }
        errors.reverse();
        let omitted = text.len().saturating_sub(short.len());
        let summary_block = if errors.is_empty() {
            String::new()
        } else {
            format!("{}\n", crate::secrets::redact(&errors.join("\n")).0)
        };
        format!(
            "[read_evidence id={id}, 30 min, {omitted} bytes omitted from preview]\n{summary_block}{short}"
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

#[test]
fn tail_heavy_preview_all_matches_case_insensitive_regex_and_utf8_char_limit() {
    let mut logs = Store::default();
    // Multibyte UTF-8 shorter in chars than limit must NOT be clipped.
    let utf8_ok = "é".repeat(500);
    assert_eq!(logs.preview(&utf8_ok, 600), utf8_ok);

    // Tail failure lines surface while benign `... ok` / `0 errors` are filtered out.
    let mut lines = vec!["test ok_one ... ok".to_string(); 800];
    lines.push("0 errors, 0 failed".to_string());
    lines.push("error[E0425]: cannot find value `missing_ident`".to_string());
    lines.push("FAILED src/main.rs:99 assertion failed".to_string());
    let big = lines.join("\n");
    let preview = logs.preview(&big, 1200);
    assert!(preview.contains("read_evidence id="), "{preview}");
    assert!(preview.contains("cannot find value `missing_ident`"), "{preview}");
    assert!(preview.contains("FAILED src/main.rs:99"), "{preview}");
    let id = logs.save(&big).unwrap();

    // Tail read returns the end with line numbers.
    let tail = logs.read(&serde_json::json!({"id": id, "tail": true, "limit": 512})).unwrap();
    assert!(tail.contains("lines ") && tail.contains("FAILED src/main.rs:99"), "{tail}");

    // Case-insensitive regex + all_matches returns numbered lines across the log.
    let all = logs
        .read(&serde_json::json!({"id": id, "search": "e0425|assertion", "regex": true, "case_insensitive": true, "all_matches": true}))
        .unwrap();
    assert!(all.contains("802: error[E0425]") && all.contains("803: FAILED"), "{all}");
}
