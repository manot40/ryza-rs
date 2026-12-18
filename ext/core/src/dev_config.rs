//! Dev-only provider seeding from a gitignored `./Config.toml`.
//!
//! Compiled in only under `#[cfg(debug_assertions)]`; in release builds
//! [`seed_from_toml`] is a no-op returning `Ok(0)`, so provider secrets
//! in `Config.toml` can never reach a release binary.
//!
//! Expected file shape:
//!
//! ```toml
//! [llm]
//! base_url = "https://example.invalid/v1"
//! model = "your-model"
//! api_key = ""
//! temperature = 0.9
//!
//! [tts]
//! base_url = "https://example.invalid/v1"
//! api_key = ""
//! model = "your-tts-model"
//! reference = "assets/voice/ryza_wav/prologue_08.wav"
//! ```

use thiserror::Error;

#[cfg(debug_assertions)]
use serde::Deserialize;

use crate::state::config::Settings;

/// Dev-seeding failures (debug builds only; release never parses).
#[derive(Debug, Error)]
pub enum DevConfigError {
    /// `Config.toml` was not valid TOML in the expected shape.
    #[error("invalid dev Config.toml: {0}")]
    Parse(#[from] toml::de::Error),
}

/// Result alias for dev seeding.
pub type DevConfigResult<T> = Result<T, DevConfigError>;

#[cfg(debug_assertions)]
#[derive(Debug, Default, Deserialize)]
struct DevFile {
    #[serde(default)]
    llm: Option<DevLlm>,
    #[serde(default)]
    tts: Option<DevTts>,
}

#[cfg(debug_assertions)]
#[derive(Debug, Default, Deserialize)]
struct DevLlm {
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    api_key: String,
    #[serde(default)]
    temperature: Option<f64>,
}

#[cfg(debug_assertions)]
#[derive(Debug, Default, Deserialize)]
struct DevTts {
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    api_key: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    reference: String,
}

/// Host part of a URL; empty without a `scheme://` prefix.
fn host_of(url: &str) -> String {
    let after_scheme = url.split("://").nth(1).unwrap_or(url);
    after_scheme.split('/').next().unwrap_or("").to_owned()
}

#[cfg(debug_assertions)]
fn seed_into(settings: &mut Settings, file: &DevFile) -> usize {
    let mut seeded = 0;
    if let Some(llm) = &file.llm {
        // Seed when no key is set, or the file's provider host differs
        // from the configured one — a rotated endpoint in Config.toml
        // should take effect without hand-editing saved settings.
        let host_matches =
            !llm.base_url.is_empty() && host_of(&settings.llm.base_url) == host_of(&llm.base_url);
        if settings.llm.api_key.is_empty() || !host_matches {
            if !llm.base_url.is_empty() {
                settings.llm.base_url = llm.base_url.clone();
                seeded += 1;
            }
            if !llm.model.is_empty() {
                settings.llm.model = llm.model.clone();
                seeded += 1;
            }
            if !llm.api_key.is_empty() {
                settings.llm.api_key = llm.api_key.clone();
                seeded += 1;
            }
            if let Some(temperature) = llm.temperature {
                settings.llm.temperature = temperature;
                seeded += 1;
            }
        }
    }
    if let Some(tts) = &file.tts {
        let host_matches =
            !tts.base_url.is_empty() && host_of(&settings.tts.base_url) == host_of(&tts.base_url);
        if settings.tts.api_key.is_empty() || !host_matches {
            if !tts.base_url.is_empty() {
                settings.tts.base_url = tts.base_url.clone();
                seeded += 1;
            }
            if !tts.api_key.is_empty() {
                settings.tts.api_key = tts.api_key.clone();
                seeded += 1;
            }
            if !tts.model.is_empty() {
                settings.tts.model.clone_from(&tts.model);
                seeded += 1;
            }
            if !tts.reference.is_empty() {
                settings.tts.reference = tts.reference.clone();
                seeded += 1;
            }
        }
    }
    seeded
}

/// Seeds missing provider fields into `settings` from `Config.toml` text.
/// Returns how many fields were seeded. In release builds this is a
/// compiled-out no-op returning `Ok(0)` (the text is never parsed).
pub fn seed_from_toml(settings: &mut Settings, toml_text: &str) -> DevConfigResult<usize> {
    #[cfg(debug_assertions)]
    {
        let file: DevFile = toml::from_str(toml_text)?;
        Ok(seed_into(settings, &file))
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = (settings, toml_text);
        Ok(0)
    }
}

/// Reads `./Config.toml` when present and seeds from it; a missing file
/// seeds nothing. Missing/unreadable is not an error in dev either way —
/// first-run experience must not depend on the file existing.
pub fn seed_from_default_file(settings: &mut Settings) -> DevConfigResult<usize> {
    #[cfg(debug_assertions)]
    {
        match std::fs::read_to_string("Config.toml") {
            Ok(text) => {
                let seeded = seed_from_toml(settings, &text)?;
                if seeded > 0 {
                    tracing::debug!(seeded, "dev Config.toml seeded provider settings");
                }
                Ok(seeded)
            }
            Err(_) => Ok(0),
        }
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = settings;
        Ok(0)
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
[llm]
base_url = "https://api.example.com/v1"
model = "dev-model"
api_key = "sk-dev"
temperature = 0.5

[tts]
base_url = "https://tts.example.com/v1"
api_key = "tts-key"
model = "tts-x"
reference = "assets/voice/ref.wav"
"#;

    #[test]
    fn seeds_llm_and_tts_into_empty_settings() {
        let mut settings = Settings::default();
        let seeded = seed_from_toml(&mut settings, SAMPLE).expect("seed");
        assert_eq!(seeded, 8);
        assert_eq!(settings.llm.model, "dev-model");
        assert_eq!(settings.llm.api_key, "sk-dev");
        assert_eq!(settings.tts.model, "tts-x");
    }

    #[test]
    fn does_not_overwrite_matching_host_with_key() {
        let mut settings = Settings::default();
        settings.llm.base_url = "https://api.example.com/v1".to_owned();
        settings.llm.api_key = "existing".to_owned();
        settings.llm.model = "keep-me".to_owned();
        let seeded = seed_from_toml(&mut settings, SAMPLE).expect("seed");
        assert_eq!(settings.llm.model, "keep-me");
        // Only TTS fields seed (4).
        assert_eq!(seeded, 4);
    }

    #[test]
    fn invalid_toml_is_an_error_not_a_panic() {
        let mut settings = Settings::default();
        assert!(seed_from_toml(&mut settings, "[llm\n").is_err());
    }

    #[test]
    fn seeds_unified_tts_model_field() {
        let mut settings = Settings::default();
        let seeded = seed_from_toml(
            &mut settings,
            "[tts]\nbase_url = \"http://127.0.0.1:8080/v1\"\napi_key = \"\"\nmodel = \"irodori-tts-v5\"\n",
        )
        .expect("seed");
        assert_eq!(seeded, 2);
        assert_eq!(settings.tts.base_url, "http://127.0.0.1:8080/v1");
        assert_eq!(settings.tts.model, "irodori-tts-v5");
    }

    #[test]
    fn host_of_extracts_url_host() {
        assert_eq!(host_of("https://api.example.com/v1"), "api.example.com");
        assert_eq!(host_of(""), "");
    }
}
