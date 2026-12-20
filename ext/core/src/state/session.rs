//! Chat history (UI replay/favorites) + save slots.
//!
//! History is replay data only; prompt history comes from
//! `memory.pending`, never from this list wholesale.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::state::longmem::LongMemState;
use crate::state::memory::MemoryState;

/// Re-exported home stage.
pub use shared::HOME_STAGE;

/// Number of save slots.
pub const SAVE_SLOTS: usize = 3;

/// One chat-history entry for `HistoryView` replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// Stable entry id (modernized: always present).
    #[serde(default)]
    pub id: String,
    /// `user` or `assistant`.
    pub role: String,
    /// Message content.
    #[serde(rename = "content", default)]
    pub text: String,
    /// Epoch milliseconds.
    #[serde(rename = "at", default)]
    pub at_ms: i64,
    /// User favorite marker.
    #[serde(default)]
    pub favorite: bool,
    /// Voice-cache digests of the clips spoken for this line, in order.
    #[serde(rename = "voiceClips", default, skip_serializing_if = "Vec::is_empty")]
    pub voice_clips: Vec<String>,
    /// Line-1 emotion the line was spoken with (empty when none).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub emotion: String,
}

/// Snapshot stored in one save slot.
///
/// Settings/game/daily/alarms stay opaque JSON here so slots survive
/// schema changes in those stores without a slot migration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SaveSlot {
    /// Epoch milliseconds when saved.
    #[serde(rename = "at")]
    pub at_ms: i64,
    /// In-game day at save time.
    #[serde(default = "default_day")]
    pub day: u32,
    /// Human label (falls back to place/stage label).
    #[serde(default)]
    pub label: String,
    /// Full settings JSON at save time.
    #[serde(default)]
    pub settings: Value,
    /// Chat history at save time.
    #[serde(default)]
    pub history: Vec<HistoryEntry>,
    /// Working-memory snapshot.
    #[serde(default)]
    pub memory: Option<MemoryState>,
    /// Episodic-memory snapshot.
    #[serde(default)]
    pub longmem: Option<LongMemState>,
    /// Game-state snapshot (opaque here).
    #[serde(default)]
    pub game: Value,
    /// Daily-login snapshot.
    #[serde(default)]
    pub daily: Value,
    /// Alarm definitions at save time.
    #[serde(default)]
    pub alarms: Vec<Value>,
}

fn default_day() -> u32 {
    1
}

/// Persistent session state (`state/session.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionState {
    /// On-disk schema version.
    pub schema_version: u32,
    /// Chat history entries, oldest first.
    pub history: Vec<HistoryEntry>,
    /// Save slots (fixed length [`SAVE_SLOTS`], `None` = empty).
    pub slots: Vec<Option<SaveSlot>>,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            schema_version: crate::storage::SCHEMA_VERSION,
            history: Vec::new(),
            slots: vec![None, None, None],
        }
    }
}

impl SessionState {
    /// Appends a history entry and returns its id.
    pub fn push_history(&mut self, role: &str, text: &str, at_ms: i64, emotion: &str) -> String {
        let id = format!("h{at_ms}-{}", self.history.len());
        self.history.push(HistoryEntry {
            id: id.clone(),
            role: role.to_owned(),
            text: text.to_owned(),
            at_ms,
            favorite: false,
            voice_clips: Vec::new(),
            emotion: emotion.to_owned(),
        });
        id
    }

    /// Sets the clips of entry `id`; returns `false` when the id is unknown.
    pub fn attach_voice_clips(&mut self, id: &str, clips: Vec<String>) -> bool {
        let Some(entry) = self.history.iter_mut().find(|entry| entry.id == id) else {
            return false;
        };
        entry.voice_clips = clips;
        true
    }

    /// Toggles the favorite flag; returns the new flag, or `None` when
    /// the id is unknown.
    pub fn toggle_favorite(&mut self, id: &str) -> Option<bool> {
        let entry = self.history.iter_mut().find(|entry| entry.id == id)?;
        entry.favorite = !entry.favorite;
        Some(entry.favorite)
    }

    /// Favorite entries only, oldest first.
    #[must_use]
    pub fn favorites(&self) -> Vec<&HistoryEntry> {
        self.history.iter().filter(|entry| entry.favorite).collect()
    }

    /// Clears history **and** both memory pendings.
    ///
    /// Pendings must clear too, or the next prompt would resurrect
    /// conversations the user just cleared.
    pub fn clear_history_and_memory(
        &mut self,
        memory: &mut MemoryState,
        longmem: &mut LongMemState,
    ) {
        self.history.clear();
        memory.clear_pending();
        longmem.clear_pending();
    }

    /// Stores `slot` at `index` (`0..SAVE_SLOTS`); false when out of range.
    pub fn put_slot(&mut self, index: usize, slot: SaveSlot) -> bool {
        if index >= SAVE_SLOTS {
            return false;
        }
        if self.slots.len() < SAVE_SLOTS {
            self.slots.resize_with(SAVE_SLOTS, || None);
        }
        self.slots[index] = Some(slot);
        true
    }

    /// Borrows a filled slot.
    pub fn slot(&self, index: usize) -> Option<&SaveSlot> {
        self.slots.get(index).and_then(Option::as_ref)
    }

    /// Clears a slot; false when out of range or already empty.
    pub fn clear_slot(&mut self, index: usize) -> bool {
        match self.slots.get_mut(index) {
            Some(slot) if slot.is_some() => {
                *slot = None;
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_slot() -> SaveSlot {
        SaveSlot {
            at_ms: 10,
            day: 2,
            label: "Home".to_owned(),
            settings: json!({"state": {"stage": HOME_STAGE}}),
            history: Vec::new(),
            memory: Some(MemoryState::default()),
            longmem: Some(LongMemState::default()),
            game: Value::Null,
            daily: Value::Null,
            alarms: Vec::new(),
        }
    }

    #[test]
    fn toggle_favorite_flips_and_reports_unknown_ids() {
        let mut session = SessionState::default();
        let id = session.push_history("user", "hi", 1, "");
        assert_eq!(session.toggle_favorite(&id), Some(true));
        assert_eq!(session.toggle_favorite(&id), Some(false));
        assert_eq!(session.toggle_favorite("missing"), None);
        assert!(session.favorites().is_empty());
    }

    #[test]
    fn clear_history_also_clears_memory_pendings() {
        let mut session = SessionState::default();
        let mut memory = MemoryState::default();
        let mut longmem = LongMemState::default();
        session.push_history("user", "hi", 1, "");
        memory.ingest("u", "a", None, 1);
        longmem.push_pending("user", "u", "2026-01-01");
        session.clear_history_and_memory(&mut memory, &mut longmem);
        assert!(session.history.is_empty());
        assert!(memory.pending.is_empty());
        assert!(longmem.pending.is_empty());
    }

    #[test]
    fn slots_roundtrip_and_reject_out_of_range() {
        let mut session = SessionState::default();
        assert!(session.put_slot(0, sample_slot()));
        assert_eq!(session.slot(0).expect("slot").label, "Home");
        assert!(!session.put_slot(99, sample_slot()));
        assert!(session.clear_slot(0));
        assert_eq!(session.slot(0), None);
        assert!(!session.clear_slot(0));
    }

    #[test]
    fn default_session_has_three_empty_slots() {
        let session = SessionState::default();
        assert_eq!(session.slots.len(), SAVE_SLOTS);
        assert!(session.slots.iter().all(Option::is_none));
    }

    #[test]
    fn attach_voice_clips_sets_the_entry_and_rejects_unknown_ids() {
        let mut session = SessionState::default();
        let id = session.push_history("assistant", "hi", 1, "happy");
        assert!(session.attach_voice_clips(&id, vec!["d1".to_owned(), "d2".to_owned()]));
        assert_eq!(session.history[0].voice_clips, vec!["d1", "d2"]);
        assert!(!session.attach_voice_clips("missing", vec!["d3".to_owned()]));
    }

    #[test]
    fn history_entries_without_new_fields_still_load() {
        let entry: HistoryEntry =
            serde_json::from_str(r#"{"id":"h1","role":"assistant","content":"hi","at":1}"#)
                .expect("deserialize legacy entry");
        assert!(entry.voice_clips.is_empty());
        assert!(entry.emotion.is_empty());

        let with_clips = HistoryEntry {
            id: "h2".to_owned(),
            role: "assistant".to_owned(),
            text: "hey".to_owned(),
            at_ms: 2,
            favorite: false,
            voice_clips: vec!["d1".to_owned()],
            emotion: "happy".to_owned(),
        };
        let json = serde_json::to_string(&with_clips).expect("serialize");
        assert!(json.contains("\"voiceClips\""), "{json}");
        let back: HistoryEntry = serde_json::from_str(&json).expect("roundtrip");
        assert_eq!(back.voice_clips, vec!["d1"]);
        assert_eq!(back.emotion, "happy");
    }
}
