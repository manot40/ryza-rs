//! Stage-navigation decisions from `<state>` scene deltas.
//!
//! Decisions only — executing them (scene load, sound, toasts) is the
//! caller's job, which keeps the rules unit-testable.

use serde_json::Value;
use shared::{HOME_STAGE, TimeOfDay};

use super::world::{WorldData, flow_hour, llm_drives_clock};

/// A navigation/clock decision for the caller to execute.
#[derive(Debug, Clone, PartialEq)]
pub enum NavAction {
    /// Sleep at home: refill stamina, move to [`HOME_STAGE`].
    SleepHome,
    /// Travel to a stage, optionally overriding time of day.
    GotoStage {
        /// Resolved stage id.
        stage_id: String,
        /// Time of day to load the scene with.
        tod: TimeOfDay,
    },
    /// Advance the session clock bucket without travelling.
    SetTod(TimeOfDay),
    /// Destination area is locked (no ship yet); nothing else happens.
    Locked {
        /// Locked area id.
        area_id: String,
    },
}

/// Sleep-home tod rule: in flow-clock mode sleeping
/// resets the clock to morning; otherwise the current tod is kept.
#[must_use]
pub fn sleep_home_tod(current_tod: TimeOfDay, time_mode: &str) -> TimeOfDay {
    if llm_drives_clock(time_mode) {
        TimeOfDay::Mor
    } else {
        current_tod
    }
}

fn truthy_sleep(value: &Value) -> bool {
    match value {
        Value::Bool(true) => true,
        Value::Number(n) => n.as_i64() == Some(1),
        Value::String(text) => text == "true",
        _ => false,
    }
}

fn scene_value<'a>(delta: &'a Value, key: &str) -> Option<&'a Value> {
    delta
        .get("scene")
        .and_then(|scene| scene.get(key))
        .or_else(|| delta.get(key))
}

/// Resolves a `<state>` scene delta into navigation actions.
///
/// Inputs describe current stage/tod, fractional game hour + anchor,
/// flow speed, and whether the player has sailed. `now_ms` is passed
/// in so the decision stays pure.
#[allow(clippy::too_many_arguments)]
pub fn resolve_scene_delta(
    delta: &Value,
    world: &WorldData,
    current_stage: &str,
    current_tod: TimeOfDay,
    game_hour: f64,
    game_clock_at_ms: i64,
    now_ms: i64,
    time_mode: &str,
    flow_speed: f64,
    sailed: bool,
) -> Vec<NavAction> {
    let Some(delta) = delta.as_object() else {
        return Vec::new();
    };
    let delta_value = Value::Object(delta.clone());

    let sleep = delta.get("sleep").is_some_and(truthy_sleep)
        || scene_value(&delta_value, "sleep").is_some_and(truthy_sleep);
    if sleep {
        return vec![NavAction::SleepHome];
    }

    let from_stage = if current_stage.trim().is_empty() {
        HOME_STAGE
    } else {
        current_stage
    };

    let mut actions = Vec::new();
    let mut dest = from_stage.to_owned();
    let raw_value = ["current_stage", "stage", "map_move"]
        .iter()
        .find_map(|key| delta.get(*key))
        .or_else(|| scene_value(&delta_value, "current_stage"));
    let raw = raw_value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty());
    if let Some(raw) = raw
        && let Some(stage_id) = world.resolve_stage(raw)
        && let Some(area_id) = world.area_of(&stage_id)
    {
        if world.locked(&area_id, sailed) {
            actions.push(NavAction::Locked { area_id });
        } else {
            dest = stage_id;
        }
    }

    let mut next_tod = current_tod;
    if llm_drives_clock(time_mode) {
        let mut current = if (0.0..24.0).contains(&game_hour) {
            game_hour
        } else {
            12.0
        };
        let game_hour_delta = delta.get("game_hour").and_then(Value::as_f64);
        let advance = delta
            .get("time_advance")
            .or_else(|| delta.get("advance_hours"))
            .and_then(Value::as_f64);
        let tod_delta = delta
            .get("tod")
            .or_else(|| delta.get("time_bucket"))
            .or_else(|| scene_value(&delta_value, "time_bucket"))
            .and_then(Value::as_str);
        if let Some(gh) = game_hour_delta {
            current = ((gh % 24.0) + 24.0) % 24.0;
        } else if let Some(adv) = advance {
            current = (((current + adv) % 24.0) + 24.0) % 24.0;
        } else if let Some(tod_raw) = tod_delta {
            let tod = TimeOfDay::parse(tod_raw);
            if tod == current_tod {
                current = flow_hour(current, game_clock_at_ms, now_ms, flow_speed);
            } else {
                current = tod.start_hour();
            }
        } else {
            current = flow_hour(current, game_clock_at_ms, now_ms, flow_speed);
        }
        next_tod = TimeOfDay::from_hour(current);
    }

    let locked = actions
        .iter()
        .any(|action| matches!(action, NavAction::Locked { .. }));
    if !locked && dest != from_stage {
        actions.push(NavAction::GotoStage {
            stage_id: dest,
            tod: next_tod,
        });
    }
    if next_tod != current_tod {
        actions.push(NavAction::SetTod(next_tod));
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn world() -> WorldData {
        let hierarchy = r#"{"areas":[{"id":"area_01","name":"Kurken","fields":[
            {"id":"field_01_001","name":"Island","stages":[
                {"id":"stage_01_001_04","name":"Home"},
                {"id":"stage_01_001_01","name":"Tower"}]}]},
            {"id":"area_02","name":"Claire","fields":[
            {"id":"field_02_001","name":"Mine","stages":[
                {"id":"stage_02_001_01","name":"Pit"}]}]}]}"#;
        WorldData::from_json(hierarchy, r#"{"npcs":[]}"#).expect("fixture")
    }

    #[test]
    fn sleep_delta_short_circuits_to_sleep_home() {
        let actions = resolve_scene_delta(
            &json!({"sleep": true, "stage": "stage_02_001_01"}),
            &world(),
            "stage_01_001_01",
            TimeOfDay::Aft,
            12.0,
            0,
            0,
            "real",
            60.0,
            false,
        );
        assert_eq!(actions, vec![NavAction::SleepHome]);
    }

    #[test]
    fn locked_area_delta_yields_locked_action_only() {
        let actions = resolve_scene_delta(
            &json!({"stage": "stage_02_001_01"}),
            &world(),
            HOME_STAGE,
            TimeOfDay::Aft,
            12.0,
            0,
            0,
            "real",
            60.0,
            false,
        );
        assert_eq!(
            actions,
            vec![NavAction::Locked {
                area_id: "area_02".to_owned()
            }]
        );
    }

    #[test]
    fn unlocked_area_delta_yields_goto_after_sailing() {
        let actions = resolve_scene_delta(
            &json!({"stage": "stage_02_001_01"}),
            &world(),
            HOME_STAGE,
            TimeOfDay::Aft,
            12.0,
            0,
            0,
            "real",
            60.0,
            true,
        );
        assert_eq!(
            actions,
            vec![NavAction::GotoStage {
                stage_id: "stage_02_001_01".to_owned(),
                tod: TimeOfDay::Aft,
            }]
        );
    }

    #[test]
    fn flow_clock_tod_delta_sets_tod_without_travel() {
        let actions = resolve_scene_delta(
            &json!({"tod": "ngt"}),
            &world(),
            HOME_STAGE,
            TimeOfDay::Aft,
            12.0,
            1_000,
            1_000,
            "flow",
            60.0,
            false,
        );
        assert_eq!(actions, vec![NavAction::SetTod(TimeOfDay::Ngt)]);
    }

    #[test]
    fn fractional_game_hour_delta_sets_absolute_hour() {
        // 16.5 is afternoon; integer parsing would drop the delta and
        // leave the flow clock at 8.0 (morning).
        let actions = resolve_scene_delta(
            &json!({"game_hour": 16.5}),
            &world(),
            HOME_STAGE,
            TimeOfDay::Mor,
            8.0,
            1_000,
            1_000,
            "flow",
            60.0,
            false,
        );
        assert_eq!(actions, vec![NavAction::SetTod(TimeOfDay::Aft)]);
    }

    #[test]
    fn fractional_time_advance_crosses_tod_boundary() {
        // 10.75 + 0.5 = 11.25, just past the morning→afternoon boundary.
        let actions = resolve_scene_delta(
            &json!({"time_advance": 0.5}),
            &world(),
            HOME_STAGE,
            TimeOfDay::Mor,
            10.75,
            1_000,
            1_000,
            "flow",
            60.0,
            false,
        );
        assert_eq!(actions, vec![NavAction::SetTod(TimeOfDay::Aft)]);
    }

    #[test]
    fn empty_delta_is_noop() {
        let actions = resolve_scene_delta(
            &json!({}),
            &world(),
            HOME_STAGE,
            TimeOfDay::Mor,
            8.0,
            0,
            0,
            "real",
            60.0,
            false,
        );
        assert!(actions.is_empty());
    }

    #[test]
    fn sleep_home_tod_resets_only_in_flow_mode() {
        assert_eq!(sleep_home_tod(TimeOfDay::Ngt, "flow"), TimeOfDay::Mor);
        assert_eq!(sleep_home_tod(TimeOfDay::Ngt, "real"), TimeOfDay::Ngt);
    }
}
