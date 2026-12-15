//! Foreground alarms: active-app timers only, deliberately no OS
//! wakeup scheduling.

use serde::{Deserialize, Serialize};

/// Valid alarm types; stored as `String` to tolerate
/// future values without a schema break.
pub const ALARM_TYPES: &[&str] = &["goodMorning", "playWithMe", "task", "wellDone"];
/// Valid alarm styles.
pub const ALARM_STYLES: &[&str] = &["normal", "whisper"];

/// Voice-clip time bucket for alarms.
/// Distinct from [`shared::TimeOfDay`] because clip libraries are
/// organized as night/morning/daytime/evening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlarmTod {
    /// Before 5:00.
    Night,
    /// 5:00-10:59.
    Morning,
    /// 11:00-16:59.
    Daytime,
    /// 17:00-19:59.
    Evening,
}

impl AlarmTod {
    /// Clip-library name.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Night => "night",
            Self::Morning => "morning",
            Self::Daytime => "daytime",
            Self::Evening => "evening",
        }
    }
}

/// Maps an hour to its alarm voice bucket.
#[must_use]
pub fn tod_for_hour(hour: u32) -> AlarmTod {
    match hour % 24 {
        5..=10 => AlarmTod::Morning,
        11..=16 => AlarmTod::Daytime,
        17..=19 => AlarmTod::Evening,
        _ => AlarmTod::Night,
    }
}

/// Parses a strict `HH:MM` time into minutes since midnight.
#[must_use]
pub fn parse_hhmm(time: &str) -> Option<u32> {
    let (hours, minutes) = time.split_once(':')?;
    if hours.len() != 2 || minutes.len() != 2 {
        return None;
    }
    let hours: u32 = hours.parse().ok()?;
    let minutes: u32 = minutes.parse().ok()?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(hours * 60 + minutes)
}

/// One alarm definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlarmItem {
    /// Stable id.
    pub id: String,
    /// Fire time `HH:MM` (24h).
    pub time: String,
    /// Enabled flag.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Weekdays it fires on, `0..=6` with `0` = Sunday; empty = daily.
    #[serde(default)]
    pub days: Vec<u8>,
    /// Snooze length in minutes.
    #[serde(rename = "snoozeMin", default, skip_serializing_if = "Option::is_none")]
    pub snooze_min: Option<u32>,
    /// Playback volume override `0.0..=1.0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f32>,
    /// Vibrate on fire (mobile).
    #[serde(default)]
    pub vibrate: bool,
    /// Alarm type (`goodMorning`, `playWithMe`, `task`, `wellDone`, ...).
    #[serde(rename = "type", default)]
    pub alarm_type: String,
    /// Voice style (`normal`, `whisper`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
}

fn default_true() -> bool {
    true
}

impl AlarmItem {
    /// Creates an enabled daily alarm at `time` (`HH:MM`).
    pub fn new(id: impl Into<String>, time: &str, alarm_type: &str) -> Self {
        Self {
            id: id.into(),
            time: time.to_owned(),
            enabled: true,
            days: Vec::new(),
            snooze_min: None,
            volume: None,
            vibrate: false,
            alarm_type: alarm_type.to_owned(),
            style: None,
        }
    }

    /// True when the clock reading matches this alarm: enabled, weekday
    /// allowed (empty = daily), and HH:MM equal. `weekday` uses
    /// `0 = Sunday .. 6 = Saturday`, matching the stored day numbers.
    #[must_use]
    pub fn fires_at(&self, hour: u32, minute: u32, weekday: u8) -> bool {
        if !self.enabled {
            return false;
        }
        if !self.days.is_empty() && !self.days.contains(&weekday) {
            return false;
        }
        parse_hhmm(&self.time) == Some(hour * 60 + minute)
    }
}

/// Persistent alarm list (`state/alarms.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlarmState {
    /// On-disk schema version.
    pub schema_version: u32,
    /// Alarm definitions in insertion order.
    pub items: Vec<AlarmItem>,
}

impl Default for AlarmState {
    fn default() -> Self {
        Self {
            schema_version: crate::storage::SCHEMA_VERSION,
            items: Vec::new(),
        }
    }
}

impl AlarmState {
    /// Adds or replaces by id.
    pub fn upsert(&mut self, item: AlarmItem) {
        if let Some(existing) = self.items.iter_mut().find(|a| a.id == item.id) {
            *existing = item;
        } else {
            self.items.push(item);
        }
    }

    /// Removes by id; returns whether anything was removed.
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|item| item.id != id);
        self.items.len() != before
    }

    /// Alarms firing at the given clock reading.
    #[must_use]
    pub fn due_at(&self, hour: u32, minute: u32, weekday: u8) -> Vec<&AlarmItem> {
        self.items
            .iter()
            .filter(|item| item.fires_at(hour, minute, weekday))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tod_for_hour_matches_legacy_buckets() {
        assert_eq!(tod_for_hour(4), AlarmTod::Night);
        assert_eq!(tod_for_hour(5), AlarmTod::Morning);
        assert_eq!(tod_for_hour(11), AlarmTod::Daytime);
        assert_eq!(tod_for_hour(17), AlarmTod::Evening);
        assert_eq!(tod_for_hour(20), AlarmTod::Night);
        assert_eq!(tod_for_hour(0), AlarmTod::Night);
    }

    #[test]
    fn parse_hhmm_accepts_only_strict_hh_mm() {
        assert_eq!(parse_hhmm("07:30"), Some(450));
        assert_eq!(parse_hhmm("7:30"), None);
        assert_eq!(parse_hhmm("24:00"), None);
        assert_eq!(parse_hhmm("07:60"), None);
        assert_eq!(parse_hhmm("0730"), None);
    }

    #[test]
    fn fires_at_respects_enabled_and_weekdays() {
        let mut alarm = AlarmItem::new("a1", "07:30", "goodMorning");
        assert!(alarm.fires_at(7, 30, 1));
        alarm.days = vec![2, 3];
        assert!(!alarm.fires_at(7, 30, 1));
        assert!(alarm.fires_at(7, 30, 2));
        alarm.enabled = false;
        assert!(!alarm.fires_at(7, 30, 2));
    }

    #[test]
    fn default_state_carries_schema_version_one() {
        assert_eq!(
            AlarmState::default().schema_version,
            crate::storage::SCHEMA_VERSION
        );
        let parsed: AlarmState = serde_json::from_str("{}").expect("parse empty");
        assert_eq!(parsed.schema_version, crate::storage::SCHEMA_VERSION);
    }

    #[test]
    fn upsert_replaces_existing_id_in_place() {
        let mut state = AlarmState::default();
        state.upsert(AlarmItem::new("a1", "07:00", "task"));
        let mut replacement = AlarmItem::new("a1", "08:00", "task");
        replacement.enabled = false;
        state.upsert(replacement);
        assert_eq!(state.items.len(), 1);
        assert_eq!(state.items[0].time, "08:00");
        assert!(state.remove("a1"));
        assert!(state.items.is_empty());
    }
}
