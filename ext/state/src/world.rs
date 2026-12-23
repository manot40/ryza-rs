//! World hierarchy (areas/fields/stages) and deterministic NPC placement.
//! Shapes follow the shipped `_index/world_hierarchy.json` / `_index/npc_placement.json` files.
//!
//! Placement is pure in `(npc, day)`: same inputs, same map — saves and
//! UI rely on placements not reshuffling between loads.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use shared::TimeOfDay;

/// One stage within a field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldStage {
    /// Stage id (`stage_01_001_04`).
    pub id: String,
    /// Display name.
    pub name: String,
}

/// One field within an area.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldField {
    /// Field id (`field_01_001`).
    pub id: String,
    /// Display name.
    pub name: String,
    /// Stages in this field.
    #[serde(default)]
    pub stages: Vec<WorldStage>,
}

/// One world area.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldArea {
    /// Area id (`area_01`..`area_05`).
    pub id: String,
    /// Display name.
    pub name: String,
    /// Fields in this area.
    #[serde(default)]
    pub fields: Vec<WorldField>,
}

/// Parsed `world_hierarchy.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WorldHierarchy {
    /// All areas.
    #[serde(default)]
    pub areas: Vec<WorldArea>,
}

/// Weighted base location for an NPC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpcBase {
    /// Stage the NPC is based at (mutually exclusive with `field_id`).
    #[serde(rename = "stageId", default, skip_serializing_if = "Option::is_none")]
    pub stage_id: Option<String>,
    /// Field the NPC is based in (stage picked deterministically).
    #[serde(rename = "fieldId", default, skip_serializing_if = "Option::is_none")]
    pub field_id: Option<String>,
    /// Weight percent.
    #[serde(default)]
    pub pct: f64,
}

/// Drift probabilities from home stage, percents.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct NpcMove {
    /// Percent chance to be in another area.
    #[serde(default)]
    pub area: f64,
    /// Percent chance to be in another field of the same area.
    #[serde(default)]
    pub field: f64,
    /// Percent chance to be in another stage of the same field.
    #[serde(default)]
    pub stage: f64,
}

/// Companion follow rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpcCompanion {
    /// Companion NPC id.
    pub id: String,
    /// Percent chance to follow.
    #[serde(default)]
    pub pct: f64,
}

/// One NPC definition from `npc_placement.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpcDef {
    /// NPC id (`npc_ryza`, ...).
    pub id: String,
    /// Display name.
    #[serde(default)]
    pub name: String,
    /// Resolution order for companion overrides (ascending).
    #[serde(rename = "resolveOrder", default)]
    pub resolve_order: i64,
    /// Weighted home bases.
    #[serde(default)]
    pub bases: Vec<NpcBase>,
    /// Companion follow rules.
    #[serde(default)]
    pub companions: Vec<NpcCompanion>,
    /// Drift probabilities.
    #[serde(rename = "move", default)]
    pub drift: NpcMove,
    /// Optional flavor note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Parsed `npc_placement.json` (the `_note` field is ignored).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct NpcPlacement {
    /// All NPC definitions.
    #[serde(default)]
    pub npcs: Vec<NpcDef>,
}

/// A located stage with its parents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageLocation {
    /// Area id.
    pub area_id: String,
    /// Area display name.
    pub area: String,
    /// Field id.
    pub field_id: String,
    /// Field display name.
    pub field: String,
    /// Stage id.
    pub stage_id: String,
    /// Stage display name.
    pub stage: String,
}

/// An NPC present somewhere on a given day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NpcPresence {
    /// NPC id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Flavor note (may be empty).
    pub note: String,
    /// Stage id where present.
    pub stage_id: String,
}

/// FNV-1a seed hash scaled to `0.0..100.0`. Seeds are ASCII ids, so
/// byte == char code.
///
/// Must stay stable across versions: placements derive from it, so
/// changing the hash reshuffles every NPC for every day.
#[must_use]
pub fn hash_seed(seed: &str) -> f64 {
    let mut h: u32 = 2_166_136_261;
    for byte in seed.bytes() {
        h ^= u32::from(byte);
        h = h.wrapping_mul(16_777_619);
    }
    f64::from(h % 10_000) / 100.0
}

fn pick<'a, T>(items: &'a [T], seed: &str) -> Option<&'a T> {
    if items.is_empty() {
        return None;
    }
    let idx = ((hash_seed(seed) / 100.0) * items.len() as f64) as usize % items.len();
    items.get(idx)
}

/// Loaded world + NPC placement data (owned, `'static` friendly).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WorldData {
    hierarchy: WorldHierarchy,
    npcs: NpcPlacement,
}

impl WorldData {
    /// Builds from parsed hierarchy + placement documents.
    #[must_use]
    pub fn new(hierarchy: WorldHierarchy, npcs: NpcPlacement) -> Self {
        Self { hierarchy, npcs }
    }

    /// Parses both documents from JSON text.
    pub fn from_json(
        hierarchy_json: &str,
        placement_json: &str,
    ) -> Result<Self, serde_json::Error> {
        Ok(Self::new(
            serde_json::from_str(hierarchy_json)?,
            serde_json::from_str(placement_json)?,
        ))
    }

    /// All areas.
    #[must_use]
    pub fn areas(&self) -> &[WorldArea] {
        &self.hierarchy.areas
    }

    /// Total stage count across all areas.
    #[must_use]
    pub fn stage_count(&self) -> usize {
        self.hierarchy
            .areas
            .iter()
            .flat_map(|area| &area.fields)
            .map(|field| field.stages.len())
            .sum()
    }

    /// Finds a stage with its area/field parents.
    #[must_use]
    pub fn find(&self, stage_id: &str) -> Option<StageLocation> {
        for area in &self.hierarchy.areas {
            for field in &area.fields {
                for stage in &field.stages {
                    if stage.id == stage_id {
                        return Some(StageLocation {
                            area_id: area.id.clone(),
                            area: area.name.clone(),
                            field_id: field.id.clone(),
                            field: field.name.clone(),
                            stage_id: stage.id.clone(),
                            stage: stage.name.clone(),
                        });
                    }
                }
            }
        }
        None
    }

    /// Area id containing `stage_id`.
    #[must_use]
    pub fn area_of(&self, stage_id: &str) -> Option<String> {
        self.find(stage_id).map(|loc| loc.area_id)
    }

    /// Field by id: `(area, field)`.
    #[must_use]
    pub fn find_field(&self, field_id: &str) -> Option<(&WorldArea, &WorldField)> {
        self.hierarchy
            .areas
            .iter()
            .flat_map(|area| area.fields.iter().map(move |field| (area, field)))
            .find(|(_, field)| field.id == field_id)
    }

    /// Stages of a field, in hierarchy order.
    pub fn stages_in_field(&self, field_id: &str) -> Vec<&WorldStage> {
        self.find_field(field_id)
            .map_or_else(Vec::new, |(_, field)| field.stages.iter().collect())
    }

    /// Every stage as a location.
    #[must_use]
    pub fn all_stages(&self) -> Vec<StageLocation> {
        let mut out = Vec::new();
        for area in &self.hierarchy.areas {
            for field in &area.fields {
                for stage in &field.stages {
                    out.push(StageLocation {
                        area_id: area.id.clone(),
                        area: area.name.clone(),
                        field_id: field.id.clone(),
                        field: field.name.clone(),
                        stage_id: stage.id.clone(),
                        stage: stage.name.clone(),
                    });
                }
            }
        }
        out
    }

    /// Island gate: everything outside `area_01` is locked until sailing
    ///.
    #[must_use]
    pub fn locked(&self, area_id: &str, sailed: bool) -> bool {
        !sailed && area_id != "area_01"
    }

    /// Deterministic NPC -> stage map for `day` and `tod`: homes last the whole
    /// day, drift and companions are rolled again in each time band.
    #[must_use]
    pub fn placement(&self, day: u32, tod: TimeOfDay) -> BTreeMap<String, String> {
        let mut ordered: Vec<&NpcDef> = self.npcs.npcs.iter().collect();
        ordered.sort_by_key(|npc| npc.resolve_order);
        let mut locations: BTreeMap<String, String> = BTreeMap::new();

        for npc in &ordered {
            if npc.bases.is_empty() {
                continue;
            }
            let home_seed = format!("home|{}|{day}", npc.id);
            let Some(base) = weighted_base(&npc.bases, &home_seed) else {
                continue;
            };
            let home = self.stage_from_base(base, &npc.id, day);
            if let Some(stage_id) = self.drift(home.as_deref(), &npc.drift, &npc.id, day, tod) {
                locations.insert(npc.id.clone(), stage_id);
            }
        }

        let band = tod.code();
        for npc in &ordered {
            let order = npc.resolve_order;
            let Some(leader_stage) = locations.get(&npc.id).cloned() else {
                continue;
            };
            for companion in &npc.companions {
                let roll = hash_seed(&format!("comp|{}|{}|{day}|{band}", npc.id, companion.id));
                let other_order = ordered
                    .iter()
                    .find(|other| other.id == companion.id)
                    .map_or(0, |other| other.resolve_order);
                if roll < companion.pct && other_order <= order {
                    locations.insert(companion.id.clone(), leader_stage.clone());
                }
            }
        }
        locations
    }

    /// NPCs present at `stage_id` on `day` at `tod`, sorted by name.
    #[must_use]
    pub fn npcs_at(&self, stage_id: &str, day: u32, tod: TimeOfDay) -> Vec<NpcPresence> {
        let locations = self.placement(day, tod);
        let mut out: Vec<NpcPresence> = locations
            .iter()
            .filter(|(_, stage)| stage.as_str() == stage_id)
            .filter_map(|(id, stage)| {
                let def = self.npcs.npcs.iter().find(|npc| npc.id == *id)?;
                Some(NpcPresence {
                    id: def.id.clone(),
                    name: if def.name.is_empty() {
                        def.id.clone()
                    } else {
                        def.name.clone()
                    },
                    note: def.note.clone().unwrap_or_default(),
                    stage_id: stage.clone(),
                })
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// NPC display name, or the id itself when unknown.
    #[must_use]
    pub fn npc_name(&self, npc_id: &str) -> String {
        self.npcs
            .npcs
            .iter()
            .find(|npc| npc.id == npc_id)
            .filter(|npc| !npc.name.is_empty())
            .map_or_else(|| npc_id.to_owned(), |npc| npc.name.clone())
    }

    fn stage_from_base(&self, base: &NpcBase, npc_id: &str, day: u32) -> Option<String> {
        if let Some(stage_id) = &base.stage_id {
            return Some(stage_id.clone());
        }
        if let Some(field_id) = &base.field_id {
            let stages = self.stages_in_field(field_id);
            let refs: Vec<&WorldStage> = stages;
            return pick(&refs, &format!("base|{npc_id}|{day}|{field_id}"))
                .map(|stage| stage.id.clone());
        }
        None
    }

    fn drift(
        &self,
        home_id: Option<&str>,
        drift: &NpcMove,
        npc_id: &str,
        day: u32,
        tod: TimeOfDay,
    ) -> Option<String> {
        let home_id = home_id?;
        let home = self.find(home_id)?;
        let band = tod.code();
        let mut roll = hash_seed(&format!("move|{npc_id}|{day}|{band}"));

        if roll < drift.area {
            let others: Vec<StageLocation> = self
                .all_stages()
                .into_iter()
                .filter(|loc| loc.area_id != home.area_id)
                .collect();
            return pick(&others, &format!("area|{npc_id}|{day}|{band}")).map_or_else(
                || Some(home_id.to_owned()),
                |loc| Some(loc.stage_id.clone()),
            );
        }
        roll -= drift.area;
        if roll < drift.field {
            let others: Vec<StageLocation> = self
                .all_stages()
                .into_iter()
                .filter(|loc| loc.area_id == home.area_id && loc.field_id != home.field_id)
                .collect();
            return pick(&others, &format!("field|{npc_id}|{day}|{band}")).map_or_else(
                || Some(home_id.to_owned()),
                |loc| Some(loc.stage_id.clone()),
            );
        }
        roll -= drift.field;
        if roll < drift.stage {
            let others: Vec<&WorldStage> = self
                .stages_in_field(&home.field_id)
                .into_iter()
                .filter(|stage| stage.id != home_id)
                .collect();
            return pick(&others, &format!("stage|{npc_id}|{day}|{band}"))
                .map_or_else(|| Some(home_id.to_owned()), |stage| Some(stage.id.clone()));
        }
        Some(home_id.to_owned())
    }
}

fn weighted_base<'a>(bases: &'a [NpcBase], seed: &str) -> Option<&'a NpcBase> {
    let total: f64 = bases.iter().map(|base| base.pct).sum();
    if total <= 0.0 {
        return bases.first();
    }
    let roll = hash_seed(seed);
    let mut acc = 0.0;
    for base in bases {
        acc += base.pct * (100.0 / total);
        if roll < acc {
            return Some(base);
        }
    }
    bases.last()
}

/// Short names used in `<state>` deltas, resolved to real stage ids.
pub const TALK_ALIASES: &[(&str, &str)] = &[
    ("home", "stage_01_001_04"),
    ("おうち", "stage_01_001_04"),
    ("うち", "stage_01_001_04"),
    ("回家", "stage_01_001_04"),
    ("家里", "stage_01_001_04"),
    ("回家睡觉", "stage_01_001_04"),
    ("莱莎的家", "stage_01_001_04"),
    ("ライザの家", "stage_01_001_04"),
    ("塔奥家", "stage_01_002_01"),
    ("タオの家", "stage_01_002_01"),
    ("tao", "stage_01_002_01"),
];

impl WorldData {
    /// Resolves a raw stage reference (id or alias) to a stage id.
    #[must_use]
    pub fn resolve_stage(&self, raw: &str) -> Option<String> {
        let raw = raw.trim();
        if self.find(raw).is_some() {
            return Some(raw.to_owned());
        }
        TALK_ALIASES
            .iter()
            .find(|(alias, _)| *alias == raw)
            .map(|(_, stage_id)| (*stage_id).to_owned())
    }
}

/// Flow-clock advancement: game hour advances by elapsed real
/// minutes times `speed` (60 = one game-hour per real minute),
/// wrapped into `0..24`.
#[must_use]
pub fn flow_hour(game_hour: f64, game_clock_at_ms: i64, now_ms: i64, speed: f64) -> f64 {
    let mut hour = if (0.0..24.0).contains(&game_hour) {
        game_hour
    } else {
        12.0
    };
    if game_clock_at_ms <= 0 {
        return hour;
    }
    let real_minutes = ((now_ms - game_clock_at_ms) as f64 / 60_000.0).max(0.0);
    let speed = if speed > 0.0 { speed } else { 60.0 };
    hour += real_minutes * speed / 60.0;
    ((hour % 24.0) + 24.0) % 24.0
}

/// True when the flow clock drives tod/hour updates (`app.timeMode == "flow"`).
#[must_use]
pub fn llm_drives_clock(time_mode: &str) -> bool {
    time_mode == "flow"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> WorldData {
        let hierarchy = r#"{"areas":[{"id":"area_01","name":"Kurken","fields":[
            {"id":"field_01_001","name":"Island","stages":[
                {"id":"stage_01_001_01","name":"Tower"},
                {"id":"stage_01_001_04","name":"Home"}]},
            {"id":"field_01_002","name":"Forest","stages":[
                {"id":"stage_01_002_01","name":"Hideout"}]}]},
            {"id":"area_02","name":"Claire","fields":[
            {"id":"field_02_001","name":"Mine","stages":[
                {"id":"stage_02_001_01","name":"Pit"}]}]}]}"#;
        let placement = r#"{"npcs":[
            {"id":"npc_ryza","name":"Ryza","resolveOrder":1,
             "bases":[{"stageId":"stage_01_001_04","pct":100}],
             "companions":[],"move":{"area":0,"field":0,"stage":0}},
            {"id":"npc_stay","name":"Stay","resolveOrder":2,
             "bases":[{"stageId":"stage_01_001_01","pct":100}],
             "companions":[],"move":{"area":0,"field":0,"stage":0}}]}"#;
        WorldData::from_json(hierarchy, placement).expect("fixture parses")
    }

    #[test]
    fn find_locates_stage_with_parents() {
        let world = fixture();
        let loc = world.find("stage_01_001_04").expect("found");
        assert_eq!(loc.area_id, "area_01");
        assert_eq!(loc.field_id, "field_01_001");
        assert_eq!(loc.stage, "Home");
        assert_eq!(world.area_of("nope"), None);
    }

    #[test]
    fn locked_gates_non_home_areas_until_sailing() {
        let world = fixture();
        assert!(world.locked("area_02", false));
        assert!(!world.locked("area_01", false));
        assert!(!world.locked("area_02", true));
    }

    #[test]
    fn placement_without_drift_keeps_npcs_home() {
        let world = fixture();
        let locations = world.placement(1, TimeOfDay::Mor);
        assert_eq!(
            locations.get("npc_ryza").map(String::as_str),
            Some("stage_01_001_04")
        );
        assert_eq!(
            locations.get("npc_stay").map(String::as_str),
            Some("stage_01_001_01")
        );
    }

    #[test]
    fn placement_is_deterministic_across_calls() {
        let world = fixture();
        assert_eq!(
            world.placement(7, TimeOfDay::Mor),
            world.placement(7, TimeOfDay::Mor)
        );
    }

    #[test]
    fn npcs_at_lists_only_guests_of_that_stage() {
        let world = fixture();
        let here = world.npcs_at("stage_01_001_04", 1, TimeOfDay::Mor);
        assert_eq!(here.len(), 1);
        assert_eq!(here[0].id, "npc_ryza");
    }

    #[test]
    fn resolve_stage_accepts_ids_and_rejects_unknown() {
        let world = fixture();
        assert_eq!(
            world.resolve_stage("stage_01_002_01").as_deref(),
            Some("stage_01_002_01")
        );
        assert_eq!(
            world.resolve_stage("home").as_deref(),
            Some("stage_01_001_04")
        );
        assert_eq!(world.resolve_stage("nowhere"), None);
    }

    #[test]
    fn flow_hour_advances_by_elapsed_real_minutes() {
        // 30 real minutes at speed 60 = +30 game hours: 12 + 30 wraps to 18.
        assert!((flow_hour(12.0, 1_000, 1_000 + 1_800_000, 60.0) - 18.0).abs() < 1e-9);
        // No anchor timestamp: hour unchanged.
        assert_eq!(flow_hour(12.0, 0, 9_999_999, 60.0), 12.0);
        // Out-of-range hour normalizes to noon.
        assert_eq!(flow_hour(99.0, 0, 0, 60.0), 12.0);
    }

    #[test]
    fn hash_seed_is_deterministic_and_scaled() {
        let a = hash_seed("home|npc_ryza|1");
        let b = hash_seed("home|npc_ryza|1");
        assert_eq!(a, b);
        assert!((0.0..100.0).contains(&a));
    }

    /// `npc_roam` always drifts from home, to any of six other stages.
    fn roaming_fixture() -> WorldData {
        let hierarchy = r#"{"areas":[{"id":"area_01","name":"A","fields":[
            {"id":"field_01_001","name":"F1","stages":[
                {"id":"stage_01_001_01","name":"a"},{"id":"stage_01_001_02","name":"b"},
                {"id":"stage_01_001_04","name":"c"}]},
            {"id":"field_01_002","name":"F2","stages":[
                {"id":"stage_01_002_01","name":"d"},{"id":"stage_01_002_02","name":"e"}]}]},
            {"id":"area_02","name":"B","fields":[
            {"id":"field_02_001","name":"F3","stages":[
                {"id":"stage_02_001_01","name":"f"},{"id":"stage_02_001_02","name":"g"}]}]}]}"#;
        let placement = r#"{"npcs":[
            {"id":"npc_ryza","name":"Ryza","resolveOrder":1,
             "bases":[{"stageId":"stage_01_001_04","pct":100}],
             "companions":[],"move":{"area":0,"field":0,"stage":0}},
            {"id":"npc_roam","name":"Roam","resolveOrder":2,
             "bases":[{"stageId":"stage_01_001_01","pct":100}],
             "companions":[],"move":{"area":40,"field":30,"stage":30}}]}"#;
        WorldData::from_json(hierarchy, placement).expect("fixture parses")
    }

    #[test]
    fn placement_keeps_zero_drift_npcs_home_in_every_time_band() {
        let world = roaming_fixture();
        for tod in TimeOfDay::ALL {
            assert_eq!(
                world.placement(3, tod).get("npc_ryza").map(String::as_str),
                Some("stage_01_001_04"),
                "{tod}"
            );
        }
    }

    #[test]
    fn placement_moves_roaming_npcs_between_time_bands_of_one_day() {
        let world = roaming_fixture();
        let stages: std::collections::BTreeSet<_> = TimeOfDay::ALL
            .into_iter()
            .filter_map(|tod| world.placement(3, tod).remove("npc_roam"))
            .collect();
        assert!(stages.len() > 1, "stayed at {stages:?} all day");
        assert_eq!(
            world.placement(3, TimeOfDay::Eve),
            world.placement(3, TimeOfDay::Eve),
            "same (day, tod) never reshuffles"
        );
    }
}
