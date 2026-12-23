//! Snapshot types TSX reads through the `RyzaCore` state signals, built from
//! the domain stores.

use std::collections::HashSet;

use nsh_core::prelude::*;
use shared::TimeOfDay;

use super::game_content::localize_canonical;
use super::tts_cache_dir;
use crate::state::alarm::{AlarmItem, AlarmState};
use crate::state::config::Settings;
use crate::state::game::{BagOwner, BagSize, GameState, ItemStack, item_def};
use crate::state::longmem::{EntryStatus, LongMemEntry, LongMemState};
use crate::state::memory::{MemoryCard, MemoryState};
use crate::state::misc::{DailyState, NsfwState, OnboardingStage, OnboardingState, WelcomeState};
use crate::state::quests::QuestState;
use crate::state::session::{HistoryEntry, SessionState};
use crate::state::world::StageLocation;
use crate::tts::{ProbedTtsModel, TtsProbeResult, VoiceCache};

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
/// stage location; republished with the shell snapshot on every mutation.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct GameSnapshot {
    /// Current stamina.
    pub stamina: u32,
    /// Max stamina for the current level.
    pub max_stamina: u32,
    /// Fill of each of the 5 stamina apples, first to last (`0..1`; all `1` under cheat).
    pub apple_fills: Vec<f64>,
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
    /// location (`None` when the world index does not know it).
    #[must_use]
    pub(crate) fn from_parts(
        game: &GameState,
        stage: &str,
        location: Option<&StageLocation>,
        lang: &str,
        cheat: bool,
    ) -> Self {
        let (exp_into, exp_span) = game.exp_into_level();
        let capacity = |owner| u32::try_from(game.bag_capacity(owner)).unwrap_or(u32::MAX);
        Self {
            stamina: game.stamina,
            max_stamina: game.max_stamina(),
            apple_fills: game.apple_fills(cheat).map(f64::from).to_vec(),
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
            stage_name: location.map_or_else(String::new, |location| {
                localize_canonical(lang, &location.stage)
            }),
            field_id: location.map_or_else(String::new, |at| at.field_id.clone()),
            area_id: location.map_or_else(String::new, |at| at.area_id.clone()),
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
    /// Fill of each of the 5 stamina apples, first to last (`0..1`; all `1` under cheat).
    pub apple_fills: Vec<f64>,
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
    /// index ships that rig, else the outfit's other rig, else the outfit id
    /// itself.
    pub stage_skin: String,
    /// The current main quest waits for its claim.
    pub main_quest_ready: bool,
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
            apple_fills: game.apple_fills(settings.app.cheat).map(f64::from).to_vec(),
            money: game.money,
            level: game.level(),
            stage: settings.state.stage.clone(),
            stage_name,
            tod: TimeOfDay::parse(&settings.state.tod).code().to_owned(),
            skin: settings.state.skin.clone(),
            posture: settings.state.posture.clone(),
            stage_skin: settings.state.skin.clone(),
            main_quest_ready: false,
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
    /// Current chain quest number; `25` means the chain is finished.
    pub chain_no: u32,
    /// Progress on the current chain quest.
    pub step: u32,
    /// Pool index of the active side quest, if any.
    pub side_index: Option<u32>,
    /// Progress on the active side quest (`0` without one).
    pub side_step: u32,
    /// The active side quest is one Ryza made up in chat (`side_step` is `1` once it is done).
    pub has_dynamic_side: bool,
}

impl From<&QuestState> for QuestSnapshot {
    fn from(quests: &QuestState) -> Self {
        Self {
            chain_no: quests.chain_no,
            step: quests.step,
            side_index: quests.side.and_then(|(index, _)| u32::try_from(index).ok()),
            side_step: quests.dynamic_side.as_ref().map_or_else(
                || quests.side.map_or(0, |(_, step)| step),
                |quest| u32::from(quest.complete),
            ),
            has_dynamic_side: quests.dynamic_side.is_some(),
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
    /// This line's recorded voice is still on disk, so it replays as it was.
    pub has_voice: bool,
    /// Marked as a favorite.
    pub favorite: bool,
}

impl HistoryEntrySnapshot {
    /// Snapshot of `entry`, given the digests of the clips on disk.
    fn new(entry: &HistoryEntry, cached: &HashSet<String>) -> Self {
        Self {
            id: entry.id.clone(),
            role: entry.role.clone(),
            text: entry.text.clone(),
            at_ms: entry.at_ms,
            has_voice: !entry.voice_clips.is_empty()
                && entry.voice_clips.iter().all(|clip| cached.contains(clip)),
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
        let cached = VoiceCache::new(tts_cache_dir()).digests();
        Self {
            history: session
                .history
                .iter()
                .map(|entry| HistoryEntrySnapshot::new(entry, &cached))
                .collect(),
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

#[cfg(test)]
mod tests {
    use super::*;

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

        // The session snapshot looks up the runtime's voice cache.
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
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
            stage: "ライザの家".to_owned(),
            area: String::new(),
            field: String::new(),
            stage_id: "stage_01_001_04".to_owned(),
        };
        let snapshot =
            GameSnapshot::from_parts(&game, "stage_01_001_04", Some(&location), "en", false);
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
    fn apple_fills_and_snapshots_fill_all_under_cheat() {
        let mut settings = Settings::default();
        let mut game = GameState {
            stamina: 30, // 2.5 of 5 apples at Lv1 (max 60)
            ..GameState::default()
        };
        let nsfw = NsfwState::default();
        let fills = |settings: &Settings, game: &GameState| {
            (
                GameSnapshot::from_parts(game, "", None, "en", settings.app.cheat).apple_fills,
                ShellSnapshot::from_parts(settings, game, &nsfw, String::new()).apple_fills,
            )
        };
        let half = vec![1.0, 1.0, 0.5, 0.0, 0.0];
        assert_eq!(fills(&settings, &game), (half.clone(), half));

        settings.app.cheat = true;
        game.stamina = 0;
        assert_eq!(fills(&settings, &game), (vec![1.0; 5], vec![1.0; 5]));
    }
}
