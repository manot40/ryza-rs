//! RPG rules: stamina, gold, exp/levels, bags, apple slots, sailing.
//!
//! Pure by design: clock and cheat flag are parameters, and the caller
//! persists via [`crate::storage::JsonStore`] after a mutation.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Item kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    /// Raw material.
    Mat,
    /// Crafting part.
    Part,
    /// Consumable tool.
    Tool,
    /// Quest treasure.
    Treasure,
}

/// One row of the 15-item catalog.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ItemDef {
    /// Catalog id used by `<state>` deltas and saves.
    pub id: &'static str,
    /// Canonical (Japanese) name; localized names come from the game-content catalog.
    pub name: &'static str,
    /// Sell value in gold.
    pub value: u32,
    /// Item kind.
    pub kind: ItemKind,
    /// Stamina restored when used (tools only).
    pub stamina: Option<u32>,
    /// Battle power bonus (tools only).
    pub battle: Option<u32>,
}

/// The 15-item catalog. Ids are the constrained set injected into the LLM
/// `<state>` schema so the model cannot hallucinate item ids.
pub const ITEMS: &[ItemDef] = &[
    ItemDef {
        id: "emeralia",
        name: "エメラリア草",
        value: 12,
        kind: ItemKind::Mat,
        stamina: None,
        battle: None,
    },
    ItemDef {
        id: "uni",
        name: "うに",
        value: 18,
        kind: ItemKind::Mat,
        stamina: None,
        battle: None,
    },
    ItemDef {
        id: "wasser",
        name: "蒸留水",
        value: 6,
        kind: ItemKind::Mat,
        stamina: None,
        battle: None,
    },
    ItemDef {
        id: "honey",
        name: "森のはちみつ",
        value: 22,
        kind: ItemKind::Mat,
        stamina: None,
        battle: None,
    },
    ItemDef {
        id: "shell",
        name: "輝きの貝殻",
        value: 16,
        kind: ItemKind::Mat,
        stamina: None,
        battle: None,
    },
    ItemDef {
        id: "ore",
        name: "魔石鉱のかけら",
        value: 30,
        kind: ItemKind::Mat,
        stamina: None,
        battle: None,
    },
    ItemDef {
        id: "mushroom",
        name: "元気茸",
        value: 20,
        kind: ItemKind::Mat,
        stamina: None,
        battle: None,
    },
    ItemDef {
        id: "driftwood",
        name: "漂流WOOD",
        value: 25,
        kind: ItemKind::Part,
        stamina: None,
        battle: None,
    },
    ItemDef {
        id: "ironwood",
        name: "堅鉄の木目",
        value: 45,
        kind: ItemKind::Part,
        stamina: None,
        battle: None,
    },
    ItemDef {
        id: "cloth",
        name: "帆布布切れ",
        value: 35,
        kind: ItemKind::Part,
        stamina: None,
        battle: None,
    },
    ItemDef {
        id: "bottle",
        name: "回復のボトル",
        value: 60,
        kind: ItemKind::Tool,
        stamina: Some(25),
        battle: None,
    },
    ItemDef {
        id: "bomb",
        name: "爆弾瓶",
        value: 48,
        kind: ItemKind::Tool,
        stamina: None,
        battle: Some(2),
    },
    ItemDef {
        id: "charm",
        name: "お守りの指輪",
        value: 90,
        kind: ItemKind::Tool,
        stamina: None,
        battle: Some(3),
    },
    ItemDef {
        id: "relic",
        name: "古代の遺物",
        value: 150,
        kind: ItemKind::Treasure,
        stamina: None,
        battle: None,
    },
    ItemDef {
        id: "apple",
        name: "スタミナリンゴ",
        value: 40,
        kind: ItemKind::Tool,
        stamina: Some(999),
        battle: None,
    },
];

/// Looks up a catalog row by id.
#[must_use]
pub fn item_def(id: &str) -> Option<&'static ItemDef> {
    ITEMS.iter().find(|def| def.id == id)
}

/// Catalog sell value; unknown ids are worth 10.
#[must_use]
pub fn item_value(id: &str) -> u32 {
    item_def(id).map_or(10, |def| def.value)
}

/// Number of apple stamina slots.
pub const APPLE_SLOTS: usize = 5;

/// Bag size tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum BagSize {
    /// 6 slots.
    Small,
    /// 12 slots (default).
    #[default]
    Normal,
    /// 24 slots.
    Large,
    /// 40 slots.
    Huge,
}

impl BagSize {
    /// All tiers in upgrade order.
    pub const ORDER: [Self; 4] = [Self::Small, Self::Normal, Self::Large, Self::Huge];

    /// Slot capacity.
    #[must_use]
    pub fn capacity(self) -> usize {
        match self {
            Self::Small => 6,
            Self::Normal => 12,
            Self::Large => 24,
            Self::Huge => 40,
        }
    }

    /// Next tier up, or `None` at max.
    #[must_use]
    pub fn next(self) -> Option<Self> {
        Self::ORDER
            .windows(2)
            .find(|pair| pair[0] == self)
            .map(|pair| pair[1])
    }

    /// Gold cost to upgrade *into* this tier.
    #[must_use]
    pub fn upgrade_cost(self) -> Option<u32> {
        match self {
            Self::Small => None,
            Self::Normal => Some(150),
            Self::Large => Some(600),
            Self::Huge => Some(1500),
        }
    }
}

/// Which inventory a mutation targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BagOwner {
    /// The player's bag.
    You,
    /// Ryza's bag.
    Ryza,
}

/// One inventory stack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemStack {
    /// Catalog id.
    pub id: String,
    /// Stack count (`1..=99`).
    pub count: u32,
}

/// Short diary line kept in game state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameMemoryEntry {
    /// Epoch milliseconds when remembered.
    pub at_ms: i64,
    /// Trimmed line (max 120 chars).
    pub text: String,
}

/// Persistent game state (`state/game.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameState {
    /// On-disk schema version.
    pub schema_version: u32,
    /// Total accumulated exp.
    pub exp_total: u32,
    /// Current stamina (`0..=max_stamina`).
    pub stamina: u32,
    /// Gold balance (never negative).
    pub money: i64,
    /// Gold ever received (spending does not lower it).
    pub money_earned_total: u64,
    /// Player bag tier.
    pub bag_you: BagSize,
    /// Ryza bag tier.
    pub bag_ryza: BagSize,
    /// Player inventory stacks.
    pub inventory: Vec<ItemStack>,
    /// Ryza inventory stacks.
    pub ryza_inventory: Vec<ItemStack>,
    /// NPC ids Ryza has met.
    pub met_charas: Vec<String>,
    /// Sorted `a|b` pairs met together.
    pub met_pairs: Vec<String>,
    /// Recent diary lines (max 80, each max 120 chars).
    pub memory: Vec<GameMemoryEntry>,
    /// Free-form flags written by `<state>` deltas.
    pub flags: BTreeMap<String, Value>,
    /// Has left Kurken Island (unlocks areas beyond `area_01`).
    pub sailed: bool,
    /// Opaque quest delta payload passthrough.
    pub quest: Option<Value>,
    /// Welcome-mission activity counters by activity key.
    pub welcome_activity: BTreeMap<String, u32>,
}

impl Default for GameState {
    /// Starter state: starter stacks, 30G, stamina full for level 1 (60).
    fn default() -> Self {
        let mut state = Self {
            schema_version: crate::storage::SCHEMA_VERSION,
            exp_total: 0,
            stamina: 0,
            money: 30,
            money_earned_total: 0,
            bag_you: BagSize::Normal,
            bag_ryza: BagSize::Normal,
            inventory: vec![
                ItemStack {
                    id: "emeralia".to_owned(),
                    count: 3,
                },
                ItemStack {
                    id: "wasser".to_owned(),
                    count: 2,
                },
            ],
            ryza_inventory: vec![
                ItemStack {
                    id: "emeralia".to_owned(),
                    count: 2,
                },
                ItemStack {
                    id: "uni".to_owned(),
                    count: 1,
                },
                ItemStack {
                    id: "wasser".to_owned(),
                    count: 3,
                },
                ItemStack {
                    id: "honey".to_owned(),
                    count: 1,
                },
            ],
            met_charas: Vec::new(),
            met_pairs: Vec::new(),
            memory: Vec::new(),
            flags: BTreeMap::new(),
            sailed: false,
            quest: None,
            welcome_activity: BTreeMap::new(),
        };
        state.stamina = state.max_stamina();
        state
    }
}

/// Level for total exp: `1 + floor(sqrt(exp / 30))`.
#[must_use]
pub fn level_for_exp(exp_total: u32) -> u32 {
    1 + ((f64::from(exp_total) / 30.0).sqrt() as u32)
}

/// Max stamina for total exp: `min(140, 50 + level * 10)`.
#[must_use]
pub fn stamina_max_for_exp(exp_total: u32) -> u32 {
    (50 + level_for_exp(exp_total) * 10).min(140)
}

/// Merges raw `(id, count)` pairs into stacks clamped to `1..=99`
///.
#[must_use]
pub fn sanitize_stacks(raw: &[(String, i64)]) -> Vec<ItemStack> {
    let mut out: Vec<ItemStack> = Vec::new();
    for (id, count) in raw {
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
        let clamped = (*count).clamp(1, 99) as u32;
        if let Some(existing) = out.iter_mut().find(|stack| stack.id == id) {
            existing.count = existing.count.saturating_add(clamped).min(99);
        } else {
            out.push(ItemStack {
                id: id.to_owned(),
                count: clamped,
            });
        }
    }
    out
}

impl GameState {
    /// Current level.
    #[must_use]
    pub fn level(&self) -> u32 {
        level_for_exp(self.exp_total)
    }

    /// Current max stamina.
    #[must_use]
    pub fn max_stamina(&self) -> u32 {
        stamina_max_for_exp(self.exp_total)
    }

    /// `(into_level, span)` exp progress inside the current level.
    #[must_use]
    pub fn exp_into_level(&self) -> (u32, u32) {
        let level = self.level();
        let lower = 30 * (level - 1) * (level - 1);
        let upper = 30 * level * level;
        (self.exp_total.saturating_sub(lower), (upper - lower).max(1))
    }

    /// Stamina per apple slot: `ceil(max / APPLE_SLOTS)`.
    #[must_use]
    pub fn apple_size(&self) -> u32 {
        self.max_stamina().div_ceil(APPLE_SLOTS as u32)
    }

    /// `(filled_slots, total_slots, stamina_per_slot)`; cheat fills all.
    #[must_use]
    pub fn apples(&self, cheat: bool) -> (usize, usize, u32) {
        let size = self.apple_size();
        let filled = if cheat {
            APPLE_SLOTS
        } else {
            self.stamina.div_ceil(size.max(1)) as usize
        };
        (filled.min(APPLE_SLOTS), APPLE_SLOTS, size)
    }

    /// Fill of each apple, first to last (`0.0..=1.0`); cheat fills all.
    #[must_use]
    pub fn apple_fills(&self, cheat: bool) -> [f32; APPLE_SLOTS] {
        if cheat {
            return [1.0; APPLE_SLOTS];
        }
        let slot = self.max_stamina().max(1) as f32 / APPLE_SLOTS as f32;
        std::array::from_fn(|i| (self.stamina as f32 / slot - i as f32).clamp(0.0, 1.0))
    }

    /// Stamina cost of a turn by mode/style.
    #[must_use]
    pub fn turn_cost(mode: Option<&str>, style: Option<&str>, cheat: bool) -> u32 {
        if cheat {
            return 0;
        }
        let mut cost = 1;
        match mode {
            Some("story" | "immersive") => cost = 2,
            Some("asmr") => cost = 3,
            _ => {}
        }
        if style != Some("text") {
            cost += 1;
        }
        cost
    }

    /// True when stamina covers `cost` (or cheat is on).
    #[must_use]
    pub fn can_act(&self, cost: u32, cheat: bool) -> bool {
        cheat || self.stamina >= cost
    }

    /// Spends stamina; returns false (no change) when unaffordable.
    pub fn spend(&mut self, cost: u32, cheat: bool) -> bool {
        if cost == 0 || cheat {
            return true;
        }
        if self.stamina < cost {
            return false;
        }
        self.stamina -= cost;
        true
    }

    /// Restores stamina, clamped to max.
    pub fn restore(&mut self, amount: u32) {
        self.stamina = self.stamina.saturating_add(amount).min(self.max_stamina());
    }

    /// Full refill (sleeping at home, daily reward).
    pub fn refill(&mut self) {
        self.stamina = self.max_stamina();
    }

    /// True when Ryza would faint: stamina empty and no cheat.
    #[must_use]
    pub fn faint(&self, cheat: bool) -> bool {
        !cheat && self.stamina == 0
    }

    /// True when cheat is on or the balance covers `cost`.
    #[must_use]
    pub fn can_pay(&self, cost: i64, cheat: bool) -> bool {
        cheat || self.money >= cost
    }

    /// Adds/removes gold; balance never drops below 0, and negative
    /// deltas are ignored entirely under cheat.
    pub fn add_money(&mut self, delta: i64, cheat: bool) {
        if cheat && delta < 0 {
            return;
        }
        self.money = (self.money + delta).max(0);
        self.money_earned_total = self
            .money_earned_total
            .saturating_add(u64::try_from(delta).unwrap_or(0));
    }

    /// Adds exp; on level-up grants +10 stamina per level and remembers
    /// it. Returns whether a level was gained.
    pub fn add_exp(&mut self, delta: i64, at_ms: i64) -> bool {
        let before = self.level();
        let next = i64::from(self.exp_total) + delta;
        self.exp_total = next.max(0) as u32;
        let after = self.level();
        if after > before {
            let gained = 10 * (after - before);
            self.stamina = self.stamina.saturating_add(gained).min(self.max_stamina());
            self.remember(&format!("Lv{after} reached!"), at_ms);
        }
        after > before
    }

    fn stacks(&self, owner: BagOwner) -> &Vec<ItemStack> {
        match owner {
            BagOwner::You => &self.inventory,
            BagOwner::Ryza => &self.ryza_inventory,
        }
    }

    fn stacks_mut(&mut self, owner: BagOwner) -> &mut Vec<ItemStack> {
        match owner {
            BagOwner::You => &mut self.inventory,
            BagOwner::Ryza => &mut self.ryza_inventory,
        }
    }

    /// Bag tier for `owner`.
    #[must_use]
    pub fn bag_size(&self, owner: BagOwner) -> BagSize {
        match owner {
            BagOwner::You => self.bag_you,
            BagOwner::Ryza => self.bag_ryza,
        }
    }

    /// Slot capacity for `owner`'s bag.
    #[must_use]
    pub fn bag_capacity(&self, owner: BagOwner) -> usize {
        self.bag_size(owner).capacity()
    }

    /// Total count of `id` across stacks (usually one stack).
    #[must_use]
    pub fn count_item(&self, owner: BagOwner, id: &str) -> u32 {
        self.stacks(owner)
            .iter()
            .filter(|stack| stack.id == id)
            .fold(0u32, |sum, stack| sum.saturating_add(stack.count))
    }

    /// Adds items. Existing stack tops up (max 99); a new stack needs a
    /// free slot — when the bag is full the count folds into the first
    /// stack instead of being lost.
    pub fn add_item(&mut self, owner: BagOwner, id: &str, count: u32) -> bool {
        let id = id.trim();
        if id.is_empty() || count == 0 {
            return false;
        }
        let capacity = self.bag_capacity(owner);
        let stacks = self.stacks_mut(owner);
        if let Some(stack) = stacks.iter_mut().find(|stack| stack.id == id) {
            stack.count = stack.count.saturating_add(count).min(99);
            return true;
        }
        if stacks.len() >= capacity {
            if let Some(first) = stacks.first_mut() {
                first.count = first.count.saturating_add(count).min(99);
                return true;
            }
            return false;
        }
        stacks.push(ItemStack {
            id: id.to_owned(),
            count: count.min(99),
        });
        true
    }

    /// Removes `count` of `id`; false (no change) when short.
    pub fn remove_item(&mut self, owner: BagOwner, id: &str, count: u32) -> bool {
        let needed = count.max(1);
        if self.count_item(owner, id) < needed {
            return false;
        }
        let mut left = needed;
        let stacks = self.stacks_mut(owner);
        stacks.retain_mut(|stack| {
            if stack.id == id && left > 0 {
                let take = left.min(stack.count);
                left -= take;
                stack.count -= take;
                stack.count > 0
            } else {
                true
            }
        });
        true
    }

    /// Pays the upgrade cost and bumps `owner`'s bag tier.
    pub fn upgrade_bag(&mut self, owner: BagOwner, cheat: bool) -> bool {
        let Some(next) = self.bag_size(owner).next() else {
            return false;
        };
        let cost = i64::from(next.upgrade_cost().unwrap_or(0));
        if !self.can_pay(cost, cheat) {
            return false;
        }
        self.add_money(-cost, cheat);
        match owner {
            BagOwner::You => self.bag_you = next,
            BagOwner::Ryza => self.bag_ryza = next,
        }
        true
    }

    /// Records met NPCs `(id, display_name)` plus sorted pair keys.
    /// Returns the display names newly met.
    pub fn meet_charas(&mut self, npcs: &[(String, String)]) -> Vec<String> {
        let mut added = Vec::new();
        for (id, name) in npcs {
            if id.is_empty() || self.met_charas.iter().any(|met| met == id) {
                continue;
            }
            self.met_charas.push(id.clone());
            added.push(if name.is_empty() {
                id.clone()
            } else {
                name.clone()
            });
        }
        for i in 0..npcs.len() {
            for j in (i + 1)..npcs.len() {
                let mut pair = [npcs[i].0.as_str(), npcs[j].0.as_str()];
                pair.sort_unstable();
                let key = pair.join("|");
                if !self.met_pairs.contains(&key) {
                    self.met_pairs.push(key);
                }
            }
        }
        added
    }

    /// Appends a diary line (trimmed, max 120 chars, max 80 entries).
    pub fn remember(&mut self, text: &str, at_ms: i64) {
        let text: String = text.trim().chars().take(120).collect();
        if text.is_empty() {
            return;
        }
        self.memory.push(GameMemoryEntry { at_ms, text });
        if self.memory.len() > 80 {
            let excess = self.memory.len() - 80;
            self.memory.drain(0..excess);
        }
    }

    /// Applies a parsed `<state>` game delta, except quest routing:
    /// a `"quest"` tag is returned for the caller to route.
    /// Returns applied-change tags (`stamina±n`, `exp±n`, ...).
    pub fn apply_delta(&mut self, delta: &Value, cheat: bool, at_ms: i64) -> Vec<String> {
        let Some(delta) = delta.as_object() else {
            return Vec::new();
        };
        let mut applied: Vec<String> = Vec::new();
        // Delta fields are integers by construction; fractional JSON
        // numbers are truncated by `as_i64` rather than rounded.
        let num = |key: &str| -> Option<i64> { delta.get(key).and_then(Value::as_i64) };

        if let Some(set) = num("stamina_set") {
            self.stamina = set.clamp(0, i64::from(self.max_stamina())) as u32;
            applied.push(format!("stamina={}", self.stamina));
        } else if let Some(sd) = num("stamina_delta").or_else(|| num("stamina")) {
            if sd > 0 {
                self.restore(sd.min(i64::from(self.max_stamina())) as u32);
                applied.push(format!("stamina+{sd}"));
            } else if sd < 0 && !cheat {
                let next = i64::from(self.stamina) + sd;
                self.stamina = next.clamp(0, i64::from(self.max_stamina())) as u32;
                applied.push(format!("stamina{sd}"));
            }
        }

        if let Some(ed) = num("exp_delta").or_else(|| num("exp")) {
            let clamped = ed.clamp(-500, 500);
            self.add_exp(clamped, at_ms);
            applied.push(if clamped >= 0 {
                format!("exp+{clamped}")
            } else {
                format!("exp{clamped}")
            });
        }

        if let Some(set) = num("money_set") {
            self.money = set.max(0);
            applied.push(format!("money={}", self.money));
        } else if let Some(md) = num("money_delta").or_else(|| num("money")) {
            let clamped = md.clamp(-2000, 2000);
            self.add_money(clamped, cheat);
            applied.push(if clamped >= 0 {
                format!("money+{clamped}")
            } else {
                format!("money{clamped}")
            });
        }

        let apply_items = |state: &mut Self,
                           keys: &[&str],
                           owner: BagOwner,
                           adding: bool,
                           applied: &mut Vec<String>| {
            let Some(key) = keys
                .iter()
                .find(|k| delta.get(**k).is_some_and(Value::is_array))
            else {
                return;
            };
            let Value::Array(items) = &delta[*key] else {
                return;
            };
            for entry in items {
                let (id, count) = parse_item_entry(entry);
                if id.is_empty() {
                    continue;
                }
                let ok = if adding {
                    state.add_item(owner, &id, count)
                } else {
                    state.remove_item(owner, &id, count)
                };
                if ok {
                    applied.push(format!("{}:{id}", keys[0]));
                }
            }
        };
        apply_items(
            self,
            &["inventory_added", "inventory_add"],
            BagOwner::You,
            true,
            &mut applied,
        );
        apply_items(
            self,
            &["ryza_inventory_added", "ryza_inventory_add"],
            BagOwner::Ryza,
            true,
            &mut applied,
        );
        apply_items(
            self,
            &["inventory_removed", "inventory_remove"],
            BagOwner::You,
            false,
            &mut applied,
        );
        apply_items(
            self,
            &["ryza_inventory_removed", "ryza_inventory_remove"],
            BagOwner::Ryza,
            false,
            &mut applied,
        );

        if let Some(met) = delta
            .get("met_chara_add")
            .filter(|v| v.is_array())
            .or_else(|| delta.get("meet_charas").filter(|v| v.is_array()))
            && let Value::Array(entries) = met
        {
            let npcs: Vec<(String, String)> = entries.iter().map(parse_chara_entry).collect();
            self.meet_charas(&npcs);
            applied.push("met".to_owned());
        }

        if let Some(Value::Array(lines)) = delta.get("memory_add") {
            for line in lines {
                if let Some(text) = line.as_str() {
                    self.remember(text, at_ms);
                }
            }
            applied.push("memory".to_owned());
        }

        if let Some(Value::Object(flags)) = delta.get("flags") {
            for (key, value) in flags {
                self.flags.insert(key.clone(), value.clone());
            }
            applied.push("flags".to_owned());
        }

        if delta.contains_key("quest") {
            applied.push("quest".to_owned());
        }
        applied
    }

    /// Japanese prompt block for the prompt compiler, using canonical
    /// catalog item names.
    #[must_use]
    pub fn prompt_block(&self, cheat: bool) -> String {
        fn brief(stacks: &[ItemStack]) -> String {
            if stacks.is_empty() {
                return "（空）".to_owned();
            }
            stacks
                .iter()
                .map(|stack| {
                    let name = item_def(&stack.id).map_or(stack.id.as_str(), |def| def.name);
                    format!("{}×{}", name, stack.count)
                })
                .collect::<Vec<_>>()
                .join("、")
        }
        let mut lines = vec![
            "## ゲーム状態".to_owned(),
            format!("- レベル {}（累計経験値 {}）", self.level(), self.exp_total),
            if cheat {
                "- スタミナ ∞：活動や戦闘で減る。ゼロだとあたしは気絶しちゃう。".to_owned()
            } else {
                format!(
                    "- スタミナ {}/{}：活動や戦闘で減る。ゼロだとあたしは気絶しちゃう。",
                    self.stamina,
                    self.max_stamina()
                )
            },
            if cheat {
                "- 所持金 ∞G（この世界のお金）".to_owned()
            } else {
                format!("- 所持金 {}G（この世界のお金）", self.money)
            },
            format!("- あなたのバッグ：{}", brief(&self.inventory)),
            format!("- あたしのバッグ：{}", brief(&self.ryza_inventory)),
            format!("- 出会った人々 {} 人", self.met_charas.len()),
        ];
        if !self.memory.is_empty() {
            let recent: Vec<&str> = self
                .memory
                .iter()
                .rev()
                .take(6)
                .map(|e| e.text.as_str())
                .collect();
            let mut excerpt = recent;
            excerpt.reverse();
            lines.push(format!("- 記憶（抜粋）：{}", excerpt.join(" / ")));
        }
        lines.join("\n")
    }
}

fn parse_item_entry(entry: &Value) -> (String, u32) {
    match entry {
        Value::String(id) => (id.clone(), 1),
        Value::Object(obj) => {
            let id = obj
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let count = obj
                .get("count")
                .or_else(|| obj.get("n"))
                .and_then(Value::as_i64)
                .unwrap_or(1);
            (id, count.max(1) as u32)
        }
        _ => (String::new(), 1),
    }
}

fn parse_chara_entry(entry: &Value) -> (String, String) {
    match entry {
        Value::String(id) => (id.clone(), id.clone()),
        Value::Object(obj) => {
            let id = obj
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(&id)
                .to_owned();
            (id, name)
        }
        _ => (entry.to_string(), entry.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn add_money_tracks_cumulative_earnings_only_on_positive_deltas() {
        let mut game = GameState::default();
        game.add_money(50, false);
        game.add_money(-20, false);
        game.add_money(30, true);
        assert_eq!(game.money_earned_total, 80);
    }

    #[test]
    fn level_curve_matches_legacy_formula() {
        assert_eq!(level_for_exp(0), 1);
        assert_eq!(level_for_exp(29), 1);
        assert_eq!(level_for_exp(30), 2);
        assert_eq!(level_for_exp(120), 3);
        assert_eq!(stamina_max_for_exp(0), 60);
    }

    #[test]
    fn default_state_has_legacy_starter_inventory() {
        let state = GameState::default();
        assert_eq!(state.money, 30);
        assert_eq!(state.stamina, 60);
        assert_eq!(state.count_item(BagOwner::You, "wasser"), 2);
        assert_eq!(state.count_item(BagOwner::Ryza, "honey"), 1);
    }

    #[test]
    fn spend_fails_without_enough_stamina() {
        let mut state = GameState::default();
        assert!(!state.spend(999, false));
        assert_eq!(state.stamina, 60);
        assert!(state.spend(10, false));
        assert_eq!(state.stamina, 50);
    }

    #[test]
    fn cheat_makes_spend_and_negative_money_free() {
        let mut state = GameState::default();
        assert!(state.spend(999, true));
        state.add_money(-500, true);
        assert_eq!(state.money, 30);
        assert!(!state.faint(true));
    }

    #[test]
    fn add_exp_level_up_grants_stamina_and_remembers() {
        let mut state = GameState {
            stamina: 10,
            ..GameState::default()
        };
        assert!(state.add_exp(30, 1_000));
        assert_eq!(state.level(), 2);
        assert_eq!(state.stamina, 20);
        assert_eq!(state.memory.last().expect("memory").text, "Lv2 reached!");
    }

    #[test]
    fn add_item_tops_up_existing_stack_to_99() {
        let mut state = GameState::default();
        assert!(state.add_item(BagOwner::You, "wasser", 500));
        assert_eq!(state.count_item(BagOwner::You, "wasser"), 99);
    }

    #[test]
    fn remove_item_fails_cleanly_when_short() {
        let mut state = GameState::default();
        assert!(!state.remove_item(BagOwner::You, "relic", 1));
        assert!(state.remove_item(BagOwner::You, "emeralia", 3));
        assert_eq!(state.count_item(BagOwner::You, "emeralia"), 0);
    }

    #[test]
    fn upgrade_bag_charges_next_tier_cost() {
        // Normal -> Large costs 600.
        let mut state = GameState {
            money: 600,
            ..GameState::default()
        };
        assert!(state.upgrade_bag(BagOwner::You, false));
        assert_eq!(state.bag_you, BagSize::Large);
        assert_eq!(state.money, 0);
        assert!(!state.upgrade_bag(BagOwner::You, false));
    }

    #[test]
    fn meet_charas_records_pairs_sorted() {
        let mut state = GameState::default();
        let added = state.meet_charas(&[
            ("npc_b".to_owned(), "B".to_owned()),
            ("npc_a".to_owned(), "A".to_owned()),
        ]);
        assert_eq!(added, vec!["B".to_owned(), "A".to_owned()]);
        assert_eq!(state.met_pairs, vec!["npc_a|npc_b".to_owned()]);
    }

    #[test]
    fn remember_truncates_and_caps_history() {
        let mut state = GameState::default();
        for i in 0..90 {
            state.remember(&format!("line {i}"), i);
        }
        assert_eq!(state.memory.len(), 80);
        assert_eq!(state.memory[0].text, "line 10");
    }

    #[test]
    fn apply_delta_clamps_and_applies_legacy_ranges() {
        let mut state = GameState::default();
        let applied = state.apply_delta(
            &json!({
                "stamina_delta": -5,
                "exp_delta": 9999,
                "money_delta": -99999,
                "inventory_added": ["ore", {"id": "bottle", "count": 2}],
            }),
            false,
            42,
        );
        // 60 - 5 stamina, then +40 for leveling 1 -> 5 at 500 exp.
        assert_eq!(state.stamina, 95);
        assert_eq!(state.exp_total, 500);
        assert_eq!(state.money, 0);
        assert_eq!(state.count_item(BagOwner::You, "ore"), 1);
        assert_eq!(state.count_item(BagOwner::You, "bottle"), 2);
        assert!(!applied.iter().any(|tag| tag == "quest"));
    }

    #[test]
    fn sanitize_stacks_merges_and_clamps_counts() {
        let stacks = sanitize_stacks(&[
            ("ore".to_owned(), 0),
            ("ore".to_owned(), 95),
            ("".to_owned(), 3),
            ("uni".to_owned(), -4),
        ]);
        assert_eq!(stacks.len(), 2);
        assert_eq!(stacks[0].count, 96);
        assert_eq!(stacks[1].count, 1);
    }

    #[test]
    fn apple_fills_clamps_bounds_and_partial_slots() {
        let mut game = GameState::default(); // Lv1: max 60, 12 per apple
        assert_eq!(game.apple_fills(false), [1.0; APPLE_SLOTS]);

        game.stamina = 0;
        assert_eq!(game.apple_fills(false), [0.0; APPLE_SLOTS]);
        assert_eq!(game.apple_fills(true), [1.0; APPLE_SLOTS]);

        game.stamina = 30;
        assert_eq!(game.apple_fills(false), [1.0, 1.0, 0.5, 0.0, 0.0]);

        game.stamina = 999;
        assert_eq!(game.apple_fills(false), [1.0; APPLE_SLOTS]);
    }
}
