//! RPG, navigation and customization ops behind the world, quest, daily,
//! welcome, chara and skin views (`src/views/*.tsx`).
//!
//! The rules are pure functions over a [`SaveSnapshot`] (plus explicit
//! clock/seed inputs) so they are unit-testable without an engine; the
//! [`RyzaRpg`] NSH module runs them through [`transact`], which persists the
//! changed stores atomically before republishing their `Signal<T>`
//! snapshots.
//!
//! Legacy references: `legacy/src/lib/stores/stage-nav.svelte.ts`
//! (`gotoStage`, `sleepHome`), `legacy/src/lib/stores/quests.svelte.ts`
//! (`clear`, `takeNext`), `legacy/src/lib/stores/daily.svelte.ts` (`claim`),
//! `legacy/src/lib/stores/welcome.svelte.ts` (`claimGroup`, `mark`).
//!
//! Intentional deviations (modernized flows, same functional outcome):
//! - Welcome activity counters are actually fed (legacy declared
//!   `markActivity` but never called it): `talk` by finished turns,
//!   `mission_clear` by quest claims, `login_bonus` by daily claims and
//!   `touch` by stage taps. The welcome day is the number of daily claims,
//!   so Step 2/3 open after 3/5 logins.
//! - A finished side quest waits at `need` until claimed instead of
//!   clearing silently, so the quest view can show its claim button.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use base64::prelude::{BASE64_STANDARD, Engine as _};
use nsh_core::prelude::*;
use serde::Deserialize;
use shared::{AssetStore, HOME_STAGE, TimeOfDay};
use thiserror::Error;

use crate::SaveSnapshot;
use crate::audio::mixer::{VoiceSink, mixer_control};
use crate::audio::scene::sfx_asset_path;
use crate::nsh_exports::{ensure_initialized, localize_canonical, now_ms, snapshot_all, transact};
use crate::state::config::Settings;
use crate::state::game::{BagOwner, GameState, item_def};
use crate::state::memory::{CardLayer, MemoryCard};
use crate::state::misc::{
    DailyKind, DailyReward, DailyState, WELCOME_GROUP_EXP, WELCOME_GROUP_MONEY, WELCOME_GROUPS,
    WELCOME_STEP_IDS, WelcomeGroup, WelcomeState,
};
use crate::state::quests::{
    POOL, QuestDef, QuestRule, SIDE_REWARD, pool_def, reward_for, ship_gate_step,
};
use crate::state::world::WorldData;
use crate::talk::{interrupt_speech, world_data};
use crate::tts::voicebank::{VoiceBank, load_clip as load_voice_clip, voice_locale};

/// Stamina one trip on the world map costs (free, matching the APK and legacy).
pub const TRAVEL_COST: u32 = 0;
/// Welcome activity counter fed by stage taps.
pub const TOUCH_ACTIVITY: &str = "touch";

/// Why an RPG op was refused. The `Display` text is a stable code TSX maps
/// to a localized toast.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RpgError {
    /// The stage id is not in the world index.
    #[error("unknown-stage")]
    UnknownStage,
    /// Already standing on the requested stage.
    #[error("same-stage")]
    SameStage,
    /// The destination area needs the ship (Quest #8).
    #[error("locked")]
    Locked,
    /// Not enough stamina for the action.
    #[error("no-stamina")]
    NoStamina,
    /// Not enough gold for the action.
    #[error("no-money")]
    NoMoney,
    /// The quest (or welcome group) is not finished yet.
    #[error("not-ready")]
    NotReady,
    /// No quest of that kind is active.
    #[error("no-quest")]
    NoQuest,
    /// Today's reward (or that group) was already claimed.
    #[error("already-claimed")]
    AlreadyClaimed,
    /// The welcome group id is unknown.
    #[error("unknown-group")]
    UnknownGroup,
    /// The welcome group has not opened yet.
    #[error("group-locked")]
    GroupLocked,
    /// The alternate texture is not opted in.
    #[error("nsfw-disabled")]
    NsfwDisabled,
    /// The posture id is not one the stage knows.
    #[error("invalid-posture")]
    InvalidPosture,
    /// The conversation mode id is not one of [`MODES`].
    #[error("invalid-mode")]
    InvalidMode,
    /// The output style id is not one of [`STYLES`].
    #[error("invalid-style")]
    InvalidStyle,
    /// Onboarding needs a non-empty player name.
    #[error("empty-name")]
    EmptyName,
}

impl From<RpgError> for String {
    fn from(error: RpgError) -> Self {
        error.to_string()
    }
}

// --- Clock ---------------------------------------------------------------------

const DAY_MS: i64 = 86_400_000;

/// `(year, month, day)` of a day number counted from 1970-01-01
/// (Howard Hinnant's `civil_from_days`).
#[must_use]
pub fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        i32::try_from(year).unwrap_or(i32::MAX),
        u32::try_from(month).unwrap_or(1),
        u32::try_from(day).unwrap_or(1),
    )
}

/// Local day number of `now_ms` for a JS `Date#getTimezoneOffset()` value
/// (`UTC - local`, minutes).
#[must_use]
pub fn local_day(now_ms: i64, tz_offset_min: i32) -> i64 {
    (now_ms - i64::from(tz_offset_min) * 60_000).div_euclid(DAY_MS)
}

/// Unpadded `YYYY-M-D` daily-login key of a day number.
#[must_use]
pub fn daily_key(day: i64) -> String {
    let (year, month, day) = civil_from_days(day);
    crate::state::misc::format_date(year, month, day)
}

/// Zero-padded `YYYY-MM-DD` of a day number (long-term memory dates).
#[must_use]
pub fn iso_date(day: i64) -> String {
    let (year, month, day) = civil_from_days(day);
    format!("{year:04}-{month:02}-{day:02}")
}

// --- Snapshot types ------------------------------------------------------------

/// An NPC present on a stage today.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct GuestInfo {
    /// NPC id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Flavor note (may be empty).
    pub note: String,
    /// Ryza has met this NPC.
    pub met: bool,
}

/// One stage of the world map.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct StageInfo {
    /// Stage id (`stage_01_001_04`).
    pub id: String,
    /// Localized display name.
    pub name: String,
    /// Ryza stands here now.
    pub current: bool,
    /// Calibrated or fallback horizontal offset around the parent field (scaled by `0.08`).
    pub offset_x: f64,
    /// Calibrated or fallback vertical offset around the parent field (scaled by `0.08`).
    pub offset_y: f64,
    /// Today's guests, sorted by name.
    pub guests: Vec<GuestInfo>,
}

/// One field of an area.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct FieldInfo {
    /// Field id.
    pub id: String,
    /// Localized display name.
    pub name: String,
    /// Normalized map X coordinate (`0.0..=1.0`).
    pub map_x: f64,
    /// Normalized map Y coordinate (`0.0..=1.0`).
    pub map_y: f64,
    /// Focus zoom level when inspecting this field.
    pub focus_zoom: f64,
    /// Deduplicated today's guests across this field's stages, sorted by name.
    pub guests: Vec<GuestInfo>,
    /// Its stages in index order.
    pub stages: Vec<StageInfo>,
}

/// One world area.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct AreaInfo {
    /// Area id (`area_01`..`area_05`).
    pub id: String,
    /// Localized display name.
    pub name: String,
    /// Needs the ship (Quest #8) and it has not sailed yet.
    pub locked: bool,
    /// Contains the current stage.
    pub current: bool,
    /// Number of stages in the area.
    pub stage_count: u32,
    /// Deduplicated today's guests across this area's fields, sorted by name.
    pub guests: Vec<GuestInfo>,
    /// Its fields in index order.
    pub fields: Vec<FieldInfo>,
}

/// The world map as the world views show it.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct WorldMapInfo {
    /// The world index is on disk (`false` without `.assets/`: empty map).
    pub available: bool,
    /// Areas in index order.
    pub areas: Vec<AreaInfo>,
    /// Current stage id.
    pub current_stage: String,
    /// Area id of the current stage (empty when unknown).
    pub current_area: String,
    /// Has sailed off Kurken Island.
    pub sailed: bool,
    /// Hint a locked area shows: `1` before the ship quests, `2` while building it, `3` ready to sail, `0` once unlocked.
    pub ship_gate_step: u32,
    /// In-game day the guest placement is for.
    pub day: u32,
    /// Stamina one trip costs (`0` under cheat).
    pub travel_cost: u32,
    /// Home stage id (where sleeping moves Ryza).
    pub home_stage: String,
}

/// What a trip did.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct TravelResult {
    /// Destination stage id.
    pub stage_id: String,
    /// Localized destination name.
    pub stage_name: String,
    /// Names of the NPCs met for the first time there.
    pub met: Vec<String>,
    /// An `explore` side quest reached its goal on this trip (main quests: `ShellSnapshot.mainQuestReady`).
    pub quest_ready: bool,
}

/// What sleeping at home did.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct SleepResult {
    /// The new in-game day.
    pub day: u32,
    /// Stamina after the refill.
    pub stamina: u32,
}

/// One quest card.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct QuestInfo {
    /// `main` or `side`.
    pub kind: String,
    /// Chain number (`1..=24`) for main quests; pool index + 1 for side quests (`0` for one Ryza made up).
    pub no: u32,
    /// Activity type (`talk`, `explore`, `gather`, `craft`, `battle`, `shop`, `build`, `sail`).
    pub quest_type: String,
    /// Localized title.
    pub title: String,
    /// Localized description.
    pub desc: String,
    /// Localized goal text.
    pub goal: String,
    /// What stands in the way (empty for most quests).
    pub obstacle: String,
    /// Gold paid on claim (`0` for most quests).
    pub gold_cost: u32,
    /// Progress.
    pub step: u32,
    /// Required progress.
    pub need: u32,
    /// Stamina cost of attempting it.
    pub cost: u32,
    /// Exp granted on claim.
    pub reward_exp: u32,
    /// Gold granted on claim.
    pub reward_money: u32,
    /// The claim button is live (goal reached; for a quest that costs gold, the price is affordable).
    pub ready: bool,
}

/// The quest board.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct QuestBoard {
    /// Current main quest; absent once the chain is finished.
    pub main: Option<QuestInfo>,
    /// Active side quest, if any.
    pub side: Option<QuestInfo>,
    /// The main chain (1-24) is finished.
    pub chain_complete: bool,
    /// Has sailed off Kurken Island.
    pub sailed: bool,
}

/// What a quest claim granted.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct QuestClaim {
    /// Localized title of the cleared quest.
    pub title: String,
    /// Exp granted.
    pub exp: u32,
    /// Gold granted.
    pub money: u32,
    /// This claim set sail (Quest #8): the world map opened.
    pub sailed: bool,
}

/// One cell of the 7-day login calendar.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct DailyDayInfo {
    /// 1-based day.
    pub day: u32,
    /// Reward kind (`stamina`, `money`, `item`, `exp`, `big`, `chest`).
    pub kind: String,
    /// Gold or exp amount, when the kind has one.
    pub amount: Option<u32>,
    /// Bonus exp (the Day 5 big reward).
    pub exp: Option<u32>,
    /// Localized item name (empty without an item).
    pub item_name: String,
    /// Item count (`0` without an item).
    pub item_count: u32,
    /// Claimed this streak.
    pub claimed: bool,
    /// The cell today's claim pays (claimed or not).
    pub today: bool,
}

/// The daily-login calendar.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct DailyBoard {
    /// The seven reward cells.
    pub days: Vec<DailyDayInfo>,
    /// Consecutive-day streak (after a broken streak resets).
    pub streak: u32,
    /// Today's reward is unclaimed.
    pub available: bool,
}

/// What a daily claim granted.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct DailyClaim {
    /// 1-based calendar day paid.
    pub day: u32,
    /// Reward kind.
    pub kind: String,
    /// Gold granted.
    pub money: u32,
    /// Exp granted.
    pub exp: u32,
    /// Stamina was fully refilled.
    pub refilled: bool,
    /// Localized item name (empty without an item).
    pub item_name: String,
    /// Items granted (`0` when none, or the bag was full).
    pub item_count: u32,
    /// The new streak.
    pub streak: u32,
}

/// One welcome mission row.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct WelcomeMissionInfo {
    /// Mission id.
    pub id: String,
    /// Activity counter key (`mission_clear`, `touch`, `talk`, `login_bonus`).
    pub activity: String,
    /// Required count.
    pub need: u32,
    /// Current count (capped at `need`).
    pub progress: u32,
}

/// One welcome mission group (Step 1/2/3).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct WelcomeGroupInfo {
    /// Group id.
    pub id: String,
    /// 1-based step number.
    pub step: u32,
    /// Welcome day the group opens on.
    pub day: u32,
    /// Opened.
    pub open: bool,
    /// Every mission is done.
    pub done: bool,
    /// Its reward was claimed.
    pub claimed: bool,
    /// Missions in order.
    pub missions: Vec<WelcomeMissionInfo>,
}

/// One welcome milestone.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct MilestoneInfo {
    /// Step id (`talk`, `map`, `alarm`, `skin`, `quest`).
    pub id: String,
    /// Reached.
    pub done: bool,
}

/// The welcome-mission board.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct WelcomeBoard {
    /// Welcome day (number of daily claims).
    pub day: u32,
    /// Mission groups.
    pub groups: Vec<WelcomeGroupInfo>,
    /// Milestone checklist.
    pub milestones: Vec<MilestoneInfo>,
    /// Gold a group pays.
    pub reward_money: u32,
    /// Exp a group pays.
    pub reward_exp: u32,
}

/// What a welcome claim granted.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct WelcomeClaim {
    /// Gold granted.
    pub money: u32,
    /// Exp granted.
    pub exp: u32,
}

/// One built-in outfit.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct SkinInfo {
    /// Outfit id (posture suffix stripped), the value `RyzaCore.setSkin` takes.
    pub id: String,
    /// Postures it ships rigs for (`posture_standing`, `posture_sitting`).
    pub postures: Vec<String>,
    /// Ships an alternate (`nsfw`) texture.
    pub has_nsfw: bool,
    /// Has a Spine rig (outfits without one are preview-only).
    pub has_spine: bool,
}

// --- World ---------------------------------------------------------------------

fn stage_display(world: &WorldData, stage_id: &str, localize: &dyn Fn(&str) -> String) -> String {
    world
        .find(stage_id)
        .map_or_else(|| stage_id.to_owned(), |location| localize(&location.stage))
}

fn field_map_pos(field_id: &str, index: usize, total: usize) -> (f64, f64, f64) {
    let known = match field_id {
        "field_01_001" => Some((0.73, 0.9, 2.35)),
        "field_01_002" => Some((0.854, 0.647, 2.55)),
        "field_01_003" => Some((0.657, 0.508, 2.15)),
        "field_01_004" => Some((0.524, 0.654, 2.35)),
        "field_01_005" => Some((0.4, 0.746, 2.15)),
        "field_01_006" => Some((0.87, 0.41, 2.35)),
        "field_01_007" => Some((0.88, 0.12, 2.15)),
        "field_01_008" => Some((0.645, 0.117, 2.15)),
        "field_01_009" => Some((0.445, 0.328, 2.15)),
        "field_01_010" => Some((0.418, 0.133, 2.15)),
        "field_01_011" => Some((0.296, 0.431, 2.15)),
        "field_01_012" => Some((0.24, 0.18, 2.15)),
        "field_01_013" => Some((0.193, 0.694, 2.15)),
        "field_01_014" => Some((0.089, 0.785, 2.15)),
        "field_01_015" => Some((0.5, 0.5, 2.15)),
        "field_02_001" => Some((0.317, 0.24, 2.15)),
        "field_02_002" => Some((0.541, 0.222, 2.15)),
        "field_02_003" => Some((0.283, 0.648, 2.15)),
        "field_02_004" => Some((0.881, 0.365, 2.15)),
        "field_02_005" => Some((0.679, 0.66, 2.15)),
        "field_03_001" => Some((0.573, 0.792, 2.15)),
        "field_03_002" => Some((0.621, 0.317, 2.15)),
        "field_03_003" => Some((0.805, 0.784, 2.15)),
        "field_03_004" => Some((0.251, 0.645, 2.15)),
        "field_03_005" => Some((0.235, 0.246, 2.15)),
        "field_04_001" => Some((0.473, 0.519, 2.15)),
        "field_04_002" => Some((0.588, 0.867, 2.15)),
        "field_04_003" => Some((0.585, 0.258, 2.15)),
        "field_05_001" => Some((0.483, 0.562, 2.15)),
        "field_05_002" => Some((0.124, 0.644, 2.15)),
        "field_05_003" => Some((0.751, 0.511, 2.15)),
        "field_05_004" => Some((0.133, 0.846, 2.15)),
        "field_05_005" => Some((0.36, 0.3, 2.15)),
        "field_05_006" => Some((0.6, 0.72, 2.15)),
        "field_05_007" => Some((0.82, 0.3, 2.15)),
        "field_05_008" => Some((0.3, 0.86, 2.15)),
        "field_05_009" => Some((0.66, 0.14, 2.15)),
        "field_05_010" => Some((0.18, 0.44, 2.15)),
        _ => None,
    };
    if let Some(pos) = known {
        return pos;
    }
    let idx = f64::from(u32::try_from(index).unwrap_or(0));
    let denom = f64::from(u32::try_from(total.max(1)).unwrap_or(1));
    let ang = (idx / denom) * std::f64::consts::TAU;
    let x = (0.5 + ang.cos() * 0.16).clamp(0.15, 0.85);
    let y = (0.5 + ang.sin() * 0.16).clamp(0.15, 0.85);
    (x, y, 2.15)
}

fn stage_map_offset(stage_id: &str, index: usize, total: usize) -> (f64, f64) {
    let known = match stage_id {
        "stage_01_001_01" => Some((-0.24, 0.06)),
        "stage_01_001_02" => Some((-0.08, -0.83)),
        "stage_01_001_04" => Some((-0.84, -0.25)),
        "stage_01_001_05" => Some((-0.84, 0.73)),
        "stage_01_001_06" => Some((0.09, 0.73)),
        "stage_01_001_08" => Some((0.34, -0.15)),
        "stage_01_001_09" => Some((0.42, -0.52)),
        "stage_01_001_10" => Some((-0.3, 0.55)),
        "stage_01_002_01" => Some((-0.25, 0.83)),
        "stage_01_002_02" => Some((-1.29, 0.33)),
        "stage_01_002_03" => Some((0.3, -0.4)),
        "stage_01_002_04" => Some((-0.6, -0.35)),
        _ => None,
    };
    if let Some(offset) = known {
        return offset;
    }
    let idx = f64::from(u32::try_from(index).unwrap_or(0));
    let denom = f64::from(u32::try_from(total.max(1)).unwrap_or(1));
    let r = if total <= 1 { 0.05 } else { 0.065 };
    let ang = (idx / denom) * std::f64::consts::TAU;
    (ang.cos() * r / 0.08, ang.sin() * r / 0.08)
}

fn is_safe_asset_id(id: &str) -> bool {
    !id.is_empty()
        && !id.contains("..")
        && !id.contains('/')
        && !id.contains('\\')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Asset-relative path for a character's portrait icon under `images/chara_icons/`.
pub(crate) fn chara_icon_rel(npc_id: &str) -> Option<String> {
    let trimmed = npc_id.trim();
    if !is_safe_asset_id(trimmed) {
        return None;
    }
    let stripped = trimmed.strip_prefix("npc_").unwrap_or(trimmed);
    let key = match stripped {
        "empel" => "ampel",
        "klaudia" => "claudia",
        "patricia" => "patrizia",
        other => other,
    };
    Some(format!("images/chara_icons/{key}.png"))
}

/// Asset-relative path for an area thumbnail (`area_thumbs` for `area_01..=03`, full plate fallback otherwise).
pub(crate) fn area_thumb_rel(area_id: &str) -> Option<String> {
    let trimmed = area_id.trim();
    if !is_safe_asset_id(trimmed) {
        return None;
    }
    if matches!(trimmed, "area_01" | "area_02" | "area_03") {
        Some(format!("world_map/area_thumbs/{trimmed}.jpg"))
    } else {
        Some(format!("world_map/areas/{trimmed}.jpg"))
    }
}

fn dedup_sorted_guests(iter: impl IntoIterator<Item = GuestInfo>) -> Vec<GuestInfo> {
    let mut by_id: BTreeMap<String, GuestInfo> = BTreeMap::new();
    for guest in iter {
        by_id.entry(guest.id.clone()).or_insert(guest);
    }
    let mut out: Vec<GuestInfo> = by_id.into_values().collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// The world map for `stores` (guests placed for the current day and time of day).
#[must_use]
pub fn world_map(
    world: Option<&WorldData>,
    stores: &SaveSnapshot,
    localize: &dyn Fn(&str) -> String,
) -> WorldMapInfo {
    let settings = &stores.settings;
    let game = &stores.game;
    let mut info = WorldMapInfo {
        available: world.is_some(),
        current_stage: settings.state.stage.clone(),
        sailed: game.sailed,
        ship_gate_step: ship_gate_step(&stores.quests, game, settings.app.cheat),
        day: settings.state.day,
        travel_cost: TRAVEL_COST,
        home_stage: HOME_STAGE.to_owned(),
        ..WorldMapInfo::default()
    };
    let Some(world) = world else {
        return info;
    };
    info.current_area = world.area_of(&settings.state.stage).unwrap_or_default();
    let placement = world.placement(settings.state.day, TimeOfDay::parse(&settings.state.tod));
    let mut guests_by_stage: BTreeMap<&str, Vec<GuestInfo>> = BTreeMap::new();
    for (npc_id, stage_id) in &placement {
        guests_by_stage
            .entry(stage_id.as_str())
            .or_default()
            .push(GuestInfo {
                id: npc_id.clone(),
                name: world.npc_name(npc_id),
                note: String::new(),
                met: game.met_charas.iter().any(|met| met == npc_id),
            });
    }
    for guests in guests_by_stage.values_mut() {
        guests.sort_by(|a, b| a.name.cmp(&b.name));
    }
    info.areas = world
        .areas()
        .iter()
        .map(|area| {
            let field_total = area.fields.len();
            let fields: Vec<FieldInfo> = area
                .fields
                .iter()
                .enumerate()
                .map(|(f_idx, field)| {
                    let (map_x, map_y, focus_zoom) = field_map_pos(&field.id, f_idx, field_total);
                    let stage_total = field.stages.len();
                    let stages: Vec<StageInfo> = field
                        .stages
                        .iter()
                        .enumerate()
                        .map(|(s_idx, stage)| {
                            let (offset_x, offset_y) =
                                stage_map_offset(&stage.id, s_idx, stage_total);
                            StageInfo {
                                id: stage.id.clone(),
                                name: localize(&stage.name),
                                current: stage.id == settings.state.stage,
                                offset_x,
                                offset_y,
                                guests: guests_by_stage
                                    .get(stage.id.as_str())
                                    .cloned()
                                    .unwrap_or_default(),
                            }
                        })
                        .collect();
                    let field_guests =
                        dedup_sorted_guests(stages.iter().flat_map(|s| s.guests.iter().cloned()));
                    FieldInfo {
                        id: field.id.clone(),
                        name: localize(&field.name),
                        map_x,
                        map_y,
                        focus_zoom,
                        guests: field_guests,
                        stages,
                    }
                })
                .collect();
            let area_guests =
                dedup_sorted_guests(fields.iter().flat_map(|f| f.guests.iter().cloned()));
            AreaInfo {
                id: area.id.clone(),
                name: localize(&area.name),
                locked: world.locked(&area.id, game.sailed || settings.app.cheat),
                current: area.id == info.current_area,
                stage_count: count_u32(fields.iter().map(|field| field.stages.len()).sum()),
                guests: area_guests,
                fields,
            }
        })
        .collect();
    info
}

/// Meets whoever is at the current stage now, with a diary line for new faces;
/// call after the stage, day or time of day changed. Returns the new names.
pub(crate) fn meet_guests(
    settings: &Settings,
    game: &mut GameState,
    world: Option<&WorldData>,
    at_ms: i64,
) -> Vec<String> {
    let Some(world) = world else {
        return Vec::new();
    };
    let state = &settings.state;
    let guests: Vec<(String, String)> = world
        .npcs_at(&state.stage, state.day, TimeOfDay::parse(&state.tod))
        .into_iter()
        .map(|npc| (npc.id, npc.name))
        .collect();
    let met = game.meet_charas(&guests);
    if !met.is_empty() {
        // Same diary line as legacy `gotoStage`.
        game.remember(&format!("{} と出会った。", met.join("、")), at_ms);
    }
    met
}

/// Travels to `stage_id`: validates it against the world index (any
/// non-empty id passes without one), checks the Quest #8 sailing gate,
/// moves the scene for free, meets today's guests there, advances `explore`
/// quests and marks the welcome `map` milestone.
///
/// # Errors
///
/// [`RpgError::UnknownStage`], [`RpgError::SameStage`] or [`RpgError::Locked`];
/// `stores` is then unchanged.
pub fn travel(
    stores: &mut SaveSnapshot,
    world: Option<&WorldData>,
    stage_id: &str,
    at_ms: i64,
    localize: &dyn Fn(&str) -> String,
) -> Result<TravelResult, RpgError> {
    let stage_id = stage_id.trim();
    if stage_id.is_empty() {
        return Err(RpgError::UnknownStage);
    }
    if let Some(world) = world {
        let area = world.area_of(stage_id).ok_or(RpgError::UnknownStage)?;
        if world.locked(&area, stores.game.sailed || stores.settings.app.cheat) {
            return Err(RpgError::Locked);
        }
    }
    if stores.settings.state.stage == stage_id {
        return Err(RpgError::SameStage);
    }
    stage_id.clone_into(&mut stores.settings.state.stage);
    let stage_name = world.map_or_else(
        || stage_id.to_owned(),
        |world| stage_display(world, stage_id, localize),
    );
    let met = meet_guests(&stores.settings, &mut stores.game, world, at_ms);
    stores.quests.progress_event("explore");
    let quest_ready = stores.quests.progress_side("explore");
    stores.welcome.mark_milestone("map");
    Ok(TravelResult {
        stage_id: stage_id.to_owned(),
        stage_name,
        met,
        quest_ready,
    })
}

/// Sleeps at home: moves to [`HOME_STAGE`], refills stamina, starts the
/// next day in the morning (re-anchoring the flow clock), writes a diary
/// line, and, with working memory on, a session note so Ryza remembers the
/// night.
pub fn sleep_home(stores: &mut SaveSnapshot, at_ms: i64) -> SleepResult {
    HOME_STAGE.clone_into(&mut stores.settings.state.stage);
    stores.game.refill();
    let state = &mut stores.settings.state;
    state.day = state.day.saturating_add(1);
    state.set_time_of_day(TimeOfDay::Mor, at_ms);
    let day = state.day;
    stores.game.remember("家に帰ってぐっすり眠った。", at_ms);
    if stores.settings.memory.enabled {
        let seq = stores.memory.sessions.len() + stores.memory.summaries.len();
        stores.memory.sessions.push(MemoryCard {
            id: format!("m{at_ms}-{seq}"),
            layer: CardLayer::Session,
            text: format!("Slept at home together; day {day} began in the morning."),
            at_ms,
            n: 0,
        });
    }
    SleepResult {
        day,
        stamina: stores.game.stamina,
    }
}

// --- Quests --------------------------------------------------------------------

fn quest_info(
    kind: &str,
    no: u32,
    def: &QuestDef,
    step: u32,
    reward: (u32, u32),
    ready: bool,
    localize: &dyn Fn(&str) -> String,
) -> QuestInfo {
    QuestInfo {
        kind: kind.to_owned(),
        no,
        quest_type: def.quest_type.to_owned(),
        title: localize(def.title),
        desc: localize(def.desc),
        goal: localize(def.goal),
        obstacle: String::new(),
        gold_cost: u32::try_from(def.gold_cost()).unwrap_or(0),
        step,
        need: def.need,
        cost: def.cost,
        reward_exp: reward.0,
        reward_money: reward.1,
        ready,
    }
}

/// The quest board for `stores`.
#[must_use]
pub fn quest_board(stores: &SaveSnapshot, localize: &dyn Fn(&str) -> String) -> QuestBoard {
    let quests = &stores.quests;
    let cheat = stores.settings.app.cheat;
    let main = quests.current_def().map(|def| {
        let reward = reward_for(def.no);
        quest_info(
            "main",
            def.no,
            def,
            quests.step,
            (reward.exp, reward.money),
            quests.main_ready(&stores.game, cheat),
            localize,
        )
    });
    let dynamic = quests.dynamic_side.as_ref().map(|quest| QuestInfo {
        kind: "side".to_owned(),
        quest_type: quest.quest_type.clone(),
        title: quest.title.clone(),
        goal: quest.goal.clone(),
        obstacle: quest.obstacle.clone(),
        step: u32::from(quest.complete),
        need: 1,
        cost: quest.cost,
        reward_exp: SIDE_REWARD.exp,
        reward_money: SIDE_REWARD.money,
        ready: quest.complete,
        ..QuestInfo::default()
    });
    let pool = quests.side.and_then(|(index, step)| {
        pool_def(index).map(|def| {
            quest_info(
                "side",
                count_u32(index + 1),
                def,
                step,
                (SIDE_REWARD.exp, SIDE_REWARD.money),
                step >= def.need,
                localize,
            )
        })
    });
    QuestBoard {
        main,
        side: dynamic.or(pool),
        chain_complete: quests.chain_complete(),
        sailed: stores.game.sailed,
    }
}

fn bump_activity(game: &mut GameState, activity: &str) -> u32 {
    let count = game
        .welcome_activity
        .entry(activity.to_owned())
        .or_insert(0);
    *count = count.saturating_add(1);
    *count
}

fn grant(game: &mut GameState, exp: u32, money: u32, cheat: bool, at_ms: i64) {
    game.add_exp(i64::from(exp), at_ms);
    game.add_money(i64::from(money), cheat);
}

/// Claims the current main quest: pays its gold cost (waived under cheat),
/// grants its reward, sets sail on Quest #8, advances the chain, marks the
/// welcome `quest` milestone and counts a `mission_clear`.
///
/// # Errors
///
/// [`RpgError::NoQuest`] after the chain, [`RpgError::NoMoney`] when the
/// quest's gold cost is unaffordable, [`RpgError::NotReady`] before the goal;
/// `stores` is then unchanged.
pub fn claim_main(
    stores: &mut SaveSnapshot,
    at_ms: i64,
    localize: &dyn Fn(&str) -> String,
) -> Result<QuestClaim, RpgError> {
    let def = stores.quests.current_def().ok_or(RpgError::NoQuest)?;
    let cheat = stores.settings.app.cheat;
    let sail = matches!(def.rule, QuestRule::EarnAndSail { .. });
    let cost = def.gold_cost();
    if !stores.quests.main_ready(&stores.game, cheat) {
        return Err(if cost > 0 {
            RpgError::NoMoney
        } else {
            RpgError::NotReady
        });
    }
    if cost > 0 {
        stores.game.add_money(-cost, cheat);
        stores.quests.step = def.need;
    }
    if matches!(def.rule, QuestRule::PayGold { .. }) {
        stores.quests.milestones.quest20_paid = true;
    }
    let reward = stores.quests.clear_chain().ok_or(RpgError::NotReady)?;
    grant(&mut stores.game, reward.exp, reward.money, cheat, at_ms);
    let newly_sailed = sail && !stores.game.sailed;
    if sail {
        stores.game.sailed = true;
    }
    let title = localize(def.title);
    stores
        .game
        .remember(&format!("クエスト「{}」クリア", def.title), at_ms);
    stores.welcome.mark_milestone("quest");
    bump_activity(&mut stores.game, "mission_clear");
    Ok(QuestClaim {
        title,
        exp: reward.exp,
        money: reward.money,
        sailed: newly_sailed,
    })
}

/// Claims the finished side quest, grants [`SIDE_REWARD`], starts the next
/// pool quest from `side_seed` (the slot stays empty once the main chain is
/// complete), and counts a `mission_clear`.
///
/// # Errors
///
/// [`RpgError::NoQuest`] without a side quest, [`RpgError::NotReady`]
/// before its goal; `stores` is then unchanged.
pub fn claim_side(
    stores: &mut SaveSnapshot,
    side_seed: u64,
    at_ms: i64,
    localize: &dyn Fn(&str) -> String,
) -> Result<QuestClaim, RpgError> {
    let index = stores.quests.side.map(|(index, _)| index);
    let (canonical, title) = if let Some(quest) = &stores.quests.dynamic_side {
        (quest.title.clone(), quest.title.clone())
    } else {
        let def = index.and_then(pool_def).ok_or(RpgError::NoQuest)?;
        (def.title.to_owned(), localize(def.title))
    };
    let next = pick_side(side_seed, index);
    let reward = stores.quests.clear_side(next).ok_or(RpgError::NotReady)?;
    let cheat = stores.settings.app.cheat;
    grant(&mut stores.game, reward.exp, reward.money, cheat, at_ms);
    stores
        .game
        .remember(&format!("クエスト「{canonical}」クリア"), at_ms);
    bump_activity(&mut stores.game, "mission_clear");
    Ok(QuestClaim {
        title,
        exp: reward.exp,
        money: reward.money,
        sailed: false,
    })
}

/// Pool index for `seed`, never `avoid` (when the pool has another quest).
#[must_use]
pub fn pick_side(seed: u64, avoid: Option<usize>) -> usize {
    let len = POOL.len();
    let mut index = usize::try_from(seed % len as u64).unwrap_or(0);
    if Some(index) == avoid && len > 1 {
        index = (index + 1) % len;
    }
    index
}

/// Replaces the active side quest (or starts one) with a different pool
/// quest picked from `seed`; progress restarts. Returns the pool index.
pub fn reroll_side(stores: &mut SaveSnapshot, seed: u64) -> usize {
    let current = stores.quests.side.map(|(index, _)| index);
    let next = pick_side(seed, current);
    stores.quests.start_side(next);
    next
}

// --- Daily -----------------------------------------------------------------------

fn daily_kind(kind: DailyKind) -> &'static str {
    match kind {
        DailyKind::Stamina => "stamina",
        DailyKind::Money => "money",
        DailyKind::Item => "item",
        DailyKind::Exp => "exp",
        DailyKind::Big => "big",
        DailyKind::Chest => "chest",
    }
}

fn item_name(id: Option<&str>, localize: &dyn Fn(&str) -> String) -> String {
    id.map_or_else(String::new, |id| {
        item_def(id).map_or_else(|| id.to_owned(), |def| localize(def.name))
    })
}

/// The login calendar for the local day `today` (a broken streak shows reset).
#[must_use]
pub fn daily_board(
    daily: &DailyState,
    today: i64,
    localize: &dyn Fn(&str) -> String,
) -> DailyBoard {
    let mut view = daily.clone();
    view.normalize(&daily_key(today), &daily_key(today - 1));
    let available = view.available_on(&daily_key(today));
    // The cell today's claim pays, or the one it paid.
    let today_index = if available {
        (view.streak as usize).min(6)
    } else {
        (view.streak.saturating_sub(1) as usize).min(6)
    };
    let days = crate::state::misc::DAILY_REWARDS
        .iter()
        .enumerate()
        .map(|(index, reward)| DailyDayInfo {
            day: reward.day,
            kind: daily_kind(reward.kind).to_owned(),
            amount: reward.amount,
            exp: reward.exp,
            item_name: item_name(reward.item, localize),
            item_count: if reward.item.is_some() {
                reward.item_count
            } else {
                0
            },
            claimed: view
                .claimed_days
                .iter()
                .any(|claimed| usize::from(*claimed) == index),
            today: index == today_index,
        })
        .collect();
    DailyBoard {
        days,
        streak: view.streak,
        available,
    }
}

fn pay_daily(
    game: &mut GameState,
    reward: &DailyReward,
    cheat: bool,
    at_ms: i64,
) -> (u32, u32, bool, u32) {
    let mut money = 0;
    let mut exp = 0;
    let mut refilled = false;
    let mut items = 0;
    let mut give_item = |game: &mut GameState| {
        if let Some(item) = reward.item
            && game.add_item(BagOwner::You, item, reward.item_count)
        {
            items = reward.item_count;
        }
    };
    match reward.kind {
        DailyKind::Stamina => {
            game.refill();
            refilled = true;
        }
        DailyKind::Money => money = reward.amount.unwrap_or(0),
        DailyKind::Exp => exp = reward.amount.unwrap_or(0),
        DailyKind::Item => give_item(game),
        DailyKind::Big => {
            money = reward.amount.unwrap_or(0);
            exp = reward.exp.unwrap_or(0);
            refilled = true;
        }
        DailyKind::Chest => {
            money = reward.amount.unwrap_or(0);
            give_item(game);
        }
    }
    grant(game, exp, money, cheat, at_ms);
    if refilled {
        // After exp so a level-up's higher max is filled too.
        game.refill();
    }
    (money, exp, refilled, items)
}

/// Claims the login reward for local day `today`: resets a broken streak,
/// pays the streak's cell, counts a `login_bonus` and opens welcome days.
///
/// # Errors
///
/// [`RpgError::AlreadyClaimed`] when today's reward was claimed; `stores`
/// is then unchanged.
pub fn claim_daily(
    stores: &mut SaveSnapshot,
    today: i64,
    at_ms: i64,
    localize: &dyn Fn(&str) -> String,
) -> Result<DailyClaim, RpgError> {
    let key = daily_key(today);
    if !stores.daily.available_on(&key) {
        return Err(RpgError::AlreadyClaimed);
    }
    stores.daily.normalize(&key, &daily_key(today - 1));
    let (reward, day) = stores
        .daily
        .claim_on(&key)
        .ok_or(RpgError::AlreadyClaimed)?;
    let cheat = stores.settings.app.cheat;
    let (money, exp, refilled, item_count) = pay_daily(&mut stores.game, reward, cheat, at_ms);
    let streak = stores.daily.streak;
    stores.game.remember(
        &format!("連続ログイン {streak} 日目：{}", reward.text),
        at_ms,
    );
    let logins = bump_activity(&mut stores.game, "login_bonus");
    stores.welcome.bump_day(logins);
    Ok(DailyClaim {
        day,
        kind: daily_kind(reward.kind).to_owned(),
        money,
        exp,
        refilled,
        item_name: if item_count > 0 {
            item_name(reward.item, localize)
        } else {
            String::new()
        },
        item_count,
        streak,
    })
}

// --- Welcome ---------------------------------------------------------------------

fn group_step(group: &WelcomeGroup) -> u32 {
    WELCOME_GROUPS
        .iter()
        .position(|candidate| candidate.id == group.id)
        .map_or(1, |index| count_u32(index + 1))
}

/// The welcome board for `stores`.
#[must_use]
pub fn welcome_board(stores: &SaveSnapshot) -> WelcomeBoard {
    let welcome = &stores.welcome;
    let activity = &stores.game.welcome_activity;
    WelcomeBoard {
        day: welcome.day,
        groups: WELCOME_GROUPS
            .iter()
            .map(|group| WelcomeGroupInfo {
                id: group.id.to_owned(),
                step: group_step(group),
                day: group.day,
                open: welcome.is_open(group),
                done: welcome.group_done(group, activity),
                claimed: welcome.group_claimed(group),
                missions: group
                    .missions
                    .iter()
                    .map(|mission| WelcomeMissionInfo {
                        id: mission.id.to_owned(),
                        activity: mission.activity.to_owned(),
                        need: mission.need,
                        progress: activity
                            .get(mission.activity)
                            .copied()
                            .unwrap_or(0)
                            .min(mission.need),
                    })
                    .collect(),
            })
            .collect(),
        milestones: WELCOME_STEP_IDS
            .iter()
            .map(|id| MilestoneInfo {
                id: (*id).to_owned(),
                done: welcome.milestones.get(*id).copied().unwrap_or(false),
            })
            .collect(),
        reward_money: u32::try_from(WELCOME_GROUP_MONEY).unwrap_or(0),
        reward_exp: u32::try_from(WELCOME_GROUP_EXP).unwrap_or(0),
    }
}

/// Claims welcome group `group_id` when open, finished and unclaimed.
///
/// # Errors
///
/// [`RpgError::UnknownGroup`], [`RpgError::GroupLocked`],
/// [`RpgError::AlreadyClaimed`] or [`RpgError::NotReady`]; `stores` is then
/// unchanged.
pub fn claim_welcome(
    stores: &mut SaveSnapshot,
    group_id: &str,
    at_ms: i64,
) -> Result<WelcomeClaim, RpgError> {
    let group = WELCOME_GROUPS
        .iter()
        .find(|group| group.id == group_id)
        .ok_or(RpgError::UnknownGroup)?;
    let welcome: &mut WelcomeState = &mut stores.welcome;
    if !welcome.is_open(group) {
        return Err(RpgError::GroupLocked);
    }
    if welcome.group_claimed(group) {
        return Err(RpgError::AlreadyClaimed);
    }
    let (money, exp) = welcome
        .claim_group(group, &stores.game.welcome_activity)
        .ok_or(RpgError::NotReady)?;
    let cheat = stores.settings.app.cheat;
    let money = u32::try_from(money).unwrap_or(0);
    let exp = u32::try_from(exp).unwrap_or(0);
    grant(&mut stores.game, exp, money, cheat, at_ms);
    stores.game.remember(
        &format!("ウェルカムミッション {} クリア", group.title),
        at_ms,
    );
    Ok(WelcomeClaim { money, exp })
}

// --- Avatar & customization ------------------------------------------------------

/// Postures the stage knows.
pub const POSTURES: [&str; 3] = [
    "posture_standing",
    "posture_sitting",
    "posture_sitting_agura",
];

/// Sets the live alternate texture (only when opted in).
///
/// # Errors
///
/// [`RpgError::NsfwDisabled`] when not opted in.
pub fn set_nsfw_active(stores: &mut SaveSnapshot, active: bool) -> Result<(), RpgError> {
    if !stores.nsfw.enabled {
        return Err(RpgError::NsfwDisabled);
    }
    stores.nsfw.apply(active);
    Ok(())
}

/// Sets the avatar posture.
///
/// # Errors
///
/// [`RpgError::InvalidPosture`] for an id outside [`POSTURES`].
pub fn set_posture(stores: &mut SaveSnapshot, posture: &str) -> Result<(), RpgError> {
    let posture = posture.trim();
    if !POSTURES.contains(&posture) {
        return Err(RpgError::InvalidPosture);
    }
    posture.clone_into(&mut stores.settings.state.posture);
    Ok(())
}

/// Conversation modes the mode sheet offers (`legacy/.../ModeSheet.svelte`).
pub const MODES: [&str; 4] = ["chat", "story", "immersive", "asmr"];
/// Output styles: spoken replies or text only.
pub const STYLES: [&str; 2] = ["voice", "text"];

/// Sets the conversation mode.
///
/// # Errors
///
/// [`RpgError::InvalidMode`] for an id outside [`MODES`].
pub fn set_mode(stores: &mut SaveSnapshot, mode: &str) -> Result<(), RpgError> {
    let mode = mode.trim();
    if !MODES.contains(&mode) {
        return Err(RpgError::InvalidMode);
    }
    mode.clone_into(&mut stores.settings.state.mode);
    Ok(())
}

/// Sets the output style (`voice` or `text`).
///
/// # Errors
///
/// [`RpgError::InvalidStyle`] for an id outside [`STYLES`].
pub fn set_style(stores: &mut SaveSnapshot, style: &str) -> Result<(), RpgError> {
    let style = style.trim();
    if !STYLES.contains(&style) {
        return Err(RpgError::InvalidStyle);
    }
    style.clone_into(&mut stores.settings.state.style);
    Ok(())
}

/// What the onboarding wizard collects.
///
/// Modernized from legacy's nine-question flow (`OnboardingOverlay.svelte`):
/// the name and how Ryza should address the player are required for her
/// prompts; interests are free text. Everything else stays editable in
/// Settings.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct OnboardingInput {
    /// Player display name (required).
    pub name: String,
    /// How Ryza addresses the player; the name when blank.
    pub call_me: String,
    /// Interests and hobbies, free text (may be empty).
    pub interests: String,
}

/// Saves the onboarding answers into the profile and persona and marks the
/// onboarding finished.
///
/// # Errors
///
/// [`RpgError::EmptyName`] when the name is blank.
pub fn complete_onboarding(
    stores: &mut SaveSnapshot,
    input: &OnboardingInput,
) -> Result<(), RpgError> {
    let name = input.name.trim();
    if name.is_empty() {
        return Err(RpgError::EmptyName);
    }
    let call_me = input.call_me.trim();
    name.clone_into(&mut stores.settings.profile.name);
    (if call_me.is_empty() { name } else { call_me })
        .clone_into(&mut stores.settings.chara.call_me);
    input
        .interests
        .trim()
        .clone_into(&mut stores.settings.profile.interest);
    stores.settings.state.onboarding_done = true;
    stores.onboarding.skip();
    Ok(())
}

/// Skips the onboarding without saving answers.
pub fn skip_onboarding(stores: &mut SaveSnapshot) {
    stores.settings.state.onboarding_done = true;
    stores.onboarding.skip();
}

/// One row of `_index/skins.json`.
#[derive(Debug, Clone, Default, Deserialize)]
struct SkinRow {
    id: String,
    #[serde(rename = "hasSpine", default)]
    has_spine: bool,
    #[serde(default)]
    variants: BTreeMap<String, serde_json::Value>,
    /// Preview portrait, relative to the asset root's parent (`assets/images/skins/...png`).
    #[serde(default)]
    preview: Option<String>,
}

fn skin_rows() -> &'static [SkinRow] {
    static ROWS: OnceLock<Vec<SkinRow>> = OnceLock::new();
    ROWS.get_or_init(|| {
        shared::default_asset_store()
            .read("_index/skins.json")
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    })
}

/// Ids of the bundled skin rigs (`crf_skn_002_0001_99`, ...); empty without `.assets/`.
pub(crate) fn skin_rig_ids() -> &'static [String] {
    static IDS: OnceLock<Vec<String>> = OnceLock::new();
    IDS.get_or_init(|| {
        skin_rows()
            .iter()
            .filter(|row| row.has_spine)
            .map(|row| row.id.clone())
            .collect()
    })
}

/// Asset path (under the asset root) of `outfit`'s preview portrait: the first
/// rig row of that outfit (`_01` / `_99` suffix stripped) that lists one.
fn skin_preview_rel(rows: &[SkinRow], outfit: &str) -> Option<String> {
    rows.iter()
        .filter(|row| {
            let base = row
                .id
                .strip_suffix("_99")
                .or_else(|| row.id.strip_suffix("_01"))
                .unwrap_or(&row.id);
            base == outfit
        })
        .find_map(|row| row.preview.as_deref())
        .map(|path| path.strip_prefix("assets/").unwrap_or(path).to_owned())
}

/// Outfits shown without the skin index (legacy `SkinView` fallback list).
const FALLBACK_OUTFITS: [&str; 2] = ["crf_skn_002_0001", "crf_skn_002_0002"];

fn skin_catalog(rows: &[(String, bool, bool)]) -> Vec<SkinInfo> {
    let mut out: Vec<SkinInfo> = Vec::new();
    for (id, has_spine, has_nsfw) in rows {
        let (outfit, posture) = if let Some(outfit) = id.strip_suffix("_99") {
            (outfit, Some(POSTURES[0]))
        } else if let Some(outfit) = id.strip_suffix("_01") {
            (outfit, Some(POSTURES[1]))
        } else {
            (id.as_str(), None)
        };
        let index = out
            .iter()
            .position(|skin| skin.id == outfit)
            .unwrap_or_else(|| {
                out.push(SkinInfo {
                    id: outfit.to_owned(),
                    ..SkinInfo::default()
                });
                out.len() - 1
            });
        let skin = &mut out[index];
        skin.has_spine |= has_spine;
        skin.has_nsfw |= has_nsfw;
        if *has_spine
            && let Some(posture) = posture
            && !skin.postures.iter().any(|known| known == posture)
        {
            skin.postures.push(posture.to_owned());
        }
    }
    for skin in &mut out {
        skin.postures
            .sort_by_key(|posture| POSTURES.iter().position(|p| p == posture));
    }
    out
}

fn builtin_skins() -> Vec<SkinInfo> {
    let rows: Vec<(String, bool, bool)> = skin_rows()
        .iter()
        .map(|row| {
            (
                row.id.clone(),
                row.has_spine,
                row.variants.contains_key("nsfw"),
            )
        })
        .collect();
    if rows.is_empty() {
        return FALLBACK_OUTFITS
            .iter()
            .map(|id| SkinInfo {
                id: (*id).to_owned(),
                postures: vec![POSTURES[0].to_owned()],
                has_nsfw: false,
                has_spine: true,
            })
            .collect();
    }
    skin_catalog(&rows)
}

// --- Celebration audio -------------------------------------------------------------

fn asset_store() -> Arc<dyn AssetStore> {
    shared::default_asset_store()
}

fn voice_bank() -> Option<&'static VoiceBank> {
    static BANK: OnceLock<Option<VoiceBank>> = OnceLock::new();
    BANK.get_or_init(|| VoiceBank::load(asset_store().as_ref()).ok())
        .as_ref()
}

fn play_sfx_clip(name: &str) -> bool {
    crate::audio::note_request(false);
    let Some(path) = sfx_asset_path(name) else {
        return false;
    };
    let store = asset_store();
    if !store.exists(path) {
        return false;
    }
    let Some(control) = mixer_control() else {
        return false;
    };
    match control
        .load_clip(store.as_ref(), path)
        .and_then(|clip| control.play_sfx(clip))
    {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, sfx = name, "sfx playback failed");
            false
        }
    }
}

/// Plays a recorded voice clip on the Voice bus, its loudness envelope driving
/// the mouth.
fn play_recorded_clip(store: &dyn AssetStore, path: &str) -> bool {
    let Some(control) = mixer_control() else {
        return false;
    };
    let clip = load_voice_clip(store, path)
        .map_err(|error| error.to_string())
        .and_then(|recorded| {
            control
                .load_clip_bytes(recorded.audio)
                .map(|clip| clip.with_envelope(recorded.envelope))
                .map_err(|error| error.to_string())
        });
    match clip {
        Ok(clip) => {
            interrupt_speech();
            control.play_voice(clip).is_ok()
        }
        Err(error) => {
            tracing::warn!(%error, %path, "recorded clip failed to load");
            false
        }
    }
}

fn play_tap_voice_clip(overlay: &str) -> bool {
    let settings = global::<crate::state::config::Settings>().with(Clone::clone);
    crate::audio::note_request(true);
    if !settings.app.voice {
        return false;
    }
    let lang = if settings.voice.lang.trim().is_empty() || settings.voice.lang == "auto" {
        settings.app.lang
    } else {
        settings.voice.lang
    };
    let tap_dir = voice_locale(&lang).tap;
    let style = if settings.state.mode == "asmr" {
        "asmr"
    } else {
        "normal"
    };
    let base = overlay
        .trim()
        .strip_suffix("_active")
        .unwrap_or_else(|| overlay.trim());
    let base = if base.is_empty() {
        "motion_touch_A_001"
    } else {
        base
    };
    let store = asset_store();
    let collect = |dir: &str, motion: &str| -> Vec<String> {
        (1..=3)
            .map(|n| format!("audio/tap_voice/{dir}/{style}/{dir}_{style}_{motion}_{n:02}.m4a"))
            .filter(|rel| store.exists(rel))
            .collect()
    };
    let mut candidates = collect(tap_dir, base);
    if candidates.is_empty() && base != "motion_touch_A_001" {
        candidates = collect(tap_dir, "motion_touch_A_001");
    }
    if candidates.is_empty() && tap_dir != "jp" {
        candidates = collect("jp", base);
        if candidates.is_empty() && base != "motion_touch_A_001" {
            candidates = collect("jp", "motion_touch_A_001");
        }
    }
    if candidates.is_empty() {
        return false;
    }
    let pick_idx = usize::try_from(now_ms().unsigned_abs()).unwrap_or(0) % candidates.len();
    play_recorded_clip(store.as_ref(), &candidates[pick_idx])
}

fn play_well_done_clip() -> bool {
    let settings = global::<crate::state::config::Settings>().with(Clone::clone);
    crate::audio::note_request(true);
    if !settings.app.voice {
        return false;
    }
    let lang = if settings.voice.lang.trim().is_empty() || settings.voice.lang == "auto" {
        settings.app.lang
    } else {
        settings.voice.lang
    };
    let Some(path) =
        voice_bank().and_then(|bank| bank.pick("wellDone", "normal", "daytime", &lang))
    else {
        return false;
    };
    play_recorded_clip(asset_store().as_ref(), path)
}

// --- NSH module ----------------------------------------------------------------------

fn count_u32(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

/// The UI language's localizer for canonical game strings.
fn localizer() -> impl Fn(&str) -> String {
    let lang =
        global::<crate::state::config::Settings>().with(|settings| settings.app.lang.clone());
    move |canonical: &str| localize_canonical(&lang, canonical)
}

/// Seed for side-quest picks: the clock, so rerolls vary.
fn clock_seed() -> u64 {
    u64::try_from(now_ms()).unwrap_or(0)
}

/// World navigation, quests, daily/welcome rewards and avatar customization for the RPG views.
#[module]
pub struct RyzaRpg;

#[module]
#[expect(
    clippy::needless_pass_by_value,
    reason = "NSH module exports take owned JS values"
)]
impl RyzaRpg {
    /// The world map: 5 areas with their fields and stages (localized names), calibrated map coordinates, the sailing lock per area, today's guests, and the stamina a trip costs (`0`). `available` is `false` (an empty map) when the world index is not installed.
    pub fn world_map(_cx: &mut ModuleCx) -> WorldMapInfo {
        ensure_initialized();
        world_map(world_data(), &snapshot_all(), &localizer())
    }

    /// Travels to `stageId`: checks the Quest #8 sailing gate, moves the scene for free, meets today's guests, advances `explore` quests and marks the welcome `map` milestone. Persists and republishes the affected signals.
    ///
    /// # Errors
    ///
    /// Rejects with `unknown-stage`, `same-stage`, `locked` (no ship yet),
    /// or a storage error; the live state is then unchanged.
    pub fn travel_to_stage(stage_id: String, _cx: &mut ModuleCx) -> Result<TravelResult, String> {
        let localize = localizer();
        transact(|stores| {
            travel(stores, world_data(), &stage_id, now_ms(), &localize).map_err(String::from)
        })
    }

    /// The thumbnail image for world area `areaId` as a `data:` URI for `<Image src>`, or `null` when missing (or `.assets/` is not installed).
    ///
    /// # Errors
    ///
    /// Never rejects: an unreadable file is reported as `null` and logged.
    pub async fn area_thumb(area_id: String) -> Result<Option<String>, String> {
        let Some(rel) = area_thumb_rel(&area_id) else {
            return Ok(None);
        };
        let fallback = format!("world_map/areas/{}.jpg", area_id.trim());
        let read = tokio::task::spawn_blocking(move || {
            let store = asset_store();
            store
                .read(&rel)
                .or_else(|_| store.read(&fallback))
                .map(|bytes| format!("data:image/jpeg;base64,{}", BASE64_STANDARD.encode(bytes)))
        })
        .await;
        match read {
            Ok(Ok(uri)) => Ok(Some(uri)),
            Ok(Err(error)) => {
                tracing::debug!(%error, %area_id, "area thumbnail unreadable");
                Ok(None)
            }
            Err(error) => {
                tracing::warn!(%error, "area thumbnail task failed");
                Ok(None)
            }
        }
    }

    /// The portrait icon for character `npcId` (accepts `npc_`-prefixed ids or `"ryza"`) as a `data:` URI for `<Image src>`, or `null` when missing.
    ///
    /// # Errors
    ///
    /// Never rejects: an unreadable file is reported as `null` and logged.
    pub async fn chara_icon(npc_id: String) -> Result<Option<String>, String> {
        let Some(rel) = chara_icon_rel(&npc_id) else {
            return Ok(None);
        };
        let read = tokio::task::spawn_blocking(move || {
            asset_store()
                .read(&rel)
                .map(|bytes| format!("data:image/png;base64,{}", BASE64_STANDARD.encode(bytes)))
        })
        .await;
        match read {
            Ok(Ok(uri)) => Ok(Some(uri)),
            Ok(Err(error)) => {
                tracing::debug!(%error, %npc_id, "character icon unreadable");
                Ok(None)
            }
            Err(error) => {
                tracing::warn!(%error, "character icon task failed");
                Ok(None)
            }
        }
    }

    /// Sleeps at home: back to Ryza's house, full stamina, the next day begins in the morning. Persists and republishes the affected signals.
    ///
    /// # Errors
    ///
    /// Rejects with a storage error; the live state is then unchanged.
    pub fn sleep_home(_cx: &mut ModuleCx) -> Result<SleepResult, String> {
        transact(|stores| {
            let at_ms = now_ms();
            let result = sleep_home(stores, at_ms);
            meet_guests(&stores.settings, &mut stores.game, world_data(), at_ms);
            Ok(result)
        })
    }

    /// The quest board: the current main quest (1-24), the active side quest, and whether each can be claimed.
    pub fn quest_board(_cx: &mut ModuleCx) -> QuestBoard {
        ensure_initialized();
        quest_board(&snapshot_all(), &localizer())
    }

    /// Claims the current main quest: pays its gold cost (waived under cheat), grants its gold and exp, sets sail on Quest #8, and advances the chain.
    ///
    /// # Errors
    ///
    /// Rejects with `no-quest` after the chain, `no-money` when its cost is unaffordable, `not-ready` before its goal,
    /// or a storage error; the live state is then unchanged.
    pub fn claim_main_quest(_cx: &mut ModuleCx) -> Result<QuestClaim, String> {
        let localize = localizer();
        transact(|stores| claim_main(stores, now_ms(), &localize).map_err(String::from))
    }

    /// Claims the finished side quest: grants its reward and starts another one (after the main chain, the slot stays empty).
    ///
    /// # Errors
    ///
    /// Rejects with `no-quest`, `not-ready`, or a storage error; the live
    /// state is then unchanged.
    pub fn claim_side_quest(_cx: &mut ModuleCx) -> Result<QuestClaim, String> {
        let localize = localizer();
        transact(|stores| {
            claim_side(stores, clock_seed(), now_ms(), &localize).map_err(String::from)
        })
    }

    /// Swaps the side quest for a different one (or starts one); its progress restarts. Resolves with the new side quest's number.
    ///
    /// # Errors
    ///
    /// Rejects with a storage error; the live state is then unchanged.
    pub fn reroll_side_quest(_cx: &mut ModuleCx) -> Result<u32, String> {
        transact(|stores| Ok(count_u32(reroll_side(stores, clock_seed()) + 1)))
    }

    /// The 7-day login calendar for the device's local day; pass `new Date().getTimezoneOffset()`.
    pub fn daily_board(tz_offset_min: i32, _cx: &mut ModuleCx) -> DailyBoard {
        ensure_initialized();
        let daily = global::<DailyState>().with(Clone::clone);
        daily_board(&daily, local_day(now_ms(), tz_offset_min), &localizer())
    }

    /// Claims today's login reward (pass `new Date().getTimezoneOffset()`): continues or restarts the streak, pays the streak day's reward, and counts toward the welcome missions.
    ///
    /// # Errors
    ///
    /// Rejects with `already-claimed`, or a storage error; the live state is
    /// then unchanged.
    pub fn claim_daily(tz_offset_min: i32, _cx: &mut ModuleCx) -> Result<DailyClaim, String> {
        let localize = localizer();
        let at = now_ms();
        transact(|stores| {
            claim_daily(stores, local_day(at, tz_offset_min), at, &localize).map_err(String::from)
        })
    }

    /// The welcome-mission board: groups (Step 1/2/3) with mission progress, and the milestone checklist.
    pub fn welcome_board(_cx: &mut ModuleCx) -> WelcomeBoard {
        ensure_initialized();
        welcome_board(&snapshot_all())
    }

    /// Claims welcome group `groupId` (300 G and 40 exp) once it is open and every mission is done.
    ///
    /// # Errors
    ///
    /// Rejects with `unknown-group`, `group-locked`, `already-claimed`,
    /// `not-ready`, or a storage error; the live state is then unchanged.
    pub fn claim_welcome(group_id: String, _cx: &mut ModuleCx) -> Result<WelcomeClaim, String> {
        transact(|stores| claim_welcome(stores, &group_id, now_ms()).map_err(String::from))
    }

    /// Counts a tap on Ryza toward the welcome `touch` missions.
    ///
    /// # Errors
    ///
    /// Rejects with a storage error; the live state is then unchanged.
    pub fn record_touch(_cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| {
            bump_activity(&mut stores.game, TOUCH_ACTIVITY);
            Ok(())
        })
    }

    /// Built-in outfits from the skin index, grouped by outfit, with their postures and whether they ship an alternate texture. Falls back to the two default outfits when the index is not installed.
    #[must_use]
    pub fn skin_catalog() -> Vec<SkinInfo> {
        builtin_skins()
    }

    /// The preview portrait of built-in outfit `id` as a `data:` URI for `<Image src>`, or `null` when the outfit ships none (or `.assets/` is not installed).
    ///
    /// # Errors
    ///
    /// Never rejects: an unreadable file is reported as `null` and logged.
    pub async fn skin_preview(id: String) -> Result<Option<String>, String> {
        let Some(rel) = skin_preview_rel(skin_rows(), &id) else {
            return Ok(None);
        };
        // A portrait is ~0.5 MB: read and encode it off the UI turn.
        let read = tokio::task::spawn_blocking(move || {
            asset_store()
                .read(&rel)
                .map(|bytes| format!("data:image/png;base64,{}", BASE64_STANDARD.encode(bytes)))
        })
        .await;
        match read {
            Ok(Ok(uri)) => Ok(Some(uri)),
            Ok(Err(error)) => {
                tracing::warn!(%error, "outfit preview unreadable");
                Ok(None)
            }
            Err(error) => {
                tracing::warn!(%error, "outfit preview task failed");
                Ok(None)
            }
        }
    }

    /// Turns the rim-light post-process on or off.
    ///
    /// # Errors
    ///
    /// Rejects with a storage error; the live state is then unchanged.
    pub fn set_rim_enabled(enabled: bool, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| {
            stores.settings.app.rim = enabled;
            Ok(())
        })
    }

    /// Shows or hides the alternate (`nsfw`) texture on the stage; only while the user has opted in.
    ///
    /// # Errors
    ///
    /// Rejects with `nsfw-disabled` when not opted in, or a storage error;
    /// the live state is then unchanged.
    pub fn set_nsfw_active(active: bool, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| set_nsfw_active(stores, active).map_err(String::from))
    }

    /// Sets the avatar posture (`posture_standing`, `posture_sitting` or `posture_sitting_agura`); the stage loads the outfit's rig for it.
    ///
    /// # Errors
    ///
    /// Rejects with `invalid-posture`, or a storage error; the live state is
    /// then unchanged.
    pub fn set_posture(posture: String, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| set_posture(stores, &posture).map_err(String::from))
    }

    /// Sets the conversation mode (`chat`, `story`, `immersive` or `asmr`); the shell snapshot republishes.
    ///
    /// # Errors
    ///
    /// Rejects with `invalid-mode`, or a storage error; the live state is
    /// then unchanged.
    pub fn set_mode(mode: String, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| set_mode(stores, &mode).map_err(String::from))
    }

    /// Sets the output style (`voice` or `text`); the config snapshot republishes.
    ///
    /// # Errors
    ///
    /// Rejects with `invalid-style`, or a storage error; the live state is
    /// then unchanged.
    pub fn set_style(style: String, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| set_style(stores, &style).map_err(String::from))
    }

    /// Finishes onboarding: saves the player's name, how Ryza addresses them and their interests, and marks onboarding done. Persists and republishes the config and onboarding snapshots.
    ///
    /// # Errors
    ///
    /// Rejects with `empty-name`, or a storage error; the live state is then
    /// unchanged.
    pub fn complete_onboarding(input: OnboardingInput, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| complete_onboarding(stores, &input).map_err(String::from))
    }

    /// Skips onboarding without saving answers and marks it done.
    ///
    /// # Errors
    ///
    /// Rejects with a storage error; the live state is then unchanged.
    pub fn skip_onboarding(_cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| {
            skip_onboarding(stores);
            Ok(())
        })
    }

    /// Plays UI sound `name` (`quest_clear`, `skin_change`, `touch_start`) on the SFX bus. Resolves `false` when the clip or an audio output is unavailable.
    pub fn play_sfx(name: String, _cx: &mut ModuleCx) -> bool {
        play_sfx_clip(&name)
    }

    /// Plays one of Ryza's recorded "well done" lines on the Voice bus (interrupting speech). Resolves `false` when voice replies are off or the clip or an audio output is unavailable.
    pub fn play_well_done(_cx: &mut ModuleCx) -> bool {
        ensure_initialized();
        play_well_done_clip()
    }

    /// Plays one of Ryza's recorded tap-reaction voice lines on the Voice bus for `overlay` (e.g. `motion_touch_A_001_active`), driving lip-sync. Resolves `false` when voice replies are off or no clip/output is available.
    pub fn play_tap_voice(overlay: String, _cx: &mut ModuleCx) -> bool {
        ensure_initialized();
        play_tap_voice_clip(&overlay)
    }
}

#[cfg(test)]
mod tests;
