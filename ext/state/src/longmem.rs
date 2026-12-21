//! Episodic long-term memory: chronological `digest` + cue-scored RAG `entries[]`.
//!
//! Consolidation output (digest+entries JSON) is parsed leniently by
//! [`parse_consolidation`]; offline pruning never drops protected
//! entries.

use serde::{Deserialize, Serialize};

/// Max entries retained.
pub const ENTRY_LIMIT: usize = 40;
/// Max digest chars.
pub const DIGEST_MAX: usize = 1600;
/// Max summary chars per entry.
pub const SUMMARY_MAX: usize = 120;
/// Max keywords per entry.
pub const KEYWORD_MAX: usize = 8;
/// Default RAG selection size.
pub const SELECT_LIMIT: usize = 12;

/// Categories that are never pruned and always importance 5.
pub const PROTECTED_CATEGORIES: &[&str] = &[
    "promise",
    "confession",
    "deep_hurt",
    "relationship_turning_point",
    "major_life_event",
];

/// Entry lifecycle status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryStatus {
    /// Searchable memory.
    #[default]
    Active,
    /// Retired: scored -3, pruned first.
    Retired,
}

/// One episodic memory entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LongMemEntry {
    /// Stable entry id.
    #[serde(default)]
    pub id: String,
    /// Entry date (`YYYY-MM-DD`, may be empty).
    #[serde(default)]
    pub date: String,
    /// Category (`general`, `promise`, ...).
    #[serde(default)]
    pub category: String,
    /// Importance `1..=5`.
    #[serde(default = "default_importance")]
    pub importance: u32,
    /// One-line factual summary (max 120 chars).
    #[serde(default)]
    pub summary: String,
    /// Lifecycle status.
    #[serde(default)]
    pub status: EntryStatus,
    /// Retrieval keywords (max 8, each max 16 chars).
    #[serde(default)]
    pub keywords: Vec<String>,
}

fn default_importance() -> u32 {
    3
}

impl Default for LongMemEntry {
    fn default() -> Self {
        Self {
            id: String::new(),
            date: String::new(),
            category: "general".to_owned(),
            importance: 3,
            summary: String::new(),
            status: EntryStatus::Active,
            keywords: Vec::new(),
        }
    }
}

/// Short pending turn queued for consolidation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LongMemTurn {
    /// `user` or `assistant`.
    pub role: String,
    /// Turn text.
    pub text: String,
    /// Timestamp text.
    #[serde(default)]
    pub at: String,
}

/// Persistent episodic memory (`state/longmem.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LongMemState {
    /// On-disk schema version.
    pub schema_version: u32,
    /// Last consolidation timestamp text.
    pub updated_at: String,
    /// Chronological prose digest (max 1600 chars).
    pub digest: String,
    /// Consolidated entries.
    pub entries: Vec<LongMemEntry>,
    /// Turns awaiting consolidation.
    pub pending: Vec<LongMemTurn>,
}

impl Default for LongMemState {
    fn default() -> Self {
        Self {
            schema_version: crate::storage::SCHEMA_VERSION,
            updated_at: String::new(),
            digest: String::new(),
            entries: Vec::new(),
            pending: Vec::new(),
        }
    }
}

fn clip(text: &str, max: usize) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect()
}

/// True for protected categories or importance >= 5.
#[must_use]
pub fn is_protected(entry: &LongMemEntry) -> bool {
    PROTECTED_CATEGORIES.contains(&entry.category.as_str()) || entry.importance >= 5
}

const RECENT_CUES: &[&str] = &[
    "昨天",
    "前天",
    "之前",
    "上次",
    "还记得",
    "记得",
    "remember",
    "yesterday",
    "昨日",
    "前回",
    "あの時",
];

/// Cue score for one entry: importance base,
/// retired -3, +4 date hit, +3 per keyword hit, +3 summary-prefix hit,
/// +1 for recency cues in the query.
#[must_use]
pub fn score_entry(entry: &LongMemEntry, cue: Option<&str>) -> i32 {
    let mut score = entry.importance as i32;
    if entry.status != EntryStatus::Active {
        score -= 3;
    }
    let Some(cue) = cue else {
        return score;
    };
    let lower = cue.to_lowercase();
    if !entry.date.is_empty() && cue.contains(&entry.date) {
        score += 4;
    }
    for keyword in &entry.keywords {
        if !keyword.is_empty() && lower.contains(&keyword.to_lowercase()) {
            score += 3;
        }
    }
    let prefix: String = entry
        .summary
        .chars()
        .take(8)
        .collect::<String>()
        .to_lowercase();
    if !prefix.is_empty() && lower.contains(&prefix) {
        score += 3;
    }
    if RECENT_CUES
        .iter()
        .any(|recent| lower.contains(&recent.to_lowercase()))
    {
        score += 1;
    }
    score
}

/// Dedup key: date + first 14 chars of the
/// punctuation-stripped, lowercased summary.
fn same_key(date: &str, summary: &str) -> String {
    let cleaned: String = summary
        .chars()
        .filter(|c| {
            !c.is_whitespace() && !"。、，．,.!！?？「」『』（）()【】[]:：;；…—~〜-".contains(*c)
        })
        .collect::<String>()
        .to_lowercase();
    format!("{}#{}", date, cleaned.chars().take(14).collect::<String>())
}

/// Normalizes a raw entry: clips fields, clamps importance, caps keywords.
#[must_use]
pub fn normalize_entry(mut entry: LongMemEntry, fallback_id: &str) -> LongMemEntry {
    if entry.id.trim().is_empty() {
        entry.id = fallback_id.to_owned();
    }
    entry.date = clip(&entry.date, 10);
    entry.category = {
        let category = clip(&entry.category, 32);
        if category.is_empty() {
            "general".to_owned()
        } else {
            category
        }
    };
    entry.importance = entry.importance.clamp(1, 5);
    entry.summary = clip(&entry.summary, SUMMARY_MAX);
    entry.keywords = entry
        .keywords
        .iter()
        .map(|keyword| clip(keyword, 16))
        .filter(|keyword| !keyword.is_empty())
        .take(KEYWORD_MAX)
        .collect();
    entry
}

/// Extracts `{digest, entries}` from an LLM consolidation reply:
/// strips code fences, takes the outermost braces, leniently
/// normalizes entries, drops summary-less ones.
pub fn parse_consolidation(text: &str) -> Option<(String, Vec<LongMemEntry>)> {
    let trimmed = text.trim();
    let trimmed = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix("```").unwrap_or(trimmed).trim();
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(&trimmed[start..=end]).ok()?;
    let digest = value
        .get("digest")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_owned();
    let entries = value
        .get("entries")
        .and_then(serde_json::Value::as_array)
        .map_or_default(|items| {
            items
                .iter()
                .filter_map(|item| serde_json::from_value::<LongMemEntry>(item.clone()).ok())
                .filter(|entry| !entry.summary.trim().is_empty())
                .enumerate()
                .map(|(index, entry)| normalize_entry(entry, &format!("e{index}")))
                .collect()
        });
    Some((digest.chars().take(DIGEST_MAX).collect(), entries))
}

impl LongMemState {
    /// Queues a dialogue turn for the next consolidation.
    pub fn push_pending(&mut self, role: &str, text: &str, at: &str) {
        self.pending.push(LongMemTurn {
            role: role.to_owned(),
            text: text.to_owned(),
            at: at.to_owned(),
        });
    }

    /// Clears only queued turns.
    pub fn clear_pending(&mut self) {
        self.pending.clear();
    }

    /// RAG-selects entries for `cue`, best score first (stable for ties),
    /// capped at `limit`. Retired entries can still rank if their score
    /// surfaces them (retirement only demotes the score).
    #[must_use]
    pub fn select<'a>(&'a self, cue: Option<&str>, limit: usize) -> Vec<&'a LongMemEntry> {
        let mut scored: Vec<(i32, usize, &LongMemEntry)> = self
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| (score_entry(entry, cue), index, entry))
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        scored
            .into_iter()
            .take(limit.max(1))
            .map(|(_, _, entry)| entry)
            .collect()
    }

    /// Merges consolidated entries: same dedup key replaces in place,
    /// new keys append. Protected entries are never dropped by the cap;
    /// overflow prunes lowest-scored (no cue) non-protected entries,
    /// oldest first. Returns how many entries were pruned.
    pub fn merge_entries(&mut self, incoming: Vec<LongMemEntry>) -> usize {
        for entry in incoming {
            let entry = normalize_entry(entry, &format!("e{}", self.entries.len()));
            if entry.summary.trim().is_empty() {
                continue;
            }
            let key = same_key(&entry.date, &entry.summary);
            if let Some(existing) = self
                .entries
                .iter_mut()
                .find(|candidate| same_key(&candidate.date, &candidate.summary) == key)
            {
                *existing = entry;
            } else {
                self.entries.push(entry);
            }
        }
        self.prune()
    }

    /// Enforces [`ENTRY_LIMIT`] without ever dropping protected entries;
    /// if everything is protected the list may exceed the limit.
    pub fn prune(&mut self) -> usize {
        self.prune_to(ENTRY_LIMIT)
    }

    /// Drops the lowest-scoring unprotected entries until at most `limit`
    /// remain (or only protected ones are left); returns how many went.
    pub fn prune_to(&mut self, limit: usize) -> usize {
        let mut pruned = 0;
        while self.entries.len() > limit {
            let victim = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| !is_protected(entry))
                .min_by_key(|(_, entry)| score_entry(entry, None))
                .map(|(index, _)| index);
            let Some(index) = victim else {
                break;
            };
            self.entries.remove(index);
            pruned += 1;
        }
        pruned
    }

    /// Applies a consolidation result: replaces digest (clipped), merges
    /// entries, clears pending, stamps `updated_at`.
    pub fn apply_consolidation(&mut self, text: &str, updated_at: &str) -> bool {
        let Some((digest, entries)) = parse_consolidation(text) else {
            return false;
        };
        self.digest = digest;
        self.merge_entries(entries);
        self.pending.clear();
        self.updated_at = updated_at.to_owned();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(summary: &str, importance: u32, category: &str) -> LongMemEntry {
        LongMemEntry {
            id: format!("id-{summary}"),
            date: "2026-01-01".to_owned(),
            category: category.to_owned(),
            importance,
            summary: summary.to_owned(),
            status: EntryStatus::Active,
            keywords: vec![" promise ".to_owned(), "ring".to_owned()],
        }
    }

    #[test]
    fn score_entry_rewards_keyword_and_date_hits() {
        let mut e = entry("She promised to visit the ring shop", 2, "general");
        e.keywords = vec!["ring".to_owned()];
        assert_eq!(score_entry(&e, None), 2);
        assert_eq!(score_entry(&e, Some("the ring shop")), 5);
        assert_eq!(score_entry(&e, Some("on 2026-01-01 we talked")), 6);
        e.status = EntryStatus::Retired;
        assert_eq!(score_entry(&e, None), -1);
    }

    #[test]
    fn score_entry_adds_recency_cue_bonus() {
        let e = entry("anything at all", 3, "general");
        assert_eq!(score_entry(&e, Some("remember yesterday?")), 4);
    }

    #[test]
    fn protected_categories_and_importance_five_are_protected() {
        assert!(is_protected(&entry("x", 1, "promise")));
        assert!(is_protected(&entry("x", 5, "general")));
        assert!(!is_protected(&entry("x", 4, "general")));
    }

    #[test]
    fn select_ranks_best_first_and_caps() {
        let state = LongMemState {
            entries: vec![
                entry("low one", 1, "general"),
                entry("high one ring", 5, "general"),
                entry("mid one", 3, "general"),
            ],
            ..LongMemState::default()
        };
        let picked = state.select(Some("ring"), 2);
        assert_eq!(picked.len(), 2);
        assert_eq!(picked[0].summary, "high one ring");
    }

    #[test]
    fn merge_replaces_same_key_instead_of_duplicating() {
        let mut state = LongMemState::default();
        state.merge_entries(vec![entry("She promised to meet at dawn", 3, "promise")]);
        state.merge_entries(vec![entry("She promised to meet at dawn!", 4, "promise")]);
        assert_eq!(state.entries.len(), 1);
        assert_eq!(state.entries[0].importance, 4);
    }

    #[test]
    fn prune_never_drops_protected_entries() {
        let mut state = LongMemState::default();
        for i in 0..45 {
            let category = if i < 5 { "promise" } else { "general" };
            state
                .entries
                .push(entry(&format!("entry number {i}"), 1, category));
        }
        let pruned = state.prune();
        assert_eq!(pruned, 5);
        assert_eq!(state.entries.len(), 40);
        assert!(
            state
                .entries
                .iter()
                .take(5)
                .all(|e| e.category == "promise")
        );
    }

    #[test]
    fn parse_consolidation_handles_fenced_json() {
        let text = "```json\n{\"digest\":\"d\",\"entries\":[{\"summary\":\"fact\",\"importance\":9,\"keywords\":[\" a \"]}]}\n```";
        let (digest, entries) = parse_consolidation(text).expect("parsed");
        assert_eq!(digest, "d");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].importance, 5);
        assert_eq!(entries[0].keywords, vec!["a".to_owned()]);
    }

    #[test]
    fn parse_consolidation_rejects_text_without_object() {
        assert_eq!(parse_consolidation("no json here"), None);
    }
}
