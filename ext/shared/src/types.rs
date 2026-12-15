//! Domain enums shared by `core` and `avatar` without a cyclic dependency.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Ryza's home stage; sleeping here restores stamina.
pub const HOME_STAGE: &str = "stage_01_001_04";

/// Emotion tag from the LLM Line-1 screen tag (`[emotion:...]`).
///
/// Open-ended by design: a validated newtype with named constants, so
/// new tags pass through without a code change.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Emotion(pub String);

impl Emotion {
    /// Smiling.
    pub const HAPPY: &'static str = "happy";
    /// Laughing.
    pub const LAUGHING: &'static str = "laughing";
    /// Neutral expression.
    pub const NEUTRAL: &'static str = "neutral";
    /// Crying.
    pub const CRYING: &'static str = "crying";
    /// Teasing.
    pub const TEASE: &'static str = "tease";

    /// Wraps `raw`, trimmed and truncated to 32 chars; empty becomes neutral.
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Self(Self::NEUTRAL.to_owned());
        }
        Self(trimmed.chars().take(32).collect())
    }

    /// The tag text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Emotion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for Emotion {
    fn from(raw: &str) -> Self {
        Self::parse(raw)
    }
}

impl Default for Emotion {
    fn default() -> Self {
        Self(Self::NEUTRAL.to_owned())
    }
}

/// Attitude tag from the LLM Line-1 screen tag (`attitude:...`).
///
/// Open-ended like [`Emotion`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Attitude(pub String);

impl Attitude {
    /// Agreeing.
    pub const AGREE: &'static str = "agree";
    /// Denying.
    pub const DENY: &'static str = "deny";
    /// Asking a question.
    pub const QUESTION: &'static str = "question";

    /// Wraps `raw`, trimmed and truncated to 32 chars; empty becomes agree.
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Self(Self::AGREE.to_owned());
        }
        Self(trimmed.chars().take(32).collect())
    }

    /// The tag text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Attitude {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for Attitude {
    fn from(raw: &str) -> Self {
        Self::parse(raw)
    }
}

impl Default for Attitude {
    fn default() -> Self {
        Self(Self::AGREE.to_owned())
    }
}

/// Time of day bucket (`mor`/`aft`/`eve`/`ngt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum TimeOfDay {
    /// Morning (`mor`).
    Mor,
    /// Afternoon (`aft`).
    #[default]
    Aft,
    /// Evening (`eve`).
    Eve,
    /// Night (`ngt`).
    Ngt,
}

impl TimeOfDay {
    /// All buckets in cycle order.
    pub const ALL: [Self; 4] = [Self::Mor, Self::Aft, Self::Eve, Self::Ngt];

    /// Short code (`mor`, `aft`, `eve`, `ngt`).
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::Mor => "mor",
            Self::Aft => "aft",
            Self::Eve => "eve",
            Self::Ngt => "ngt",
        }
    }

    /// Parses a code or name; unknown values fall back to afternoon,
    /// the least surprising default for scene loading.
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "mor" | "morning" => Self::Mor,
            "eve" | "evening" => Self::Eve,
            "ngt" | "night" => Self::Ngt,
            _ => Self::Aft,
        }
    }

    /// The next bucket, wrapping `ngt -> mor`.
    #[must_use]
    pub fn next(self) -> Self {
        match self {
            Self::Mor => Self::Aft,
            Self::Aft => Self::Eve,
            Self::Eve => Self::Ngt,
            Self::Ngt => Self::Mor,
        }
    }

    /// Game hour at which this bucket starts.
    #[must_use]
    pub fn start_hour(self) -> f64 {
        match self {
            Self::Mor => 6.0,
            Self::Aft => 12.0,
            Self::Eve => 17.0,
            Self::Ngt => 21.0,
        }
    }

    /// Bucket for a game hour.
    #[must_use]
    pub fn from_hour(hour: f64) -> Self {
        let h = ((hour.floor() as i64) % 24 + 24) % 24;
        match h {
            5..=10 => Self::Mor,
            11..=16 => Self::Aft,
            17..=19 => Self::Eve,
            _ => Self::Ngt,
        }
    }

    /// Japanese one-kanji label.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Mor => "朝",
            Self::Aft => "昼",
            Self::Eve => "夕",
            Self::Ngt => "夜",
        }
    }
}

impl fmt::Display for TimeOfDay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Atlas texture variant for the avatar rig. `Nsfw` swaps the live atlas
/// texture (`<base>.png` <-> `<base>nsfw.png`) without rebuilding the
/// skeleton.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum AtlasVariant {
    /// Default costume texture.
    #[default]
    Default,
    /// Alternate (`nsfw`) texture.
    Nsfw,
}

impl AtlasVariant {
    /// Variant name understood by the avatar engine.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Nsfw => "nsfw",
        }
    }

    /// File-name infix: `""` for default, `"nsfw"` for the alternate.
    #[must_use]
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Default => "",
            Self::Nsfw => "nsfw",
        }
    }
}

/// A Spine stage id such as `stage_01_001_04` (newtype over `String`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StageId(pub String);

impl StageId {
    /// Wraps a raw id (trimmed).
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        Self(raw.trim().to_owned())
    }

    /// Ryza's home stage.
    #[must_use]
    pub fn home() -> Self {
        Self(HOME_STAGE.to_owned())
    }

    /// The raw id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// True when this is the home stage.
    #[must_use]
    pub fn is_home(&self) -> bool {
        self.0 == HOME_STAGE
    }
}

impl fmt::Display for StageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for StageId {
    fn from(raw: &str) -> Self {
        Self::parse(raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_of_day_from_hour_covers_legacy_boundaries() {
        assert_eq!(TimeOfDay::from_hour(4.0), TimeOfDay::Ngt);
        assert_eq!(TimeOfDay::from_hour(5.0), TimeOfDay::Mor);
        assert_eq!(TimeOfDay::from_hour(11.0), TimeOfDay::Aft);
        assert_eq!(TimeOfDay::from_hour(17.0), TimeOfDay::Eve);
        assert_eq!(TimeOfDay::from_hour(20.0), TimeOfDay::Ngt);
    }

    #[test]
    fn time_of_day_wraps_negative_and_large_hours() {
        assert_eq!(TimeOfDay::from_hour(-1.0), TimeOfDay::Ngt);
        assert_eq!(TimeOfDay::from_hour(23.0), TimeOfDay::Ngt);
        assert_eq!(TimeOfDay::from_hour(29.0), TimeOfDay::Mor);
        assert_eq!(TimeOfDay::from_hour(30.0), TimeOfDay::Mor);
    }

    #[test]
    fn time_of_day_parse_defaults_to_afternoon() {
        assert_eq!(TimeOfDay::parse("bogus"), TimeOfDay::Aft);
        assert_eq!(TimeOfDay::parse("MOR"), TimeOfDay::Mor);
    }

    #[test]
    fn time_of_day_next_wraps_night_to_morning() {
        assert_eq!(TimeOfDay::Ngt.next(), TimeOfDay::Mor);
        assert_eq!(TimeOfDay::Mor.next(), TimeOfDay::Aft);
    }

    #[test]
    fn emotion_parse_trims_and_defaults_when_empty() {
        assert_eq!(Emotion::parse("").as_str(), "neutral");
        assert_eq!(Emotion::parse(" happy ").as_str(), "happy");
    }

    #[test]
    fn atlas_variant_suffixes_match_legacy_filenames() {
        assert_eq!(AtlasVariant::Default.suffix(), "");
        assert_eq!(AtlasVariant::Nsfw.suffix(), "nsfw");
    }
}
