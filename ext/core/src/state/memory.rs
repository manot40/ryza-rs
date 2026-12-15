//! Two-layer rolling conversation memory (`pending -> sessions -> summaries`).
//!
//! The caller supplies summary text (an LLM in practice) or uses
//! [`fallback_summary`]. Rolling retains a 1-turn overlap after a flush
//! so immediate context survives summarization.

use serde::{Deserialize, Serialize};

/// Max characters kept per turn text.
pub const TEXT_MAX: usize = 2000;

/// Chat role of a memory turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Player message.
    User,
    /// Ryza reply.
    Assistant,
}

/// One conversational turn in `pending`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryTurn {
    /// Who said it.
    pub role: Role,
    /// Message text (clipped, newlines preserved).
    pub text: String,
    /// Epoch milliseconds.
    pub at_ms: i64,
    /// Screen tag line captured with the turn, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
}

/// A rolled-up session or summary card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryCard {
    /// Stable card id.
    pub id: String,
    /// Which layer the card belongs to.
    pub layer: CardLayer,
    /// Card text (already summarized by the caller).
    pub text: String,
    /// Epoch milliseconds when created.
    pub at_ms: i64,
    /// Number of turns the card covers.
    pub n: u32,
}

/// Card layer (`session` cards roll into `summary` cards).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CardLayer {
    /// Raw session roll-up.
    Session,
    /// Summarized roll-up of session cards.
    Summary,
}

/// Persistent working memory (`state/memory.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryState {
    /// On-disk schema version.
    pub schema_version: u32,
    /// Un-rolled recent turns; this is what feeds the prompt.
    pub pending: Vec<MemoryTurn>,
    /// Session cards, oldest first.
    pub sessions: Vec<MemoryCard>,
    /// Summary cards, oldest first.
    pub summaries: Vec<MemoryCard>,
}

impl Default for MemoryState {
    fn default() -> Self {
        Self {
            schema_version: crate::storage::SCHEMA_VERSION,
            pending: Vec::new(),
            sessions: Vec::new(),
            summaries: Vec::new(),
        }
    }
}

/// Collapses horizontal whitespace, keeps newlines, trims, and caps
/// at [`TEXT_MAX`] chars.
#[must_use]
pub fn clip_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(TEXT_MAX * 4));
    let mut pending_space = false;
    for ch in text.chars() {
        match ch {
            ' ' | '\t' | '\r' => pending_space = true,
            '\n' => {
                if !out.is_empty() {
                    out.push('\n');
                }
                pending_space = false;
            }
            _ => {
                if pending_space && !out.is_empty() && !out.ends_with('\n') {
                    out.push(' ');
                }
                pending_space = false;
                out.push(ch);
            }
        }
    }
    out.trim().chars().take(TEXT_MAX).collect()
}

/// Who-speaker prefix used in card text.
fn speaker(role: Role) -> &'static str {
    match role {
        Role::User => "君",
        Role::Assistant => "ライザ",
    }
}

/// `君：... / ライザ：...` one-line rendering of turns.
#[must_use]
pub fn fallback_summary(turns: &[MemoryTurn]) -> String {
    turns
        .iter()
        .map(|turn| format!("{}：{}", speaker(turn.role), turn.text))
        .collect::<Vec<_>>()
        .join(" / ")
        .chars()
        .take(800)
        .collect()
}

fn new_card_id(at_ms: i64, seq: usize) -> String {
    // Deterministic ids keep tests and snapshots stable.
    format!("m{at_ms}-{seq}")
}

impl MemoryState {
    /// Appends one clipped turn (caller pairs user+assistant per turn).
    pub fn push_turn(&mut self, role: Role, text: &str, at_ms: i64, tag: Option<&str>) {
        let text = clip_lines(text);
        if text.is_empty() {
            return;
        }
        let tag = tag.map(str::trim).filter(|tag| !tag.is_empty());
        self.pending.push(MemoryTurn {
            role,
            text,
            at_ms,
            tag: tag.map(ToOwned::to_owned),
        });
    }

    /// Ingests a user+assistant exchange.
    pub fn ingest(
        &mut self,
        user_text: &str,
        assistant_text: &str,
        assistant_tag: Option<&str>,
        at_ms: i64,
    ) {
        self.push_turn(Role::User, user_text, at_ms, None);
        self.push_turn(Role::Assistant, assistant_text, at_ms, assistant_tag);
    }

    /// Turns still in `pending` (message pairs).
    #[must_use]
    pub fn pending_turns(&self) -> usize {
        self.pending.len().div_ceil(2)
    }

    /// Prompt history from `pending`; assistant turns are prefixed with
    /// their screen tag (or `fallback_tag`) on its own line.
    #[must_use]
    pub fn to_chat_history(&self, fallback_tag: &str) -> Vec<(Role, String)> {
        self.pending
            .iter()
            .map(|turn| {
                let content = match turn.role {
                    Role::Assistant => {
                        let tag = turn.tag.as_deref().unwrap_or(fallback_tag).trim();
                        if tag.is_empty() {
                            turn.text.clone()
                        } else {
                            format!("{tag}\n{}", turn.text)
                        }
                    }
                    Role::User => turn.text.clone(),
                };
                (turn.role, content)
            })
            .collect()
    }

    /// Rolls `pending` into a session card when it reaches
    /// `turns_per_session * 2` messages, retaining the last turn (2
    /// messages) as overlap. `summary` is the caller-supplied card text.
    /// Returns true when a roll happened; caps are applied by the caller
    /// via [`MemoryState::enforce_caps`].
    pub fn maybe_roll_pending(
        &mut self,
        summary: impl FnOnce(&[MemoryTurn]) -> String,
        turns_per_session: u32,
        at_ms: i64,
    ) -> bool {
        let threshold = (turns_per_session as usize) * 2;
        if threshold == 0 || self.pending.len() < threshold {
            return false;
        }
        let batch: Vec<MemoryTurn> = std::mem::take(&mut self.pending);
        let overlap: Vec<MemoryTurn> = if batch.len() > 2 {
            batch[batch.len() - 2..].to_vec()
        } else {
            Vec::new()
        };
        let text = summary(&batch);
        let n = batch.len().div_ceil(2) as u32;
        let seq = self.sessions.len() + self.summaries.len();
        self.sessions.push(MemoryCard {
            id: new_card_id(at_ms, seq),
            layer: CardLayer::Session,
            text: clip_lines(&text),
            at_ms,
            n,
        });
        self.pending = overlap;
        true
    }

    /// Promotes oldest session cards into one summary card when their
    /// count exceeds `session_cap`. Returns true when promoted.
    pub fn maybe_promote_sessions(
        &mut self,
        summary: impl FnOnce(&[MemoryCard]) -> String,
        session_cap: usize,
        at_ms: i64,
    ) -> bool {
        if session_cap == 0 || self.sessions.len() <= session_cap {
            return false;
        }
        let batch: Vec<MemoryCard> = std::mem::take(&mut self.sessions);
        let text = summary(&batch);
        let n: u32 = batch.iter().map(|card| card.n).sum();
        let seq = self.summaries.len();
        self.summaries.push(MemoryCard {
            id: new_card_id(at_ms, 10_000 + seq),
            layer: CardLayer::Summary,
            text: clip_lines(&text),
            at_ms,
            n,
        });
        true
    }

    /// Drops oldest cards beyond the caps.
    pub fn enforce_caps(&mut self, session_cap: usize, summary_cap: usize) {
        if session_cap > 0 && self.sessions.len() > session_cap {
            let excess = self.sessions.len() - session_cap;
            self.sessions.drain(0..excess);
        }
        if summary_cap > 0 && self.summaries.len() > summary_cap {
            let excess = self.summaries.len() - summary_cap;
            self.summaries.drain(0..excess);
        }
    }

    /// Clears only `pending`.
    pub fn clear_pending(&mut self) {
        self.pending.clear();
    }

    /// Clears every layer (full reset).
    pub fn clear_all(&mut self) {
        self.pending.clear();
        self.sessions.clear();
        self.summaries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(state: &mut MemoryState, pairs: usize) {
        for i in 0..pairs {
            state.ingest("u", "a", None, i as i64);
        }
    }

    #[test]
    fn ingest_clips_and_skips_empty_turns() {
        let mut state = MemoryState::default();
        state.ingest("  hello   world ", "", None, 1);
        assert_eq!(state.pending.len(), 1);
        assert_eq!(state.pending[0].text, "hello world");
        assert_eq!(state.pending_turns(), 1);
    }

    #[test]
    fn roll_pending_keeps_one_turn_overlap() {
        let mut state = MemoryState::default();
        fill(&mut state, 10); // 20 messages = threshold for 10 turns
        let rolled = state.maybe_roll_pending(fallback_summary, 10, 100);
        assert!(rolled);
        assert_eq!(state.sessions.len(), 1);
        assert_eq!(state.sessions[0].n, 10);
        assert_eq!(state.pending.len(), 2);
        assert!(state.sessions[0].text.contains("ライザ：a"));
    }

    #[test]
    fn roll_pending_below_threshold_is_noop() {
        let mut state = MemoryState::default();
        fill(&mut state, 3);
        assert!(!state.maybe_roll_pending(fallback_summary, 10, 0));
        assert_eq!(state.pending.len(), 6);
        assert!(state.sessions.is_empty());
    }

    #[test]
    fn chat_history_prefixes_assistant_tag() {
        let mut state = MemoryState::default();
        state.ingest("hi", "yo", Some("[emotion:happy]"), 5);
        let history = state.to_chat_history("");
        assert_eq!(history[1].1, "[emotion:happy]\nyo");
    }

    #[test]
    fn chat_history_uses_fallback_tag_when_turn_has_none() {
        let mut state = MemoryState::default();
        state.ingest("hi", "yo", None, 5);
        let history = state.to_chat_history("[fallback]");
        assert_eq!(history[1].1, "[fallback]\nyo");
    }

    #[test]
    fn promote_sessions_merges_all_into_summary() {
        let mut state = MemoryState::default();
        for i in 0..3 {
            state.sessions.push(MemoryCard {
                id: format!("s{i}"),
                layer: CardLayer::Session,
                text: format!("card {i}"),
                at_ms: i,
                n: 10,
            });
        }
        let promoted = state.maybe_promote_sessions(
            |cards| {
                cards
                    .iter()
                    .map(|c| c.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" / ")
            },
            2,
            50,
        );
        assert!(promoted);
        assert!(state.sessions.is_empty());
        assert_eq!(state.summaries[0].n, 30);
    }

    #[test]
    fn enforce_caps_drops_oldest_cards() {
        let mut state = MemoryState {
            sessions: (0..5)
                .map(|i| MemoryCard {
                    id: format!("s{i}"),
                    layer: CardLayer::Session,
                    text: String::new(),
                    at_ms: i,
                    n: 1,
                })
                .collect(),
            ..MemoryState::default()
        };
        state.enforce_caps(2, 8);
        assert_eq!(state.sessions.len(), 2);
        assert_eq!(state.sessions[0].id, "s3");
    }

    #[test]
    fn clip_lines_preserves_newlines_but_collapses_spaces() {
        assert_eq!(clip_lines("a  b\n  c\td"), "a  b\nc d".replace("  b", " b"));
    }
}
