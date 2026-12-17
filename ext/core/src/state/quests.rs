//! Main quest chain (1-8) + side-quest pool.
//!
//! Defs carry canonical text; localized strings resolve via the i18n
//! catalogs. Progress is pure: callers feed `<state>` deltas and grant
//! `reward_for(no)` gold/exp.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Quest reward payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestReward {
    /// Exp granted on clear.
    pub exp: u32,
    /// Gold granted on clear.
    pub money: u32,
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
}

/// Main chain 1-8.
pub const CHAIN: &[QuestDef] = &[
    QuestDef {
        no: 1,
        quest_type: "talk",
        title: "まずは会話をしてみよう",
        desc: "ライザと会話して、お互いのことにもっと慣れる。",
        goal: "ライザと4回話す",
        need: 4,
        cost: 1,
    },
    QuestDef {
        no: 2,
        quest_type: "explore",
        title: "島のあちこちを冒険",
        desc: "ワールドマップを開いて、別の場所へ移動する。",
        goal: "別のステージへ2回移動",
        need: 2,
        cost: 2,
    },
    QuestDef {
        no: 3,
        quest_type: "gather",
        title: "素材集めの冒険",
        desc: "冒険の材料集め。バッグに素材を詰めてこよう。",
        goal: "素材を3つ集める",
        need: 3,
        cost: 3,
    },
    QuestDef {
        no: 4,
        quest_type: "craft",
        title: "はじめての調合",
        desc: "集めた素材で、あたしと一緒に調合に挑戦！",
        goal: "調合を1回成功させる",
        need: 1,
        cost: 3,
    },
    QuestDef {
        no: 5,
        quest_type: "battle",
        title: "進路を阻む魔物",
        desc: "冒険の途中で魔物が出た。調合アイテムも使って突破しよう。",
        goal: "戦闘に1回勝つ",
        need: 1,
        cost: 4,
    },
    QuestDef {
        no: 6,
        quest_type: "shop",
        title: "お店を一日経営してみよう",
        desc: "いらないアイテムを並べて、お小遣い稼ぎ。",
        goal: "お店でアイテムを売る",
        need: 1,
        cost: 4,
    },
    QuestDef {
        no: 7,
        quest_type: "build",
        title: "船の材料を集めて造船",
        desc: "「まずは船を手に入れて」。船には部品が4つ必要らしい。",
        goal: "船の部品を4つそろえる",
        need: 4,
        cost: 5,
    },
    QuestDef {
        no: 8,
        quest_type: "sail",
        title: "船で自由に旅へ出よう",
        desc: "造船を完成させて、クーケン島の外へ！世界地図が解放される。",
        goal: "資金200Gで出航する",
        need: 1,
        cost: 2,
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
    },
    QuestDef {
        no: 0,
        quest_type: "gather",
        title: "水源の材料",
        desc: "水源の絶壁まわりで、新しい材料を探す。",
        goal: "素材を2つ集める",
        need: 2,
        cost: 3,
    },
    QuestDef {
        no: 0,
        quest_type: "explore",
        title: "星を見に行こう",
        desc: "夜のカーク群島、星見の高台まで一緒に歩く。",
        goal: "夜のステージへ移動",
        need: 1,
        cost: 2,
    },
    QuestDef {
        no: 0,
        quest_type: "battle",
        title: "廃村の住人",
        desc: "忘れ去られた廃村で、邪魔するやつを退治する。",
        goal: "戦闘に1回勝つ",
        need: 1,
        cost: 4,
    },
    QuestDef {
        no: 0,
        quest_type: "shop",
        title: "移動販売の一日",
        desc: "港の広場でちょっと商売してみない？",
        goal: "お店でアイテムを売る",
        need: 1,
        cost: 4,
    },
    QuestDef {
        no: 0,
        quest_type: "talk",
        title: "思い出話",
        desc: "ふたりが初めて会った日のことを、ゆっくり思い出す。",
        goal: "ライザと3回話す",
        need: 3,
        cost: 1,
    },
    QuestDef {
        no: 0,
        quest_type: "gather",
        title: "おやつ探し",
        desc: "甘いものの材料を集めて、あたしのおやつを作る。",
        goal: "素材を2つ集める",
        need: 2,
        cost: 2,
    },
    QuestDef {
        no: 0,
        quest_type: "explore",
        title: "遺跡の探索",
        desc: "封印の祭殿の奥まで、一緒に見て回ろう。",
        goal: "別のステージへ移動",
        need: 1,
        cost: 3,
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

/// Reward for clearing chain quest `no`:
/// `exp = 30 + min(no,8)*15`, `money = 20 + min(no,8)*20`.
#[must_use]
pub fn reward_for(no: u32) -> QuestReward {
    let n = no.min(8);
    QuestReward {
        exp: 30 + n * 15,
        money: 20 + n * 20,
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

/// Persistent quest progress (`state/quests.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuestState {
    /// On-disk schema version.
    pub schema_version: u32,
    /// Current chain quest number; `9` means the chain is finished.
    pub chain_no: u32,
    /// Progress on the current chain quest.
    pub step: u32,
    /// Optional active side quest: `(pool_index, step)`.
    pub side: Option<(usize, u32)>,
}

impl Default for QuestState {
    fn default() -> Self {
        Self {
            schema_version: crate::storage::SCHEMA_VERSION,
            chain_no: 1,
            step: 0,
            side: None,
        }
    }
}

impl QuestState {
    /// Definition of the current chain quest (`None` once finished).
    #[must_use]
    pub fn current_def(&self) -> Option<&'static QuestDef> {
        chain_def(self.chain_no)
    }

    /// True when the main chain is complete (`chain_no > 8`).
    #[must_use]
    pub fn chain_complete(&self) -> bool {
        self.current_def().is_none()
    }

    /// Advances the current quest when `event_type` matches. Returns
    /// true exactly on the call that completes the quest.
    pub fn progress_event(&mut self, event_type: &str) -> bool {
        let Some(def) = self.current_def() else {
            return false;
        };
        if def.quest_type != event_type {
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

    /// True when the active side quest reached its `need`.
    #[must_use]
    pub fn side_ready(&self) -> bool {
        self.side
            .and_then(|(index, step)| pool_def(index).map(|def| step >= def.need))
            .unwrap_or(false)
    }

    /// Claims a finished side quest: returns its reward ([`SIDE_REWARD`])
    /// and starts pool quest `next_index` in its place. `None` (nothing
    /// changes) when no side quest is active or it is unfinished.
    pub fn clear_side(&mut self, next_index: usize) -> Option<QuestReward> {
        if !self.side_ready() {
            return None;
        }
        self.side = None;
        self.start_side(next_index);
        Some(SIDE_REWARD)
    }

    /// Applies a `<state>` quest delta:
    /// `step_add`/`advance`/`progress` increments (clamped to need),
    /// `complete`/`clear` forces completion. Returns true when the
    /// current chain quest reached `need` through this delta.
    pub fn apply_delta(&mut self, delta: &Value) -> bool {
        let Some(def) = self.current_def() else {
            return false;
        };
        let force = delta
            .get("complete")
            .and_then(Value::as_bool)
            .or_else(|| delta.get("clear").and_then(Value::as_bool))
            .unwrap_or(false);
        if force {
            self.step = def.need;
            return true;
        }
        let add = ["step_add", "advance", "progress"]
            .iter()
            .filter_map(|key| delta.get(*key))
            .find_map(parse_delta_count);
        if let Some(add) = add {
            self.step = self.step.saturating_add(add).min(def.need);
            return self.step >= def.need;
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn chain_has_eight_quests_ending_with_sail() {
        assert_eq!(CHAIN.len(), 8);
        assert_eq!(chain_def(8).expect("quest 8").quest_type, "sail");
        assert_eq!(chain_def(9), None);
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
        assert_eq!(reward_for(99), reward_for(8));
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
