//! App settings, persisted as one versioned JSON file (`config.json`).
//!
//! Every nested struct derives `Deserialize` via container `default`, so
//! partial/older JSON fills missing fields from [`Settings::default`].

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use shared::TimeOfDay;

use crate::world::flow_hour;

/// How long a chosen time of day holds against the real clock.
const TOD_HOLD_MS: i64 = 30 * 60_000;

/// Whole settings document persisted as `state/config.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// On-disk schema version ([`crate::storage::SCHEMA_VERSION`]).
    #[serde(default = "crate::storage::schema_version")]
    pub schema_version: u32,
    /// Chat LLM endpoint.
    #[serde(default)]
    pub llm: LlmConfig,
    /// Optional translation LLM override.
    #[serde(default, rename = "translatorLLM")]
    pub translator_llm: TranslatorLlmConfig,
    /// Two-layer conversation memory knobs.
    #[serde(default)]
    pub memory: MemoryConfig,
    /// Speech-to-text endpoint.
    #[serde(default)]
    pub stt: SttConfig,
    /// Text-to-speech providers.
    #[serde(default)]
    pub tts: TtsConfig,
    /// Recorded-voice language (`auto`, `ja`, `en`, `zh-tw`, `id`, `hi`, `pt-br`).
    #[serde(default)]
    pub voice: VoiceConfig,
    /// Ryza persona fields.
    #[serde(default)]
    pub chara: CharaConfig,
    /// Player profile filled in during onboarding.
    #[serde(default)]
    pub profile: ProfileConfig,
    /// Per-bus volumes (`0.0..=1.0`).
    #[serde(default)]
    pub audio: AudioConfig,
    /// Presentation/app preferences.
    #[serde(default)]
    pub app: AppConfig,
    /// Session state (stage, time of day, day counters).
    #[serde(default)]
    pub state: StateConfig,
}

impl Settings {
    /// Every API key with the endpoint it is sent to. The translator falls
    /// back to the chat key, so that key belongs to both addresses.
    fn api_keys(&mut self) -> [(String, &mut String); 5] {
        let Self {
            llm,
            translator_llm,
            stt,
            tts,
            ..
        } = self;
        [
            (
                format!("{} {}", llm.base_url, translator_llm.base_url),
                &mut llm.api_key,
            ),
            (translator_llm.base_url.clone(), &mut translator_llm.api_key),
            (stt.base_url.clone(), &mut stt.api_key),
            (tts.base_url.clone(), &mut tts.api_key),
            (tts.qwen_base_url.clone(), &mut tts.qwen_api_key),
        ]
    }

    /// Blanks every API key, for a copy that leaves the device.
    pub fn clear_api_keys(&mut self) {
        for (_, key) in self.api_keys() {
            key.clear();
        }
    }

    /// Fills blank API keys from `current` where the endpoint is unchanged, so
    /// imported settings never send a stored key to a different server.
    pub fn keep_api_keys(&mut self, current: &mut Self) {
        for ((url, key), (current_url, current_key)) in
            self.api_keys().into_iter().zip(current.api_keys())
        {
            if key.is_empty() && url == current_url {
                key.clone_from(current_key);
            }
        }
    }
}

/// Id prefix of the bundled outfit rigs (`crf_skn_002_0001_99`, ...).
pub const BUNDLED_SKIN_PREFIX: &str = "crf_skn_";

/// Outfit id of `skin`: a bundled skin id loses its posture rig suffix
/// (`_01` sitting / `_99` standing); any other id (an imported `.crf`,
/// whose id may legitimately end in `_01`) is returned verbatim.
#[must_use]
pub fn outfit_id(skin: &str) -> &str {
    if !skin.starts_with(BUNDLED_SKIN_PREFIX) {
        return skin;
    }
    skin.strip_suffix("_01")
        .or_else(|| skin.strip_suffix("_99"))
        .unwrap_or(skin)
}

impl Settings {
    /// Moves the time of day with the clock mode: `real` follows `local_hour`
    /// (unless a chosen time of day still holds), `flow` runs on from its
    /// anchor, `manual` stays. Returns whether the band changed; settings are
    /// otherwise untouched, so a tick inside a band saves nothing.
    pub fn tick_clock(&mut self, local_hour: u32, now_ms: i64) -> bool {
        let state = &mut self.state;
        let current = TimeOfDay::parse(&state.tod);
        let hour = match self.app.time_mode.as_str() {
            "manual" => return false,
            "flow" if state.game_clock_at <= 0 || state.game_clock_at > now_ms => {
                state.game_hour = current.start_hour();
                state.game_clock_at = now_ms;
                return false;
            }
            "flow" => flow_hour(
                state.game_hour,
                state.game_clock_at,
                now_ms,
                self.app.flow_speed,
            ),
            _ if now_ms < state.tod_manual_until => return false,
            _ => f64::from(local_hour),
        };
        let next = TimeOfDay::from_hour(hour);
        if next == current {
            return false;
        }
        next.code().clone_into(&mut state.tod);
        state.game_hour = hour;
        state.game_clock_at = now_ms;
        true
    }

    /// Changes the clock mode and flow speed without a jump: a new mode starts
    /// from the current band, a new speed from the hour reached at the old one.
    pub fn set_clock_mode(&mut self, time_mode: &str, flow_speed: f64, now_ms: i64) {
        let state = &mut self.state;
        if self.app.time_mode != time_mode {
            state.game_hour = TimeOfDay::parse(&state.tod).start_hour();
            state.game_clock_at = now_ms;
            state.tod_manual_until = 0;
        } else if (self.app.flow_speed - flow_speed).abs() > f64::EPSILON {
            state.game_hour = flow_hour(
                state.game_hour,
                state.game_clock_at,
                now_ms,
                self.app.flow_speed,
            );
            state.game_clock_at = now_ms;
        }
        time_mode.clone_into(&mut self.app.time_mode);
        self.app.flow_speed = flow_speed;
    }

    /// Parses settings JSON, filling anything missing from defaults.
    pub fn from_json_lenient(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }

    /// One-time fixes for saves written by older builds: strip the
    /// posture suffix from bundled skin ids (imported `.crf` ids stay
    /// verbatim) and reset an un-migrated posture to standing exactly once.
    pub fn apply_migrations(&mut self) {
        // The outfit id is always a prefix of the skin id.
        let outfit_len = outfit_id(&self.state.skin).len();
        self.state.skin.truncate(outfit_len);
        if !self.state.posture_migrated {
            self.state.posture = "posture_standing".to_owned();
            self.state.posture_migrated = true;
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema_version: crate::storage::SCHEMA_VERSION,
            llm: LlmConfig::default(),
            translator_llm: TranslatorLlmConfig::default(),
            memory: MemoryConfig::default(),
            stt: SttConfig::default(),
            tts: TtsConfig::default(),
            voice: VoiceConfig::default(),
            chara: CharaConfig::default(),
            profile: ProfileConfig::default(),
            audio: AudioConfig::default(),
            app: AppConfig::default(),
            state: StateConfig::default(),
        }
    }
}

/// Chat LLM endpoint + generation knobs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LlmConfig {
    /// OpenAI-compatible base URL (empty until configured).
    pub base_url: String,
    /// Model id.
    pub model: String,
    /// API key (never shipped anywhere except the user's own data dir).
    pub api_key: String,
    /// Sampling temperature.
    pub temperature: f64,
    /// Max output tokens per reply.
    pub max_tokens: u32,
    /// History turns sent with each request.
    pub history_turns: u32,
    /// Provider context window (`0` = provider default).
    pub context_window: u32,
    /// Reasoning effort (`provider-default`, `none`, `minimal`, `low`,
    /// `medium`, `high`).
    pub reasoning: String,
    /// Reply language (`auto` or a UI/LLM locale code).
    pub lang: String,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            model: "openai/gpt-6-luna".to_owned(),
            api_key: String::new(),
            temperature: 0.9,
            max_tokens: 600,
            history_turns: 12,
            context_window: 0,
            reasoning: "provider-default".to_owned(),
            lang: "auto".to_owned(),
        }
    }
}

/// Optional translator LLM override.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TranslatorLlmConfig {
    /// Base URL.
    pub base_url: String,
    /// API key.
    pub api_key: String,
    /// Model id.
    pub model: String,
    /// Reasoning effort (`provider-default`, `none`, `minimal`, `low`,
    /// `medium`, `high`).
    pub reasoning: String,
}

impl Default for TranslatorLlmConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            api_key: String::new(),
            model: String::new(),
            reasoning: "low".to_owned(),
        }
    }
}

/// Two-layer rolling memory knobs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemoryConfig {
    /// Master switch; when off, turns are not ingested.
    pub enabled: bool,
    /// Turns per session card before rolling `pending` into a session.
    pub turns_per_session: u32,
    /// Max retained session cards.
    pub session_cap: usize,
    /// Max retained summary cards.
    pub summary_cap: usize,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            turns_per_session: 10,
            session_cap: 8,
            summary_cap: 8,
        }
    }
}

/// Speech-to-text endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SttConfig {
    /// Provider id (`whisper`).
    pub provider: String,
    /// Base URL.
    pub base_url: String,
    /// API key.
    pub api_key: String,
    /// Model id.
    pub model: String,
    /// Engine selector (`auto`, `webSpeech`, `capture`, ...).
    pub engine: String,
}

impl Default for SttConfig {
    fn default() -> Self {
        Self {
            provider: "whisper".to_owned(),
            base_url: String::new(),
            api_key: String::new(),
            model: "whisper-1".to_owned(),
            engine: "auto".to_owned(),
        }
    }
}

/// TTS provider settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TtsConfig {
    /// Active provider id (`openai`, `qwen`, `fish`, `voicevox`, `aivis`).
    pub provider: String,
    /// OpenAI-compatible wire protocol flavor (`auto`, `audio-cpp`, `speech`, `chat-audio`).
    pub wire_style: String,
    /// Primary base URL.
    pub base_url: String,
    /// API key.
    pub api_key: String,
    /// Voice mode (`clone`, `preset`, `off`).
    pub mode: String,
    /// Model id for the OpenAI-compatible provider.
    pub model: String,
    /// Cached model family reported by `/models` (for example `irodori_tts_v5`).
    pub model_family: String,
    /// Preset voice name.
    pub preset_voice: String,
    /// Reference audio path for cloning.
    pub reference: String,
    /// Free-text style hint for the model.
    pub style_hint: String,
    /// Per-mode style hints.
    pub mode_hints: BTreeMap<String, String>,
    /// Qwen base URL.
    pub qwen_base_url: String,
    /// Qwen API key.
    pub qwen_api_key: String,
    /// Qwen model.
    pub qwen_model: String,
    /// Qwen voice.
    pub qwen_voice: String,
    /// Qwen clone target.
    pub qwen_clone_target: String,
    /// Fish Audio model.
    pub fish_model: String,
    /// Fish Audio voice id.
    pub fish_voice: String,
    /// `VoiceVox` base URL.
    pub voicevox_base_url: String,
    /// `VoiceVox` speaker id.
    pub voicevox_voice: String,
    /// `AivisSpeech` base URL.
    pub aivis_base_url: String,
    /// `AivisSpeech` speaker id.
    pub aivis_voice: String,
    /// Speech language (`auto` or a locale code).
    pub lang: String,
}

impl Default for TtsConfig {
    fn default() -> Self {
        Self {
            provider: "openai".to_owned(),
            wire_style: "auto".to_owned(),
            base_url: String::new(),
            api_key: String::new(),
            mode: "clone".to_owned(),
            model: String::new(),
            model_family: String::new(),
            preset_voice: "Chloe".to_owned(),
            reference: "assets/voice/ryza_wav/prologue_08.wav".to_owned(),
            style_hint: "明るく元気な若い女性の声。親しみやすい口調で。".to_owned(),
            mode_hints: BTreeMap::new(),
            qwen_base_url: String::new(),
            qwen_api_key: String::new(),
            qwen_model: "qwen3-tts-flash".to_owned(),
            qwen_voice: "Cherry".to_owned(),
            qwen_clone_target: "qwen3-tts-vc-2026-01-22".to_owned(),
            fish_model: "s2.1-pro-free".to_owned(),
            fish_voice: String::new(),
            voicevox_base_url: "http://127.0.0.1:50021/".to_owned(),
            voicevox_voice: "0".to_owned(),
            aivis_base_url: "http://127.0.0.1:10101/".to_owned(),
            aivis_voice: "0".to_owned(),
            lang: "auto".to_owned(),
        }
    }
}

/// Recorded-voice language selection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VoiceConfig {
    /// Voice locale (`auto`, `ja`, `en`, `zh-tw`, `id`, `hi`, `pt-br`).
    pub lang: String,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            lang: "auto".to_owned(),
        }
    }
}

/// Ryza persona text injected into the prompt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CharaConfig {
    /// Personality description (Japanese lore kept authentic).
    pub personality: String,
    /// Likes.
    pub likes: String,
    /// Dislikes.
    pub dislikes: String,
    /// Current situation.
    pub situation: String,
    /// How Ryza addresses the player.
    pub call_me: String,
    /// Free-form extra instructions.
    pub extra: String,
}

impl Default for CharaConfig {
    fn default() -> Self {
        Self {
            personality: "明るく前向き、少しおっちょこちょいな錬金術士".to_owned(),
            likes: "調合、冒険、甘いもの".to_owned(),
            dislikes: "じっとしていること".to_owned(),
            situation: "クーケン島の自分の家で、君と一緒に過ごしている".to_owned(),
            call_me: "君".to_owned(),
            extra: String::new(),
        }
    }
}

/// Player profile collected during onboarding.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProfileConfig {
    /// Display name.
    pub name: String,
    /// Birthday text.
    pub birthday: String,
    /// Gender text.
    pub gender: String,
    /// Appearance free text.
    pub appearance: String,
    /// Background free text.
    pub background: String,
    /// Hobbies free text.
    pub hobby: String,
    /// Interest multi-choice answer (joined with `、`).
    pub interest: String,
    /// Secondary interest answer.
    pub interest_extra: String,
    /// Starting-scene choice.
    pub story_start: String,
    /// Future goals free text.
    pub future_goals: String,
    /// Personality free text.
    pub personality: String,
}

/// Per-bus audio volumes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioConfig {
    /// BGM bus volume.
    pub bgm: f32,
    /// Ambient bus volume.
    pub ambient: f32,
    /// Voice bus volume.
    pub voice: f32,
    /// Sound-effects bus volume.
    pub se: f32,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            bgm: 0.55,
            ambient: 0.45,
            voice: 1.0,
            se: 0.85,
        }
    }
}

/// Presentation and behavior preferences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppConfig {
    /// UI language (`en`, `id`, `ja`, `zh`).
    pub lang: String,
    /// Voice replies on/off.
    pub voice: bool,
    /// Master volume.
    pub volume: f32,
    /// Typewriter speed (characters revealed per tick).
    pub text_speed: u32,
    /// Vibration on supported devices.
    pub vibration: bool,
    /// Fullscreen presentation.
    pub fullscreen: bool,
    /// Rim-light post-process on/off.
    pub rim: bool,
    /// User opted in to the alternate (`nsfw`) atlas textures.
    pub nsfw_enabled: bool,
    /// Show speech bubble overlay.
    pub show_bubble: bool,
    /// STT mode (`off`, ...).
    pub stt: String,
    /// Send STT result automatically.
    pub auto_send: bool,
    /// Delay before auto-send, milliseconds.
    pub auto_send_delay: u32,
    /// NPC guest frequency (`normal`, ...).
    pub npc_frequency: String,
    /// Allow interrupting speech (barge-in).
    pub barge_in: bool,
    /// Show original-language translation source.
    pub show_original: bool,
    /// Quick-actions panel collapsed.
    pub quick_collapsed: bool,
    /// Clock mode: `real`, `flow` (LLM/game-clock driven) or `manual`.
    pub time_mode: String,
    /// Flow-clock speed multiplier.
    pub flow_speed: f64,
    /// Cheat mode (unlimited stamina/money).
    pub cheat: bool,
    /// Frame-rate cap preference (`auto`, `60`, `120`, `native`).
    pub max_fps: String,
    /// Force the Android low-RAM 2048px texture cap.
    pub low_ram_texture_cap: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            lang: "en".to_owned(),
            voice: true,
            volume: 0.9,
            text_speed: 30,
            vibration: true,
            fullscreen: false,
            rim: true,
            nsfw_enabled: false,
            show_bubble: true,
            stt: "off".to_owned(),
            auto_send: false,
            auto_send_delay: 2000,
            npc_frequency: "normal".to_owned(),
            barge_in: false,
            show_original: false,
            quick_collapsed: false,
            time_mode: "real".to_owned(),
            flow_speed: 60.0,
            cheat: false,
            max_fps: "auto".to_owned(),
            low_ram_texture_cap: false,
        }
    }
}

/// Welcome-milestone flags.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WelcomeFlags {
    /// Talk milestone done.
    pub talk: bool,
    /// Map milestone done.
    pub map: bool,
    /// Alarm milestone done.
    pub alarm: bool,
    /// Skin milestone done.
    pub skin: bool,
    /// Quest milestone done.
    pub quest: bool,
}

/// Session state persisted inside `config.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StateConfig {
    /// Conversation mode (`chat`, ...).
    pub mode: String,
    /// Presentation style (`voice`, `text`, ...).
    pub style: String,
    /// Active outfit/skin id.
    pub skin: String,
    /// Current stage id.
    pub stage: String,
    /// Current time-of-day code (`mor`/`aft`/`eve`/`ngt`).
    pub tod: String,
    /// Avatar posture id.
    pub posture: String,
    /// Whether the posture migration already ran.
    pub posture_migrated: bool,
    /// In-game day counter.
    pub day: u32,
    /// Welcome-mission day counter.
    pub welcome_day: u32,
    /// Claimed welcome groups by id (modernized: always present).
    pub welcome_claimed: BTreeMap<String, bool>,
    /// Last real-world date the day rolled over (`YYYY-M-D`).
    pub last_day_date: String,
    /// Fractional game hour (`0..24`) in flow mode.
    pub game_hour: f64,
    /// Epoch ms when `game_hour` was last anchored.
    pub game_clock_at: i64,
    /// Epoch ms until manual tod override expires (`0` = none).
    pub tod_manual_until: i64,
    /// Onboarding finished.
    pub onboarding_done: bool,
    /// Welcome milestone flags.
    pub welcome: WelcomeFlags,
}

impl StateConfig {
    /// Sets a chosen time of day: the flow clock runs on from it, the real
    /// clock leaves it alone for 30 minutes.
    pub fn set_time_of_day(&mut self, tod: TimeOfDay, now_ms: i64) {
        tod.code().clone_into(&mut self.tod);
        self.game_hour = tod.start_hour();
        self.game_clock_at = now_ms;
        self.tod_manual_until = now_ms.saturating_add(TOD_HOLD_MS);
    }
}

impl Default for StateConfig {
    fn default() -> Self {
        Self {
            mode: "chat".to_owned(),
            style: "voice".to_owned(),
            skin: "crf_skn_002_0001".to_owned(),
            stage: "stage_01_001_04".to_owned(),
            tod: "aft".to_owned(),
            posture: "posture_standing".to_owned(),
            posture_migrated: false,
            day: 1,
            welcome_day: 0,
            welcome_claimed: BTreeMap::new(),
            last_day_date: String::new(),
            game_hour: 12.0,
            game_clock_at: 0,
            tod_manual_until: 0,
            onboarding_done: false,
            welcome: WelcomeFlags::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_legacy_config_defaults() {
        let settings = Settings::default();
        assert_eq!(settings.llm.model, "openai/gpt-6-luna");
        assert_eq!(settings.llm.temperature, 0.9);
        assert_eq!(settings.memory.turns_per_session, 10);
        assert_eq!(settings.state.skin, "crf_skn_002_0001");
        assert_eq!(settings.state.stage, "stage_01_001_04");
        assert!((settings.audio.bgm - 0.55).abs() < f32::EPSILON);
        assert_eq!(settings.schema_version, crate::storage::SCHEMA_VERSION);
    }

    #[test]
    fn lenient_json_fills_missing_sections_from_defaults() {
        let settings =
            Settings::from_json_lenient(r#"{"llm":{"model":"local/llama"}}"#).expect("parse");
        assert_eq!(settings.llm.model, "local/llama");
        assert_eq!(settings.llm.max_tokens, 600);
        assert_eq!(settings.app.lang, "en");
    }

    #[test]
    fn lenient_json_accepts_legacy_translator_key() {
        let settings = Settings::from_json_lenient(
            r#"{"translatorLLM":{"baseUrl":"https://example.invalid","model":"m"}}"#,
        )
        .expect("parse");
        assert_eq!(settings.translator_llm.base_url, "https://example.invalid");
    }

    #[test]
    fn migrations_strip_posture_suffix_from_skin() {
        let mut settings = Settings::default();
        settings.state.skin = "crf_skn_002_0001_99".to_owned();
        settings.apply_migrations();
        assert_eq!(settings.state.skin, "crf_skn_002_0001");
        assert!(settings.state.posture_migrated);
    }

    #[test]
    fn migrations_keep_imported_crf_ids_with_posture_like_suffixes() {
        let mut settings = Settings::default();
        settings.state.skin = "crf_custom_01".to_owned();
        settings.apply_migrations();
        assert_eq!(settings.state.skin, "crf_custom_01");
    }

    #[test]
    fn outfit_id_strips_only_bundled_rig_suffixes() {
        assert_eq!(outfit_id("crf_skn_002_0001_01"), "crf_skn_002_0001");
        assert_eq!(outfit_id("crf_skn_002_0001_99"), "crf_skn_002_0001");
        assert_eq!(outfit_id("crf_skn_002_0001"), "crf_skn_002_0001");
        assert_eq!(outfit_id("crf_custom_01"), "crf_custom_01");
        assert_eq!(outfit_id("my_outfit_99"), "my_outfit_99");
    }

    #[test]
    fn migrations_leave_non_suffixed_skin_unchanged() {
        let mut settings = Settings::default();
        settings.state.skin = "crf_skn_003_0007".to_owned();
        settings.state.posture_migrated = true;
        settings.apply_migrations();
        assert_eq!(settings.state.skin, "crf_skn_003_0007");
    }

    #[test]
    fn settings_roundtrip_through_json() {
        let settings = Settings::default();
        let text = serde_json::to_string(&settings).expect("serialize");
        let loaded = Settings::from_json_lenient(&text).expect("parse");
        assert_eq!(loaded, settings);
    }

    fn clock(time_mode: &str, tod: TimeOfDay) -> Settings {
        let mut settings = Settings::default();
        settings.app.time_mode = time_mode.to_owned();
        settings.app.flow_speed = 60.0; // one game hour per real minute
        tod.code().clone_into(&mut settings.state.tod);
        settings
    }

    const MINUTE: i64 = 60_000;

    #[test]
    fn real_clock_follows_the_local_hour() {
        let mut settings = clock("real", TimeOfDay::Aft);
        assert!(settings.tick_clock(22, 1_000));
        assert_eq!(settings.state.tod, "ngt");
        let before = settings.clone();
        assert!(!settings.tick_clock(23, 2_000), "same band");
        assert_eq!(settings, before, "nothing to save inside a band");
    }

    #[test]
    fn a_chosen_time_of_day_holds_the_real_clock_for_thirty_minutes() {
        let mut settings = clock("real", TimeOfDay::Aft);
        settings.state.set_time_of_day(TimeOfDay::Ngt, 1_000);
        assert!(!settings.tick_clock(12, 1_000 + 29 * MINUTE));
        assert_eq!(settings.state.tod, "ngt");
        assert!(settings.tick_clock(12, 1_000 + 30 * MINUTE));
        assert_eq!(settings.state.tod, "aft");
    }

    #[test]
    fn flow_clock_runs_on_from_the_chosen_band_and_saves_only_on_a_band_change() {
        let mut settings = clock("flow", TimeOfDay::Aft);
        settings.state.set_time_of_day(TimeOfDay::Eve, 1_000); // 17:00
        let before = settings.clone();
        assert!(!settings.tick_clock(9, 1_000 + 2 * MINUTE), "19:00");
        assert_eq!(settings, before, "the anchor is not rewritten every tick");
        assert!(settings.tick_clock(9, 1_000 + 4 * MINUTE), "21:00");
        assert_eq!(settings.state.tod, "ngt");
        assert!((settings.state.game_hour - 21.0).abs() < 1e-9);
    }

    #[test]
    fn flow_clock_without_an_anchor_starts_at_the_current_band() {
        let mut settings = clock("flow", TimeOfDay::Eve);
        assert!(!settings.tick_clock(9, 1_000));
        assert_eq!(settings.state.game_clock_at, 1_000);
        assert!((settings.state.game_hour - 17.0).abs() < 1e-9);
    }

    #[test]
    fn manual_clock_never_ticks() {
        let mut settings = clock("manual", TimeOfDay::Aft);
        assert!(!settings.tick_clock(22, 90 * MINUTE));
        assert_eq!(settings.state.tod, "aft");
    }

    #[test]
    fn a_new_flow_speed_applies_from_now_on() {
        let mut settings = clock("flow", TimeOfDay::Aft);
        settings.state.set_time_of_day(TimeOfDay::Aft, 1_000); // 12:00
        settings.set_clock_mode("flow", 600.0, 1_000 + 2 * MINUTE);
        assert!((settings.state.game_hour - 14.0).abs() < 1e-9, "old speed");
        assert!(!settings.tick_clock(9, 1_000 + 2 * MINUTE));
    }

    #[test]
    fn switching_the_clock_mode_drops_the_hold_and_a_stale_anchor() {
        let mut settings = clock("manual", TimeOfDay::Aft);
        settings.state.set_time_of_day(TimeOfDay::Ngt, 1_000);
        settings.set_clock_mode("real", 60.0, 2_000);
        assert!(settings.tick_clock(12, 2_000), "no leftover hold");

        settings.set_clock_mode("flow", 60.0, 500 * MINUTE);
        assert!(!settings.tick_clock(9, 500 * MINUTE), "starts at noon");
        assert_eq!(settings.state.tod, "aft");
    }

    #[test]
    fn a_flow_anchor_from_the_future_restarts_at_the_current_band() {
        let mut settings = clock("flow", TimeOfDay::Eve);
        settings.state.game_clock_at = 300 * MINUTE;
        settings.tick_clock(9, MINUTE);
        assert!(settings.tick_clock(9, 5 * MINUTE), "17:00 + 4 h is night");
        assert_eq!(settings.state.tod, "ngt");
    }
}
