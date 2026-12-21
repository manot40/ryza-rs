//! NSH export layer (`#[native_module("core")]`).
//!
//! Domain state lives in plain structs under [`crate::state`] plus the
//! on-disk stores under the app data dir; this module mirrors the
//! pieces TSX needs as Rust-owned signals and persists every mutation
//! back through [`JsonStore`]. Per NSH mixed-mode rules a `Signal`
//! accessor function must take `cx: &mut ModuleCx` (or be `async`) —
//! synchronous functions run outside the reactive runtime and panic
//! on signal use.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use nsh_core::prelude::*;
use serde::de::DeserializeOwned;
use shared::TimeOfDay;

use crate::dev_config;
use crate::state::alarm::{AlarmItem, AlarmState};
use crate::state::config::Settings;
use crate::state::game::{BagOwner, BagSize, GameState, ItemStack, item_def};
use crate::state::longmem::{EntryStatus, LongMemEntry, LongMemState};
use crate::state::memory::{MemoryCard, MemoryState};
use crate::state::misc::{DailyState, NsfwState, OnboardingStage, OnboardingState, WelcomeState};
use crate::state::quests::QuestState;
use crate::state::session::{HistoryEntry, SessionState};
use crate::state::world::WorldHierarchy;
use crate::storage::JsonStore;
use crate::tts::{ProbedTtsModel, TtsProbeResult, probe_openai_tts_models};
use crate::{RyzaSaveBundle, SaveSnapshot};

/// One inventory stack.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct ItemStackSnapshot {
    /// Item id.
    pub id: String,
    /// Localized display name (the id for an item outside the catalog).
    pub name: String,
    /// Stack size.
    pub count: u32,
}

impl ItemStackSnapshot {
    /// Snapshot of `stack` with its name localized into `lang`.
    fn localized(stack: &ItemStack, lang: &str) -> Self {
        Self {
            id: stack.id.clone(),
            name: item_def(&stack.id).map_or_else(
                || stack.id.clone(),
                |def| localize_canonical(lang, def.name),
            ),
            count: stack.count,
        }
    }
}

/// Snapshot of game state exposed to TSX as a signal.
///
/// # Rust
///
/// Built by [`GameSnapshot::from_parts`] from [`GameState`] plus the resolved
/// [`StageLocation`]; republished with the shell snapshot on every mutation.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct GameSnapshot {
    /// Current stamina.
    pub stamina: u32,
    /// Max stamina for the current level.
    pub max_stamina: u32,
    /// Gold balance.
    pub money: i64,
    /// Current level.
    pub level: u32,
    /// Total accumulated exp.
    pub exp_total: u32,
    /// Exp earned inside the current level.
    pub exp_into: u32,
    /// Exp the current level spans (`exp_into` / `exp_span` is the progress bar).
    pub exp_span: u32,
    /// Has sailed off Kurken Island.
    pub sailed: bool,
    /// Player bag tier (`small`, `normal`, `large`, `huge`).
    pub bag_you: String,
    /// Ryza bag tier.
    pub bag_ryza: String,
    /// Slot capacity of the player bag.
    pub bag_you_cap: u32,
    /// Slot capacity of Ryza's bag.
    pub bag_ryza_cap: u32,
    /// Player inventory stacks.
    pub inventory: Vec<ItemStackSnapshot>,
    /// Ryza inventory stacks.
    pub ryza_inventory: Vec<ItemStackSnapshot>,
    /// NPC ids Ryza has met.
    pub met_charas: Vec<String>,
    /// Current stage id (`stage_01_001_04`).
    pub stage: String,
    /// Localized display name of the current stage (empty when unknown).
    pub stage_name: String,
    /// World field id containing the current stage (empty when unknown).
    pub field_id: String,
    /// World area id containing the current stage (empty when unknown).
    pub area_id: String,
    /// Welcome-mission activity counters (`talk`, `touch`, `mission_clear`, `login_bonus`).
    pub welcome_activity: Vec<ActivityCount>,
}

/// One welcome-mission activity counter.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct ActivityCount {
    /// Activity key.
    pub id: String,
    /// How many times it happened.
    pub count: u32,
}

impl GameSnapshot {
    /// Builds the snapshot from the game store, the current stage id and its
    /// resolved location.
    #[must_use]
    pub(crate) fn from_parts(
        game: &GameState,
        stage: &str,
        stage_name: &str,
        location: &StageLocation,
        lang: &str,
    ) -> Self {
        let (exp_into, exp_span) = game.exp_into_level();
        let capacity = |owner| u32::try_from(game.bag_capacity(owner)).unwrap_or(u32::MAX);
        Self {
            stamina: game.stamina,
            max_stamina: game.max_stamina(),
            money: game.money,
            level: game.level(),
            exp_total: game.exp_total,
            exp_into,
            exp_span,
            sailed: game.sailed,
            bag_you: bag_code(game.bag_you).to_owned(),
            bag_ryza: bag_code(game.bag_ryza).to_owned(),
            bag_you_cap: capacity(BagOwner::You),
            bag_ryza_cap: capacity(BagOwner::Ryza),
            inventory: game
                .inventory
                .iter()
                .map(|stack| ItemStackSnapshot::localized(stack, lang))
                .collect(),
            ryza_inventory: game
                .ryza_inventory
                .iter()
                .map(|stack| ItemStackSnapshot::localized(stack, lang))
                .collect(),
            met_charas: game.met_charas.clone(),
            stage: stage.to_owned(),
            stage_name: stage_name.to_owned(),
            field_id: location.field_id.clone(),
            area_id: location.area_id.clone(),
            welcome_activity: game
                .welcome_activity
                .iter()
                .map(|(id, count)| ActivityCount {
                    id: id.clone(),
                    count: *count,
                })
                .collect(),
        }
    }
}

/// Lower-case wire code of a bag tier.
fn bag_code(size: BagSize) -> &'static str {
    match size {
        BagSize::Small => "small",
        BagSize::Normal => "normal",
        BagSize::Large => "large",
        BagSize::Huge => "huge",
    }
}

/// Snapshot of the nsfw toggle exposed to TSX as a signal.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct NsfwSnapshot {
    /// User opted in to the alternate atlas.
    pub enabled: bool,
    /// Alternate texture currently active.
    pub active: bool,
    /// Prompt screen-fact line for the current state.
    pub screen_fact: String,
}

impl From<&NsfwState> for NsfwSnapshot {
    fn from(nsfw: &NsfwState) -> Self {
        Self {
            enabled: nsfw.enabled,
            active: nsfw.active,
            screen_fact: nsfw.screen_fact().to_owned(),
        }
    }
}

/// Shell-level state exposed to TSX as one signal: what the top bar, the
/// stage props and the navigation chrome read.
///
/// # Rust
///
/// Derived from [`Settings`], [`GameState`] and [`NsfwState`] by
/// [`ShellSnapshot::from_parts`]; every mutation republishes it, so TSX never
/// syncs state by hand.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct ShellSnapshot {
    /// Current stamina.
    pub stamina: u32,
    /// Max stamina for the current level.
    pub max_stamina: u32,
    /// Gold balance.
    pub money: i64,
    /// Current level.
    pub level: u32,
    /// Current stage id (`stage_01_001_04`); also the avatar stage's `sceneKey`.
    pub stage: String,
    /// Localized display name of the current stage (empty when the world index is unavailable).
    pub stage_name: String,
    /// Current time-of-day code (`mor`/`aft`/`eve`/`ngt`).
    pub tod: String,
    /// Active outfit/skin id; also the avatar stage's `skinId`.
    pub skin: String,
    /// Avatar posture id.
    pub posture: String,
    /// Skin id the avatar stage loads: the outfit plus the rig suffix of the
    /// current posture (`_99` standing, `_01` sitting) when the bundled skin
    /// index ships that rig, else the outfit id itself.
    pub stage_skin: String,
    /// Conversation mode (`chat`, `story`, `asmr`, `immersive`).
    pub mode: String,
    /// In-game day counter.
    pub day: u32,
    /// Rim-light post-process on/off.
    pub rim: bool,
    /// Alternate (`nsfw`) texture currently on screen.
    pub nsfw_active: bool,
    /// UI language (`en`, `id`, `ja`, `zh`).
    pub lang: String,
}

impl ShellSnapshot {
    /// Builds the snapshot from its stores and an already-resolved stage name.
    #[must_use]
    pub fn from_parts(
        settings: &Settings,
        game: &GameState,
        nsfw: &NsfwState,
        stage_name: String,
    ) -> Self {
        Self {
            stamina: game.stamina,
            max_stamina: game.max_stamina(),
            money: game.money,
            level: game.level(),
            stage: settings.state.stage.clone(),
            stage_name,
            tod: TimeOfDay::parse(&settings.state.tod).code().to_owned(),
            skin: settings.state.skin.clone(),
            posture: settings.state.posture.clone(),
            stage_skin: settings.state.skin.clone(),
            mode: settings.state.mode.clone(),
            day: settings.state.day,
            rim: settings.app.rim,
            nsfw_active: nsfw.active,
            lang: settings.app.lang.clone(),
        }
    }
}

/// Settings the UI reads and edits, minus provider secrets (API keys and
/// endpoints never cross into TSX).
///
/// # Rust
///
/// Built by [`ConfigSnapshot::from`] from [`Settings`]; republished with the shell snapshot.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct ConfigSnapshot {
    /// UI language (`en`, `id`, `ja`, `zh`).
    pub lang: String,
    /// Voice replies on/off.
    pub voice: bool,
    /// Master volume.
    pub volume: f64,
    /// Typewriter speed (characters per tick).
    pub text_speed: u32,
    /// Vibration on supported devices.
    pub vibration: bool,
    /// Fullscreen presentation.
    pub fullscreen: bool,
    /// Rim-light post-process on/off.
    pub rim: bool,
    /// User opted in to the alternate atlas textures.
    pub nsfw_enabled: bool,
    /// Show the speech bubble overlay.
    pub show_bubble: bool,
    /// STT mode (`off`, ...).
    pub stt: String,
    /// Send the STT result automatically.
    pub auto_send: bool,
    /// Delay before auto-send, milliseconds.
    pub auto_send_delay: u32,
    /// NPC guest frequency.
    pub npc_frequency: String,
    /// Allow interrupting speech (barge-in).
    pub barge_in: bool,
    /// Show the original-language text.
    pub show_original: bool,
    /// Quick-actions panel collapsed.
    pub quick_collapsed: bool,
    /// Clock mode (`real`, `flow`, `manual`).
    pub time_mode: String,
    /// Flow-clock speed multiplier.
    pub flow_speed: f64,
    /// Cheat mode (unlimited stamina/money).
    pub cheat: bool,
    /// BGM bus volume.
    pub bgm_volume: f64,
    /// Ambient bus volume.
    pub ambient_volume: f64,
    /// Voice bus volume.
    pub voice_volume: f64,
    /// Sound-effects bus volume.
    pub se_volume: f64,
    /// Player display name.
    pub player_name: String,
    /// How Ryza addresses the player.
    pub call_me: String,
    /// Presentation style (`voice`, `text`, ...).
    pub style: String,
    /// Welcome-mission day counter.
    pub welcome_day: u32,
    /// Onboarding finished.
    pub onboarding_done: bool,
    /// Frame-rate cap preference (`auto`, `60`, `120`, `native`).
    pub max_fps: String,
    /// Force the Android low-RAM 2048px texture cap.
    pub low_ram_texture_cap: bool,
    /// Recorded-voice language (`settings.voice.lang`).
    pub voice_lang: String,
    /// Ryza reply language (`settings.llm.lang`).
    pub llm_lang: String,
    /// TTS speech language (`settings.tts.lang`).
    pub tts_lang: String,
    /// Working-memory summaries enabled (`settings.memory.enabled`).
    pub memory_enabled: bool,
}

impl From<&Settings> for ConfigSnapshot {
    fn from(settings: &Settings) -> Self {
        let app = &settings.app;
        Self {
            lang: app.lang.clone(),
            voice: app.voice,
            volume: f64::from(app.volume),
            text_speed: app.text_speed,
            vibration: app.vibration,
            fullscreen: app.fullscreen,
            rim: app.rim,
            nsfw_enabled: app.nsfw_enabled,
            show_bubble: app.show_bubble,
            stt: app.stt.clone(),
            auto_send: app.auto_send,
            auto_send_delay: app.auto_send_delay,
            npc_frequency: app.npc_frequency.clone(),
            barge_in: app.barge_in,
            show_original: app.show_original,
            quick_collapsed: app.quick_collapsed,
            time_mode: app.time_mode.clone(),
            flow_speed: app.flow_speed,
            cheat: app.cheat,
            bgm_volume: f64::from(settings.audio.bgm),
            ambient_volume: f64::from(settings.audio.ambient),
            voice_volume: f64::from(settings.audio.voice),
            se_volume: f64::from(settings.audio.se),
            player_name: settings.profile.name.clone(),
            call_me: settings.chara.call_me.clone(),
            style: settings.state.style.clone(),
            welcome_day: settings.state.welcome_day,
            onboarding_done: settings.state.onboarding_done,
            max_fps: app.max_fps.clone(),
            low_ram_texture_cap: app.low_ram_texture_cap,
            voice_lang: settings.voice.lang.clone(),
            llm_lang: settings.llm.lang.clone(),
            tts_lang: settings.tts.lang.clone(),
            memory_enabled: settings.memory.enabled,
        }
    }
}

/// Quest progress exposed to TSX as a signal.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct QuestSnapshot {
    /// Current chain quest number; `9` means the chain is finished.
    pub chain_no: u32,
    /// Progress on the current chain quest.
    pub step: u32,
    /// Pool index of the active side quest, if any.
    pub side_index: Option<u32>,
    /// Progress on the active side quest (`0` without one).
    pub side_step: u32,
}

impl From<&QuestState> for QuestSnapshot {
    fn from(quests: &QuestState) -> Self {
        Self {
            chain_no: quests.chain_no,
            step: quests.step,
            side_index: quests.side.and_then(|(index, _)| u32::try_from(index).ok()),
            side_step: quests.side.map_or(0, |(_, step)| step),
        }
    }
}

/// One working-memory card (a session roll-up or a summary).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct MemoryCardSnapshot {
    /// Card id.
    pub id: String,
    /// Card text.
    pub text: String,
    /// Creation time, epoch milliseconds.
    pub at_ms: i64,
    /// Number of turns or cards rolled into it.
    pub n: u32,
}

impl From<&MemoryCard> for MemoryCardSnapshot {
    fn from(card: &MemoryCard) -> Self {
        Self {
            id: card.id.clone(),
            text: card.text.clone(),
            at_ms: card.at_ms,
            n: card.n,
        }
    }
}

/// Working memory exposed to TSX as a signal.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct MemorySnapshot {
    /// Turns not yet rolled into a card.
    pub pending_count: u32,
    /// Session roll-up cards, oldest first.
    pub sessions: Vec<MemoryCardSnapshot>,
    /// Summary cards, oldest first.
    pub summaries: Vec<MemoryCardSnapshot>,
}

impl From<&MemoryState> for MemorySnapshot {
    fn from(memory: &MemoryState) -> Self {
        Self {
            pending_count: count_u32(memory.pending.len()),
            sessions: memory.sessions.iter().map(Into::into).collect(),
            summaries: memory.summaries.iter().map(Into::into).collect(),
        }
    }
}

/// One long-term memory entry.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct LongMemEntrySnapshot {
    /// Entry id.
    pub id: String,
    /// Entry date.
    pub date: String,
    /// Category label.
    pub category: String,
    /// Importance score.
    pub importance: u32,
    /// One-line summary.
    pub summary: String,
    /// Retired entries are pruned first (`active` or `retired`).
    pub status: String,
    /// Search keywords.
    pub keywords: Vec<String>,
}

impl From<&LongMemEntry> for LongMemEntrySnapshot {
    fn from(entry: &LongMemEntry) -> Self {
        Self {
            id: entry.id.clone(),
            date: entry.date.clone(),
            category: entry.category.clone(),
            importance: entry.importance,
            summary: entry.summary.clone(),
            status: match entry.status {
                EntryStatus::Active => "active",
                EntryStatus::Retired => "retired",
            }
            .to_owned(),
            keywords: entry.keywords.clone(),
        }
    }
}

/// Long-term memory exposed to TSX as a signal.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct LongMemSnapshot {
    /// Last update timestamp text.
    pub updated_at: String,
    /// Rolling digest of old entries.
    pub digest: String,
    /// Episodic entries.
    pub entries: Vec<LongMemEntrySnapshot>,
    /// Turns waiting to be distilled into entries.
    pub pending_count: u32,
}

impl From<&LongMemState> for LongMemSnapshot {
    fn from(longmem: &LongMemState) -> Self {
        Self {
            updated_at: longmem.updated_at.clone(),
            digest: longmem.digest.clone(),
            entries: longmem.entries.iter().map(Into::into).collect(),
            pending_count: count_u32(longmem.pending.len()),
        }
    }
}

/// One chat-history line.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct HistoryEntrySnapshot {
    /// Entry id.
    pub id: String,
    /// `user` or `assistant`.
    pub role: String,
    /// Message text.
    pub text: String,
    /// Timestamp, epoch milliseconds.
    pub at_ms: i64,
    /// Recorded voice clips exist for this line.
    pub has_voice: bool,
    /// Marked as a favorite.
    pub favorite: bool,
}

impl From<&HistoryEntry> for HistoryEntrySnapshot {
    fn from(entry: &HistoryEntry) -> Self {
        Self {
            id: entry.id.clone(),
            role: entry.role.clone(),
            text: entry.text.clone(),
            at_ms: entry.at_ms,
            has_voice: !entry.voice_clips.is_empty(),
            favorite: entry.favorite,
        }
    }
}

/// One save slot (without its embedded state copy).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct SaveSlotSnapshot {
    /// Slot index.
    pub index: u32,
    /// The slot holds a save.
    pub filled: bool,
    /// Save time, epoch milliseconds (`0` when empty).
    pub at_ms: i64,
    /// In-game day of the save (`0` when empty).
    pub day: u32,
    /// Slot label (empty when empty).
    pub label: String,
}

/// Session state exposed to TSX as a signal.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct SessionSnapshot {
    /// Chat history, oldest first.
    pub history: Vec<HistoryEntrySnapshot>,
    /// Save slots in order.
    pub slots: Vec<SaveSlotSnapshot>,
}

impl From<&SessionState> for SessionSnapshot {
    fn from(session: &SessionState) -> Self {
        Self {
            history: session.history.iter().map(Into::into).collect(),
            slots: session
                .slots
                .iter()
                .enumerate()
                .map(|(index, slot)| SaveSlotSnapshot {
                    index: count_u32(index),
                    filled: slot.is_some(),
                    at_ms: slot.as_ref().map_or(0, |save| save.at_ms),
                    day: slot.as_ref().map_or(0, |save| save.day),
                    label: slot
                        .as_ref()
                        .map_or_else(String::new, |save| save.label.clone()),
                })
                .collect(),
        }
    }
}

/// One alarm.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct AlarmItemSnapshot {
    /// Alarm id.
    pub id: String,
    /// Fire time `HH:MM` (24h).
    pub time: String,
    /// Enabled flag.
    pub enabled: bool,
    /// Weekdays it fires on (`0` = Sunday); empty means daily.
    pub days: Vec<u32>,
    /// Snooze length in minutes.
    pub snooze_min: Option<u32>,
    /// Playback volume override.
    pub volume: Option<f64>,
    /// Vibrate on fire.
    pub vibrate: bool,
    /// Alarm type (`goodMorning`, `playWithMe`, ...).
    pub alarm_type: String,
    /// Voice style.
    pub style: Option<String>,
}

impl From<&AlarmItem> for AlarmItemSnapshot {
    fn from(item: &AlarmItem) -> Self {
        Self {
            id: item.id.clone(),
            time: item.time.clone(),
            enabled: item.enabled,
            days: item.days.iter().copied().map(u32::from).collect(),
            snooze_min: item.snooze_min,
            volume: item.volume.map(f64::from),
            vibrate: item.vibrate,
            alarm_type: item.alarm_type.clone(),
            style: item.style.clone(),
        }
    }
}

/// Alarm list exposed to TSX as a signal.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct AlarmSnapshot {
    /// Alarms in creation order.
    pub items: Vec<AlarmItemSnapshot>,
}

impl From<&AlarmState> for AlarmSnapshot {
    fn from(alarms: &AlarmState) -> Self {
        Self {
            items: alarms.items.iter().map(Into::into).collect(),
        }
    }
}

/// Daily-login state exposed to TSX as a signal.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct DailySnapshot {
    /// Last claimed date (`YYYY-M-D`), empty when never claimed.
    pub last_date: String,
    /// Consecutive-day streak.
    pub streak: u32,
    /// Claimed reward indices this streak (`0..=6`).
    pub claimed_days: Vec<u32>,
}

impl From<&DailyState> for DailySnapshot {
    fn from(daily: &DailyState) -> Self {
        Self {
            last_date: daily.last_date.clone(),
            streak: daily.streak,
            claimed_days: daily.claimed_days.iter().copied().map(u32::from).collect(),
        }
    }
}

/// Welcome-mission state exposed to TSX as a signal.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct WelcomeSnapshot {
    /// Welcome-day counter (groups open at day 0/3/5).
    pub day: u32,
    /// Ids of the claimed groups.
    pub claimed: Vec<String>,
    /// Ids of the reached milestones.
    pub milestones: Vec<String>,
}

impl From<&WelcomeState> for WelcomeSnapshot {
    fn from(welcome: &WelcomeState) -> Self {
        let set_ids = |map: &std::collections::BTreeMap<String, bool>| {
            map.iter()
                .filter(|(_, set)| **set)
                .map(|(id, _)| id.clone())
                .collect()
        };
        Self {
            day: welcome.day,
            claimed: set_ids(&welcome.claimed),
            milestones: set_ids(&welcome.milestones),
        }
    }
}

/// Onboarding progress exposed to TSX as a signal.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct OnboardingSnapshot {
    /// Flow stage (`title`, `questions`, `prologue`, `tutorial`, `done`).
    pub stage: String,
    /// Index into the 9 questions.
    pub question_index: u32,
    /// Prologue slide index.
    pub prologue_index: u32,
    /// Tutorial line index.
    pub tutorial_index: u32,
    /// Finished or skipped.
    pub done: bool,
}

impl From<&OnboardingState> for OnboardingSnapshot {
    fn from(onboarding: &OnboardingState) -> Self {
        Self {
            stage: match onboarding.stage {
                OnboardingStage::Title => "title",
                OnboardingStage::Questions => "questions",
                OnboardingStage::Prologue => "prologue",
                OnboardingStage::Tutorial => "tutorial",
                OnboardingStage::Done => "done",
            }
            .to_owned(),
            question_index: count_u32(onboarding.question_index),
            prologue_index: onboarding.prologue_index,
            tutorial_index: count_u32(onboarding.tutorial_index),
            done: onboarding.done,
        }
    }
}

/// One model entry reported by an OpenAI-compatible `/models` endpoint.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct TtsProbedModelSnapshot {
    /// Model id.
    pub id: String,
    /// `owned_by` reported by the server, if any.
    pub owned_by: Option<String>,
    /// Model family reported by the server (for example `irodori_tts_v5`), if any.
    pub family: Option<String>,
}

impl From<&ProbedTtsModel> for TtsProbedModelSnapshot {
    fn from(model: &ProbedTtsModel) -> Self {
        Self {
            id: model.id.clone(),
            owned_by: model.owned_by.clone(),
            family: model.family.clone(),
        }
    }
}

/// Result of probing an OpenAI-compatible `/models` endpoint.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct TtsProbeSnapshot {
    /// Models advertised by the endpoint.
    pub models: Vec<TtsProbedModelSnapshot>,
    /// Detected wire style (`audio-cpp` or `auto`).
    pub detected_wire_style: String,
}

impl From<&TtsProbeResult> for TtsProbeSnapshot {
    fn from(result: &TtsProbeResult) -> Self {
        Self {
            models: result.models.iter().map(Into::into).collect(),
            detected_wire_style: result.detected_wire_style.as_str().to_owned(),
        }
    }
}

/// Collection length or index as a JS-safe `u32` (saturating).
fn count_u32(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

/// Parsed `_index/world_hierarchy.json`, read once (it only changes when
/// assets are re-imported); `None` when the asset is missing.
fn world_hierarchy() -> Option<&'static WorldHierarchy> {
    static WORLD: OnceLock<Option<WorldHierarchy>> = OnceLock::new();
    WORLD
        .get_or_init(|| {
            shared::default_asset_store()
                .read("_index/world_hierarchy.json")
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        })
        .as_ref()
}

/// Where a stage sits in the world index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StageLocation {
    /// Containing area id.
    area_id: String,
    /// Containing field id.
    field_id: String,
    /// Canonical (Japanese) stage name.
    name: String,
}

/// Locates `stage_id` in the world index.
fn stage_location(hierarchy: &WorldHierarchy, stage_id: &str) -> Option<StageLocation> {
    hierarchy.areas.iter().find_map(|area| {
        area.fields.iter().find_map(|field| {
            field
                .stages
                .iter()
                .find(|stage| stage.id == stage_id)
                .map(|stage| StageLocation {
                    area_id: area.id.clone(),
                    field_id: field.id.clone(),
                    name: stage.name.clone(),
                })
        })
    })
}

/// Canonical (Japanese) stage name for `stage_id`, if the world index knows it.
fn canonical_stage_name(hierarchy: &WorldHierarchy, stage_id: &str) -> Option<String> {
    stage_location(hierarchy, stage_id).map(|location| location.name)
}

/// Recomputes the snapshots derived from several stores (shell, game, config)
/// and publishes them.
pub(crate) fn publish_derived() {
    let settings = global::<Settings>().with(std::clone::Clone::clone);
    let location = world_hierarchy()
        .and_then(|hierarchy| stage_location(hierarchy, &settings.state.stage))
        .unwrap_or_default();
    let stage_name = if location.name.is_empty() {
        String::new()
    } else {
        localized_stage_name(game_content_catalog(), &settings.app.lang, &location.name)
    };
    let game = global::<GameState>().with(|game| {
        GameSnapshot::from_parts(
            game,
            &settings.state.stage,
            &stage_name,
            &location,
            &settings.app.lang,
        )
    });
    let mut shell = global::<GameState>().with(|game| {
        global::<NsfwState>()
            .with(|nsfw| ShellSnapshot::from_parts(&settings, game, nsfw, stage_name))
    });
    shell.stage_skin = stage_skin_id(
        &settings.state.skin,
        &settings.state.posture,
        crate::rpg::skin_rig_ids(),
    );
    global::<GameSnapshot>().set(game);
    global::<ShellSnapshot>().set(shell);
    global::<ConfigSnapshot>().set(ConfigSnapshot::from(&settings));
}

/// Applies `edit` to a copy of the settings, persists `config.json`, and only
/// then commits the copy to the live signal and republishes the derived
/// snapshots, so a failed write leaves memory and disk unchanged.
fn update_settings(edit: impl FnOnce(&mut Settings)) -> Result<(), String> {
    let mut next = global::<Settings>().with(std::clone::Clone::clone);
    edit(&mut next);
    store()
        .save("config", &next)
        .map_err(|error| error.to_string())?;
    global::<Settings>().set(next);
    publish_derived();
    Ok(())
}

/// Runs `op` on a copy of every store, persists the stores it changed, and
/// only then commits them to the live signals and republishes their
/// snapshots (plus the derived shell/game/config ones when settings, game or
/// nsfw changed). A failed `op` or write leaves memory unchanged.
///
/// # Errors
///
/// Returns `op`'s error, or the storage error of the first failed write.
pub(crate) fn transact<T>(
    op: impl FnOnce(&mut SaveSnapshot) -> Result<T, String>,
) -> Result<T, String> {
    ensure_initialized();
    let before = snapshot_all();
    let mut after = before.clone();
    let value = op(&mut after)?;
    persist_changed_snapshot(&store(), &before, &after)?;
    publish_changed(&before, after);
    Ok(value)
}

/// Equips `skin_id` (see `RyzaCore.setSkin`): bundled ids lose their posture
/// suffix, imported `.crf` ids are stored verbatim.
fn equip_skin(skin_id: &str) -> Result<(), String> {
    let skin = crate::state::config::outfit_id(skin_id.trim()).to_owned();
    if skin.is_empty() {
        return Err("skin id is empty".to_owned());
    }
    transact(|stores| {
        stores.settings.state.skin = skin;
        stores.welcome.mark_milestone("skin");
        Ok(())
    })
}

/// Commits the stores that differ between `before` and `after` to their live
/// signals and republishes their snapshots.
fn publish_changed(before: &SaveSnapshot, after: SaveSnapshot) {
    let derived =
        before.settings != after.settings || before.game != after.game || before.nsfw != after.nsfw;
    let lang = (before.settings.app.lang != after.settings.app.lang)
        .then(|| after.settings.app.lang.clone());
    macro_rules! each {
        ($($field:ident: $state:ty => $snap:ty),+ $(,)?) => {
            $(
                if before.$field != after.$field {
                    global::<$snap>().set(<$snap>::from(&after.$field));
                    global::<$state>().set(after.$field);
                }
            )+
        };
    }
    if before.nsfw != after.nsfw {
        global::<NsfwSnapshot>().set(NsfwSnapshot::from(&after.nsfw));
        global::<NsfwState>().set(after.nsfw);
    }
    each! {
        quests: QuestState => QuestSnapshot,
        memory: MemoryState => MemorySnapshot,
        longmem: LongMemState => LongMemSnapshot,
        session: SessionState => SessionSnapshot,
        alarms: AlarmState => AlarmSnapshot,
        daily: DailyState => DailySnapshot,
        welcome: WelcomeState => WelcomeSnapshot,
        onboarding: OnboardingState => OnboardingSnapshot,
    }
    if before.settings != after.settings {
        global::<Settings>().set(after.settings);
    }
    if before.game != after.game {
        global::<GameState>().set(after.game);
    }
    if let Some(lang) = lang {
        global::<String>().set(lang);
    }
    if derived {
        publish_derived();
    }
}

/// Skin id the avatar stage loads for `skin` in `posture`: the outfit with
/// the posture's rig suffix when `rigs` (the bundled skin index ids) ships
/// it, else `skin` unchanged (imported outfits, missing assets).
#[must_use]
pub(crate) fn stage_skin_id(skin: &str, posture: &str, rigs: &[String]) -> String {
    let outfit = crate::state::config::outfit_id(skin);
    let suffix = if posture.contains("sit") {
        "_01"
    } else {
        "_99"
    };
    let candidate = format!("{outfit}{suffix}");
    if rigs.contains(&candidate) {
        candidate
    } else {
        skin.to_owned()
    }
}

pub(crate) fn publish_snapshot(snapshot: &SaveSnapshot) {
    global::<Settings>().set(snapshot.settings.clone());
    global::<GameState>().set(snapshot.game.clone());
    global::<QuestState>().set(snapshot.quests.clone());
    global::<MemoryState>().set(snapshot.memory.clone());
    global::<LongMemState>().set(snapshot.longmem.clone());
    global::<SessionState>().set(snapshot.session.clone());
    global::<AlarmState>().set(snapshot.alarms.clone());
    global::<DailyState>().set(snapshot.daily.clone());
    global::<WelcomeState>().set(snapshot.welcome.clone());
    global::<OnboardingState>().set(snapshot.onboarding.clone());
    global::<NsfwState>().set(snapshot.nsfw);
    global::<QuestSnapshot>().set(QuestSnapshot::from(&snapshot.quests));
    global::<MemorySnapshot>().set(MemorySnapshot::from(&snapshot.memory));
    global::<LongMemSnapshot>().set(LongMemSnapshot::from(&snapshot.longmem));
    global::<SessionSnapshot>().set(SessionSnapshot::from(&snapshot.session));
    global::<AlarmSnapshot>().set(AlarmSnapshot::from(&snapshot.alarms));
    global::<DailySnapshot>().set(DailySnapshot::from(&snapshot.daily));
    global::<WelcomeSnapshot>().set(WelcomeSnapshot::from(&snapshot.welcome));
    global::<OnboardingSnapshot>().set(OnboardingSnapshot::from(&snapshot.onboarding));
    global::<NsfwSnapshot>().set(NsfwSnapshot::from(&snapshot.nsfw));
    global::<String>().set(snapshot.settings.app.lang.clone());
    publish_derived();
}

pub(crate) fn snapshot_all() -> SaveSnapshot {
    SaveSnapshot {
        settings: global::<Settings>().with(std::clone::Clone::clone),
        game: global::<GameState>().with(std::clone::Clone::clone),
        quests: global::<QuestState>().with(std::clone::Clone::clone),
        memory: global::<MemoryState>().with(std::clone::Clone::clone),
        longmem: global::<LongMemState>().with(std::clone::Clone::clone),
        session: global::<SessionState>().with(std::clone::Clone::clone),
        alarms: global::<AlarmState>().with(std::clone::Clone::clone),
        daily: global::<DailyState>().with(std::clone::Clone::clone),
        welcome: global::<WelcomeState>().with(std::clone::Clone::clone),
        onboarding: global::<OnboardingState>().with(std::clone::Clone::clone),
        nsfw: global::<NsfwState>().with(|value| *value),
    }
}

/// App state store: NSH `data_dir()/state` in the running app, the dev
/// fallback dir when no native directory is configured (describe
/// builds, tests) so behavior never depends on the engine thread.
pub(crate) fn store() -> JsonStore {
    if let Some(dir) = nsh_core::data_dir() {
        return JsonStore::new(dir.join("state"));
    }
    let isolated = global::<HeadlessDataDir>().with(|dir| dir.0.clone());
    JsonStore::new(isolated.map_or_else(JsonStore::default_dir, |dir| dir.join("state")))
}

/// This runtime's data root when the engine has no `data_dir()` (headless
/// `nsh test` runs), set by `RyzaCore.useTestDataDir`; `None` keeps the shared
/// dev fallback (`JsonStore::default_dir`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct HeadlessDataDir(Option<std::path::PathBuf>);

/// Points this runtime's stores at `dir` (headless runs only) and reloads
/// them from there, republishing every snapshot.
fn use_headless_data_dir(dir: String) -> Result<(), String> {
    if nsh_core::data_dir().is_some() {
        return Err("useTestDataDir is only for headless runs".to_owned());
    }
    if dir.trim().is_empty() {
        return Err("data dir is empty".to_owned());
    }
    global::<HeadlessDataDir>().set(HeadlessDataDir(Some(std::path::PathBuf::from(dir))));
    global::<StoresLoaded>().set(StoresLoaded(false));
    ensure_initialized();
    Ok(())
}

/// Persists every store regardless of whether it changed (used by the
/// factory reset, which writes each state file).
pub(crate) fn persist_snapshot(store: &JsonStore, snapshot: &SaveSnapshot) -> Result<(), String> {
    macro_rules! each {
        ($($name:expr => $field:ident),+ $(,)?) => {
            $(store
                .save($name, &snapshot.$field)
                .map_err(|error| error.to_string())?;)+
        };
    }
    each! {
        "config" => settings,
        "game" => game,
        "quests" => quests,
        "memory" => memory,
        "longmem" => longmem,
        "session" => session,
        "alarms" => alarms,
        "daily" => daily,
        "welcome" => welcome,
        "onboarding" => onboarding,
        "nsfw" => nsfw,
    }
    Ok(())
}

/// Factory reset: writes every default store and republishes every signal
/// (`Settings`, snapshots, `uiLanguage`, and the derived shell/game/config
/// snapshots).
pub(crate) fn reset_all_stores() -> Result<(), String> {
    ensure_initialized();
    let snapshot = SaveSnapshot::default();
    persist_snapshot(&store(), &snapshot)?;
    publish_snapshot(&snapshot);
    Ok(())
}

/// The TTS voice cache root (`data_dir()/tts-cache`, or the headless isolated
/// data root when the engine has none).
pub(crate) fn tts_cache_dir() -> std::path::PathBuf {
    if let Some(dir) = nsh_core::data_dir() {
        return dir.join("tts-cache");
    }
    let state_dir = store().dir().to_path_buf();
    let root = state_dir.parent().unwrap_or(state_dir.as_path());
    root.join("tts-cache")
}

/// Persists only the stores that changed between `before` and `after`, so a
/// bundle restore never rewrites an untouched store file.
fn persist_changed_snapshot(
    store: &JsonStore,
    before: &SaveSnapshot,
    after: &SaveSnapshot,
) -> Result<(), String> {
    macro_rules! each {
        ($($name:expr => $field:ident),+ $(,)?) => {
            $(
                if before.$field != after.$field {
                    store
                        .save($name, &after.$field)
                        .map_err(|error| error.to_string())?;
                }
            )+
        };
    }
    each! {
        "config" => settings,
        "game" => game,
        "quests" => quests,
        "memory" => memory,
        "longmem" => longmem,
        "session" => session,
        "alarms" => alarms,
        "daily" => daily,
        "welcome" => welcome,
        "onboarding" => onboarding,
        "nsfw" => nsfw,
    }
    Ok(())
}

fn load_one<T: DeserializeOwned + Default>(store: &JsonStore, name: &str) -> T {
    match store.load(name) {
        Ok(Some(value)) => value,
        // A corrupt file falls back to defaults: freshly-reset state is
        // recoverable, a startup crash on a bad save is not.
        Ok(None) => T::default(),
        Err(error) => {
            tracing::warn!(store = name, %error, "state file unreadable; using defaults");
            T::default()
        }
    }
}

fn load_snapshot(store: &JsonStore) -> SaveSnapshot {
    SaveSnapshot {
        settings: load_one(store, "config"),
        game: load_one(store, "game"),
        quests: load_one(store, "quests"),
        memory: load_one(store, "memory"),
        longmem: load_one(store, "longmem"),
        session: load_one(store, "session"),
        alarms: load_one(store, "alarms"),
        daily: load_one(store, "daily"),
        welcome: load_one(store, "welcome"),
        onboarding: load_one(store, "onboarding"),
        nsfw: load_one(store, "nsfw"),
    }
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

/// Per-runtime "stores are loaded" marker. `global::<T>()` signals live in the
/// engine's reactive runtime, so a process-wide `Once` would leave a second
/// runtime (a headless test's fresh engine, a reloaded host) with default
/// values; the persisted stores on disk are shared, so each runtime loads them
/// once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct StoresLoaded(bool);

/// One-time startup per runtime: load persisted stores into the signals, then
/// let the debug-only seeder fill missing provider settings from
/// `./Config.toml` (persisting them when it seeded anything).
pub(crate) fn ensure_initialized() {
    let loaded = global::<StoresLoaded>();
    if loaded.with(|flag| flag.0) {
        return;
    }
    loaded.set(StoresLoaded(true));
    let store = store();
    let mut snapshot = load_snapshot(&store);
    match dev_config::seed_from_default_file(&mut snapshot.settings) {
        Ok(seeded) if seeded > 0 => {
            if let Err(error) = store.save("config", &snapshot.settings) {
                tracing::error!(%error, "seeded config failed to persist");
            }
        }
        Ok(_) => {}
        Err(error) => {
            tracing::error!(%error, "dev Config.toml seeding failed");
        }
    }
    publish_snapshot(&snapshot);
}

/// The `core` module: state signals and save-bundle transfer.
#[module]
pub struct RyzaCore;

#[module]
impl RyzaCore {
    /// Crate version string.
    #[must_use]
    pub fn version() -> String {
        env!("CARGO_PKG_VERSION").to_owned()
    }

    /// Game state accessor; updates when Rust-side game mutations run.
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn game_state(_cx: &mut ModuleCx) -> Signal<GameSnapshot> {
        ensure_initialized();
        global::<GameSnapshot>()
    }

    /// Settings accessor (UI, audio and gameplay preferences; no provider secrets).
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn config_state(_cx: &mut ModuleCx) -> Signal<ConfigSnapshot> {
        ensure_initialized();
        global::<ConfigSnapshot>()
    }

    /// Quest progress accessor.
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn quests_state(_cx: &mut ModuleCx) -> Signal<QuestSnapshot> {
        ensure_initialized();
        global::<QuestSnapshot>()
    }

    /// Working-memory accessor (pending turn count and roll-up cards).
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn memory_state(_cx: &mut ModuleCx) -> Signal<MemorySnapshot> {
        ensure_initialized();
        global::<MemorySnapshot>()
    }

    /// Long-term memory accessor (episodic entries and digest).
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn longmem_state(_cx: &mut ModuleCx) -> Signal<LongMemSnapshot> {
        ensure_initialized();
        global::<LongMemSnapshot>()
    }

    /// Session accessor (chat history and save slots).
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn session_state(_cx: &mut ModuleCx) -> Signal<SessionSnapshot> {
        ensure_initialized();
        global::<SessionSnapshot>()
    }

    /// Alarm list accessor.
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn alarm_state(_cx: &mut ModuleCx) -> Signal<AlarmSnapshot> {
        ensure_initialized();
        global::<AlarmSnapshot>()
    }

    /// Daily-login accessor.
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn daily_state(_cx: &mut ModuleCx) -> Signal<DailySnapshot> {
        ensure_initialized();
        global::<DailySnapshot>()
    }

    /// Welcome-mission accessor.
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn welcome_state(_cx: &mut ModuleCx) -> Signal<WelcomeSnapshot> {
        ensure_initialized();
        global::<WelcomeSnapshot>()
    }

    /// Onboarding-progress accessor.
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn onboarding_state(_cx: &mut ModuleCx) -> Signal<OnboardingSnapshot> {
        ensure_initialized();
        global::<OnboardingSnapshot>()
    }

    /// Shell state accessor (stamina, gold, stage, time of day, outfit, ...);
    /// updates whenever a store it summarizes changes.
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn shell_state(_cx: &mut ModuleCx) -> Signal<ShellSnapshot> {
        ensure_initialized();
        global::<ShellSnapshot>()
    }

    /// Sets the time of day (`mor`, `aft`, `eve`, `ngt`; anything else
    /// becomes `aft`), persists it, and republishes the shell snapshot.
    ///
    /// # Errors
    ///
    /// Rejects with the storage error when `config.json` cannot be written;
    /// the live state is then unchanged.
    pub fn set_time_of_day(tod: String, _cx: &mut ModuleCx) -> Result<(), String> {
        ensure_initialized();
        let code = TimeOfDay::parse(&tod).code().to_owned();
        update_settings(|settings| settings.state.tod = code)
    }

    /// Moves to the stage `stage_id`, persists it, and republishes the shell
    /// snapshot. Rejects an empty id, or an unknown one when the world index
    /// is available.
    ///
    /// # Errors
    ///
    /// Rejects on an empty or unknown id, or when `config.json` cannot be
    /// written (the live state is then unchanged).
    pub fn set_stage(stage_id: String, _cx: &mut ModuleCx) -> Result<(), String> {
        ensure_initialized();
        let stage = stage_id.trim().to_owned();
        if stage.is_empty() {
            return Err("stage id is empty".to_owned());
        }
        if let Some(hierarchy) = world_hierarchy()
            && canonical_stage_name(hierarchy, &stage).is_none()
        {
            return Err(format!("unknown stage {stage:?}"));
        }
        update_settings(|settings| settings.state.stage = stage)
    }

    /// Equips the outfit `skin_id` (a bundled skin's posture rig suffix is
    /// stripped and the posture setting picks the rig; imported `.crf` ids are
    /// kept verbatim), marks the welcome `skin` milestone,
    /// persists both, and republishes the shell and welcome snapshots.
    /// Rejects an empty id.
    ///
    /// # Errors
    ///
    /// Rejects on an empty id, or when a store cannot be written (the live
    /// state is then unchanged).
    pub fn set_skin(skin_id: String, _cx: &mut ModuleCx) -> Result<(), String> {
        equip_skin(&skin_id)
    }

    /// Nsfw toggle accessor.
    pub fn nsfw_state(_cx: &mut ModuleCx) -> Signal<NsfwSnapshot> {
        ensure_initialized();
        global::<NsfwSnapshot>()
    }

    /// Lists the models exposed by an `OpenAI`-compatible `/models` endpoint and detects whether it speaks audio.cpp's wire format (`audio-cpp`) or the standard `OpenAI` shape (`auto`).
    ///
    /// # Errors
    ///
    /// Rejects when the base URL is empty, a non-local endpoint has a blank API
    /// key, or the request or response fails.
    pub async fn probe_tts_models(
        base_url: String,
        api_key: String,
    ) -> Result<TtsProbeSnapshot, String> {
        probe_openai_tts_models(&base_url, &api_key)
            .await
            .map(|result| TtsProbeSnapshot::from(&result))
            .map_err(|error| error.to_string())
    }

    /// Spends stamina (no-op under cheat), persists, and resolves with
    /// the new snapshot.
    pub fn spend_stamina(cost: u32, cheat: bool, cx: &mut ModuleCx) -> GameSnapshot {
        let _ = cx;
        ensure_initialized();
        global::<GameState>().update(|game| {
            let _ = game.spend(cost, cheat);
        });
        global::<GameState>().with(|game| {
            // Logged, not propagated: a failed write must not fail the
            // gameplay op the player just performed.
            if let Err(error) = store().save("game", game) {
                tracing::error!(%error, "game state failed to persist");
            }
        });
        publish_derived();
        global::<GameSnapshot>().with(Clone::clone)
    }

    /// Sets the nsfw opt-in flag, persists, and republishes the snapshot.
    pub fn set_nsfw_enabled(enabled: bool, _cx: &mut ModuleCx) {
        ensure_initialized();
        global::<NsfwState>().update(|nsfw| nsfw.set_enabled(enabled));
        let snapshot = global::<NsfwState>().with(|nsfw| {
            if let Err(error) = store().save("nsfw", nsfw) {
                tracing::error!(%error, "nsfw state failed to persist");
            }
            NsfwSnapshot::from(nsfw)
        });
        global::<NsfwSnapshot>().set(snapshot);
        publish_derived();
    }

    /// Test-only: keeps this app's saves under `dir` (its `state/` folder) instead of the shared dev folder, and reloads every state signal from there. Headless test files run in parallel, so a harness whose tests persist settings (the UI language) isolates itself with this before it binds the state.
    ///
    /// # Errors
    ///
    /// Rejects in an app that has a data directory (only headless runs have
    /// none), or for an empty `dir`.
    pub fn use_test_data_dir(dir: String, _cx: &mut ModuleCx) -> Result<(), String> {
        use_headless_data_dir(dir)
    }

    /// Exports the current saves as a bundle JSON string.
    ///
    /// # Errors
    ///
    /// Rejects when the bundle cannot be serialized.
    pub fn save_bundle_json(_cx: &mut ModuleCx) -> Result<String, String> {
        ensure_initialized();
        RyzaSaveBundle::new(snapshot_all(), now_ms())
            .to_json_string()
            .map_err(|error| error.to_string())
    }

    /// Current UI language (persisted choice mirrored here for TSX).
    pub fn ui_language(_cx: &mut ModuleCx) -> Signal<String> {
        ensure_initialized();
        global::<String>()
    }

    /// Sets the UI language, persisting it to `config.json`; TSX should
    /// also call `setLocale` from `nsh/i18n` so catalogs switch (see
    /// `src/i18n/index.ts`).
    ///
    /// # Errors
    ///
    /// Rejects when `config.json` cannot be written; the live state is then
    /// unchanged.
    pub fn set_ui_language(lang: String, _cx: &mut ModuleCx) -> Result<(), String> {
        ensure_initialized();
        update_settings(|settings| settings.app.lang.clone_from(&lang))?;
        global::<String>().set(lang);
        Ok(())
    }

    /// Localized game-content string by English source text.
    ///
    /// Reads the `gamecontent` section of the committed `locales/*.yml`
    /// catalogs, falling back to English, then to the source text itself.
    pub fn get_game_content(locale: String, msgid: String, _cx: &mut ModuleCx) -> String {
        localized_game_content(&locale, &msgid)
    }

    /// Loads a bundle JSON string into the live signals and persists every store that changed.
    ///
    /// # Errors
    ///
    /// Rejects when the bundle does not parse or a store cannot be written.
    pub fn load_bundle_json(json: String, _cx: &mut ModuleCx) -> Result<(), String> {
        ensure_initialized();
        let before = snapshot_all();
        let bundle = RyzaSaveBundle::from_json_string(&json).map_err(|error| error.to_string())?;
        publish_snapshot(&bundle.current);
        persist_changed_snapshot(&store(), &before, &bundle.current)
    }

    /// Announces `message` to the platform screen reader.
    pub fn announce(message: String, _cx: &mut ModuleCx) {
        if !message.trim().is_empty() {
            announce_for_accessibility(message);
        }
    }
}

/// `msgid` translated into `lang` by `catalog` (`{lang: {msgid: text}}`).
fn catalog_lookup(catalog: &serde_json::Value, lang: &str, msgid: &str) -> Option<String> {
    catalog
        .get(lang)?
        .get(msgid)?
        .as_str()
        .map(ToOwned::to_owned)
}

/// Localized game-content string for `msgid`: `locale`, then English, then
/// the source text itself.
fn localized_game_content(locale: &str, msgid: &str) -> String {
    localize_msgid(game_content_catalog(), locale, msgid)
}

fn localize_msgid(catalog: &serde_json::Value, locale: &str, msgid: &str) -> String {
    catalog_lookup(catalog, locale, msgid)
        .or_else(|| catalog_lookup(catalog, "en", msgid))
        .unwrap_or_else(|| msgid.to_owned())
}

/// Localized display name of a stage given its canonical (Japanese) name.
///
/// The world index names stages in Japanese while the catalog is keyed by
/// English msgid, so the canonical name is mapped back to its msgid through
/// the `ja` entries first. Stages without a catalog entry keep the canonical
/// name.
fn localized_stage_name(catalog: &serde_json::Value, locale: &str, canonical: &str) -> String {
    let msgid = catalog
        .get("ja")
        .and_then(serde_json::Value::as_object)
        .and_then(|entries| {
            entries
                .iter()
                .find(|(_, text)| text.as_str() == Some(canonical))
                .map(|(msgid, _)| msgid.as_str())
        });
    msgid.map_or_else(
        || canonical.to_owned(),
        |msgid| localize_msgid(catalog, locale, msgid),
    )
}

/// Localized display text for a canonical (Japanese) game string (stage,
/// area, quest or item names) in `locale`, else the canonical text.
#[must_use]
pub(crate) fn localize_canonical(locale: &str, canonical: &str) -> String {
    localized_stage_name(game_content_catalog(), locale, canonical)
}

/// `key -> text` entries of a locale YAML's flat `gamecontent:` section, as
/// `cargo xtask migrate-locales` writes it (two-space indent, JSON-quoted
/// values), without pulling in a YAML dependency.
fn gamecontent_entries(yaml: &str) -> impl Iterator<Item = (&str, String)> {
    yaml.lines()
        .skip_while(|line| line.trim_end() != "gamecontent:")
        .skip(1)
        .take_while(|line| line.starts_with("  "))
        .filter_map(|line| {
            let (key, value) = line.trim().split_once(": ")?;
            Some((key, serde_json::from_str(value).ok()?))
        })
}

/// `{locale: {english_msgid: text}}` from the committed `locales/*.yml`,
/// keyed by the English text of each shared `gamecontent` key.
fn load_game_content_catalog() -> serde_json::Value {
    const LOCALES: [(&str, &str); 4] = [
        ("en", include_str!("../../../locales/en.yml")),
        ("id", include_str!("../../../locales/id.yml")),
        ("ja", include_str!("../../../locales/ja.yml")),
        ("zh", include_str!("../../../locales/zh.yml")),
    ];
    let msgids: std::collections::HashMap<&str, String> =
        gamecontent_entries(LOCALES[0].1).collect();
    let catalog = LOCALES
        .iter()
        .map(|&(locale, yaml)| {
            let entries = gamecontent_entries(yaml)
                .filter_map(|(key, text)| {
                    Some((msgids.get(key)?.clone(), serde_json::Value::String(text)))
                })
                .collect();
            (locale.to_owned(), serde_json::Value::Object(entries))
        })
        .collect();
    serde_json::Value::Object(catalog)
}

/// Game-content catalog built once from the committed `locales/*.yml` files.
fn game_content_catalog() -> &'static serde_json::Value {
    static CATALOG: OnceLock<serde_json::Value> = OnceLock::new();
    CATALOG.get_or_init(load_game_content_catalog)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An entered NSH runtime whose engine `data_dir` is a temp dir, so
    /// `global::<T>()` signals and `store()` work in a plain unit test.
    struct Engine {
        dir: tempfile::TempDir,
        _context: nsh_core::element::EngineContextGuard,
        _entered: nsh_core::element::reactive::Entered,
        _runtime: Box<nsh_core::element::Runtime>,
    }

    impl Engine {
        fn start() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let mut dirs = nsh_core::element::AppDirs::default();
            dirs.data_dir = Some(dir.path().to_path_buf());
            let context = nsh_core::element::EngineContext::default()
                .with(dirs)
                .enter();
            let runtime = Box::new(nsh_core::element::Runtime::default());
            let entered = runtime.enter();
            Self {
                dir,
                _context: context,
                _entered: entered,
                _runtime: runtime,
            }
        }

        fn state_file(&self, name: &str) -> std::path::PathBuf {
            self.dir.path().join("state").join(format!("{name}.json"))
        }

        /// Every state file and its bytes, to prove a refused op wrote nothing.
        fn disk(&self) -> Vec<(String, Vec<u8>)> {
            let Ok(entries) = std::fs::read_dir(self.dir.path().join("state")) else {
                return Vec::new();
            };
            let mut files: Vec<(String, Vec<u8>)> = entries
                .flatten()
                .map(|entry| {
                    (
                        entry.file_name().to_string_lossy().into_owned(),
                        std::fs::read(entry.path()).expect("read state file"),
                    )
                })
                .collect();
            files.sort();
            files
        }
    }

    #[test]
    fn headless_data_dir_override_isolates_this_runtimes_stores() {
        // `Engine::start` gives the runtime a data dir; use a bare runtime to
        // model a headless run, which has none.
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let isolated = dir.path().join("isolated");

        use_headless_data_dir(isolated.to_str().expect("utf-8 path").to_owned()).expect("override");
        transact(|stores| {
            stores.quests.step = 6;
            Ok(())
        })
        .expect("transact");

        let saved: QuestState = JsonStore::new(isolated.join("state"))
            .load("quests")
            .expect("load")
            .expect("quests.json");
        assert_eq!(saved.step, 6, "writes land in the isolated dir");
        assert_eq!(
            use_headless_data_dir("  ".to_owned()),
            Err("data dir is empty".to_owned())
        );
    }

    #[test]
    fn headless_data_dir_override_is_refused_when_the_engine_has_a_data_dir() {
        let _engine = Engine::start();
        assert_eq!(
            use_headless_data_dir("elsewhere".to_owned()),
            Err("useTestDataDir is only for headless runs".to_owned())
        );
    }

    #[test]
    fn transact_err_leaves_live_signals_and_disk_untouched() {
        let engine = Engine::start();
        ensure_initialized();
        let disk = engine.disk();
        let game = global::<GameState>().with(Clone::clone);
        let shell = global::<ShellSnapshot>().with(Clone::clone);
        let quests = global::<QuestSnapshot>().with(Clone::clone);

        let result: Result<(), String> = transact(|stores| {
            stores.game.money += 999;
            stores.quests.step += 3;
            Err("refused".to_owned())
        });

        assert_eq!(result, Err("refused".to_owned()));
        assert_eq!(global::<GameState>().with(Clone::clone), game);
        assert_eq!(global::<ShellSnapshot>().with(Clone::clone), shell);
        assert_eq!(global::<QuestSnapshot>().with(Clone::clone), quests);
        assert_eq!(engine.disk(), disk, "no state file was written");
    }

    #[test]
    fn transact_persists_and_republishes_only_the_changed_store() {
        let engine = Engine::start();
        ensure_initialized();
        let game = global::<GameState>().with(Clone::clone);
        let shell = global::<ShellSnapshot>().with(Clone::clone);
        let config_before = std::fs::read(engine.state_file("config")).ok();

        let value = transact(|stores| {
            stores.quests.step = 4;
            Ok(7)
        });

        assert_eq!(value, Ok(7));
        assert_eq!(global::<QuestSnapshot>().with(|quests| quests.step), 4);
        assert_eq!(global::<QuestState>().with(|quests| quests.step), 4);
        let saved: QuestState = store().load("quests").expect("load").expect("quests.json");
        assert_eq!(saved.step, 4, "the changed store is on disk");
        assert!(
            !engine.state_file("game").exists(),
            "the unchanged game store is not written"
        );
        assert_eq!(
            std::fs::read(engine.state_file("config")).ok(),
            config_before,
            "the unchanged config store is not rewritten"
        );
        assert_eq!(global::<GameState>().with(Clone::clone), game);
        assert_eq!(global::<ShellSnapshot>().with(Clone::clone), shell);
    }

    #[test]
    fn transact_republishes_derived_snapshots_when_game_changes() {
        let engine = Engine::start();
        ensure_initialized();
        let money = global::<GameState>().with(|game| game.money);

        transact(|stores| {
            stores.game.money = money + 120;
            Ok(())
        })
        .expect("transact");

        assert_eq!(
            global::<GameSnapshot>().with(|game| game.money),
            money + 120
        );
        assert_eq!(
            global::<ShellSnapshot>().with(|shell| shell.money),
            money + 120
        );
        let saved: GameState = store().load("game").expect("load").expect("game.json");
        assert_eq!(saved.money, money + 120);
        assert!(engine.state_file("game").exists());
    }

    #[test]
    fn equipping_an_imported_crf_keeps_its_01_suffix() {
        let _engine = Engine::start();
        ensure_initialized();

        equip_skin("crf_custom_01").expect("equip crf");

        assert_eq!(
            global::<Settings>().with(|settings| settings.state.skin.clone()),
            "crf_custom_01"
        );
        assert_eq!(
            global::<ShellSnapshot>().with(|shell| shell.skin.clone()),
            "crf_custom_01"
        );
        let saved: Settings = store().load("config").expect("load").expect("config.json");
        assert_eq!(saved.state.skin, "crf_custom_01");
        assert!(
            global::<WelcomeSnapshot>()
                .with(|welcome| welcome.milestones.iter().any(|id| id == "skin")),
            "the skin milestone is marked"
        );
    }

    #[test]
    fn equipping_a_bundled_rig_id_stores_its_outfit() {
        let _engine = Engine::start();
        ensure_initialized();

        equip_skin(" crf_skn_002_0002_99 ").expect("equip");

        assert_eq!(
            global::<Settings>().with(|settings| settings.state.skin.clone()),
            "crf_skn_002_0002"
        );
        assert_eq!(equip_skin("  "), Err("skin id is empty".to_owned()));
    }

    #[test]
    fn stage_skin_id_keeps_imported_crf_ids_verbatim() {
        let rigs = vec![
            "crf_skn_002_0001_99".to_owned(),
            "crf_skn_002_0001_01".to_owned(),
        ];
        assert_eq!(
            stage_skin_id("crf_custom_01", "posture_standing", &rigs),
            "crf_custom_01"
        );
        assert_eq!(
            stage_skin_id("crf_skn_002_0001", "posture_sitting", &rigs),
            "crf_skn_002_0001_01"
        );
    }

    #[test]
    fn snapshot_persist_load_roundtrip_preserves_distinctive_values() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = JsonStore::new(dir.path());
        let mut snapshot = SaveSnapshot::default();
        snapshot.settings.app.lang = "ja".to_owned();
        snapshot.game.money = 777;
        snapshot.quests.chain_no = 4;
        snapshot.daily.streak = 3;
        snapshot.nsfw.set_enabled(true);
        persist_snapshot(&store, &snapshot).expect("persist");
        for name in [
            "config",
            "game",
            "quests",
            "memory",
            "longmem",
            "session",
            "alarms",
            "daily",
            "welcome",
            "onboarding",
            "nsfw",
        ] {
            assert!(
                dir.path().join(format!("{name}.json")).exists(),
                "{name}.json should be written"
            );
        }
        assert_eq!(load_snapshot(&store), snapshot);
    }

    #[test]
    fn persist_changed_snapshot_skips_unchanged_stores() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = JsonStore::new(dir.path());
        let mut before = SaveSnapshot::default();
        before.game.money = 10;
        let mut after = before.clone();
        after.game.money = 25;
        let mut stale = before.settings.clone();
        stale.app.lang = "id".to_owned();
        store.save("config", &stale).expect("seed config");

        persist_changed_snapshot(&store, &before, &after).expect("persist changes");

        let config: Settings = store.load("config").expect("load").expect("some");
        assert_eq!(config.app.lang, "id", "unchanged config was not rewritten");
        let game: GameState = store.load("game").expect("load").expect("some");
        assert_eq!(game.money, 25);
    }

    #[test]
    fn shell_snapshot_mirrors_state_and_normalizes_the_time_of_day() {
        let mut settings = Settings::default();
        settings.state.stage = "stage_01_002_01".to_owned();
        settings.state.tod = "EVENING".to_owned();
        settings.state.skin = "crf_skn_002_0002".to_owned();
        settings.app.rim = false;
        let game = GameState {
            money: 321,
            ..GameState::default()
        };
        let nsfw = NsfwState {
            active: true,
            ..NsfwState::default()
        };
        let snapshot = ShellSnapshot::from_parts(&settings, &game, &nsfw, "Hideout".to_owned());
        assert_eq!(snapshot.stage, "stage_01_002_01", "stage id");
        assert_eq!(snapshot.stage_name, "Hideout", "resolved stage name");
        assert_eq!(snapshot.tod, "eve", "tod is normalized to its code");
        assert_eq!(snapshot.skin, "crf_skn_002_0002", "skin id");
        assert_eq!(snapshot.money, 321, "gold");
        assert!(!snapshot.rim, "rim flag follows settings");
        assert!(snapshot.nsfw_active, "nsfw flag follows the store");
    }

    #[test]
    fn canonical_stage_name_finds_stages_across_areas() {
        let hierarchy: WorldHierarchy = serde_json::from_str(
            r#"{"areas":[{"id":"a","name":"A","fields":[{"id":"f","name":"F","stages":[{"id":"s1","name":"One"},{"id":"s2","name":"Two"}]}]}]}"#,
        )
        .expect("world json");
        assert_eq!(
            canonical_stage_name(&hierarchy, "s2").as_deref(),
            Some("Two")
        );
        assert_eq!(canonical_stage_name(&hierarchy, "missing"), None);
    }

    #[test]
    fn stage_location_reports_area_field_and_canonical_name() {
        let hierarchy: WorldHierarchy = serde_json::from_str(
            r#"{"areas":[{"id":"a1","name":"A","fields":[{"id":"f1","name":"F","stages":[{"id":"s1","name":"One"}]},{"id":"f2","name":"G","stages":[{"id":"s2","name":"Two"}]}]}]}"#,
        )
        .expect("world json");
        assert_eq!(
            stage_location(&hierarchy, "s2"),
            Some(StageLocation {
                area_id: "a1".to_owned(),
                field_id: "f2".to_owned(),
                name: "Two".to_owned(),
            })
        );
        assert_eq!(stage_location(&hierarchy, "nope"), None);
    }

    fn stage_catalog() -> serde_json::Value {
        serde_json::json!({
            "en": {"Ryza’s Home": "Ryza’s Home"},
            "id": {"Ryza’s Home": "Rumah Ryza"},
            "ja": {"Ryza’s Home": "ライザの家", "Goat Pasture": "ヤギの放牧地"},
            "zh": {"Ryza’s Home": "莱莎的家"}
        })
    }

    #[test]
    fn stage_name_localizes_the_japanese_canonical_name_per_locale() {
        let catalog = stage_catalog();
        for (locale, expected) in [
            ("en", "Ryza’s Home"),
            ("id", "Rumah Ryza"),
            ("zh", "莱莎的家"),
            ("ja", "ライザの家"),
        ] {
            assert_eq!(
                localized_stage_name(&catalog, locale, "ライザの家"),
                expected,
                "locale {locale}"
            );
        }
    }

    #[test]
    fn stage_name_falls_back_to_english_then_canonical() {
        let catalog = stage_catalog();
        assert_eq!(
            localized_stage_name(&catalog, "zh", "ヤギの放牧地"),
            "Goat Pasture",
            "msgid known only in ja falls back to the English source text"
        );
        assert_eq!(
            localized_stage_name(&catalog, "en", "魔石の灯台"),
            "魔石の灯台",
            "unmapped stage keeps the canonical name"
        );
    }

    #[test]
    fn bundled_locale_catalog_localizes_quests_and_world_names() {
        assert_eq!(
            localize_canonical("en", "まずは会話をしてみよう"),
            "Let’s Talk First"
        );
        assert_eq!(
            localize_canonical("en", "クーケン島周辺地域"),
            "Kurken Island Area"
        );
        assert_eq!(localize_canonical("en", "ライザの家"), "Ryza’s Home");
        assert_eq!(localize_canonical("id", "ライザの家"), "Rumah Ryza");
        assert_eq!(localize_canonical("zh", "ライザの家"), "莱莎的家");
        assert_eq!(localized_game_content("ja", "Ryza’s Home"), "ライザの家");
    }

    #[test]
    fn domain_snapshots_mirror_their_stores() {
        let quests = QuestState {
            chain_no: 3,
            step: 2,
            side: Some((4, 1)),
            ..QuestState::default()
        };
        let quest_snapshot = QuestSnapshot::from(&quests);
        assert_eq!(quest_snapshot.side_index, Some(4), "side quest pool index");
        assert_eq!(quest_snapshot.side_step, 1, "side quest step");

        let mut welcome = WelcomeState::default();
        welcome.claimed.insert("a".to_owned(), true);
        welcome.claimed.insert("b".to_owned(), false);
        assert_eq!(
            WelcomeSnapshot::from(&welcome).claimed,
            vec!["a".to_owned()],
            "only claimed groups are listed"
        );

        let session = SessionState::default();
        let session_snapshot = SessionSnapshot::from(&session);
        assert_eq!(session_snapshot.slots.len(), 3, "three save slots");
        assert!(
            session_snapshot.slots.iter().all(|slot| !slot.filled),
            "fresh slots are empty"
        );

        let daily = DailyState {
            streak: 5,
            claimed_days: vec![0, 1],
            ..DailyState::default()
        };
        assert_eq!(DailySnapshot::from(&daily).claimed_days, vec![0, 1]);

        let onboarding = OnboardingState::default();
        assert_eq!(OnboardingSnapshot::from(&onboarding).stage, "title");
    }

    #[test]
    fn config_snapshot_omits_provider_secrets_and_mirrors_settings() {
        let mut settings = Settings::default();
        settings.app.lang = "id".to_owned();
        settings.llm.api_key = "sk-secret".to_owned();
        settings.profile.name = "Kai".to_owned();
        let snapshot = ConfigSnapshot::from(&settings);
        assert_eq!(snapshot.lang, "id", "language");
        assert_eq!(snapshot.player_name, "Kai", "profile name");
        assert!(
            !format!("{snapshot:?}").contains("sk-secret"),
            "api keys never reach the snapshot"
        );
    }

    #[test]
    fn game_snapshot_carries_inventory_bag_and_location() {
        let game = GameState::default();
        let location = StageLocation {
            area_id: "area_01".to_owned(),
            field_id: "field_001".to_owned(),
            name: "ライザの家".to_owned(),
        };
        let snapshot =
            GameSnapshot::from_parts(&game, "stage_01_001_04", "Ryza’s Home", &location, "en");
        assert_eq!(snapshot.stage_name, "Ryza’s Home", "localized stage name");
        assert_eq!(snapshot.area_id, "area_01", "area id");
        assert_eq!(snapshot.bag_you, "normal", "default bag tier");
        assert_eq!(snapshot.inventory.len(), game.inventory.len(), "inventory");
        assert_eq!(snapshot.bag_you_cap, 12, "normal bag capacity");
        assert_eq!(
            (snapshot.exp_into, snapshot.exp_span),
            game.exp_into_level(),
            "exp progress inside the level"
        );
    }

    #[test]
    fn item_snapshots_name_catalog_items_and_fall_back_to_the_id() {
        let known = ItemStackSnapshot::localized(
            &ItemStack {
                id: "emeralia".to_owned(),
                count: 3,
            },
            "ja",
        );
        assert_eq!(
            known.name, "エメラリア草",
            "canonical name without a catalog"
        );
        assert_eq!(known.count, 3);
        let unknown = ItemStackSnapshot::localized(
            &ItemStack {
                id: "mystery".to_owned(),
                count: 1,
            },
            "en",
        );
        assert_eq!(unknown.name, "mystery", "unknown ids name themselves");
    }

    #[test]
    fn snapshot_load_missing_files_yields_defaults() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = JsonStore::new(dir.path());
        assert_eq!(load_snapshot(&store), SaveSnapshot::default());
    }
}
