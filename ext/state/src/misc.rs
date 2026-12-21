//! Daily login, welcome missions, onboarding flow, and the `nsfw` atlas-variant toggle.
//!
//! Dates/times are parameters so every rule stays pure and testable;
//! date strings use the unpadded `YYYY-M-D` format.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use shared::AtlasVariant;

/// Weekday labels Monday-first.
pub const DAILY_DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

/// Daily reward kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DailyKind {
    /// Refill stamina.
    Stamina,
    /// Grant gold.
    Money,
    /// Grant an item.
    Item,
    /// Grant exp.
    Exp,
    /// Gold + exp + refill.
    Big,
    /// Gold + item chest.
    Chest,
}

/// One row of the 7-day reward table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DailyReward {
    /// 1-based day.
    pub day: u32,
    /// Reward kind.
    pub kind: DailyKind,
    /// Primary amount (gold/exp) or `None` for full-refill rows.
    pub amount: Option<u32>,
    /// Bonus exp granted alongside the primary amount (Day 5 big row).
    pub exp: Option<u32>,
    /// Item id for item/chest rows.
    pub item: Option<&'static str>,
    /// Item count.
    pub item_count: u32,
    /// Canonical (Japanese) label.
    pub text: &'static str,
}

/// The 7-day reward table.
pub const DAILY_REWARDS: &[DailyReward] = &[
    DailyReward {
        day: 1,
        kind: DailyKind::Stamina,
        amount: None,
        exp: None,
        item: None,
        item_count: 0,
        text: "スタミナ全回復",
    },
    DailyReward {
        day: 2,
        kind: DailyKind::Money,
        amount: Some(120),
        exp: None,
        item: None,
        item_count: 0,
        text: "120G",
    },
    DailyReward {
        day: 3,
        kind: DailyKind::Item,
        amount: None,
        exp: None,
        item: Some("wasser"),
        item_count: 3,
        text: "蒸留水×3",
    },
    DailyReward {
        day: 4,
        kind: DailyKind::Exp,
        amount: Some(60),
        exp: None,
        item: None,
        item_count: 0,
        text: "EXP+60",
    },
    DailyReward {
        day: 5,
        kind: DailyKind::Big,
        amount: Some(300),
        exp: Some(100),
        item: None,
        item_count: 0,
        text: "300G + EXP+100 + 全回復",
    },
    DailyReward {
        day: 6,
        kind: DailyKind::Item,
        amount: None,
        exp: None,
        item: Some("apple"),
        item_count: 1,
        text: "スタミナリンゴ×1",
    },
    DailyReward {
        day: 7,
        kind: DailyKind::Chest,
        amount: Some(500),
        exp: None,
        item: Some("relic"),
        item_count: 1,
        text: "宝箱：500G + 古代の遺物",
    },
];

/// Formats a date as `YYYY-M-D` with no zero padding.
#[must_use]
pub fn format_date(year: i32, month: u32, day: u32) -> String {
    format!("{year}-{month}-{day}")
}

/// Persistent daily-login state (`state/daily.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DailyState {
    /// On-disk schema version.
    pub schema_version: u32,
    /// Last claimed date (`YYYY-M-D`), empty when never claimed.
    pub last_date: String,
    /// Consecutive-day streak.
    pub streak: u32,
    /// Claimed reward indices this streak (`0..=6`).
    pub claimed_days: Vec<u8>,
}

impl Default for DailyState {
    fn default() -> Self {
        Self {
            schema_version: crate::storage::SCHEMA_VERSION,
            last_date: String::new(),
            streak: 0,
            claimed_days: Vec::new(),
        }
    }
}

impl DailyState {
    /// Reward row for a 0-based index, clamped to the week.
    #[must_use]
    pub fn reward_for(index: usize) -> &'static DailyReward {
        &DAILY_REWARDS[index.min(6)]
    }

    /// True when today's reward is still unclaimed.
    #[must_use]
    pub fn available_on(&self, today: &str) -> bool {
        self.last_date != today
    }

    /// Breaks the streak when the last claim is neither today nor
    /// yesterday. Returns whether it reset.
    pub fn normalize(&mut self, today: &str, yesterday: &str) -> bool {
        if !self.last_date.is_empty() && self.last_date != today && self.last_date != yesterday {
            self.streak = 0;
            self.claimed_days.clear();
            true
        } else {
            false
        }
    }

    /// Claims today's reward (after [`DailyState::normalize`]): advances
    /// the streak, records the index, returns the reward + 1-based day.
    /// Returns `None` when already claimed today. Granting the reward to
    /// game state is the caller's job.
    pub fn claim_on(&mut self, today: &str) -> Option<(&'static DailyReward, u32)> {
        if !self.available_on(today) {
            return None;
        }
        let index = (self.streak as usize).min(6);
        let reward = Self::reward_for(index);
        self.streak += 1;
        self.last_date = today.to_owned();
        if !self.claimed_days.contains(&(index as u8)) {
            self.claimed_days.push(index as u8);
        }
        Some((reward, index as u32 + 1))
    }

    /// Full reset.
    pub fn reset(&mut self) {
        self.last_date.clear();
        self.streak = 0;
        self.claimed_days.clear();
    }
}

/// One welcome mission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WelcomeMission {
    /// Mission id.
    pub id: &'static str,
    /// Activity counter key.
    pub activity: &'static str,
    /// Required count.
    pub need: u32,
}

/// One welcome mission group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WelcomeGroup {
    /// Group id.
    pub id: &'static str,
    /// Display title.
    pub title: &'static str,
    /// Welcome-day when the group opens.
    pub day: u32,
    /// Missions in the group.
    pub missions: &'static [WelcomeMission],
}

/// Welcome groups (steps at day 0 / 3 / 5).
pub const WELCOME_GROUPS: &[WelcomeGroup] = &[
    WelcomeGroup {
        id: "crf_msng_001",
        title: "Step 1",
        day: 0,
        missions: &[
            WelcomeMission {
                id: "crf_msn_001_0001",
                activity: "mission_clear",
                need: 3,
            },
            WelcomeMission {
                id: "crf_msn_001_0002",
                activity: "touch",
                need: 1,
            },
            WelcomeMission {
                id: "crf_msn_001_0003",
                activity: "talk",
                need: 5,
            },
            WelcomeMission {
                id: "crf_msn_001_0004",
                activity: "login_bonus",
                need: 1,
            },
        ],
    },
    WelcomeGroup {
        id: "crf_msng_002",
        title: "Step 2",
        day: 3,
        missions: &[
            WelcomeMission {
                id: "crf_msn_002_0001",
                activity: "mission_clear",
                need: 3,
            },
            WelcomeMission {
                id: "crf_msn_002_0002",
                activity: "touch",
                need: 1,
            },
            WelcomeMission {
                id: "crf_msn_002_0003",
                activity: "talk",
                need: 5,
            },
            WelcomeMission {
                id: "crf_msn_002_0004",
                activity: "login_bonus",
                need: 3,
            },
        ],
    },
    WelcomeGroup {
        id: "crf_msng_003",
        title: "Step 3",
        day: 5,
        missions: &[
            WelcomeMission {
                id: "crf_msn_003_0001",
                activity: "mission_clear",
                need: 3,
            },
            WelcomeMission {
                id: "crf_msn_003_0002",
                activity: "touch",
                need: 1,
            },
            WelcomeMission {
                id: "crf_msn_003_0003",
                activity: "talk",
                need: 5,
            },
            WelcomeMission {
                id: "crf_msn_003_0004",
                activity: "login_bonus",
                need: 5,
            },
        ],
    },
];

/// Gold paid when a welcome group is claimed.
pub const WELCOME_GROUP_MONEY: i64 = 300;
/// Exp paid when a welcome group is claimed.
pub const WELCOME_GROUP_EXP: i64 = 40;

/// Welcome milestone step ids.
pub const WELCOME_STEP_IDS: [&str; 5] = ["talk", "map", "alarm", "skin", "quest"];

/// Persistent welcome state (`state/welcome.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WelcomeState {
    /// On-disk schema version.
    pub schema_version: u32,
    /// Welcome-day counter (groups open at day 0/3/5).
    pub day: u32,
    /// Claimed groups by id.
    pub claimed: BTreeMap<String, bool>,
    /// Milestone flags by step id.
    pub milestones: BTreeMap<String, bool>,
}

impl Default for WelcomeState {
    fn default() -> Self {
        Self {
            schema_version: crate::storage::SCHEMA_VERSION,
            day: 0,
            claimed: BTreeMap::new(),
            milestones: BTreeMap::new(),
        }
    }
}

impl WelcomeState {
    /// True when `group` has opened (welcome day reached its day).
    #[must_use]
    pub fn is_open(&self, group: &WelcomeGroup) -> bool {
        self.day >= group.day
    }

    /// Raises the welcome-day counter (never decreases).
    pub fn bump_day(&mut self, day: u32) -> u32 {
        self.day = self.day.max(day);
        self.day
    }

    /// True when every mission need is met by `activity` counters.
    #[must_use]
    pub fn group_done(&self, group: &WelcomeGroup, activity: &BTreeMap<String, u32>) -> bool {
        group
            .missions
            .iter()
            .all(|mission| activity.get(mission.activity).copied().unwrap_or(0) >= mission.need)
    }

    /// True when the group reward was already claimed.
    #[must_use]
    pub fn group_claimed(&self, group: &WelcomeGroup) -> bool {
        self.claimed.get(group.id).copied().unwrap_or(false)
    }

    /// Claims a finished, unclaimed group; returns `(money, exp)` to
    /// grant. `None` when not done or already claimed.
    pub fn claim_group(
        &mut self,
        group: &WelcomeGroup,
        activity: &BTreeMap<String, u32>,
    ) -> Option<(i64, i64)> {
        if !self.group_done(group, activity) || self.group_claimed(group) {
            return None;
        }
        self.claimed.insert(group.id.to_owned(), true);
        Some((WELCOME_GROUP_MONEY, WELCOME_GROUP_EXP))
    }

    /// Marks a welcome milestone step done (idempotent).
    pub fn mark_milestone(&mut self, step_id: &str) {
        if WELCOME_STEP_IDS.contains(&step_id) {
            self.milestones.insert(step_id.to_owned(), true);
        }
    }

    /// True when all five milestone steps are done.
    #[must_use]
    pub fn all_milestones_done(&self) -> bool {
        WELCOME_STEP_IDS
            .iter()
            .all(|id| self.milestones.get(*id).copied().unwrap_or(false))
    }
}

/// Onboarding flow stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnboardingStage {
    /// Title screen.
    Title,
    /// Identity/profile questions.
    Questions,
    /// Prologue slideshow.
    Prologue,
    /// Tutorial lines.
    Tutorial,
    /// Finished (or skipped).
    Done,
}

/// Onboarding question ids in order.
pub const ONBOARDING_QUESTION_IDS: [&str; 9] = [
    "identity",
    "appearance",
    "background",
    "hobby",
    "activities",
    "alchemy",
    "story",
    "goals",
    "personality",
];

/// Profile field (`section.prop`) a text/multi/single answer writes
/// to; index-aligned with [`ONBOARDING_QUESTION_IDS`], `None` for the
/// identity question (writes name/birthday/gender instead).
pub const ONBOARDING_QUESTION_FIELDS: [Option<&str>; 9] = [
    None,
    Some("profile.appearance"),
    Some("profile.background"),
    Some("profile.hobby"),
    Some("profile.interest"),
    Some("profile.interestExtra"),
    Some("profile.storyStart"),
    Some("profile.futureGoals"),
    Some("profile.personality"),
];

/// Tutorial dialogue lines.
pub const TUTORIAL_LINES: &[(&str, &str, &str)] = &[
    (
        "happy",
        "agree",
        "やあ、会えたね。あたし、ライザ。これからよろしくね。",
    ),
    ("happy", "agree", "画面の見方を説明するね。"),
    (
        "neutral",
        "agree",
        "上のほうのリンゴはあたしのスタミナ。無くなると気絶しちゃうから、気をつけて。安全な場所で寝ると回復するよ。",
    ),
    (
        "laughing",
        "agree",
        "手に入れたアイテムは、ここにしまわれるよ。この世界のお金だよ——これも。",
    ),
    (
        "tease",
        "question",
        "なんでも聞いてね。困ったときは、まずは船を手に入れて、船で自由に旅へ出ようとあたしは思ってる！",
    ),
    (
        "happy",
        "agree",
        "迷ったら、クエストを進めてみて。君だけの自由な発想で、クエストをクリアしていくのを、楽しみにしてるよ。",
    ),
    (
        "laughing",
        "agree",
        "まずはあたしとお喋りでもしてリフレッシュしよっ",
    ),
];

/// Persistent onboarding progress (`state/onboarding.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OnboardingState {
    /// On-disk schema version.
    pub schema_version: u32,
    /// Current flow stage.
    pub stage: OnboardingStage,
    /// Index into the 9 questions.
    pub question_index: usize,
    /// Prologue slide index.
    pub prologue_index: u32,
    /// Tutorial line index.
    pub tutorial_index: usize,
    /// Finished or skipped (mirrors `config.state.onboardingDone`).
    pub done: bool,
}

impl Default for OnboardingState {
    fn default() -> Self {
        Self {
            schema_version: crate::storage::SCHEMA_VERSION,
            stage: OnboardingStage::Title,
            question_index: 0,
            prologue_index: 1,
            tutorial_index: 0,
            done: false,
        }
    }
}

impl OnboardingState {
    /// Title -> first question.
    pub fn start(&mut self) {
        self.stage = OnboardingStage::Questions;
        self.question_index = 0;
    }

    /// Skip the whole flow: done immediately.
    pub fn skip(&mut self) {
        self.done = true;
        self.stage = OnboardingStage::Done;
    }

    /// Advance one question; after the last, enter the prologue.
    pub fn next_question(&mut self) {
        if self.question_index + 1 < ONBOARDING_QUESTION_IDS.len() {
            self.question_index += 1;
        } else {
            self.stage = OnboardingStage::Prologue;
            self.prologue_index = 1;
        }
    }

    /// Advance one prologue slide (slides `1..=9`); then tutorial.
    pub fn next_prologue(&mut self) {
        if self.prologue_index < 9 {
            self.prologue_index += 1;
        } else {
            self.stage = OnboardingStage::Tutorial;
            self.tutorial_index = 0;
        }
    }

    /// Advance one tutorial line; after the last, done.
    pub fn next_tutorial(&mut self) {
        if self.tutorial_index + 1 < TUTORIAL_LINES.len() {
            self.tutorial_index += 1;
        } else {
            self.stage = OnboardingStage::Done;
            self.done = true;
        }
    }

    /// Profile field (`section.prop`) for the current question, if any.
    #[must_use]
    pub fn current_field(&self) -> Option<&'static str> {
        ONBOARDING_QUESTION_FIELDS
            .get(self.question_index)
            .copied()
            .flatten()
    }
}

/// Alternate-atlas (`nsfw`) toggle state. The avatar crate performs the
/// live texture swap; this type owns only the enabled/active decision and
/// the prompt `screen_fact` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NsfwState {
    /// Standalone schema version (1).
    pub schema_version: u32,
    /// User opted in to alternate textures.
    pub enabled: bool,
    /// Alternate texture currently on screen.
    pub active: bool,
}

impl Default for NsfwState {
    fn default() -> Self {
        Self {
            schema_version: crate::storage::SCHEMA_VERSION,
            enabled: false,
            active: false,
        }
    }
}

impl NsfwState {
    /// New state from the persisted opt-in flag.
    #[must_use]
    pub fn new(enabled: bool) -> Self {
        Self {
            schema_version: crate::storage::SCHEMA_VERSION,
            enabled,
            active: false,
        }
    }

    /// Sets the opt-in; disabling forces the active variant off.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.active = false;
        }
    }

    /// Sets the active variant; only takes effect when enabled.
    pub fn apply(&mut self, on: bool) {
        self.active = on && self.enabled;
    }

    /// Current atlas variant for the avatar crate to apply.
    #[must_use]
    pub fn variant(&self) -> AtlasVariant {
        if self.active {
            AtlasVariant::Nsfw
        } else {
            AtlasVariant::Default
        }
    }

    /// Prompt line describing what is on screen.
    #[must_use]
    pub fn screen_fact(&self) -> &'static str {
        if self.active {
            "いまの画面：肌が見えている（服は脱いだあと）。"
        } else {
            "いまの画面：普段の服を着ている。"
        }
    }

    /// Applies the `<state>` reply flag for one turn: `Some(true)` turns
    /// the variant on, `Some(false)` off, `None` leaves it unchanged.
    pub fn on_turn(&mut self, flag: Option<bool>) {
        if let Some(on) = flag {
            self.apply(on);
        }
    }

    /// Clears the active variant (keeps the opt-in).
    pub fn reset(&mut self) {
        self.active = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_five_big_reward_carries_bonus_exp() {
        let big = DAILY_REWARDS
            .iter()
            .find(|reward| reward.kind == DailyKind::Big)
            .expect("big row");
        assert_eq!(big.amount, Some(300));
        assert_eq!(big.exp, Some(100));
    }

    #[test]
    fn default_nsfw_state_carries_schema_version_one() {
        assert_eq!(
            NsfwState::default().schema_version,
            crate::storage::SCHEMA_VERSION
        );
        let parsed: NsfwState = serde_json::from_str("{}").expect("parse empty");
        assert_eq!(parsed.schema_version, crate::storage::SCHEMA_VERSION);
    }

    #[test]
    fn daily_claim_advances_streak_once_per_day() {
        let mut daily = DailyState::default();
        let (reward, day) = daily.claim_on("2026-12-15").expect("first claim");
        assert_eq!(day, 1);
        assert_eq!(reward.kind, DailyKind::Stamina);
        assert_eq!(daily.claim_on("2026-12-15"), None);
        daily.normalize("2026-12-16", "2026-12-15");
        let (reward2, day2) = daily.claim_on("2026-12-16").expect("next day");
        assert_eq!(day2, 2);
        assert_eq!(reward2.amount, Some(120));
    }

    #[test]
    fn daily_streak_resets_after_a_gap_day() {
        let mut daily = DailyState::default();
        daily.claim_on("2026-12-13");
        assert!(daily.normalize("2026-12-15", "2026-12-14"));
        assert_eq!(daily.streak, 0);
        assert!(daily.claimed_days.is_empty());
    }

    #[test]
    fn welcome_group_claim_requires_all_missions() {
        let mut welcome = WelcomeState::default();
        let group = &WELCOME_GROUPS[0];
        let mut activity = BTreeMap::new();
        assert_eq!(welcome.claim_group(group, &activity), None);
        activity.insert("mission_clear".to_owned(), 3);
        activity.insert("touch".to_owned(), 1);
        activity.insert("talk".to_owned(), 5);
        activity.insert("login_bonus".to_owned(), 1);
        assert_eq!(welcome.claim_group(group, &activity), Some((300, 40)));
        assert_eq!(welcome.claim_group(group, &activity), None);
    }

    #[test]
    fn welcome_groups_open_by_day() {
        let mut welcome = WelcomeState::default();
        assert!(welcome.is_open(&WELCOME_GROUPS[0]));
        assert!(!welcome.is_open(&WELCOME_GROUPS[1]));
        welcome.bump_day(3);
        assert!(welcome.is_open(&WELCOME_GROUPS[1]));
        assert!(!welcome.is_open(&WELCOME_GROUPS[2]));
    }

    #[test]
    fn onboarding_flow_walks_all_stages_to_done() {
        let mut onboarding = OnboardingState::default();
        onboarding.start();
        for _ in 0..9 {
            onboarding.next_question();
        }
        assert_eq!(onboarding.stage, OnboardingStage::Prologue);
        for _ in 0..9 {
            onboarding.next_prologue();
        }
        assert_eq!(onboarding.stage, OnboardingStage::Tutorial);
        for _ in 0..7 {
            onboarding.next_tutorial();
        }
        assert_eq!(onboarding.stage, OnboardingStage::Done);
        assert!(onboarding.done);
    }

    #[test]
    fn onboarding_skip_finishes_immediately() {
        let mut onboarding = OnboardingState::default();
        onboarding.skip();
        assert!(onboarding.done);
        assert_eq!(onboarding.stage, OnboardingStage::Done);
    }

    #[test]
    fn nsfw_variant_requires_opt_in() {
        let mut nsfw = NsfwState::new(false);
        nsfw.apply(true);
        assert_eq!(nsfw.variant(), AtlasVariant::Default);
        nsfw.set_enabled(true);
        nsfw.on_turn(Some(true));
        assert_eq!(nsfw.variant(), AtlasVariant::Nsfw);
        assert!(nsfw.screen_fact().contains("肌が見えている"));
        nsfw.set_enabled(false);
        assert_eq!(nsfw.variant(), AtlasVariant::Default);
    }
}
