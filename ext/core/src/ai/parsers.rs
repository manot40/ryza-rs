//! Chunk-safe incremental parser for the native LLM stream.
//!
//! Ports `legacy/src/lib/api/tags.ts` and the early-tag path in
//! `streaming.ts` into a single-pass state machine. Every byte arrives
//! through [`StreamParser::push`], so a tag, JSON object, or sentence can
//! be split across arbitrary chunk boundaries without leaking markup
//! into dialogue or TTS.
//!
//! Output contract:
//! - `<think>...</think>` -> [`StreamEvent::ThinkingDelta`] only.
//! - Line-1 `[emotion:... attitude:...]` -> [`StreamEvent::FirstLineTags`].
//! - Visible dialogue -> [`StreamEvent::TextDelta`].
//! - `<state>` after dialogue, or end of stream -> [`StreamEvent::DialogueEnd`], once.
//! - Trailing `<state>{...}</state>` -> validated [`StreamEvent::StateDelta`].

use std::collections::BTreeMap;

use serde_json::{Map, Value};
use shared::{HOME_STAGE, TimeOfDay};

use crate::state::game::item_def;
use crate::state::quests::{CHAIN, DynamicQuest};
use crate::state::world::WorldData;
use crate::tts::emotion::known_emotion;

use super::prompt::{ATTITUDES, SITTING_GESTURES, STANDING_GESTURES};

const OPEN_THINK: &str = "<think>";
const CLOSE_THINK: &str = "</think>";
const OPEN_STATE: &str = "<state>";
const CLOSE_STATE: &str = "</state>";

/// Machine keys understood in a Line-1 screen tag.
const MACHINE_KEYS: [&str; 10] = [
    "emotion",
    "attitude",
    "gesture",
    "undress",
    "nsfw",
    "stage",
    "place",
    "tod",
    "sleep",
    "time_advance",
];

/// Upper bound on a negative/positive stamina delta.
const STAMINA_DELTA_BOUND: i32 = 10;
/// Upper bound on a positive stamina restore (max stamina).
const STAMINA_RESTORE_BOUND: i32 = 140;
/// Exp delta bound.
const EXP_DELTA_BOUND: i32 = 500;
/// Money delta bound.
const MONEY_DELTA_BOUND: i64 = 2_000;
/// Maximum quest step advance (largest `need` in the quest tables).
const QUEST_STEP_BOUND: u32 = 5;
/// Maximum chars kept per dynamic quest text.
const DYNAMIC_QUEST_TEXT_MAX: usize = 120;
/// Maximum number of free-form flag entries kept from one delta.
const FLAGS_MAX: usize = 16;
/// Maximum chars kept per flag key.
const FLAG_KEY_MAX: usize = 64;
/// Maximum chars kept per string flag value.
const FLAG_STRING_MAX: usize = 120;

/// One parsed stream event.
///
/// Kept as a flat tagged enum so the streaming layer can project it into
/// an NSH `#[derive(JsObject)]` struct with one `kind` field.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// Hidden reasoning token chunk (never shown or spoken).
    ThinkingDelta(String),
    /// Line-1 screen tags, emitted as soon as the first newline arrives.
    FirstLineTags {
        /// New emotion; `None` keeps the current one.
        emotion: Option<&'static str>,
        /// New attitude; `None` keeps the current one.
        attitude: Option<&'static str>,
        /// Optional gesture (`"auto"` or a known semantic gesture name).
        gesture: Option<&'static str>,
    },
    /// Visible dialogue chunk for the typewriter UI.
    TextDelta(String),
    /// Visible dialogue ended (`<state>` opened or stream finished).
    DialogueEnd,
    /// Validated `<state>` delta ready to apply atomically.
    StateDelta(Box<StateDelta>),
}

/// One inventory add/remove entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemDelta {
    /// Catalog item id (always one of the 15 valid ids).
    pub id: String,
    /// Count clamped to `1..=99`.
    pub count: u32,
}

/// Quest portion of a `<state>` delta.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuestDelta {
    /// Steps to add, clamped to `0..=5`.
    pub step_add: Option<u32>,
    /// Force-complete the current quest.
    pub complete: Option<bool>,
}

/// Validated `<state>` JSON delta.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StateDelta {
    /// Stamina change (negative drains, positive restores).
    pub stamina_delta: Option<i32>,
    /// Exp change.
    pub exp_delta: Option<i32>,
    /// Gold change.
    pub money_delta: Option<i64>,
    /// Items added to the player's bag.
    pub inventory_added: Vec<ItemDelta>,
    /// Items removed from the player's bag.
    pub inventory_removed: Vec<ItemDelta>,
    /// Items added to Ryza's bag.
    pub ryza_inventory_added: Vec<ItemDelta>,
    /// Items removed from Ryza's bag.
    pub ryza_inventory_removed: Vec<ItemDelta>,
    /// Quest progress delta.
    pub quest: Option<QuestDelta>,
    /// Side quest Ryza offers (`goal` set) or reports done (`complete`).
    pub dynamic_quest: Option<DynamicQuest>,
    /// Resolved/validated stage id.
    pub stage: Option<String>,
    /// Time-of-day bucket.
    pub tod: Option<TimeOfDay>,
    /// Sleep-at-home request.
    pub sleep: Option<bool>,
    /// Alternate-atlas request (`undress`/`nsfw`).
    pub nsfw: Option<bool>,
    /// Diary lines.
    pub memory_add: Vec<String>,
    /// Free-form flags.
    pub flags: BTreeMap<String, Value>,
    /// Fractional hours to advance, clamped to `-24..=24`.
    pub time_advance: Option<f64>,
}

impl StateDelta {
    /// Parses and validates a `<state>` JSON payload.
    ///
    /// Comments and trailing commas are tolerated (models add both).
    /// Unknown item ids, unresolvable/locked stages, and non-numeric
    /// values are dropped rather than failing the whole delta. Returns
    /// `None` when nothing valid remains.
    #[must_use]
    pub fn parse(raw: &str, world: Option<&WorldData>, sailed: bool) -> Option<Self> {
        let cleaned = strip_trailing_commas(&strip_comments(raw));
        let value: Value = serde_json::from_str(cleaned.trim()).ok()?;
        let obj = value.as_object()?;
        let mut delta = Self::default();

        if let Some(stamina) = obj
            .get("stamina_delta")
            .or_else(|| obj.get("stamina"))
            .and_then(Value::as_i64)
        {
            delta.stamina_delta = Some(stamina.clamp(
                -i64::from(STAMINA_DELTA_BOUND),
                i64::from(STAMINA_RESTORE_BOUND),
            ) as i32);
        }
        if let Some(exp) = obj
            .get("exp_delta")
            .or_else(|| obj.get("exp"))
            .and_then(Value::as_i64)
        {
            delta.exp_delta =
                Some(exp.clamp(-i64::from(EXP_DELTA_BOUND), i64::from(EXP_DELTA_BOUND)) as i32);
        }
        if let Some(money) = obj
            .get("money_delta")
            .or_else(|| obj.get("money"))
            .and_then(Value::as_i64)
        {
            delta.money_delta = Some(money.clamp(-MONEY_DELTA_BOUND, MONEY_DELTA_BOUND));
        }

        delta.inventory_added = parse_items(
            obj.get("inventory_added")
                .or_else(|| obj.get("inventory_add")),
        );
        delta.inventory_removed = parse_items(
            obj.get("inventory_removed")
                .or_else(|| obj.get("inventory_remove")),
        );
        delta.ryza_inventory_added = parse_items(
            obj.get("ryza_inventory_added")
                .or_else(|| obj.get("ryza_inventory_add")),
        );
        delta.ryza_inventory_removed = parse_items(
            obj.get("ryza_inventory_removed")
                .or_else(|| obj.get("ryza_inventory_remove")),
        );

        if let Some(Value::Object(quest)) = obj.get("quest") {
            let step_add = ["step_add", "advance", "progress"]
                .iter()
                .find_map(|key| quest.get(*key))
                .and_then(parse_u32)
                .map(|add| add.min(QUEST_STEP_BOUND));
            let complete = ["complete", "clear"]
                .iter()
                .find_map(|key| quest.get(*key))
                .and_then(parse_bool);
            if step_add.is_some() || complete.is_some() {
                delta.quest = Some(QuestDelta { step_add, complete });
            }
        }

        if let Some(Value::Object(quest)) = obj.get("dynamic_quest") {
            delta.dynamic_quest = parse_dynamic_quest(quest);
        }

        if let Some(raw_stage) = ["stage", "current_stage", "place"]
            .iter()
            .find_map(|key| obj.get(*key))
            .and_then(Value::as_str)
        {
            let raw_stage = raw_stage.trim();
            if raw_stage.eq_ignore_ascii_case("sleep") {
                delta.sleep = Some(true);
            } else if let Some(stage) = resolve_stage(raw_stage, world, sailed) {
                delta.stage = Some(stage);
            }
        }
        if let Some(sleep) = obj.get("sleep").and_then(parse_bool) {
            delta.sleep = Some(sleep);
        }

        if let Some(tod) = obj.get("tod").and_then(Value::as_str) {
            delta.tod = parse_tod(tod);
        }
        if let Some(nsfw) = obj
            .get("undress")
            .or_else(|| obj.get("nsfw"))
            .and_then(parse_bool)
        {
            delta.nsfw = Some(nsfw);
        }

        if let Some(Value::Array(lines)) = obj.get("memory_add") {
            for line in lines {
                if let Some(text) = line.as_str() {
                    let text: String = text.trim().chars().take(120).collect();
                    if !text.is_empty() && delta.memory_add.len() < 8 {
                        delta.memory_add.push(text);
                    }
                }
            }
        }

        if let Some(Value::Object(flags)) = obj.get("flags") {
            for (key, value) in flags {
                if delta.flags.len() >= FLAGS_MAX {
                    break;
                }
                let key: String = key.trim().chars().take(FLAG_KEY_MAX).collect();
                if key.is_empty() {
                    continue;
                }
                let sanitized = match value {
                    Value::Bool(flag) => Some(Value::Bool(*flag)),
                    Value::Number(number) => Some(Value::Number(number.clone())),
                    Value::String(text) => Some(Value::String(
                        text.trim().chars().take(FLAG_STRING_MAX).collect(),
                    )),
                    _ => None,
                };
                if let Some(value) = sanitized {
                    delta.flags.insert(key, value);
                }
            }
        }

        if let Some(advance) = obj
            .get("time_advance")
            .or_else(|| obj.get("advance_hours"))
            .and_then(Value::as_f64)
        {
            delta.time_advance = Some(advance.clamp(-24.0, 24.0));
        }

        if delta.is_empty() { None } else { Some(delta) }
    }

    /// Whether every field is at its default (nothing to apply).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.stamina_delta.is_none()
            && self.exp_delta.is_none()
            && self.money_delta.is_none()
            && self.inventory_added.is_empty()
            && self.inventory_removed.is_empty()
            && self.ryza_inventory_added.is_empty()
            && self.ryza_inventory_removed.is_empty()
            && self.quest.is_none()
            && self.dynamic_quest.is_none()
            && self.stage.is_none()
            && self.tod.is_none()
            && self.sleep.is_none()
            && self.nsfw.is_none()
            && self.memory_add.is_empty()
            && self.flags.is_empty()
            && self.time_advance.is_none()
    }

    /// Serializes the sanitized delta back to the JSON schema understood by
    /// the stream event payload, [`crate::state::game::GameState::apply_delta`]
    /// and [`crate::state::quests::QuestState::apply_delta`]. Only present
    /// fields are emitted.
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        fn item_deltas(entries: &[ItemDelta]) -> Value {
            Value::Array(
                entries
                    .iter()
                    .map(|entry| {
                        let mut item = Map::new();
                        item.insert("id".to_owned(), Value::String(entry.id.clone()));
                        item.insert("count".to_owned(), Value::from(entry.count));
                        Value::Object(item)
                    })
                    .collect(),
            )
        }

        let mut obj = Map::new();
        if let Some(value) = self.stamina_delta {
            obj.insert("stamina_delta".to_owned(), Value::from(value));
        }
        if let Some(value) = self.exp_delta {
            obj.insert("exp_delta".to_owned(), Value::from(value));
        }
        if let Some(value) = self.money_delta {
            obj.insert("money_delta".to_owned(), Value::from(value));
        }
        for (key, entries) in [
            ("inventory_added", &self.inventory_added),
            ("inventory_removed", &self.inventory_removed),
            ("ryza_inventory_added", &self.ryza_inventory_added),
            ("ryza_inventory_removed", &self.ryza_inventory_removed),
        ] {
            if !entries.is_empty() {
                obj.insert(key.to_owned(), item_deltas(entries));
            }
        }
        if let Some(quest) = &self.quest {
            let mut quest_obj = Map::new();
            if let Some(step_add) = quest.step_add {
                quest_obj.insert("step_add".to_owned(), Value::from(step_add));
            }
            if let Some(complete) = quest.complete {
                quest_obj.insert("complete".to_owned(), Value::from(complete));
            }
            obj.insert("quest".to_owned(), Value::Object(quest_obj));
        }
        if let Some(quest) = &self.dynamic_quest {
            obj.insert(
                "dynamic_quest".to_owned(),
                serde_json::to_value(quest).unwrap_or_default(),
            );
        }
        if let Some(stage) = &self.stage {
            obj.insert("stage".to_owned(), Value::String(stage.clone()));
        }
        if let Some(tod) = self.tod {
            obj.insert("tod".to_owned(), Value::String(tod.code().to_owned()));
        }
        if let Some(sleep) = self.sleep {
            obj.insert("sleep".to_owned(), Value::from(sleep));
        }
        if let Some(nsfw) = self.nsfw {
            obj.insert("nsfw".to_owned(), Value::from(nsfw));
        }
        if !self.memory_add.is_empty() {
            obj.insert(
                "memory_add".to_owned(),
                Value::Array(self.memory_add.iter().cloned().map(Value::String).collect()),
            );
        }
        if !self.flags.is_empty() {
            let mut flags = Map::new();
            for (key, value) in &self.flags {
                flags.insert(key.clone(), value.clone());
            }
            obj.insert("flags".to_owned(), Value::Object(flags));
        }
        if let Some(advance) = self.time_advance {
            obj.insert("time_advance".to_owned(), Value::from(advance));
        }
        Value::Object(obj)
    }
}

fn parse_items(value: Option<&Value>) -> Vec<ItemDelta> {
    let Some(Value::Array(entries)) = value else {
        return Vec::new();
    };
    let mut out: Vec<ItemDelta> = Vec::new();
    for entry in entries {
        let (id, count) = match entry {
            Value::String(id) => (id.clone(), 1_i64),
            Value::Object(obj) => (
                obj.get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                obj.get("count")
                    .or_else(|| obj.get("n"))
                    .and_then(Value::as_i64)
                    .unwrap_or(1),
            ),
            _ => continue,
        };
        let id = id.trim();
        if id.is_empty() || item_def(id).is_none() {
            continue;
        }
        let count = count.clamp(1, 99) as u32;
        if let Some(existing) = out.iter_mut().find(|delta| delta.id == id) {
            existing.count = existing.count.saturating_add(count).min(99);
        } else {
            out.push(ItemDelta {
                id: id.to_owned(),
                count,
            });
        }
    }
    out
}

fn parse_dynamic_quest(quest: &Map<String, Value>) -> Option<DynamicQuest> {
    let text = |key: &str| -> String {
        let text = quest.get(key).and_then(Value::as_str).unwrap_or_default();
        text.trim().chars().take(DYNAMIC_QUEST_TEXT_MAX).collect()
    };
    let goal = text("goal");
    let complete = quest.get("complete").and_then(parse_bool).unwrap_or(false);
    if goal.is_empty() && !complete {
        return None;
    }
    // The model writes `type`; the re-serialized delta says `quest_type`.
    let quest_type = ["type", "quest_type"]
        .map(text)
        .into_iter()
        .find(|kind| CHAIN.iter().any(|def| def.quest_type == kind))
        .unwrap_or_else(|| "talk".to_owned());
    let title = Some(text("title"))
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| goal.clone());
    Some(DynamicQuest {
        quest_type,
        title,
        goal,
        obstacle: text("obstacle"),
        cost: quest
            .get("cost")
            .and_then(parse_u32)
            .unwrap_or(2)
            .clamp(1, 5),
        complete,
    })
}

fn parse_u32(value: &Value) -> Option<u32> {
    match value {
        Value::Number(number) => number.as_i64().map(|n| n.max(0) as u32),
        Value::String(text) => text.trim().parse::<i64>().ok().map(|n| n.max(0) as u32),
        _ => None,
    }
}

fn parse_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(flag) => Some(*flag),
        Value::Number(number) => number.as_i64().map(|n| n != 0),
        Value::String(text) => bool_from_text(text),
        _ => None,
    }
}

fn parse_tod(raw: &str) -> Option<TimeOfDay> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "mor" | "morning" => Some(TimeOfDay::Mor),
        "aft" | "afternoon" => Some(TimeOfDay::Aft),
        "eve" | "evening" => Some(TimeOfDay::Eve),
        "ngt" | "night" => Some(TimeOfDay::Ngt),
        _ => None,
    }
}

fn resolve_stage(raw: &str, world: Option<&WorldData>, sailed: bool) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Some(world) = world {
        let stage = world.resolve_stage(raw)?;
        let area = world.area_of(&stage)?;
        if world.locked(&area, sailed) {
            None
        } else {
            Some(stage)
        }
    } else if raw == HOME_STAGE || (raw.starts_with("stage_") && raw.len() <= 64) {
        Some(raw.to_owned())
    } else {
        None
    }
}

fn strip_comments(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            continue;
        }
        if ch == '/' && chars.peek() == Some(&'/') {
            for next in chars.by_ref() {
                if next == '\n' {
                    out.push('\n');
                    break;
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn strip_trailing_commas(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            continue;
        }
        if ch == ',' {
            let mut look = chars.clone();
            while look.peek().is_some_and(|next| next.is_whitespace()) {
                let _ = look.next();
            }
            if matches!(look.peek().copied(), Some('}' | ']')) {
                continue;
            }
        }
        out.push(ch);
    }
    out
}

/// Parsed Line-1 screen tag.
#[derive(Debug, Clone, PartialEq)]
struct TagLine {
    emotion: Option<&'static str>,
    attitude: Option<&'static str>,
    gesture: Option<&'static str>,
    stage: Option<String>,
    tod: Option<TimeOfDay>,
    time_advance: Option<f64>,
    nsfw: Option<bool>,
    sleep: bool,
}

fn known_gesture(value: &str) -> Option<&'static str> {
    match value {
        "auto" | "none" | "off" => Some("auto"),
        _ => STANDING_GESTURES
            .into_iter()
            .chain(SITTING_GESTURES)
            .find(|name| *name == value),
    }
}

impl TagLine {
    fn parse(line: &str) -> Option<Self> {
        let trimmed = line.trim();
        let inner = trimmed.strip_prefix('[')?.strip_suffix(']')?;
        if !is_machine_tag(inner) {
            return None;
        }
        let mut parsed = Self {
            emotion: None,
            attitude: None,
            gesture: None,
            stage: None,
            tod: None,
            time_advance: None,
            nsfw: None,
            sleep: false,
        };
        for part in split_tag_parts(inner) {
            let mut pair = part.splitn(2, [':', '：']);
            let Some(key) = pair.next() else {
                continue;
            };
            let Some(value) = pair.next() else {
                continue;
            };
            let value = value.trim().trim_end_matches(['。', '．', '.']);
            let lower = value.to_ascii_lowercase();
            match key.trim().to_ascii_lowercase().as_str() {
                "emotion" => parsed.emotion = known_emotion(&lower),
                "attitude" => {
                    parsed.attitude = ATTITUDES.into_iter().find(|name| *name == lower);
                }
                "gesture" => parsed.gesture = known_gesture(&lower),
                "stage" | "place" => match lower.as_str() {
                    "" | "keep" | "same" | "omit" | "here" => {}
                    "sleep" => parsed.sleep = true,
                    _ => parsed.stage = Some(value.to_owned()),
                },
                "tod" => {
                    if let Some(tod) = parse_tod(&lower) {
                        parsed.tod = Some(tod);
                    } else if let Some(hours) = parse_time_advance(&lower) {
                        parsed.time_advance = Some(hours);
                    }
                }
                "time_advance" => {
                    if let Some(hours) = parse_time_advance(&lower) {
                        parsed.time_advance = Some(hours);
                    }
                }
                "undress" | "nsfw" => {
                    if let Some(flag) = bool_from_text(&lower) {
                        parsed.nsfw = Some(flag);
                    }
                }
                "sleep" => parsed.sleep = bool_from_text(&lower).unwrap_or(false),
                _ => {}
            }
        }
        Some(parsed)
    }
}

/// Parses `+N`, `+N時間`, `+Nh`, or bare positive hour counts into `(0, 12]`.
fn parse_time_advance(text: &str) -> Option<f64> {
    let stripped = text
        .trim()
        .trim_start_matches('+')
        .trim_end_matches("時間")
        .trim_end_matches("hr")
        .trim_end_matches("hrs")
        .trim_end_matches('h')
        .trim();
    let hours: f64 = stripped.parse().ok()?;
    (hours.is_finite() && hours > 0.0).then(|| hours.min(12.0))
}

fn bool_from_text(text: &str) -> Option<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "true" | "on" | "1" | "yes" => Some(true),
        "false" | "off" | "0" | "no" => Some(false),
        _ => None,
    }
}

fn split_tag_parts(inner: &str) -> impl Iterator<Item = &str> {
    inner
        .split(|ch: char| ch.is_whitespace() || matches!(ch, '|' | '｜' | ',' | '，' | ';' | '；'))
        .filter(|part| !part.trim().is_empty())
}

fn is_machine_tag(inner: &str) -> bool {
    split_tag_parts(inner).any(|part| {
        let mut pair = part.splitn(2, [':', '：']);
        let Some(key) = pair.next() else {
            return false;
        };
        let key = key.trim().to_ascii_lowercase();
        MACHINE_KEYS.contains(&key.as_str())
    })
}

/// Where the parser is in the reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Still waiting for the Line-1 tag line (or first newline).
    Leading,
    /// Dialogue/state body.
    Body,
}

/// Chunk-safe incremental stream parser.
#[derive(Debug)]
pub struct StreamParser {
    buf: String,
    phase: Phase,
    in_think: bool,
    in_state: bool,
    dialogue_ended: bool,
    thinking: String,
    dialogue: String,
}

impl Default for StreamParser {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamParser {
    /// Creates a parser at the start of a reply.
    #[must_use]
    pub fn new() -> Self {
        Self {
            buf: String::new(),
            phase: Phase::Leading,
            in_think: false,
            in_state: false,
            dialogue_ended: false,
            thinking: String::new(),
            dialogue: String::new(),
        }
    }

    /// Feeds one chunk with structural-only state validation.
    pub fn push(&mut self, chunk: &str) -> Vec<StreamEvent> {
        self.push_with_world(chunk, None, false)
    }

    /// Feeds one chunk, validating stage/area against a loaded world.
    pub fn push_with_world(
        &mut self,
        chunk: &str,
        world: Option<&WorldData>,
        sailed: bool,
    ) -> Vec<StreamEvent> {
        self.buf.push_str(chunk);
        self.pump(world, sailed)
    }

    /// Flushes the parser at end-of-stream with structural-only validation.
    pub fn finish(&mut self) -> Vec<StreamEvent> {
        self.finish_with_world(None, false)
    }

    /// Flushes the parser at end-of-stream, validating against `world`.
    pub fn finish_with_world(
        &mut self,
        world: Option<&WorldData>,
        sailed: bool,
    ) -> Vec<StreamEvent> {
        let mut events = self.pump(world, sailed);

        if self.in_think && !self.buf.is_empty() {
            let chunk = std::mem::take(&mut self.buf);
            self.thinking.push_str(&chunk);
            self.in_think = false;
            events.push(StreamEvent::ThinkingDelta(chunk));
        }

        if self.in_state {
            let tail = std::mem::take(&mut self.buf);
            let inner = tail.strip_prefix(OPEN_STATE).unwrap_or(&tail);
            let raw = inner.strip_suffix(CLOSE_STATE).unwrap_or(inner);
            if let Some(delta) = StateDelta::parse(raw, world, sailed) {
                events.push(StreamEvent::StateDelta(Box::new(delta)));
            }
            self.in_state = false;
        }

        if self.phase == Phase::Leading {
            trim_start_buf(&mut self.buf);
            if !self.buf.is_empty() {
                let line = std::mem::take(&mut self.buf);
                if let Some(tags) = TagLine::parse(&line) {
                    self.apply_tags(tags, world, sailed, &mut events);
                } else {
                    let mut text = line;
                    let partial = partial_suffix_len(&text, &[OPEN_THINK, OPEN_STATE]);
                    if partial > 0 {
                        text.truncate(text.len() - partial);
                    }
                    if !text.is_empty() {
                        self.emit_visible(&text, &mut events);
                    }
                }
            }
        } else if !self.buf.is_empty() {
            let mut text = std::mem::take(&mut self.buf);
            let partial = partial_suffix_len(&text, &[OPEN_THINK, OPEN_STATE]);
            if partial > 0 {
                text.truncate(text.len() - partial);
            }
            if !text.is_empty() {
                self.emit_visible(&text, &mut events);
            }
        }
        self.end_dialogue(&mut events);

        events
    }

    /// Hidden reasoning accumulated so far.
    #[must_use]
    pub fn thinking(&self) -> &str {
        &self.thinking
    }

    /// Visible dialogue accumulated so far (markup-free).
    #[must_use]
    pub fn dialogue(&self) -> &str {
        &self.dialogue
    }

    fn pump(&mut self, world: Option<&WorldData>, sailed: bool) -> Vec<StreamEvent> {
        let mut events = Vec::new();
        loop {
            if self.in_think {
                if let Some(index) = self.buf.find(CLOSE_THINK) {
                    let chunk: String = self.buf.drain(..index).collect();
                    self.buf.drain(..CLOSE_THINK.len());
                    self.in_think = false;
                    if !chunk.is_empty() {
                        self.thinking.push_str(&chunk);
                        events.push(StreamEvent::ThinkingDelta(chunk));
                    }
                    continue;
                }
                let keep = partial_suffix_len(&self.buf, &[CLOSE_THINK]);
                let emit_len = self.buf.len() - keep;
                if emit_len > 0 {
                    let chunk: String = self.buf.drain(..emit_len).collect();
                    self.thinking.push_str(&chunk);
                    events.push(StreamEvent::ThinkingDelta(chunk));
                }
                break;
            }

            if self.phase == Phase::Leading {
                trim_start_buf(&mut self.buf);
                if self.buf.starts_with("```") {
                    if let Some(newline) = self.buf.find('\n') {
                        self.buf.drain(..=newline);
                        continue;
                    }
                    break;
                }
                if self.buf.starts_with(OPEN_THINK) {
                    self.buf.drain(..OPEN_THINK.len());
                    self.in_think = true;
                    continue;
                }
                if !self.buf.is_empty() && OPEN_THINK.starts_with(self.buf.as_str()) {
                    break;
                }
                let Some(newline) = self.buf.find('\n') else {
                    break;
                };
                let line = self.buf[..newline].trim();
                if line.is_empty() {
                    self.buf.drain(..=newline);
                    continue;
                }
                if let Some(tags) = TagLine::parse(line) {
                    self.buf.drain(..=newline);
                    self.phase = Phase::Body;
                    self.apply_tags(tags, world, sailed, &mut events);
                    trim_start_buf(&mut self.buf);
                    continue;
                }
                self.phase = Phase::Body;
                continue;
            }

            if self.in_state {
                if let Some(index) = self.buf.find(CLOSE_STATE) {
                    let raw = self.buf[..index].to_owned();
                    self.buf.drain(..index + CLOSE_STATE.len());
                    self.in_state = false;
                    if let Some(delta) = StateDelta::parse(&raw, world, sailed) {
                        events.push(StreamEvent::StateDelta(Box::new(delta)));
                    }
                    continue;
                }
                break;
            }

            let state_index = self.buf.find(OPEN_STATE);
            let think_index = self.buf.find(OPEN_THINK);
            let next = match (state_index, think_index) {
                (Some(state), Some(think)) => Some(if state < think {
                    (true, state)
                } else {
                    (false, think)
                }),
                (Some(state), None) => Some((true, state)),
                (None, Some(think)) => Some((false, think)),
                (None, None) => None,
            };
            if let Some((is_state, index)) = next {
                if index > 0 {
                    let text: String = self.buf.drain(..index).collect();
                    self.emit_visible(&text, &mut events);
                }
                if is_state {
                    self.buf.drain(..OPEN_STATE.len());
                    self.in_state = true;
                    // A `<state>` before any dialogue ends nothing.
                    if !self.dialogue.trim().is_empty() {
                        self.end_dialogue(&mut events);
                    }
                } else {
                    self.buf.drain(..OPEN_THINK.len());
                    self.in_think = true;
                }
                continue;
            }
            let keep = partial_suffix_len(
                &self.buf,
                &[OPEN_THINK, OPEN_STATE, CLOSE_THINK, CLOSE_STATE],
            );
            let emit_len = self.buf.len() - keep;
            if emit_len > 0 {
                let text: String = self.buf.drain(..emit_len).collect();
                self.emit_visible(&text, &mut events);
            }
            break;
        }
        events
    }

    fn apply_tags(
        &mut self,
        tags: TagLine,
        world: Option<&WorldData>,
        sailed: bool,
        events: &mut Vec<StreamEvent>,
    ) {
        if tags.emotion.is_some() || tags.attitude.is_some() || tags.gesture.is_some() {
            events.push(StreamEvent::FirstLineTags {
                emotion: tags.emotion,
                attitude: tags.attitude,
                gesture: tags.gesture,
            });
        }
        // The prompt's screen-tag line also carries scene state; surface
        // it as a delta so stage/undress changes are not silently lost.
        let scene = StateDelta {
            stage: tags
                .stage
                .as_deref()
                .and_then(|raw| resolve_stage(raw, world, sailed)),
            tod: tags.tod,
            time_advance: tags.time_advance,
            nsfw: tags.nsfw,
            sleep: tags.sleep.then_some(true),
            ..StateDelta::default()
        };
        if !scene.is_empty() {
            events.push(StreamEvent::StateDelta(Box::new(scene)));
        }
    }

    fn end_dialogue(&mut self, events: &mut Vec<StreamEvent>) {
        if !self.dialogue_ended {
            self.dialogue_ended = true;
            events.push(StreamEvent::DialogueEnd);
        }
    }

    fn emit_visible(&mut self, text: &str, events: &mut Vec<StreamEvent>) {
        if text.is_empty() {
            return;
        }
        self.dialogue.push_str(text);
        events.push(StreamEvent::TextDelta(text.to_owned()));
    }
}

fn trim_start_buf(buf: &mut String) {
    if buf.starts_with('\u{FEFF}') {
        buf.drain(..'\u{FEFF}'.len_utf8());
    }
    let trimmed = buf.trim_start().len();
    let removed = buf.len().saturating_sub(trimmed);
    if removed > 0 {
        buf.drain(..removed);
    }
}

/// Byte count to keep at the tail because it may be a tag prefix.
fn partial_suffix_len(buf: &str, tags: &[&str]) -> usize {
    for (index, ch) in buf.char_indices().rev() {
        if buf.len() - index > 8 {
            break;
        }
        if ch != '<' {
            continue;
        }
        let tail = &buf[index..];
        if tags.iter().any(|tag| tag.starts_with(tail)) {
            return buf.len() - index;
        }
        break;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> WorldData {
        let hierarchy = r#"{"areas":[
            {"id":"area_01","name":"Kurken","fields":[
                {"id":"field_01_001","name":"Island","stages":[
                    {"id":"stage_01_001_04","name":"Home"},
                    {"id":"stage_01_001_01","name":"Tower"}]}]},
            {"id":"area_02","name":"Claire","fields":[
                {"id":"field_02_001","name":"Mine","stages":[
                    {"id":"stage_02_001_01","name":"Pit"}]}]}]}"#;
        WorldData::from_json(hierarchy, r#"{"npcs":[]}"#).expect("fixture world")
    }

    fn text_of(events: &[StreamEvent]) -> String {
        events
            .iter()
            .filter_map(|event| match event {
                StreamEvent::TextDelta(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn thinking_of(events: &[StreamEvent]) -> String {
        events
            .iter()
            .filter_map(|event| match event {
                StreamEvent::ThinkingDelta(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn first_tags(events: &[StreamEvent]) -> Option<(String, String)> {
        events.iter().find_map(|event| match event {
            StreamEvent::FirstLineTags {
                emotion, attitude, ..
            } => Some((
                emotion.unwrap_or_default().to_owned(),
                attitude.unwrap_or_default().to_owned(),
            )),
            _ => None,
        })
    }

    fn state_delta(events: &[StreamEvent]) -> Option<StateDelta> {
        events.iter().find_map(|event| match event {
            StreamEvent::StateDelta(delta) => Some((**delta).clone()),
            _ => None,
        })
    }

    #[test]
    fn thinking_spans_are_never_leaked_across_chunks() {
        let mut parser = StreamParser::new();
        let mut events = parser.push("[emotion:happy attitude:agree]\n<thi");
        events.extend(parser.push("nk>secret plan</thi"));
        events.extend(parser.push("nk>Hello"));
        events.extend(parser.push(" there."));
        events.extend(parser.finish());

        assert_eq!(thinking_of(&events), "secret plan");
        assert_eq!(text_of(&events), "Hello there.");
        assert!(!text_of(&events).contains('<'));
        assert_eq!(parser.dialogue(), "Hello there.");
    }

    fn dialogue_ends(events: &[StreamEvent]) -> usize {
        events
            .iter()
            .filter(|event| **event == StreamEvent::DialogueEnd)
            .count()
    }

    #[test]
    fn dialogue_end_emits_once_when_state_opens_before_state_json_finishes() {
        let mut parser = StreamParser::new();
        let events = parser.push("[emotion:happy]\nHi there! <state>{\"exp");
        assert_eq!(
            events[events.len() - 2..],
            [
                StreamEvent::TextDelta("Hi there! ".to_owned()),
                StreamEvent::DialogueEnd
            ]
        );
        let mut rest = parser.push("_delta\":5}</state>");
        rest.extend(parser.finish());
        assert_eq!(state_delta(&rest).and_then(|d| d.exp_delta), Some(5));
        assert_eq!(dialogue_ends(&rest), 0);
    }

    #[test]
    fn dialogue_end_emits_on_finish_when_reply_has_no_state() {
        let mut parser = StreamParser::new();
        let events = parser.push("[emotion:happy]\nJust talking.");
        assert_eq!(dialogue_ends(&events), 0);

        let mut last = parser.push(" 1 <");
        last.extend(parser.finish());
        assert_eq!(dialogue_ends(&last), 1);
        assert_eq!(last.last(), Some(&StreamEvent::DialogueEnd));
    }

    #[test]
    fn dialogue_end_waits_for_finish_when_state_comes_first() {
        let mut parser = StreamParser::new();
        let events = parser.push("[emotion:happy]\n<state>{\"exp_delta\":5}</state>Hi there!");
        assert_eq!(text_of(&events), "Hi there!");
        assert_eq!(dialogue_ends(&events), 0);
        assert_eq!(parser.finish(), [StreamEvent::DialogueEnd]);
    }

    #[test]
    fn line_tags_parse_on_first_newline_even_when_split() {
        let mut parser = StreamParser::new();
        let mut events = parser.push("[emotion:hap");
        assert_eq!(first_tags(&events), None);
        events.extend(parser.push("py attitude:agree]\nHi"));
        events.extend(parser.finish());

        assert_eq!(
            first_tags(&events),
            Some(("happy".to_owned(), "agree".to_owned()))
        );
        assert_eq!(text_of(&events), "Hi");
        assert!(!text_of(&events).contains("emotion"));
    }

    #[test]
    fn omitted_or_unknown_tags_are_left_unset_and_near_misses_are_mapped() {
        let tags = |line: &str| {
            let mut parser = StreamParser::new();
            first_tags(&parser.push(&format!("[{line}]\nHi")))
        };
        let pair = |emotion: &str, attitude: &str| Some((emotion.to_owned(), attitude.to_owned()));
        assert_eq!(tags("attitude:deny|undress:off"), pair("", "deny"));
        assert_eq!(tags("emotion:Smile|attitude:agree"), pair("happy", "agree"));
        assert_eq!(tags("emotion:zesty|attitude:Agree"), pair("", "agree"));
        assert_eq!(tags("emotion:zesty|undress:off"), None);
    }

    #[test]
    fn line_tags_parse_known_gestures_and_normalize_auto() {
        let gesture_of = |line: &str| {
            let mut parser = StreamParser::new();
            let events = parser.push(&format!("[{line}]\nHi"));
            events.into_iter().find_map(|event| match event {
                StreamEvent::FirstLineTags { gesture, .. } => gesture,
                _ => None,
            })
        };
        assert_eq!(gesture_of("emotion:happy|gesture:wave"), Some("wave"));
        assert_eq!(gesture_of("gesture:Double_Peace"), Some("double_peace"));
        assert_eq!(gesture_of("gesture:none"), Some("auto"));
        assert_eq!(gesture_of("gesture:off"), Some("auto"));
        assert_eq!(gesture_of("gesture:auto"), Some("auto"));
        assert_eq!(gesture_of("emotion:happy|gesture:backflip"), None);
    }

    #[test]
    fn line_tags_surface_scene_state_as_a_delta() {
        let world = world();
        let mut parser = StreamParser::new();
        let mut events = parser.push_with_world(
            "[emotion:happy attitude:agree|undress:on|stage:stage_02_001_01|tod:ngt]\nHi",
            Some(&world),
            true,
        );
        events.extend(parser.finish_with_world(Some(&world), true));

        let delta = state_delta(&events).expect("scene delta");
        assert_eq!(delta.stage.as_deref(), Some("stage_02_001_01"));
        assert_eq!(delta.nsfw, Some(true));
        assert_eq!(delta.tod, Some(TimeOfDay::Ngt));
        assert_eq!(
            first_tags(&events),
            Some(("happy".to_owned(), "agree".to_owned()))
        );
        assert_eq!(text_of(&events), "Hi");
    }

    #[test]
    fn split_state_json_is_validated_and_never_leaked() {
        let mut parser = StreamParser::new();
        let mut events = parser.push("[emotion:neutral attitude:agree]\nHello <sta");
        events.extend(parser.push(
            "te>{\"stamina_delta\":-99,\"exp_delta\":9999,\"money_delta\":-99999,\
             \"inventory_added\":[{\"id\":\"honey\",\"count\":500},{\"id\":\"bogus\",\"count\":2}]",
        ));
        events.extend(
            parser.push(",\"quest\":{\"step_add\":99},\"stage\":\"stage_01_001_04\"}</state>"),
        );
        events.extend(parser.finish());

        let delta = state_delta(&events).expect("state delta");
        assert_eq!(delta.stamina_delta, Some(-10));
        assert_eq!(delta.exp_delta, Some(500));
        assert_eq!(delta.money_delta, Some(-2_000));
        assert_eq!(delta.inventory_added.len(), 1);
        assert_eq!(delta.inventory_added[0].id, "honey");
        assert_eq!(delta.inventory_added[0].count, 99);
        assert_eq!(delta.quest.expect("quest").step_add, Some(5));
        assert_eq!(delta.stage.as_deref(), Some(HOME_STAGE));

        let text = text_of(&events);
        assert_eq!(text, "Hello ");
        assert!(!text.contains("<state"));
        assert!(!text.contains("stamina_delta"));
    }

    #[test]
    fn stage_validation_requires_world_and_unlocked_area() {
        let world = world();
        let mut locked = StreamParser::new();
        let mut events = locked.push_with_world(
            "[emotion:happy attitude:agree]\n<state>{\"stage\":\"stage_02_001_01\"}</state>",
            Some(&world),
            false,
        );
        events.extend(locked.finish_with_world(Some(&world), false));
        assert!(
            state_delta(&events).is_none(),
            "locked area must be dropped"
        );

        let mut unlocked = StreamParser::new();
        let mut events = unlocked.push_with_world(
            "[emotion:happy attitude:agree]\n<state>{\"stage\":\"stage_02_001_01\"}</state>",
            Some(&world),
            true,
        );
        events.extend(unlocked.finish_with_world(Some(&world), true));
        assert_eq!(
            state_delta(&events).expect("delta").stage.as_deref(),
            Some("stage_02_001_01")
        );

        let mut unknown = StreamParser::new();
        let mut events =
            unknown.push("[emotion:happy attitude:agree]\n<state>{\"stage\":\"nowhere\"}</state>");
        events.extend(unknown.finish());
        assert!(
            state_delta(&events).is_none(),
            "unknown stage must be dropped"
        );
    }

    #[test]
    fn finish_flushes_unclosed_think_and_text() {
        let mut parser = StreamParser::new();
        let mut events = parser.push("[emotion:happy attitude:agree]\nhello <think>still thinking");
        events.extend(parser.finish());
        assert_eq!(thinking_of(&events), "still thinking");
        assert_eq!(text_of(&events), "hello ");
        assert!(!parser.dialogue().contains("<think"));
    }

    #[test]
    fn tag_line_without_newline_parses_at_finish() {
        let mut parser = StreamParser::new();
        let mut events = parser.push("[emotion:sad attitude:deny]");
        events.extend(parser.finish());
        assert_eq!(
            first_tags(&events),
            Some(("sad".to_owned(), "deny".to_owned()))
        );
        assert_eq!(text_of(&events), "");
    }

    #[test]
    fn untagged_single_line_falls_back_to_dialogue() {
        let mut parser = StreamParser::new();
        let mut events = parser.push("plain text");
        events.extend(parser.finish());
        assert_eq!(text_of(&events), "plain text");
    }

    #[test]
    fn state_json_tolerates_comments_and_trailing_commas() {
        let delta = StateDelta::parse(
            "{\n \"stamina_delta\": -2, // light work\n \"memory_add\": [\"met Tao\",],\n}",
            None,
            false,
        )
        .expect("delta");
        assert_eq!(delta.stamina_delta, Some(-2));
        assert_eq!(delta.memory_add, vec!["met Tao".to_owned()]);
    }

    #[test]
    fn finish_drops_truncated_partial_open_tag_prefix() {
        let mut parser = StreamParser::new();
        let mut events = parser.push("[emotion:happy attitude:agree]\nHello there!<sta");
        events.extend(parser.finish());
        assert_eq!(text_of(&events), "Hello there!");
        assert!(!parser.dialogue().contains("<sta"));

        let mut leading = StreamParser::new();
        let mut leading_events = leading.push("Hello<thi");
        leading_events.extend(leading.finish());
        assert_eq!(text_of(&leading_events), "Hello");
        assert!(!leading.dialogue().contains("<thi"));
    }

    #[test]
    fn line_one_tod_numeric_advance_emits_time_advance_delta() {
        let mut parser = StreamParser::new();
        let mut events = parser.push("[emotion:happy|attitude:agree|tod:+2時間]\nTime flew!");
        events.extend(parser.finish());
        let delta = events.iter().find_map(|ev| match ev {
            StreamEvent::StateDelta(d) => Some(d),
            _ => None,
        });
        assert_eq!(delta.and_then(|d| d.time_advance), Some(2.0));
    }
}
