//! History, memory and alarm editing behind the history, memory and alarm
//! views (`src/views/{HistoryView,MemoryView,AlarmView}.tsx`).
//!
//! Pure edit functions over a [`SaveSnapshot`] keep the rules testable;
//! [`RyzaJournal`] runs them through [`transact`] so every edit persists
//! atomically before the `Signal<T>` snapshots republish.
//!
//! Legacy references: `legacy/src/lib/stores/session.svelte.ts`
//! (`clearHistory`), `legacy/src/lib/stores/memory.svelte.ts`,
//! `legacy/src/lib/stores/longmem.svelte.ts`,
//! `legacy/src/lib/stores/alarm.svelte.ts`.

use nsh_core::prelude::*;
use thiserror::Error;

use crate::SaveSnapshot;
use crate::nsh_exports::{AlarmItemSnapshot, ensure_initialized, now_ms, transact};
use crate::rpg::iso_date;
use crate::state::alarm::{ALARM_STYLES, ALARM_TYPES, AlarmItem, AlarmState, parse_hhmm};
use crate::state::longmem::{EntryStatus, LongMemEntry, normalize_entry};
use crate::state::memory::{MemoryCard, Role, clip_lines};

/// Why a journal edit was refused. The `Display` text is a stable code TSX
/// maps to a localized toast.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum JournalError {
    /// No card/entry/alarm with that id.
    #[error("not-found")]
    NotFound,
    /// The memory layer is neither `sessions` nor `summaries`.
    #[error("invalid-kind")]
    InvalidKind,
    /// The text is empty after trimming.
    #[error("empty-text")]
    EmptyText,
    /// The alarm time is not `HH:MM` (24h).
    #[error("invalid-time")]
    InvalidTime,
    /// The alarm type or voice style is not one the voicebank ships.
    #[error("invalid-type")]
    InvalidType,
    /// The entry status is neither `active` nor `retired`.
    #[error("invalid-status")]
    InvalidStatus,
    /// Rewinding here would drop turns already rolled into a memory card.
    #[error("memory-rolled")]
    RolledMemory,
}

impl From<JournalError> for String {
    fn from(error: JournalError) -> Self {
        error.to_string()
    }
}

/// An alarm as the alarm editor submits it.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct AlarmInput {
    /// Alarm id to update; empty creates a new alarm.
    pub id: String,
    /// Fire time `HH:MM` (24h).
    pub time: String,
    /// Weekdays it fires on (`0` = Sunday .. `6` = Saturday); empty means daily.
    pub days: Vec<u32>,
    /// Greeting type (`goodMorning`, `playWithMe`, `task`, `wellDone`).
    pub alarm_type: String,
    /// Voice style (`normal`, `whisper`).
    pub style: String,
    /// Snooze length in minutes (`0` disables snooze).
    pub snooze_min: u32,
    /// Vibrate on fire.
    pub vibrate: bool,
    /// Enabled flag.
    pub enabled: bool,
}

/// Working-memory layer of a card edit.
fn cards<'a>(
    stores: &'a mut SaveSnapshot,
    kind: &str,
) -> Result<&'a mut Vec<MemoryCard>, JournalError> {
    match kind {
        "sessions" | "session" => Ok(&mut stores.memory.sessions),
        "summaries" | "summary" => Ok(&mut stores.memory.summaries),
        _ => Err(JournalError::InvalidKind),
    }
}

/// Clears the chat history and the turns still queued for memory (saved
/// memory cards and long-term entries stay).
pub fn clear_history(stores: &mut SaveSnapshot) {
    let SaveSnapshot {
        session,
        memory,
        longmem,
        ..
    } = stores;
    session.clear_history_and_memory(memory, longmem);
}

/// Rewinds chat history to keep entries through `id` and drop everything after
/// it, trimming matching un-rolled turns from `memory.pending`.
///
/// While memory is enabled, refuses to drop entries at or before the latest
/// rolled card (`sessions`/`summaries`) so saved cards never contradict the log.
///
/// # Errors
///
/// [`JournalError::NotFound`] when `id` is unknown, or
/// [`JournalError::RolledMemory`] when rewinding would cross a rolled card.
pub fn rewind_history(stores: &mut SaveSnapshot, id: &str) -> Result<usize, JournalError> {
    let idx = stores
        .session
        .history
        .iter()
        .position(|entry| entry.id == id)
        .ok_or(JournalError::NotFound)?;
    let drop_from = idx + 1;
    if drop_from >= stores.session.history.len() {
        return Ok(0);
    }
    if stores.settings.memory.enabled
        && let Some(cutoff) = stores
            .memory
            .sessions
            .iter()
            .chain(&stores.memory.summaries)
            .map(|card| card.at_ms)
            .max()
        && stores.session.history[drop_from..]
            .iter()
            .any(|entry| entry.at_ms <= cutoff)
    {
        return Err(JournalError::RolledMemory);
    }
    let dropped = stores.session.history.split_off(drop_from);
    // shortcut: matches pending tail by (role, clipped text, at_ms) instead of storing history ids on MemoryTurn; upgrade if two turns can share an at_ms and text.
    for entry in dropped.iter().rev() {
        let Some(last) = stores.memory.pending.last() else {
            break;
        };
        let same_role = match last.role {
            Role::User => entry.role == "user",
            Role::Assistant => entry.role == "assistant",
        };
        if same_role && last.at_ms == entry.at_ms && last.text == clip_lines(&entry.text) {
            stores.memory.pending.pop();
        }
    }
    Ok(dropped.len())
}

/// Replaces the text of working-memory card `id` in layer `kind`.
///
/// # Errors
///
/// [`JournalError::InvalidKind`], [`JournalError::EmptyText`] or
/// [`JournalError::NotFound`].
pub fn update_memory_card(
    stores: &mut SaveSnapshot,
    kind: &str,
    id: &str,
    text: &str,
) -> Result<(), JournalError> {
    let text = clip_lines(text);
    if text.is_empty() {
        return Err(JournalError::EmptyText);
    }
    let card = cards(stores, kind)?
        .iter_mut()
        .find(|card| card.id == id)
        .ok_or(JournalError::NotFound)?;
    card.text = text;
    Ok(())
}

/// Deletes working-memory card `id` from layer `kind`.
///
/// # Errors
///
/// [`JournalError::InvalidKind`] or [`JournalError::NotFound`].
pub fn delete_memory_card(
    stores: &mut SaveSnapshot,
    kind: &str,
    id: &str,
) -> Result<(), JournalError> {
    let list = cards(stores, kind)?;
    let before = list.len();
    list.retain(|card| card.id != id);
    if list.len() == before {
        return Err(JournalError::NotFound);
    }
    Ok(())
}

fn parse_status(status: &str) -> Result<EntryStatus, JournalError> {
    match status.trim() {
        "active" => Ok(EntryStatus::Active),
        "retired" => Ok(EntryStatus::Retired),
        _ => Err(JournalError::InvalidStatus),
    }
}

/// Adds a long-term memory entry dated `date`; returns its id. The entry
/// is normalized (summary clipped to 120 chars, importance clamped to
/// `1..=5`, at most 8 keywords) and the list re-capped.
///
/// # Errors
///
/// [`JournalError::EmptyText`] for an empty summary.
pub fn add_longmem_entry(
    stores: &mut SaveSnapshot,
    category: &str,
    summary: &str,
    importance: u32,
    keywords: &[String],
    date: &str,
    at_ms: i64,
) -> Result<String, JournalError> {
    if summary.trim().is_empty() {
        return Err(JournalError::EmptyText);
    }
    let id = format!("u{at_ms}-{}", stores.longmem.entries.len());
    let entry = normalize_entry(
        LongMemEntry {
            id: id.clone(),
            date: date.to_owned(),
            category: category.to_owned(),
            importance,
            summary: summary.to_owned(),
            status: EntryStatus::Active,
            keywords: keywords.to_vec(),
        },
        &id,
    );
    // Make room *before* inserting: pruning afterwards could pick the new
    // (unprotected) entry itself when every existing entry is protected.
    stores
        .longmem
        .prune_to(crate::state::longmem::ENTRY_LIMIT.saturating_sub(1));
    stores.longmem.entries.push(entry);
    Ok(id)
}

/// Edits long-term entry `id`: summary, importance (`5` pins it) and
/// status (`active` / `retired`).
///
/// # Errors
///
/// [`JournalError::EmptyText`], [`JournalError::InvalidStatus`] or
/// [`JournalError::NotFound`].
pub fn update_longmem_entry(
    stores: &mut SaveSnapshot,
    id: &str,
    summary: &str,
    importance: u32,
    status: &str,
) -> Result<(), JournalError> {
    if summary.trim().is_empty() {
        return Err(JournalError::EmptyText);
    }
    let status = parse_status(status)?;
    let entry = stores
        .longmem
        .entries
        .iter_mut()
        .find(|entry| entry.id == id)
        .ok_or(JournalError::NotFound)?;
    let mut next = entry.clone();
    summary.clone_into(&mut next.summary);
    next.importance = importance;
    next.status = status;
    *entry = normalize_entry(next, id);
    Ok(())
}

/// Deletes long-term entry `id`.
///
/// # Errors
///
/// [`JournalError::NotFound`].
pub fn delete_longmem_entry(stores: &mut SaveSnapshot, id: &str) -> Result<(), JournalError> {
    let before = stores.longmem.entries.len();
    stores.longmem.entries.retain(|entry| entry.id != id);
    if stores.longmem.entries.len() == before {
        return Err(JournalError::NotFound);
    }
    Ok(())
}

/// Creates or updates an alarm from editor input; returns its id. Weekdays
/// are deduplicated, sorted, and limited to `0..=6`. Marks the welcome
/// `alarm` milestone.
///
/// # Errors
///
/// [`JournalError::InvalidTime`], [`JournalError::InvalidType`], or
/// [`JournalError::NotFound`] when updating an unknown id.
pub fn upsert_alarm(
    stores: &mut SaveSnapshot,
    input: &AlarmInput,
    at_ms: i64,
) -> Result<String, JournalError> {
    let minutes = parse_hhmm(input.time.trim()).ok_or(JournalError::InvalidTime)?;
    if !ALARM_TYPES.contains(&input.alarm_type.as_str()) {
        return Err(JournalError::InvalidType);
    }
    let style = if input.style.trim().is_empty() {
        "normal"
    } else {
        input.style.trim()
    };
    if !ALARM_STYLES.contains(&style) {
        return Err(JournalError::InvalidType);
    }
    let alarms: &mut AlarmState = &mut stores.alarms;
    let id = if input.id.trim().is_empty() {
        format!("a{at_ms}-{}", alarms.items.len())
    } else {
        let id = input.id.trim().to_owned();
        if !alarms.items.iter().any(|item| item.id == id) {
            return Err(JournalError::NotFound);
        }
        id
    };
    let mut days: Vec<u8> = input
        .days
        .iter()
        .filter_map(|day| u8::try_from(*day).ok())
        .filter(|day| *day <= 6)
        .collect();
    days.sort_unstable();
    days.dedup();
    let mut item = AlarmItem::new(
        id.clone(),
        &format!("{:02}:{:02}", minutes / 60, minutes % 60),
        &input.alarm_type,
    );
    item.days = days;
    item.enabled = input.enabled;
    item.vibrate = input.vibrate;
    item.snooze_min = (input.snooze_min > 0).then_some(input.snooze_min);
    item.style = Some(style.to_owned());
    // Keep a volume override set elsewhere.
    item.volume = alarms
        .items
        .iter()
        .find(|existing| existing.id == id)
        .and_then(|existing| existing.volume);
    alarms.upsert(item);
    stores.welcome.mark_milestone("alarm");
    Ok(id)
}

/// Enables or disables alarm `id`.
///
/// # Errors
///
/// [`JournalError::NotFound`].
pub fn toggle_alarm(
    stores: &mut SaveSnapshot,
    id: &str,
    enabled: bool,
) -> Result<(), JournalError> {
    let item = stores
        .alarms
        .items
        .iter_mut()
        .find(|item| item.id == id)
        .ok_or(JournalError::NotFound)?;
    item.enabled = enabled;
    Ok(())
}

/// Deletes alarm `id`.
///
/// # Errors
///
/// [`JournalError::NotFound`].
pub fn delete_alarm(stores: &mut SaveSnapshot, id: &str) -> Result<(), JournalError> {
    if stores.alarms.remove(id) {
        Ok(())
    } else {
        Err(JournalError::NotFound)
    }
}

/// History, memory and alarm editing for the utility views.
#[module]
pub struct RyzaJournal;

#[module]
#[expect(
    clippy::needless_pass_by_value,
    reason = "NSH module exports take owned JS values"
)]
impl RyzaJournal {
    /// Clears the chat history (and the turns still waiting to become memories); saved memory cards and long-term entries stay.
    ///
    /// # Errors
    ///
    /// Rejects with a storage error; the live state is then unchanged.
    pub fn clear_history(_cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| {
            clear_history(stores);
            Ok(())
        })
    }

    /// Rewinds chat history to keep entries through `id` and drop everything after it (along with matching un-rolled `memory.pending` turns). Resolves with the number of dropped entries.
    ///
    /// # Errors
    ///
    /// Rejects with `not-found`, `memory-rolled`, or a storage error; the live state is then unchanged.
    pub fn rewind_history(id: String, _cx: &mut ModuleCx) -> Result<u32, String> {
        transact(|stores| {
            rewind_history(stores, &id)
                .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
                .map_err(String::from)
        })
    }

    /// Replaces the text of working-memory card `id` in `kind` (`sessions` or `summaries`).
    ///
    /// # Errors
    ///
    /// Rejects with `invalid-kind`, `empty-text`, `not-found`, or a storage
    /// error; the live state is then unchanged.
    pub fn update_memory_card(
        kind: String,
        id: String,
        text: String,
        _cx: &mut ModuleCx,
    ) -> Result<(), String> {
        transact(|stores| update_memory_card(stores, &kind, &id, &text).map_err(String::from))
    }

    /// Deletes working-memory card `id` from `kind` (`sessions` or `summaries`).
    ///
    /// # Errors
    ///
    /// Rejects with `invalid-kind`, `not-found`, or a storage error; the live
    /// state is then unchanged.
    pub fn delete_memory_card(kind: String, id: String, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| delete_memory_card(stores, &kind, &id).map_err(String::from))
    }

    /// Adds a long-term memory entry dated today; resolves with its id. Importance `5` pins it (never pruned).
    ///
    /// # Errors
    ///
    /// Rejects with `empty-text`, or a storage error; the live state is then
    /// unchanged.
    pub fn add_long_mem_entry(
        category: String,
        summary: String,
        importance: u32,
        keywords: Vec<String>,
        _cx: &mut ModuleCx,
    ) -> Result<String, String> {
        let at = now_ms();
        let date = iso_date(at.div_euclid(86_400_000));
        transact(|stores| {
            add_longmem_entry(
                stores, &category, &summary, importance, &keywords, &date, at,
            )
            .map_err(String::from)
        })
    }

    /// Edits long-term entry `id`: its summary, importance (`5` pins it) and status (`active` or `retired`).
    ///
    /// # Errors
    ///
    /// Rejects with `empty-text`, `invalid-status`, `not-found`, or a storage
    /// error; the live state is then unchanged.
    pub fn update_long_mem_entry(
        id: String,
        summary: String,
        importance: u32,
        status: String,
        _cx: &mut ModuleCx,
    ) -> Result<(), String> {
        transact(|stores| {
            update_longmem_entry(stores, &id, &summary, importance, &status).map_err(String::from)
        })
    }

    /// Deletes long-term entry `id`.
    ///
    /// # Errors
    ///
    /// Rejects with `not-found`, or a storage error; the live state is then
    /// unchanged.
    pub fn delete_long_mem_entry(id: String, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| delete_longmem_entry(stores, &id).map_err(String::from))
    }

    /// Creates (empty `id`) or updates an alarm; resolves with its id.
    ///
    /// # Errors
    ///
    /// Rejects with `invalid-time`, `invalid-type`, `not-found`, or a storage
    /// error; the live state is then unchanged.
    pub fn upsert_alarm(alarm: AlarmInput, _cx: &mut ModuleCx) -> Result<String, String> {
        transact(|stores| upsert_alarm(stores, &alarm, now_ms()).map_err(String::from))
    }

    /// Enables or disables alarm `id`.
    ///
    /// # Errors
    ///
    /// Rejects with `not-found`, or a storage error; the live state is then
    /// unchanged.
    pub fn toggle_alarm(id: String, enabled: bool, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| toggle_alarm(stores, &id, enabled).map_err(String::from))
    }

    /// Deletes alarm `id`.
    ///
    /// # Errors
    ///
    /// Rejects with `not-found`, or a storage error; the live state is then
    /// unchanged.
    pub fn delete_alarm(id: String, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| delete_alarm(stores, &id).map_err(String::from))
    }

    /// Alarms that fire at the local clock reading `hour:minute` on `weekday` (`0` = Sunday).
    pub fn due_alarms(
        hour: u32,
        minute: u32,
        weekday: u32,
        _cx: &mut ModuleCx,
    ) -> Vec<AlarmItemSnapshot> {
        ensure_initialized();
        let weekday = u8::try_from(weekday).unwrap_or(u8::MAX);
        global::<AlarmState>().with(|alarms| {
            alarms
                .due_at(hour, minute, weekday)
                .into_iter()
                .map(AlarmItemSnapshot::from)
                .collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(id: &str, text: &str) -> MemoryCard {
        MemoryCard {
            id: id.to_owned(),
            layer: crate::state::memory::CardLayer::Session,
            text: text.to_owned(),
            at_ms: 1,
            n: 2,
        }
    }

    fn alarm_input(time: &str) -> AlarmInput {
        AlarmInput {
            time: time.to_owned(),
            days: vec![5, 1, 1, 9],
            alarm_type: "goodMorning".to_owned(),
            enabled: true,
            ..AlarmInput::default()
        }
    }

    #[test]
    fn clear_history_drops_history_and_pending_but_keeps_cards() {
        let mut stores = SaveSnapshot::default();
        stores.session.push_history("user", "hi", 1, "");
        stores.memory.ingest("hi", "hello", None, 1);
        stores.memory.sessions.push(card("c1", "kept"));
        stores.longmem.push_pending("user", "hi", "t");
        clear_history(&mut stores);
        assert_eq!(stores.session.history.len(), 0, "history cleared");
        assert_eq!(stores.memory.pending.len(), 0, "pending turns cleared");
        assert_eq!(stores.longmem.pending.len(), 0, "longmem queue cleared");
        assert_eq!(stores.memory.sessions.len(), 1, "saved cards stay");
    }

    #[test]
    fn rewind_history_trims_tail_and_pending_within_unrolled_window() {
        let mut stores = SaveSnapshot::default();
        let mut rolled = card("c1", "rolled");
        rolled.at_ms = 10;
        stores.memory.sessions.push(rolled);

        stores.session.push_history("user", "u1", 10, "");
        let a1 = stores.session.push_history("assistant", "a1", 10, "");
        stores.memory.ingest("u1", "a1", None, 10);

        stores.session.push_history("user", "u2", 20, "");
        let a2 = stores.session.push_history("assistant", "a2", 20, "");
        stores.memory.ingest("u2", "a2", None, 20);
        // Failed turn kept only in session history.
        stores.session.push_history("user", "failed", 30, "");

        assert_eq!(rewind_history(&mut stores, &a1), Ok(3));
        assert_eq!(stores.session.history.len(), 2);
        assert_eq!(stores.session.history[1].id, a1);
        assert_eq!(stores.memory.pending.len(), 2);
        assert_eq!(stores.memory.pending[1].text, "a1");

        // Latest entry is a no-op; missing id errors.
        assert_eq!(rewind_history(&mut stores, &a1), Ok(0));
        assert_eq!(
            rewind_history(&mut stores, &a2),
            Err(JournalError::NotFound)
        );
    }

    #[test]
    fn rewind_history_blocks_rolled_turns_only_while_memory_is_enabled() {
        let mut stores = SaveSnapshot::default();
        let mut rolled = card("c1", "rolled");
        rolled.at_ms = 20;
        stores.memory.sessions.push(rolled);

        let a1 = stores.session.push_history("assistant", "a1", 10, "");
        stores.session.push_history("user", "u2", 20, "");
        let a2 = stores.session.push_history("assistant", "a2", 20, "");
        stores.memory.ingest("u2", "a2", None, 20);

        assert_eq!(
            rewind_history(&mut stores, &a1),
            Err(JournalError::RolledMemory)
        );
        assert_eq!(stores.session.history.len(), 3, "unchanged on refusal");

        // Disabling memory lifts the roll-boundary guard.
        stores.settings.memory.enabled = false;
        assert_eq!(rewind_history(&mut stores, &a1), Ok(2));
        assert_eq!(stores.session.history.len(), 1);
        assert_eq!(
            rewind_history(&mut stores, &a2),
            Err(JournalError::NotFound)
        );
    }

    #[test]
    fn memory_cards_update_and_delete_by_layer() {
        let mut stores = SaveSnapshot::default();
        stores.memory.summaries.push(card("s1", "old"));
        update_memory_card(&mut stores, "summaries", "s1", "  new text ").expect("update");
        assert_eq!(stores.memory.summaries[0].text, "new text");
        assert_eq!(
            update_memory_card(&mut stores, "sessions", "s1", "x"),
            Err(JournalError::NotFound),
            "ids are looked up in the named layer only"
        );
        assert_eq!(
            update_memory_card(&mut stores, "bogus", "s1", "x"),
            Err(JournalError::InvalidKind)
        );
        assert_eq!(
            update_memory_card(&mut stores, "summaries", "s1", "   "),
            Err(JournalError::EmptyText)
        );
        delete_memory_card(&mut stores, "summaries", "s1").expect("delete");
        assert_eq!(stores.memory.summaries.len(), 0);
        assert_eq!(
            delete_memory_card(&mut stores, "summaries", "s1"),
            Err(JournalError::NotFound)
        );
    }

    #[test]
    fn adding_a_longmem_entry_keeps_it_even_when_every_entry_is_protected() {
        let mut stores = SaveSnapshot::default();
        for index in 0..crate::state::longmem::ENTRY_LIMIT {
            stores.longmem.entries.push(LongMemEntry {
                id: format!("pinned{index}"),
                category: "general".to_owned(),
                importance: 5,
                summary: format!("pinned {index}"),
                ..LongMemEntry::default()
            });
        }
        let id = add_longmem_entry(&mut stores, "general", "new fact", 3, &[], "", 7).expect("add");
        assert!(
            stores.longmem.entries.iter().any(|entry| entry.id == id),
            "the new entry {id} must persist"
        );
        assert_eq!(
            stores.longmem.entries.len(),
            crate::state::longmem::ENTRY_LIMIT + 1,
            "protected entries are never pruned"
        );
    }

    #[test]
    fn adding_a_longmem_entry_at_the_limit_prunes_an_older_unprotected_one() {
        let mut stores = SaveSnapshot::default();
        for index in 0..crate::state::longmem::ENTRY_LIMIT {
            stores.longmem.entries.push(LongMemEntry {
                id: format!("e{index}"),
                category: "general".to_owned(),
                importance: if index == 0 { 1 } else { 5 },
                summary: format!("entry {index}"),
                ..LongMemEntry::default()
            });
        }
        let id = add_longmem_entry(&mut stores, "general", "new fact", 3, &[], "", 7).expect("add");
        assert_eq!(
            stores.longmem.entries.len(),
            crate::state::longmem::ENTRY_LIMIT
        );
        assert!(stores.longmem.entries.iter().any(|entry| entry.id == id));
        assert!(
            !stores.longmem.entries.iter().any(|entry| entry.id == "e0"),
            "the low-importance entry made room"
        );
    }

    #[test]
    fn longmem_entries_add_normalized_pin_retire_and_delete() {
        let mut stores = SaveSnapshot::default();
        let id = add_longmem_entry(
            &mut stores,
            "",
            "Ryza likes honey",
            9,
            &["honey".to_owned()],
            "2026-12-17",
            42,
        )
        .expect("add");
        let entry = &stores.longmem.entries[0];
        assert_eq!(entry.id, id);
        assert_eq!(entry.category, "general", "empty category falls back");
        assert_eq!(entry.importance, 5, "importance clamps to 5");
        assert_eq!(entry.date, "2026-12-17");

        update_longmem_entry(&mut stores, &id, "Ryza loves honey", 2, "retired").expect("update");
        let entry = &stores.longmem.entries[0];
        assert_eq!(entry.summary, "Ryza loves honey");
        assert_eq!(entry.importance, 2);
        assert_eq!(entry.status, EntryStatus::Retired);
        assert_eq!(
            update_longmem_entry(&mut stores, &id, "x", 3, "gone"),
            Err(JournalError::InvalidStatus)
        );
        assert_eq!(
            add_longmem_entry(&mut stores, "general", " ", 3, &[], "", 1),
            Err(JournalError::EmptyText)
        );
        delete_longmem_entry(&mut stores, &id).expect("delete");
        assert_eq!(stores.longmem.entries.len(), 0);
        assert_eq!(
            delete_longmem_entry(&mut stores, &id),
            Err(JournalError::NotFound)
        );
    }

    #[test]
    fn upsert_alarm_creates_normalizes_and_marks_the_milestone() {
        let mut stores = SaveSnapshot::default();
        let id = upsert_alarm(&mut stores, &alarm_input("07:05"), 100).expect("create");
        let item = &stores.alarms.items[0];
        assert_eq!(item.id, id);
        assert_eq!(item.time, "07:05", "time is stored as HH:MM");
        assert_eq!(
            item.days,
            vec![1, 5],
            "days are deduped, sorted and in range"
        );
        assert_eq!(item.style.as_deref(), Some("normal"));
        assert_eq!(item.snooze_min, None, "0 disables snooze");
        assert_eq!(stores.welcome.milestones.get("alarm"), Some(&true));

        let mut edit = alarm_input("22:30");
        edit.id.clone_from(&id);
        edit.snooze_min = 5;
        edit.alarm_type = "wellDone".to_owned();
        upsert_alarm(&mut stores, &edit, 200).expect("update");
        assert_eq!(stores.alarms.items.len(), 1, "updated in place");
        assert_eq!(stores.alarms.items[0].time, "22:30");
        assert_eq!(stores.alarms.items[0].snooze_min, Some(5));
    }

    #[test]
    fn upsert_alarm_rejects_bad_time_type_and_unknown_ids() {
        let mut stores = SaveSnapshot::default();
        assert_eq!(
            upsert_alarm(&mut stores, &alarm_input("25:00"), 1),
            Err(JournalError::InvalidTime)
        );
        let mut bad_type = alarm_input("07:00");
        bad_type.alarm_type = "scream".to_owned();
        assert_eq!(
            upsert_alarm(&mut stores, &bad_type, 1),
            Err(JournalError::InvalidType)
        );
        let mut unknown = alarm_input("07:00");
        unknown.id = "nope".to_owned();
        assert_eq!(
            upsert_alarm(&mut stores, &unknown, 1),
            Err(JournalError::NotFound)
        );
        assert_eq!(stores.alarms.items.len(), 0, "nothing was added");
    }

    #[test]
    fn alarms_toggle_and_delete_by_id() {
        let mut stores = SaveSnapshot::default();
        let id = upsert_alarm(&mut stores, &alarm_input("06:00"), 1).expect("create");
        toggle_alarm(&mut stores, &id, false).expect("toggle");
        assert!(!stores.alarms.items[0].enabled);
        assert_eq!(
            toggle_alarm(&mut stores, "nope", true),
            Err(JournalError::NotFound)
        );
        delete_alarm(&mut stores, &id).expect("delete");
        assert_eq!(stores.alarms.items.len(), 0);
        assert_eq!(delete_alarm(&mut stores, &id), Err(JournalError::NotFound));
    }
}
