//! Main quest chain (1-24) + side-quest pool.
//!
//! Defs carry canonical text; localized strings resolve via the i18n
//! catalogs. Progress is pure: callers feed `<state>` deltas and grant
//! `reward_for(no)` gold/exp.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::game::GameState;

/// Fare of the sailing quest (#8).
pub const SAIL_COST: i64 = 200;

/// Quest reward payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestReward {
    /// Exp granted on clear.
    pub exp: u32,
    /// Gold granted on clear.
    pub money: u32,
}

/// How a quest progresses. Everything but [`QuestRule::EventCount`] is a
/// milestone that only [`QuestState::sync`] advances.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestRule {
    /// Counts matching activity events and `<state>` quest deltas.
    EventCount,
    /// Shows gold earned since the quest began; claiming pays `fare` and sails.
    EarnAndSail {
        /// Gold paid on claim.
        fare: i64,
    },
    /// Counts touches since the quest began.
    TouchDelta,
    /// Counts levels gained since the quest began.
    LevelDelta,
    /// Claiming pays `cost`.
    PayGold {
        /// Gold paid on claim.
        cost: i64,
    },
    /// Reached by being in the area.
    AreaVisit {
        /// Area id to reach.
        area_id: &'static str,
    },
}

/// Static quest definition (all fields except live step/complete state).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuestDef {
    /// Chain number (pool quests use `0` with their own `pool_no`).
    pub no: u32,
    /// Activity type: `talk`, `explore`, `gather`, `craft`, `battle`,
    /// `shop`, `build`, `sail`.
    pub quest_type: &'static str,
    /// Canonical (Japanese) title.
    pub title: &'static str,
    /// Canonical description.
    pub desc: &'static str,
    /// Canonical goal text.
    pub goal: &'static str,
    /// Required progress count.
    pub need: u32,
    /// Stamina cost to attempt the quest.
    pub cost: u32,
    /// How the quest progresses.
    pub rule: QuestRule,
}

impl QuestDef {
    /// Gold paid on claim (`0` for most quests).
    #[must_use]
    pub fn gold_cost(&self) -> i64 {
        match self.rule {
            QuestRule::EarnAndSail { fare } => fare,
            QuestRule::PayGold { cost } => cost,
            _ => 0,
        }
    }
}

/// Main chain 1-24.
pub const CHAIN: &[QuestDef] = &[
    QuestDef {
        no: 1,
        quest_type: "talk",
        title: "まずは会話をしてみよう",
        desc: "ライザと会話して、お互いのことにもっと慣れる。",
        goal: "ライザと4回話す",
        need: 4,
        cost: 1,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 2,
        quest_type: "explore",
        title: "島のあちこちを冒険",
        desc: "ワールドマップを開いて、別の場所へ移動する。",
        goal: "別のステージへ2回移動",
        need: 2,
        cost: 2,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 3,
        quest_type: "gather",
        title: "素材集めの冒険",
        desc: "冒険の材料集め。バッグに素材を詰めてこよう。",
        goal: "素材を3つ集める",
        need: 3,
        cost: 3,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 4,
        quest_type: "craft",
        title: "はじめての調合",
        desc: "集めた素材で、あたしと一緒に調合に挑戦！",
        goal: "調合を1回成功させる",
        need: 1,
        cost: 3,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 5,
        quest_type: "battle",
        title: "進路を阻む魔物",
        desc: "冒険の途中で魔物が出た。調合アイテムも使って突破しよう。",
        goal: "戦闘に1回勝つ",
        need: 1,
        cost: 4,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 6,
        quest_type: "shop",
        title: "お店を一日経営してみよう",
        desc: "いらないアイテムを並べて、お小遣い稼ぎ。",
        goal: "お店でアイテムを売る",
        need: 1,
        cost: 4,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 7,
        quest_type: "build",
        title: "船の材料を集めて造船",
        desc: "「まずは船を手に入れて」。船には部品が4つ必要らしい。",
        goal: "船の部品を4つそろえる",
        need: 4,
        cost: 5,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 8,
        quest_type: "sail",
        title: "船で自由に旅へ出よう",
        desc: "造船を完成させて、クーケン島の外へ！世界地図が解放される。",
        goal: "資金200Gで出航する",
        need: 200,
        cost: 2,
        rule: QuestRule::EarnAndSail { fare: SAIL_COST },
    },
    QuestDef {
        no: 9,
        quest_type: "explore",
        title: "新たな大地へ",
        desc: "船で島を離れ、クレリア地方へ渡ってみよう。",
        goal: "クレリア地方へ移動する",
        need: 1,
        cost: 2,
        rule: QuestRule::AreaVisit { area_id: "area_02" },
    },
    QuestDef {
        no: 10,
        quest_type: "gather",
        title: "新天地の素材集め",
        desc: "見たことのない素材がいっぱい！旅先で採取しよう。",
        goal: "素材を4つ集める",
        need: 4,
        cost: 3,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 11,
        quest_type: "craft",
        title: "上級調合への挑戦",
        desc: "新しい素材で、もっと難しい調合に挑戦する。",
        goal: "調合を2回成功させる",
        need: 2,
        cost: 3,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 12,
        quest_type: "explore",
        title: "深い森の奥へ",
        desc: "大森林が広がるネメド地方を目指そう。",
        goal: "ネメド地方へ移動する",
        need: 1,
        cost: 2,
        rule: QuestRule::AreaVisit { area_id: "area_03" },
    },
    QuestDef {
        no: 13,
        quest_type: "battle",
        title: "森の強敵を退ける",
        desc: "森にひそむ強い魔物を、力を合わせて倒す。",
        goal: "戦闘に2回勝つ",
        need: 2,
        cost: 4,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 14,
        quest_type: "talk",
        title: "ライザともっと仲良く",
        desc: "ライザにふれて、ふたりの距離を縮めよう。",
        goal: "ライザに5回ふれる",
        need: 5,
        cost: 1,
        rule: QuestRule::TouchDelta,
    },
    QuestDef {
        no: 15,
        quest_type: "battle",
        title: "冒険者としての成長",
        desc: "経験を積んで、ひとまわり強くなる。",
        goal: "レベルを2つ上げる",
        need: 2,
        cost: 4,
        rule: QuestRule::LevelDelta,
    },
    QuestDef {
        no: 16,
        quest_type: "shop",
        title: "旅先での商売",
        desc: "旅で手に入れた品を売って、資金をかせぐ。",
        goal: "お店でアイテムを2回売る",
        need: 2,
        cost: 4,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 17,
        quest_type: "explore",
        title: "異界への旅",
        desc: "門の向こうに広がる異界オーリムへ足を踏み入れる。",
        goal: "異界オーリムへ移動する",
        need: 1,
        cost: 3,
        rule: QuestRule::AreaVisit { area_id: "area_04" },
    },
    QuestDef {
        no: 18,
        quest_type: "gather",
        title: "希少素材の探索",
        desc: "めったに見つからない素材を探しに行こう。",
        goal: "素材を5つ集める",
        need: 5,
        cost: 3,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 19,
        quest_type: "craft",
        title: "秘伝の調合レシピ",
        desc: "とっておきのレシピを、ライザと一緒に完成させる。",
        goal: "調合を3回成功させる",
        need: 3,
        cost: 4,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 20,
        quest_type: "shop",
        title: "クーケン島に家を買おう",
        desc: "ふたりの拠点になる家を、クーケン島に買う。",
        goal: "資金500Gで家を買う",
        need: 500,
        cost: 2,
        rule: QuestRule::PayGold { cost: 500 },
    },
    QuestDef {
        no: 21,
        quest_type: "explore",
        title: "王都を目指して",
        desc: "にぎやかな王都とその周辺を見に行こう。",
        goal: "王都周辺地域へ移動する",
        need: 1,
        cost: 3,
        rule: QuestRule::AreaVisit { area_id: "area_05" },
    },
    QuestDef {
        no: 22,
        quest_type: "battle",
        title: "試練の強敵たち",
        desc: "これまでの冒険の力を試す、手ごわい相手に挑む。",
        goal: "戦闘に3回勝つ",
        need: 3,
        cost: 5,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 23,
        quest_type: "talk",
        title: "これまでの思い出を語る",
        desc: "旅の思い出を、ライザとゆっくり語り合う。",
        goal: "ライザと5回話す",
        need: 5,
        cost: 1,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 24,
        quest_type: "battle",
        title: "一人前の錬金術士へ",
        desc: "最後の修行！もっと高みを目指そう。",
        goal: "レベルを3つ上げる",
        need: 3,
        cost: 5,
        rule: QuestRule::LevelDelta,
    },
];

/// Side-quest pool.
pub const POOL: &[QuestDef] = &[
    QuestDef {
        no: 0,
        quest_type: "craft",
        title: "新しいレシピ",
        desc: "まだ作ったことのない調合を、ライザと考える。",
        goal: "調合を1回成功させる",
        need: 1,
        cost: 3,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 0,
        quest_type: "gather",
        title: "水源の材料",
        desc: "水源の絶壁まわりで、新しい材料を探す。",
        goal: "素材を2つ集める",
        need: 2,
        cost: 3,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 0,
        quest_type: "explore",
        title: "星を見に行こう",
        desc: "夜のカーク群島、星見の高台まで一緒に歩く。",
        goal: "夜のステージへ移動",
        need: 1,
        cost: 2,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 0,
        quest_type: "battle",
        title: "廃村の住人",
        desc: "忘れ去られた廃村で、邪魔するやつを退治する。",
        goal: "戦闘に1回勝つ",
        need: 1,
        cost: 4,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 0,
        quest_type: "shop",
        title: "移動販売の一日",
        desc: "港の広場でちょっと商売してみない？",
        goal: "お店でアイテムを売る",
        need: 1,
        cost: 4,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 0,
        quest_type: "talk",
        title: "思い出話",
        desc: "ふたりが初めて会った日のことを、ゆっくり思い出す。",
        goal: "ライザと3回話す",
        need: 3,
        cost: 1,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 0,
        quest_type: "gather",
        title: "おやつ探し",
        desc: "甘いものの材料を集めて、あたしのおやつを作る。",
        goal: "素材を2つ集める",
        need: 2,
        cost: 2,
        rule: QuestRule::EventCount,
    },
    QuestDef {
        no: 0,
        quest_type: "explore",
        title: "遺跡の探索",
        desc: "封印の祭殿の奥まで、一緒に見て回ろう。",
        goal: "別のステージへ移動",
        need: 1,
        cost: 3,
        rule: QuestRule::EventCount,
    },
];

/// Chain definition for a 1-based quest number.
#[must_use]
pub fn chain_def(no: u32) -> Option<&'static QuestDef> {
    CHAIN.iter().find(|def| def.no == no)
}

/// Pool definition by 0-based index.
#[must_use]
pub fn pool_def(index: usize) -> Option<&'static QuestDef> {
    POOL.get(index)
}

/// Reward for clearing chain quest `no` (capped at 24): up to #8
/// `exp = 30 + no*15`, `money = 20 + no*20`, then +10 exp and +15 G each.
#[must_use]
pub fn reward_for(no: u32) -> QuestReward {
    let n = no.min(8);
    let extra = no.clamp(8, 24) - 8;
    QuestReward {
        exp: 30 + n * 15 + extra * 10,
        money: 20 + n * 20 + extra * 15,
    }
}

/// Reward for clearing a side quest (legacy `startNo` pool reward,
/// `exp = 30 + 8*15`, `money = 20 + 8*20`).
pub const SIDE_REWARD: QuestReward = QuestReward {
    exp: 30 + 8 * 15,
    money: 20 + 8 * 20,
};

/// Area loot tables: item ids findable per area.
#[must_use]
pub fn area_loot(area_id: &str) -> Option<&'static [&'static str]> {
    match area_id {
        "area_01" => Some(&[
            "emeralia",
            "uni",
            "wasser",
            "honey",
            "shell",
            "mushroom",
            "driftwood",
        ]),
        "area_02" => Some(&["ore", "wasser", "shell", "ironwood", "emeralia"]),
        "area_03" => Some(&["honey", "mushroom", "ironwood", "emeralia", "cloth"]),
        "area_04" => Some(&["ore", "cloth", "charm", "mushroom"]),
        "area_05" => Some(&["relic", "cloth", "ore", "ironwood"]),
        _ => None,
    }
}

/// Values milestone quests count from, captured when each one begins.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuestBaselines {
    /// `money_earned_total` when Quest #8 began.
    pub quest8_earned_base: Option<u64>,
    /// Touch count when Quest #14 began.
    pub quest14_pets_baseline: Option<u32>,
    /// Level when Quest #15 began.
    pub quest15_level_base: Option<u32>,
    /// The Quest #20 house is paid for.
    pub quest20_paid: bool,
    /// Level when Quest #24 began.
    pub quest24_level_base: Option<u32>,
}

/// A side quest Ryza made up in chat; only her `<state>` completes it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DynamicQuest {
    /// Activity type, as [`QuestDef::quest_type`].
    pub quest_type: String,
    /// Title, in the chat's language.
    pub title: String,
    /// Goal text.
    pub goal: String,
    /// What stands in the way (may be empty).
    pub obstacle: String,
    /// Stamina cost shown on the card (never charged).
    pub cost: u32,
    /// The goal is reached; waits for the claim.
    pub complete: bool,
}

/// Persistent quest progress (`state/quests.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuestState {
    /// On-disk schema version.
    pub schema_version: u32,
    /// Current chain quest number; `25` means the chain is finished.
    pub chain_no: u32,
    /// Progress on the current chain quest.
    pub step: u32,
    /// Optional active side quest: `(pool_index, step)`.
    pub side: Option<(usize, u32)>,
    /// Side quest made up in chat; never set together with `side`.
    pub dynamic_side: Option<DynamicQuest>,
    /// Milestone baselines.
    pub milestones: QuestBaselines,
}

impl Default for QuestState {
    fn default() -> Self {
        Self {
            schema_version: crate::storage::SCHEMA_VERSION,
            chain_no: 1,
            step: 0,
            side: None,
            dynamic_side: None,
            milestones: QuestBaselines::default(),
        }
    }
}

impl QuestState {
    /// Definition of the current chain quest (`None` once finished).
    #[must_use]
    pub fn current_def(&self) -> Option<&'static QuestDef> {
        chain_def(self.chain_no)
    }

    /// True when the main chain is complete (`chain_no > 24`).
    #[must_use]
    pub fn chain_complete(&self) -> bool {
        self.current_def().is_none()
    }

    /// True when the current main quest can be claimed: its goal is reached,
    /// or, for a quest that costs gold, the price is affordable.
    #[must_use]
    pub fn main_ready(&self, game: &GameState, cheat: bool) -> bool {
        self.current_def().is_some_and(|def| match def.gold_cost() {
            0 => self.step >= def.need,
            cost => game.can_pay(cost, cheat),
        })
    }

    /// Brings a milestone quest's progress up to date with `game` and the
    /// area Ryza is in, capturing its baseline the first time.
    pub fn sync(&mut self, game: &GameState, current_area: Option<&str>, cheat: bool) {
        let Some(def) = self.current_def() else {
            return;
        };
        let reached = match def.rule {
            QuestRule::EventCount => return,
            QuestRule::EarnAndSail { fare } => {
                let total = game.money_earned_total;
                let base = *self.milestones.quest8_earned_base.get_or_insert(total);
                if game.can_pay(fare, cheat) {
                    def.need
                } else {
                    u32::try_from(total.saturating_sub(base)).unwrap_or(u32::MAX)
                }
            }
            QuestRule::TouchDelta => {
                let touches = game.welcome_activity.get("touch").copied().unwrap_or(0);
                let base = self.milestones.quest14_pets_baseline.get_or_insert(touches);
                touches.saturating_sub(*base)
            }
            QuestRule::LevelDelta => {
                let level = game.level();
                let base = if def.no == 15 {
                    &mut self.milestones.quest15_level_base
                } else {
                    &mut self.milestones.quest24_level_base
                };
                level.saturating_sub(*base.get_or_insert(level))
            }
            QuestRule::PayGold { cost } => {
                if game.can_pay(cost, cheat) {
                    def.need
                } else {
                    u32::try_from(game.money).unwrap_or(0)
                }
            }
            // Stays reached after Ryza moves on.
            QuestRule::AreaVisit { area_id } => {
                self.step.max(u32::from(current_area == Some(area_id)))
            }
        };
        self.step = reached.min(def.need);
    }

    /// Advances the current quest when `event_type` matches. Returns
    /// true exactly on the call that completes the quest.
    pub fn progress_event(&mut self, event_type: &str) -> bool {
        let Some(def) = self.current_def() else {
            return false;
        };
        if def.rule != QuestRule::EventCount || def.quest_type != event_type {
            return false;
        }
        self.step = self.step.saturating_add(1).min(def.need);
        self.step >= def.need
    }

    /// Clears the current chain quest after completion: advances to the
    /// next chain number and resets step. Returns the reward granted.
    pub fn clear_chain(&mut self) -> Option<QuestReward> {
        let def = self.current_def()?;
        if self.step < def.need {
            return None;
        }
        let reward = reward_for(def.no);
        self.chain_no += 1;
        self.step = 0;
        Some(reward)
    }

    /// Starts a side quest from the pool by 0-based index.
    pub fn start_side(&mut self, pool_index: usize) -> bool {
        if pool_def(pool_index).is_none() {
            return false;
        }
        self.side = Some((pool_index, 0));
        self.dynamic_side = None;
        true
    }

    /// Advances the active side quest on a matching event. Returns true
    /// exactly on the call that reaches `need`; the finished quest then
    /// stays active (at `need`) until [`QuestState::clear_side`] claims it.
    pub fn progress_side(&mut self, event_type: &str) -> bool {
        let Some((index, step)) = self.side else {
            return false;
        };
        let Some(def) = pool_def(index) else {
            self.side = None;
            return false;
        };
        if def.quest_type != event_type || step >= def.need {
            return false;
        }
        let next = (step + 1).min(def.need);
        self.side = Some((index, next));
        next >= def.need
    }

    /// Applies a `<state>` `dynamic_quest`: offers it when the side slot is
    /// empty, or completes the one in progress. Never replaces an active side
    /// quest. Returns whether anything changed.
    pub fn apply_dynamic(&mut self, quest: DynamicQuest) -> bool {
        if let Some(active) = &mut self.dynamic_side {
            let finished = quest.complete && !active.complete;
            active.complete |= quest.complete;
            return finished;
        }
        if self.side.is_some() || quest.goal.is_empty() {
            return false;
        }
        self.dynamic_side = Some(DynamicQuest {
            complete: false,
            ..quest
        });
        true
    }

    /// True when the active side quest reached its `need`.
    #[must_use]
    pub fn side_ready(&self) -> bool {
        if let Some(quest) = &self.dynamic_side {
            return quest.complete;
        }
        self.side
            .and_then(|(index, step)| pool_def(index).map(|def| step >= def.need))
            .unwrap_or(false)
    }

    /// Claims a finished side quest: returns its reward ([`SIDE_REWARD`])
    /// and starts pool quest `next_index` in its place. Once the main chain is
    /// complete the slot stays empty instead, so Ryza can offer a quest.
    /// `None` (nothing changes) when no side quest is active or it is unfinished.
    pub fn clear_side(&mut self, next_index: usize) -> Option<QuestReward> {
        if !self.side_ready() {
            return None;
        }
        self.side = None;
        self.dynamic_side = None;
        if !self.chain_complete() {
            self.start_side(next_index);
        }
        Some(SIDE_REWARD)
    }

    /// Applies a `<state>` quest delta:
    /// `step_add`/`advance`/`progress` increments (clamped to need),
    /// `complete`/`clear` forces completion. It moves the current chain quest,
    /// or the pool side quest when that one is a milestone or the chain is
    /// finished. Returns true when the chain quest reached `need` through it.
    pub fn apply_delta(&mut self, delta: &Value) -> bool {
        let force = delta
            .get("complete")
            .and_then(Value::as_bool)
            .or_else(|| delta.get("clear").and_then(Value::as_bool))
            .unwrap_or(false);
        let add = ["step_add", "advance", "progress"]
            .iter()
            .filter_map(|key| delta.get(*key))
            .find_map(parse_delta_count);
        let advance = |step: u32, need: u32| {
            if force {
                need
            } else {
                step.saturating_add(add.unwrap_or(0)).min(need)
            }
        };
        if let Some(def) = self.current_def()
            && def.rule == QuestRule::EventCount
        {
            self.step = advance(self.step, def.need);
            return (force || add.is_some()) && self.step >= def.need;
        }
        if let Some((index, step)) = self.side
            && let Some(def) = pool_def(index)
        {
            self.side = Some((index, advance(step, def.need)));
        }
        false
    }
}

fn parse_delta_count(value: &Value) -> Option<u32> {
    match value {
        Value::Number(n) => n.as_i64().map(|n| n.max(0) as u32),
        Value::String(text) => text.trim().parse::<i64>().ok().map(|n| n.max(0) as u32),
        _ => None,
    }
}

/// Which "get a ship" hint a locked area shows: `1` before the ship quests,
/// `2` while building it (#7), `3` when ready to sail (#8), `0` once unlocked.
#[must_use]
pub fn ship_gate_step(quests: &QuestState, game: &GameState, cheat: bool) -> u32 {
    if game.sailed || cheat {
        return 0;
    }
    match quests.chain_no {
        ..7 => 1,
        7 => 2,
        _ => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(chain_no: u32) -> QuestState {
        QuestState {
            chain_no,
            ..QuestState::default()
        }
    }

    #[test]
    fn chain_is_numbered_1_to_24_with_the_milestones_in_place() {
        let numbers: Vec<u32> = CHAIN.iter().map(|def| def.no).collect();
        assert_eq!(numbers, (1..=24).collect::<Vec<_>>());
        let rule = |no| chain_def(no).expect("quest").rule;
        assert_eq!(rule(8), QuestRule::EarnAndSail { fare: 200 });
        assert_eq!(rule(14), QuestRule::TouchDelta);
        assert_eq!(rule(15), QuestRule::LevelDelta);
        assert_eq!(rule(20), QuestRule::PayGold { cost: 500 });
        assert_eq!(rule(24), QuestRule::LevelDelta);
    }

    #[test]
    fn ship_gate_step_tracks_quests_and_unlock() {
        let mut game = GameState::default();
        let steps = [1, 6, 7, 8].map(|no| ship_gate_step(&at(no), &game, false));
        assert_eq!(steps, [1, 1, 2, 3]);
        assert_eq!(ship_gate_step(&at(8), &game, true), 0);
        game.sailed = true;
        assert_eq!(ship_gate_step(&at(9), &game, false), 0);
    }

    #[test]
    fn sync_captures_baselines_once_and_counts_deltas() {
        let mut game = GameState::default();
        game.welcome_activity.insert("touch".to_owned(), 10);
        let mut quests = at(14);
        quests.sync(&game, None, false);
        assert_eq!(quests.step, 0);
        game.welcome_activity.insert("touch".to_owned(), 15);
        quests.sync(&game, None, false);
        assert_eq!(quests.milestones.quest14_pets_baseline, Some(10));
        assert!(quests.main_ready(&game, false));

        for no in [15, 24] {
            let mut quests = at(no);
            quests.sync(&game, None, false);
            assert_eq!(quests.step, 0, "quest {no}");
            game.add_exp(3000, 0);
            quests.sync(&game, None, false);
            assert!(quests.main_ready(&game, false), "quest {no}");
        }
    }

    #[test]
    fn sail_quest_shows_earnings_but_needs_the_fare_in_hand() {
        let mut game = GameState::default();
        let mut quests = at(8);
        quests.sync(&game, None, false);
        game.add_money(250, false);
        game.add_money(-200, false);
        quests.sync(&game, None, false);
        assert_eq!(quests.step, 200);
        assert!(!quests.main_ready(&game, false), "earned but spent");
        game.add_money(150, false);
        assert!(quests.main_ready(&game, false));
    }

    #[test]
    fn area_quest_needs_its_area_and_stays_reached() {
        let game = GameState::default();
        let mut quests = at(9);
        assert!(!quests.progress_event("explore"), "any trip is not enough");
        assert!(!quests.apply_delta(&json!({"complete": true})));
        quests.sync(&game, Some("area_01"), false);
        assert_eq!(quests.step, 0);
        quests.sync(&game, Some("area_02"), false);
        quests.sync(&game, Some("area_01"), false);
        assert!(quests.main_ready(&game, false));
    }

    #[test]
    fn finished_legacy_save_resumes_on_quest_9() {
        let raw = r#"{"schema_version":1,"chain_no":9,"step":0,"side":[3,1]}"#;
        let quests: QuestState = serde_json::from_str(raw).expect("legacy save loads");
        assert!(!quests.chain_complete());
        assert_eq!(quests.side, Some((3, 1)));
        assert_eq!(quests.milestones, QuestBaselines::default());
        assert_eq!(quests.dynamic_side, None);
    }

    #[test]
    fn quest_delta_moves_the_pool_side_quest_when_the_main_quest_cannot_take_it() {
        for no in [14, 25] {
            let mut quests = at(no);
            quests.start_side(1); // gather, need 2
            assert!(!quests.apply_delta(&json!({"step_add": 1})));
            assert_eq!(quests.side, Some((1, 1)), "main quest {no}");
            quests.apply_delta(&json!({"complete": true}));
            assert!(quests.side_ready(), "main quest {no}");
        }
    }

    #[test]
    fn side_slot_stays_empty_after_a_claim_once_the_chain_is_complete() {
        let mut quests = at(25);
        quests.side = Some((0, POOL[0].need));
        assert_eq!(quests.clear_side(1), Some(SIDE_REWARD));
        assert_eq!(quests.side, None);
    }

    #[test]
    fn reward_scales_with_quest_number_and_caps() {
        assert_eq!(reward_for(1), QuestReward { exp: 45, money: 40 });
        assert_eq!(
            reward_for(8),
            QuestReward {
                exp: 150,
                money: 180
            }
        );
        assert_eq!(
            reward_for(24),
            QuestReward {
                exp: 310,
                money: 420
            }
        );
        assert_eq!(reward_for(99), reward_for(24));
    }

    #[test]
    fn progress_event_counts_only_matching_types() {
        let mut state = QuestState::default();
        assert!(!state.progress_event("explore"));
        assert_eq!(state.step, 0);
        assert!(!state.progress_event("talk"));
        assert!(!state.progress_event("talk"));
        assert!(!state.progress_event("talk"));
        assert!(state.progress_event("talk"));
    }

    #[test]
    fn clear_chain_advances_and_pays_reward() {
        let mut state = QuestState::default();
        assert_eq!(state.clear_chain(), None);
        state.step = 4;
        assert_eq!(
            state.clear_chain(),
            Some(QuestReward { exp: 45, money: 40 })
        );
        assert_eq!(state.chain_no, 2);
        assert_eq!(state.step, 0);
    }

    #[test]
    fn apply_delta_accepts_string_counts_and_force_complete() {
        let mut state = QuestState::default();
        assert!(!state.apply_delta(&json!({"step_add": "2"})));
        assert_eq!(state.step, 2);
        assert!(state.apply_delta(&json!({"complete": true})));
        assert_eq!(state.step, 4);
    }

    #[test]
    fn side_quest_completes_at_need() {
        let mut state = QuestState::default();
        assert!(state.start_side(1)); // gather, need 2
        assert!(!state.progress_side("gather"));
        assert_eq!(state.side, Some((1, 1)));
        assert!(state.progress_side("gather"));
        assert_eq!(
            state.side,
            Some((1, 2)),
            "a finished side quest waits for its claim"
        );
        assert!(state.side_ready());
        assert!(!state.progress_side("gather"), "no progress past need");
        assert_eq!(state.clear_side(3), Some(SIDE_REWARD));
        assert_eq!(state.side, Some((3, 0)), "the next pool quest starts");
    }

    #[test]
    fn start_side_rejects_out_of_range_index() {
        let mut state = QuestState::default();
        assert!(!state.start_side(999));
        assert_eq!(state.side, None);
    }
}
