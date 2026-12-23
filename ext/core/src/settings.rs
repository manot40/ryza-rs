//! Settings view backend (`src/views/SettingsView.tsx`): form snapshots with
//! provider-secret presence booleans, validated/atomic saves through
//! [`transact`], LLM/TTS endpoint probing, the TTS voice cache, and a factory
//! reset.
//!
//! API keys never enter the always-subscribed `ConfigSnapshot` signal; the
//! settings form carries only `has_*_api_key` booleans. On save an empty key
//! leaves the stored key untouched, a non-empty key replaces it, and
//! `clear_api_key` removes it.
//!
//! Legacy references: `legacy/src/components/views/settings/{LlmTab,TtsTab,
//! SttTab,AudioTab,GameTab,LangTab,DataTab}.svelte` and
//! `legacy/src/lib/stores/config.svelte.ts`.

use std::time::Duration;

use nsh_core::prelude::*;
use serde_json::Value;

use crate::SaveSnapshot;
use crate::audio::mixer::{VoiceSink, mixer_control};
use crate::nsh_exports::{
    TtsProbeSnapshot, ensure_initialized, reset_all_stores, transact, tts_cache_dir,
};
use crate::state::config::{Settings, TtsConfig};
use crate::state::misc::NsfwState;
use crate::tts::cache::VoiceCache;
use crate::tts::{is_local_endpoint, probe_openai_tts_models};

/// Providers the unified TTS settings accept.
const TTS_PROVIDERS: [&str; 5] = ["openai", "qwen", "fish", "voicevox", "aivis"];
/// Wire protocol flavors the OpenAI-compatible provider accepts.
const TTS_WIRE_STYLES: [&str; 4] = ["auto", "audio-cpp", "speech", "chat-audio"];
/// Voice modes accepted by the TTS settings.
const TTS_MODES: [&str; 3] = ["clone", "preset", "off"];
/// UI languages the app ships catalogs for.
const UI_LANGS: [&str; 4] = ["en", "id", "ja", "zh"];
/// Recorded-voice pack languages.
const VOICE_LANGS: [&str; 7] = ["auto", "ja", "en", "zh-tw", "id", "hi", "pt-br"];
/// Ryza reply languages.
const LLM_LANGS: [&str; 5] = ["auto", "en", "id", "ja", "zh"];
/// TTS speech languages.
const TTS_LANGS: [&str; 5] = ["auto", "ja", "en", "zh", "id"];

/// Every editable settings section for the Settings view, with API keys
/// reduced to presence booleans.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct SettingsFormSnapshot {
    /// Primary LLM base URL.
    pub base_url: String,
    /// A primary LLM API key is stored.
    pub has_api_key: bool,
    /// Primary LLM model id.
    pub model: String,
    /// Primary LLM sampling temperature.
    pub temperature: f64,
    /// Primary LLM max output tokens.
    pub max_tokens: u32,
    /// Primary LLM history turns.
    pub history_turns: u32,
    /// Primary LLM context window (`0` = provider default).
    pub context_window: u32,
    /// Primary LLM reasoning effort (`provider-default`, `none`, `minimal`, `low`, `medium`, `high`).
    pub reasoning: String,
    /// Optional translator LLM base URL.
    pub translator_base_url: String,
    /// A translator LLM API key is stored.
    pub has_translator_api_key: bool,
    /// Optional translator LLM model id.
    pub translator_model: String,
    /// Translator reasoning effort (`provider-default`, `none`, `minimal`, `low`, `medium`, `high`).
    pub translator_reasoning: String,
    /// Memory summaries enabled.
    pub memory_enabled: bool,
    /// Turns per session card.
    pub memory_turns_per_session: u32,
    /// Max retained session cards.
    pub memory_session_cap: u32,
    /// Max retained summary cards.
    pub memory_summary_cap: u32,
    /// TTS provider id.
    pub tts_provider: String,
    /// OpenAI-compatible wire style (`auto`, `audio-cpp`, `speech`, `chat-audio`).
    pub tts_wire_style: String,
    /// TTS base URL.
    pub tts_base_url: String,
    /// A TTS API key is stored.
    pub has_tts_api_key: bool,
    /// TTS voice mode (`clone`, `preset`, `off`).
    pub tts_mode: String,
    /// TTS model id.
    pub tts_model: String,
    /// Cached TTS model family from `/models`.
    pub tts_model_family: String,
    /// Preset voice name.
    pub tts_preset_voice: String,
    /// Reference audio path for voice cloning.
    pub tts_reference: String,
    /// Free-text voice style hint.
    pub tts_style_hint: String,
    /// Qwen base URL.
    pub tts_qwen_base_url: String,
    /// A Qwen API key is stored.
    pub has_qwen_api_key: bool,
    /// Qwen model id.
    pub tts_qwen_model: String,
    /// Qwen voice or preset.
    pub tts_qwen_voice: String,
    /// Qwen voice-clone target model.
    pub tts_qwen_clone_target: String,
    /// Fish Audio model id.
    pub tts_fish_model: String,
    /// Fish Audio voice id.
    pub tts_fish_voice: String,
    /// VOICEVOX engine URL.
    pub tts_voicevox_base_url: String,
    /// VOICEVOX speaker id.
    pub tts_voicevox_voice: String,
    /// `AivisSpeech` engine URL.
    pub tts_aivis_base_url: String,
    /// `AivisSpeech` speaker id.
    pub tts_aivis_voice: String,
    /// STT provider id.
    pub stt_provider: String,
    /// STT endpoint base URL.
    pub stt_base_url: String,
    /// An STT API key is stored.
    pub has_stt_api_key: bool,
    /// STT model id.
    pub stt_model: String,
    /// STT mode (`off` or `on`).
    pub stt_mode: String,
    /// Send transcripts automatically.
    pub auto_send: bool,
    /// Delay before auto-send, milliseconds.
    pub auto_send_delay: u32,
    /// Allow barge-in interruption.
    pub barge_in: bool,
    /// Voice replies enabled.
    pub voice: bool,
    /// Master volume (`0.0..=1.0`).
    pub volume: f64,
    /// BGM bus volume (`0.0..=1.0`).
    pub bgm: f64,
    /// Ambient bus volume (`0.0..=1.0`).
    pub ambient: f64,
    /// Voice bus volume (`0.0..=1.0`).
    pub voice_volume: f64,
    /// Sound-effects bus volume (`0.0..=1.0`).
    pub se: f64,
    /// Player display name.
    pub player_name: String,
    /// How Ryza addresses the player.
    pub call_me: String,
    /// User opted in to alternate (`nsfw`) atlas textures.
    pub nsfw_enabled: bool,
    /// Rim-light post-process enabled.
    pub rim: bool,
    /// Frame-rate cap preference (`auto`, `60`, `120`, `native`).
    pub max_fps: String,
    /// Force the Android low-RAM 2048px texture cap.
    pub low_ram_texture_cap: bool,
    /// Typewriter speed (characters per tick).
    pub text_speed: u32,
    /// Vibration enabled.
    pub vibration: bool,
    /// Speech bubble overlay enabled.
    pub show_bubble: bool,
    /// Show original-language text.
    pub show_original: bool,
    /// NPC guest frequency (`low`, `normal`, `high`).
    pub npc_frequency: String,
    /// Clock mode (`real`, `flow`, `manual`).
    pub time_mode: String,
    /// Flow-clock speed multiplier.
    pub flow_speed: f64,
    /// Cheat mode enabled.
    pub cheat: bool,
    /// UI language (`en`, `id`, `ja`, `zh`).
    pub ui_lang: String,
    /// Recorded-voice language.
    pub voice_lang: String,
    /// Ryza reply language.
    pub llm_lang: String,
    /// TTS speech language.
    pub tts_lang: String,
}

impl From<&Settings> for SettingsFormSnapshot {
    fn from(settings: &Settings) -> Self {
        let has = |key: &str| !key.trim().is_empty();
        Self {
            base_url: settings.llm.base_url.clone(),
            has_api_key: has(&settings.llm.api_key),
            model: settings.llm.model.clone(),
            temperature: settings.llm.temperature,
            max_tokens: settings.llm.max_tokens,
            history_turns: settings.llm.history_turns,
            context_window: settings.llm.context_window,
            reasoning: settings.llm.reasoning.clone(),
            translator_base_url: settings.translator_llm.base_url.clone(),
            has_translator_api_key: has(&settings.translator_llm.api_key),
            translator_model: settings.translator_llm.model.clone(),
            translator_reasoning: settings.translator_llm.reasoning.clone(),
            memory_enabled: settings.memory.enabled,
            memory_turns_per_session: settings.memory.turns_per_session,
            memory_session_cap: u32::try_from(settings.memory.session_cap).unwrap_or(u32::MAX),
            memory_summary_cap: u32::try_from(settings.memory.summary_cap).unwrap_or(u32::MAX),
            tts_provider: settings.tts.provider.clone(),
            tts_wire_style: settings.tts.wire_style.clone(),
            tts_base_url: settings.tts.base_url.clone(),
            has_tts_api_key: has(&settings.tts.api_key),
            tts_mode: settings.tts.mode.clone(),
            tts_model: settings.tts.model.clone(),
            tts_model_family: settings.tts.model_family.clone(),
            tts_preset_voice: settings.tts.preset_voice.clone(),
            tts_reference: settings.tts.reference.clone(),
            tts_style_hint: settings.tts.style_hint.clone(),
            tts_qwen_base_url: settings.tts.qwen_base_url.clone(),
            has_qwen_api_key: has(&settings.tts.qwen_api_key),
            tts_qwen_model: settings.tts.qwen_model.clone(),
            tts_qwen_voice: settings.tts.qwen_voice.clone(),
            tts_qwen_clone_target: settings.tts.qwen_clone_target.clone(),
            tts_fish_model: settings.tts.fish_model.clone(),
            tts_fish_voice: settings.tts.fish_voice.clone(),
            tts_voicevox_base_url: settings.tts.voicevox_base_url.clone(),
            tts_voicevox_voice: settings.tts.voicevox_voice.clone(),
            tts_aivis_base_url: settings.tts.aivis_base_url.clone(),
            tts_aivis_voice: settings.tts.aivis_voice.clone(),
            stt_provider: settings.stt.provider.clone(),
            stt_base_url: settings.stt.base_url.clone(),
            has_stt_api_key: has(&settings.stt.api_key),
            stt_model: settings.stt.model.clone(),
            stt_mode: settings.app.stt.clone(),
            auto_send: settings.app.auto_send,
            auto_send_delay: settings.app.auto_send_delay,
            barge_in: settings.app.barge_in,
            voice: settings.app.voice,
            volume: f64::from(settings.app.volume),
            bgm: f64::from(settings.audio.bgm),
            ambient: f64::from(settings.audio.ambient),
            voice_volume: f64::from(settings.audio.voice),
            se: f64::from(settings.audio.se),
            player_name: settings.profile.name.clone(),
            call_me: settings.chara.call_me.clone(),
            nsfw_enabled: settings.app.nsfw_enabled,
            rim: settings.app.rim,
            max_fps: settings.app.max_fps.clone(),
            low_ram_texture_cap: settings.app.low_ram_texture_cap,
            text_speed: settings.app.text_speed,
            vibration: settings.app.vibration,
            show_bubble: settings.app.show_bubble,
            show_original: settings.app.show_original,
            npc_frequency: settings.app.npc_frequency.clone(),
            time_mode: settings.app.time_mode.clone(),
            flow_speed: settings.app.flow_speed,
            cheat: settings.app.cheat,
            ui_lang: settings.app.lang.clone(),
            voice_lang: settings.voice.lang.clone(),
            llm_lang: settings.llm.lang.clone(),
            tts_lang: settings.tts.lang.clone(),
        }
    }
}

/// Input for the LLM tab save (`save_llm`).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct LlmSettingsInput {
    /// Primary LLM base URL.
    pub base_url: String,
    /// A new primary API key (empty keeps the stored key).
    pub api_key: String,
    /// Clear the stored primary API key.
    pub clear_api_key: bool,
    /// Primary model id.
    pub model: String,
    /// Sampling temperature (clamped `0.0..=2.0`).
    pub temperature: f64,
    /// Max output tokens (clamped `64..=32768`).
    pub max_tokens: u32,
    /// History turns (clamped `1..=100`).
    pub history_turns: u32,
    /// Provider context window (`0` = provider default).
    pub context_window: u32,
    /// Primary LLM reasoning effort (unknown values become `provider-default`).
    pub reasoning: String,
    /// Translator LLM base URL.
    pub translator_base_url: String,
    /// A new translator API key (empty keeps the stored key).
    pub translator_api_key: String,
    /// Clear the stored translator API key.
    pub translator_clear_api_key: bool,
    /// Translator model id.
    pub translator_model: String,
    /// Translator reasoning effort (unknown values become `low`).
    pub translator_reasoning: String,
    /// Enable memory summaries.
    pub memory_enabled: bool,
    /// Turns per session (clamped `2..=50`).
    pub memory_turns_per_session: u32,
    /// Session cap (clamped `1..=50`).
    pub memory_session_cap: u32,
    /// Summary cap (clamped `1..=50`).
    pub memory_summary_cap: u32,
}

/// Input for the TTS tab save (`save_tts`).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct TtsSettingsInput {
    /// Provider id (`openai`, `qwen`, `fish`, `voicevox`, `aivis`).
    pub provider: String,
    /// OpenAI-compatible wire style (`auto`, `audio-cpp`, `speech`, `chat-audio`).
    pub wire_style: String,
    /// Base URL.
    pub base_url: String,
    /// A new TTS API key (empty keeps the stored key).
    pub api_key: String,
    /// Clear the stored TTS API key.
    pub clear_api_key: bool,
    /// Voice mode (`clone`, `preset`, `off`).
    pub mode: String,
    /// Model id.
    pub model: String,
    /// Cached model family from `/models`.
    pub model_family: String,
    /// Preset voice name.
    pub preset_voice: String,
    /// Reference audio path.
    pub reference: String,
    /// Style hint.
    pub style_hint: String,
    /// Qwen base URL.
    pub qwen_base_url: String,
    /// A new Qwen API key (empty keeps the stored key).
    pub qwen_api_key: String,
    /// Clear the stored Qwen API key.
    pub qwen_clear_api_key: bool,
    /// Qwen model id.
    pub qwen_model: String,
    /// Qwen voice or preset.
    pub qwen_voice: String,
    /// Qwen voice-clone target model.
    pub qwen_clone_target: String,
    /// Fish Audio model id.
    pub fish_model: String,
    /// Fish Audio voice id.
    pub fish_voice: String,
    /// VOICEVOX engine URL.
    pub voicevox_base_url: String,
    /// VOICEVOX speaker id.
    pub voicevox_voice: String,
    /// `AivisSpeech` engine URL.
    pub aivis_base_url: String,
    /// `AivisSpeech` speaker id.
    pub aivis_voice: String,
}

/// Input for the STT tab save (`save_stt`).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct SttSettingsInput {
    /// STT provider id (default `whisper`).
    pub provider: String,
    /// STT endpoint base URL.
    pub base_url: String,
    /// A new STT API key (empty keeps the stored key).
    pub api_key: String,
    /// Clear the stored STT API key.
    pub clear_api_key: bool,
    /// STT model id (default `whisper-1`).
    pub model: String,
    /// STT mode (`off` or `on`).
    pub stt: String,
    /// Send transcripts automatically.
    pub auto_send: bool,
    /// Delay before auto-send, milliseconds.
    pub auto_send_delay: u32,
    /// Allow barge-in interruption.
    pub barge_in: bool,
}

/// Input for the Audio tab save (`save_audio`).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct AudioSettingsInput {
    /// Voice replies enabled (`app.voice`).
    pub voice: bool,
    /// Master volume (`0.0..=1.0`).
    pub volume: f64,
    /// BGM bus volume (`0.0..=1.0`).
    pub bgm: f64,
    /// Ambient bus volume (`0.0..=1.0`).
    pub ambient: f64,
    /// Voice bus volume (`0.0..=1.0`).
    pub voice_volume: f64,
    /// Sound-effects bus volume (`0.0..=1.0`).
    pub se: f64,
}

/// Input for the Game tab save (`save_game`).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct GameSettingsInput {
    /// Player display name.
    pub player_name: String,
    /// How Ryza addresses the player.
    pub call_me: String,
    /// User opted in to alternate atlas textures.
    pub nsfw_enabled: bool,
    /// Rim-light post-process enabled.
    pub rim: bool,
    /// Frame-rate cap preference (`auto`, `60`, `120`, `native`).
    pub max_fps: String,
    /// Force the Android low-RAM 2048px texture cap.
    pub low_ram_texture_cap: bool,
    /// Typewriter speed (characters per tick).
    pub text_speed: u32,
    /// Vibration enabled.
    pub vibration: bool,
    /// Speech bubble overlay enabled.
    pub show_bubble: bool,
    /// Show original-language text.
    pub show_original: bool,
    /// NPC guest frequency (`low`, `normal`, `high`).
    pub npc_frequency: String,
    /// Clock mode (`real`, `flow`, `manual`).
    pub time_mode: String,
    /// Flow-clock speed multiplier.
    pub flow_speed: f64,
    /// Cheat mode enabled.
    pub cheat: bool,
}

/// Input for the Language tab save (`save_lang`).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct LangSettingsInput {
    /// UI language (`en`, `id`, `ja`, `zh`).
    pub ui_lang: String,
    /// Recorded-voice language (`auto`, `ja`, `en`, `zh-tw`, `id`, `hi`, `pt-br`).
    pub voice_lang: String,
    /// Ryza reply language (`auto`, `en`, `id`, `ja`, `zh`).
    pub llm_lang: String,
    /// TTS speech language (`auto`, `ja`, `en`, `zh`, `id`).
    pub tts_lang: String,
}

/// Aggregate size of the on-device TTS voice cache.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct TtsCacheStatsSnapshot {
    /// Number of cached voice clips.
    pub entry_count: u64,
    /// Total bytes of cached voice clips.
    pub total_bytes: u64,
}

/// Replaces, clears, or keeps a stored API key according to the form rules.
fn merge_secret(existing: &mut String, new_key: &str, clear: bool) {
    if clear {
        existing.clear();
    } else {
        let trimmed = new_key.trim();
        if !trimmed.is_empty() {
            existing.clear();
            existing.push_str(trimmed);
        }
    }
}

fn unit_gain(value: f64) -> f32 {
    if value.is_finite() {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "value is clamped to 0.0..=1.0 before narrowing to f32"
        )]
        let gain = value.clamp(0.0, 1.0) as f32;
        gain
    } else {
        0.0
    }
}

fn normalize_reasoning(raw: &str, fallback: &str) -> String {
    let value = raw.trim().to_ascii_lowercase();
    match value.as_str() {
        "provider-default" | "none" | "minimal" | "low" | "medium" | "high" => value,
        _ => fallback.to_owned(),
    }
}

fn normalize_max_fps(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "60" => "60".to_owned(),
        "120" => "120".to_owned(),
        "native" => "native".to_owned(),
        _ => "auto".to_owned(),
    }
}

fn normalize_time_mode(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "flow" => "flow".to_owned(),
        "manual" => "manual".to_owned(),
        _ => "real".to_owned(),
    }
}

fn normalize_npc_frequency(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "low" | "restrained" => "low".to_owned(),
        "high" | "frequent" | "lively" => "high".to_owned(),
        _ => "normal".to_owned(),
    }
}

fn validate_lang(raw: &str, allowed: &[&str]) -> Result<String, String> {
    let lang = raw.trim().to_ascii_lowercase();
    if allowed.contains(&lang.as_str()) {
        Ok(lang)
    } else {
        Err("invalid-language".to_owned())
    }
}

fn apply_llm(settings: &mut Settings, input: &LlmSettingsInput) {
    let llm = &mut settings.llm;
    input.base_url.trim().clone_into(&mut llm.base_url);
    merge_secret(&mut llm.api_key, &input.api_key, input.clear_api_key);
    input.model.trim().clone_into(&mut llm.model);
    if input.temperature.is_finite() {
        llm.temperature = input.temperature.clamp(0.0, 2.0);
    }
    llm.max_tokens = input.max_tokens.clamp(64, 32_768);
    llm.history_turns = input.history_turns.clamp(1, 100);
    llm.context_window = input.context_window;
    llm.reasoning = normalize_reasoning(&input.reasoning, "provider-default");

    let translator = &mut settings.translator_llm;
    input
        .translator_base_url
        .trim()
        .clone_into(&mut translator.base_url);
    merge_secret(
        &mut translator.api_key,
        &input.translator_api_key,
        input.translator_clear_api_key,
    );
    input
        .translator_model
        .trim()
        .clone_into(&mut translator.model);
    translator.reasoning = normalize_reasoning(&input.translator_reasoning, "low");

    let memory = &mut settings.memory;
    memory.enabled = input.memory_enabled;
    memory.turns_per_session = input.memory_turns_per_session.clamp(2, 50);
    memory.session_cap = usize::try_from(input.memory_session_cap.clamp(1, 50)).unwrap_or(1);
    memory.summary_cap = usize::try_from(input.memory_summary_cap.clamp(1, 50)).unwrap_or(1);
}

fn apply_tts(settings: &mut Settings, input: &TtsSettingsInput) -> Result<(), String> {
    let provider = input.provider.trim().to_ascii_lowercase();
    if !TTS_PROVIDERS.contains(&provider.as_str()) {
        return Err("invalid-provider".to_owned());
    }
    let wire_style = input.wire_style.trim().to_ascii_lowercase();
    if !TTS_WIRE_STYLES.contains(&wire_style.as_str()) {
        return Err("invalid-wire-style".to_owned());
    }
    let mode = input.mode.trim().to_ascii_lowercase();
    if !TTS_MODES.contains(&mode.as_str()) {
        return Err("invalid-mode".to_owned());
    }
    let tts: &mut TtsConfig = &mut settings.tts;
    tts.provider = provider;
    tts.wire_style = wire_style;
    input.base_url.trim().clone_into(&mut tts.base_url);
    merge_secret(&mut tts.api_key, &input.api_key, input.clear_api_key);
    tts.mode = mode;
    input.model.trim().clone_into(&mut tts.model);
    input.model_family.trim().clone_into(&mut tts.model_family);
    input.preset_voice.trim().clone_into(&mut tts.preset_voice);
    input.reference.trim().clone_into(&mut tts.reference);
    input.style_hint.trim().clone_into(&mut tts.style_hint);
    input
        .qwen_base_url
        .trim()
        .clone_into(&mut tts.qwen_base_url);
    merge_secret(
        &mut tts.qwen_api_key,
        &input.qwen_api_key,
        input.qwen_clear_api_key,
    );
    input.qwen_model.trim().clone_into(&mut tts.qwen_model);
    input.qwen_voice.trim().clone_into(&mut tts.qwen_voice);
    input
        .qwen_clone_target
        .trim()
        .clone_into(&mut tts.qwen_clone_target);
    input.fish_model.trim().clone_into(&mut tts.fish_model);
    input.fish_voice.trim().clone_into(&mut tts.fish_voice);
    input
        .voicevox_base_url
        .trim()
        .clone_into(&mut tts.voicevox_base_url);
    input
        .voicevox_voice
        .trim()
        .clone_into(&mut tts.voicevox_voice);
    input
        .aivis_base_url
        .trim()
        .clone_into(&mut tts.aivis_base_url);
    input.aivis_voice.trim().clone_into(&mut tts.aivis_voice);
    Ok(())
}

fn apply_stt(settings: &mut Settings, input: &SttSettingsInput) {
    let stt = &mut settings.stt;
    let provider = input.provider.trim();
    if provider.is_empty() {
        "whisper".clone_into(&mut stt.provider);
    } else {
        provider.clone_into(&mut stt.provider);
    }
    input.base_url.trim().clone_into(&mut stt.base_url);
    merge_secret(&mut stt.api_key, &input.api_key, input.clear_api_key);
    let model = input.model.trim();
    if model.is_empty() {
        "whisper-1".clone_into(&mut stt.model);
    } else {
        model.clone_into(&mut stt.model);
    }
    let app = &mut settings.app;
    app.stt = if input.stt.trim().eq_ignore_ascii_case("on") {
        "on".to_owned()
    } else {
        "off".to_owned()
    };
    app.auto_send = input.auto_send;
    app.auto_send_delay = input.auto_send_delay.min(60_000);
    app.barge_in = input.barge_in;
}

fn apply_audio(settings: &mut Settings, input: &AudioSettingsInput) {
    settings.app.voice = input.voice;
    settings.app.volume = unit_gain(input.volume);
    settings.audio.bgm = unit_gain(input.bgm);
    settings.audio.ambient = unit_gain(input.ambient);
    settings.audio.voice = unit_gain(input.voice_volume);
    settings.audio.se = unit_gain(input.se);
}

fn apply_game(
    settings: &mut Settings,
    nsfw: &mut NsfwState,
    input: &GameSettingsInput,
    now_ms: i64,
) {
    let flow_speed = if input.flow_speed.is_finite() {
        input.flow_speed.clamp(1.0, 600.0)
    } else {
        settings.app.flow_speed
    };
    settings.set_clock_mode(&normalize_time_mode(&input.time_mode), flow_speed, now_ms);
    input
        .player_name
        .trim()
        .clone_into(&mut settings.profile.name);
    let call_me = input.call_me.trim();
    if call_me.is_empty() {
        "君".clone_into(&mut settings.chara.call_me);
    } else {
        call_me.clone_into(&mut settings.chara.call_me);
    }
    let app = &mut settings.app;
    app.nsfw_enabled = input.nsfw_enabled;
    app.rim = input.rim;
    app.max_fps = normalize_max_fps(&input.max_fps);
    app.low_ram_texture_cap = input.low_ram_texture_cap;
    app.text_speed = input.text_speed.clamp(1, 200);
    app.vibration = input.vibration;
    app.show_bubble = input.show_bubble;
    app.show_original = input.show_original;
    app.npc_frequency = normalize_npc_frequency(&input.npc_frequency);
    app.cheat = input.cheat;
    // Turning the opt-in off also drops the active nsfw variant so the stage
    // immediately shows the default atlas.
    nsfw.set_enabled(input.nsfw_enabled);
}

fn apply_lang(settings: &mut Settings, input: &LangSettingsInput) -> Result<(), String> {
    let ui = validate_lang(&input.ui_lang, &UI_LANGS)?;
    let voice = validate_lang(&input.voice_lang, &VOICE_LANGS)?;
    let llm = validate_lang(&input.llm_lang, &LLM_LANGS)?;
    let tts = validate_lang(&input.tts_lang, &TTS_LANGS)?;
    settings.app.lang = ui;
    settings.voice.lang = voice;
    settings.llm.lang = llm;
    settings.tts.lang = tts;
    Ok(())
}

/// Resolves the API key for an LLM request: an explicit non-empty key wins,
/// else the stored key named by `saved_key` (`llm` or `translator`; anything
/// else means none).
fn resolve_llm_key(settings: &Settings, api_key: &str, saved_key: &str) -> String {
    let trimmed = api_key.trim();
    if !trimmed.is_empty() {
        return trimmed.to_owned();
    }
    match saved_key {
        "llm" => settings.llm.api_key.trim().to_owned(),
        "translator" => settings.translator_llm.api_key.trim().to_owned(),
        _ => String::new(),
    }
}

/// Resolves the API key for a TTS probe: an explicit non-empty key wins, else
/// the stored `tts.api_key` when `use_saved_key` is set.
fn resolve_tts_key(api_key: &str, use_saved_key: bool) -> String {
    let trimmed = api_key.trim();
    if !trimmed.is_empty() || !use_saved_key {
        return trimmed.to_owned();
    }
    global::<Settings>().with(|settings| settings.tts.api_key.trim().to_owned())
}

fn is_version_segment(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix('v') else {
        return false;
    };
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return false;
    }
    let suffix = &rest[digits..];
    suffix.is_empty() || suffix == "beta" || suffix == "alpha"
}

/// `{base_url}/models`, appending `/v1` when the base has no API version
/// segment (legacy `upstreamUrl` assumed `/v1` was already present).
fn models_url(base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    let last = base.rsplit('/').next().unwrap_or("");
    if is_version_segment(last) {
        format!("{base}/models")
    } else {
        format!("{base}/v1/models")
    }
}

fn parse_model_ids(body: &Value) -> Vec<String> {
    let entries = body
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| body.get("models").and_then(Value::as_array));
    let mut ids: Vec<String> = Vec::new();
    for entry in entries.into_iter().flatten() {
        let id = entry
            .as_str()
            .or_else(|| entry.get("id").and_then(Value::as_str))
            .or_else(|| entry.get("name").and_then(Value::as_str))
            .map(str::trim)
            .filter(|id| !id.is_empty());
        if let Some(id) = id
            && !ids.iter().any(|existing| existing == id)
        {
            ids.push(id.to_owned());
        }
    }
    ids.sort();
    ids
}

fn error_message_from_body(body: &str) -> String {
    crate::diag::lean_http_message(body)
}

async fn list_llm_models(base_url: &str, api_key: &str) -> Result<Vec<String>, String> {
    let base = base_url.trim();
    if base.is_empty() {
        return Err("missing-base-url".to_owned());
    }
    let key = api_key.trim();
    if key.is_empty() && !is_local_endpoint(base) {
        return Err("missing-api-key".to_owned());
    }
    if crate::audio::headless() {
        return Ok(vec!["sample-a".to_owned(), "sample-b".to_owned()]);
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|error| format!("transport error: {error}"))?;
    let url = models_url(base);
    let mut request = client.get(&url).header("Accept", "application/json");
    let bearer = (!key.is_empty()).then(|| format!("Bearer {key}"));
    let mut trace_headers: Vec<(&str, &str)> = vec![("Accept", "application/json")];
    if let Some(ref auth) = bearer {
        trace_headers.push(("Authorization", auth.as_str()));
        request = request.header("Authorization", auth.as_str());
    }
    let trace = crate::diag::HttpTrace::start("llm", "GET", &url, &trace_headers, None);
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) => {
            trace.finish_error(&error.to_string());
            return Err(format!("transport error: {error}"));
        }
    };
    let status = response.status();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let raw = response.text().await.unwrap_or_default();
    trace.finish_text(status.as_u16(), &content_type, &raw);
    if !status.is_success() {
        crate::diag::log_http_error("llm", "GET", &url, status.as_u16(), "list models", &raw);
        return Err(format!(
            "http error {}: {}",
            status.as_u16(),
            error_message_from_body(&raw)
        ));
    }
    let body: Value =
        serde_json::from_str(&raw).map_err(|error| format!("invalid response: {error}"))?;
    Ok(parse_model_ids(&body))
}

fn default_sample(ui_lang: &str) -> &'static str {
    match ui_lang.trim().to_ascii_lowercase().as_str() {
        "ja" => "やあ、聞こえてる？",
        "zh" => "喂，听得到吗？",
        "id" => "Hai, bisa dengar?",
        _ => "Hi, can you hear me?",
    }
}

/// Editable settings behind `SettingsView`.
#[module]
pub struct RyzaSettings;

#[module]
#[expect(
    clippy::needless_pass_by_value,
    reason = "NSH module exports take owned JS values"
)]
impl RyzaSettings {
    /// All editable settings sections for the Settings form, with API keys
    /// reduced to presence booleans.
    pub fn get_form(_cx: &mut ModuleCx) -> SettingsFormSnapshot {
        ensure_initialized();
        global::<Settings>().with(|settings| SettingsFormSnapshot::from(settings))
    }

    /// Saves the LLM, translator LLM and memory settings, clamping numeric
    /// bounds and preserving stored API keys unless replaced or cleared.
    ///
    /// # Errors
    ///
    /// Rejects with a storage error; the live state is then unchanged.
    pub fn save_llm(input: LlmSettingsInput, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| {
            apply_llm(&mut stores.settings, &input);
            Ok(())
        })?;
        // Lines cached under the old translator model or effort are stale.
        crate::ai::translator::shared_translator().clear_cache();
        Ok(())
    }

    /// Saves the TTS settings, validating the provider, wire style and voice
    /// mode and preserving stored API keys unless replaced or cleared.
    ///
    /// # Errors
    ///
    /// Rejects with `invalid-provider`, `invalid-wire-style`, `invalid-mode`,
    /// or a storage error; the live state is then unchanged.
    pub fn save_tts(input: TtsSettingsInput, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| apply_tts(&mut stores.settings, &input))
    }

    /// Saves the STT endpoint and voice-input knobs (`stt`, `auto_send`,
    /// `auto_send_delay`, `barge_in`), preserving the stored key unless
    /// replaced or cleared.
    ///
    /// # Errors
    ///
    /// Rejects with a storage error; the live state is then unchanged.
    pub fn save_stt(input: SttSettingsInput, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| {
            apply_stt(&mut stores.settings, &input);
            Ok(())
        })
    }

    /// Saves voice replies and every volume (`0.0..=1.0`) and applies the
    /// new gains to the live mixer when an output device is already open.
    ///
    /// # Errors
    ///
    /// Rejects with a storage error; the live state is then unchanged.
    pub fn save_audio(input: AudioSettingsInput, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| {
            apply_audio(&mut stores.settings, &input);
            Ok(())
        })
    }

    /// Saves the player profile, display/performance, gameplay and cheat
    /// settings. Turning the nsfw opt-in off also drops the active variant.
    ///
    /// # Errors
    ///
    /// Rejects with a storage error; the live state is then unchanged.
    pub fn save_game(input: GameSettingsInput, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| {
            let SaveSnapshot { settings, nsfw, .. } = stores;
            apply_game(settings, nsfw, &input, crate::nsh_exports::now_ms());
            Ok(())
        })
    }

    /// Saves the four independent language fields (UI, recorded voice, Ryza
    /// replies, TTS speech).
    ///
    /// # Errors
    ///
    /// Rejects with `invalid-language` for an unsupported code, or a storage
    /// error; the live state is then unchanged.
    pub fn save_lang(input: LangSettingsInput, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| apply_lang(&mut stores.settings, &input))
    }

    /// Lists the models exposed by a chat LLM's `OpenAI`-compatible
    /// `{base_url}/models` endpoint (adding `/v1` when the base URL lacks a
    /// version segment) as sorted ids, falling back to the stored key named by
    /// `saved_key` (`llm`, `translator`, or empty for none) when `api_key` is
    /// empty. Resolves two sample ids in headless test mode.
    ///
    /// # Errors
    ///
    /// Rejects with `missing-base-url`, `missing-api-key` (for a non-local
    /// endpoint), or a transport/HTTP/invalid-response error.
    pub async fn fetch_llm_models(
        base_url: String,
        api_key: String,
        saved_key: String,
    ) -> Result<Vec<String>, String> {
        ensure_initialized();
        let key =
            global::<Settings>().with(|settings| resolve_llm_key(settings, &api_key, &saved_key));
        list_llm_models(&base_url, &key).await
    }

    /// Sends a minimal non-streaming completion request to verify the LLM
    /// endpoint, credentials (as `fetch_llm_models`) and model id. Resolves
    /// `"ok"` without touching the network in headless test mode.
    ///
    /// # Errors
    ///
    /// Rejects with `missing-base-url`, `missing-model`, `missing-api-key`
    /// (for a non-local hosted endpoint), or a transport/HTTP/parse error.
    pub async fn test_llm_connection(
        base_url: String,
        api_key: String,
        saved_key: String,
        model: String,
    ) -> Result<String, String> {
        ensure_initialized();
        let base = base_url.trim();
        if base.is_empty() {
            return Err("missing-base-url".to_owned());
        }
        let model = model.trim();
        if model.is_empty() {
            return Err("missing-model".to_owned());
        }
        let key =
            global::<Settings>().with(|settings| resolve_llm_key(settings, &api_key, &saved_key));
        let kind = crate::ai::providers::ProviderKind::detect(base, model);
        if kind.requires_api_key() && key.is_empty() && !is_local_endpoint(base) {
            return Err("missing-api-key".to_owned());
        }
        if crate::audio::headless() {
            return Ok("ok".to_owned());
        }
        let request = crate::ai::llm::ChatRequest {
            turn_id: "settings-test".to_owned(),
            kind,
            base_url: base.to_owned(),
            api_key: key,
            model: model.to_owned(),
            system_prompt: "Reply briefly with OK.".to_owned(),
            user_text: "ping".to_owned(),
            history: Vec::new(),
            temperature: 0.0,
            max_tokens: 256,
            reasoning: crate::ai::llm::Reasoning::Off,
        };
        let client = crate::ai::llm::LlmClient::new(Duration::from_secs(30))
            .map_err(|error| error.to_string())?;
        let reply = client
            .chat_once(&request, &tokio_util::sync::CancellationToken::new())
            .await
            .map_err(|error| error.to_string())?;
        let trimmed = reply.trim();
        if trimmed.is_empty() {
            Ok("ok".to_owned())
        } else {
            Ok(trimmed.chars().take(80).collect())
        }
    }

    /// Probes an `OpenAI`-compatible TTS `/models` endpoint and reports the
    /// models plus the detected wire style, falling back to the saved
    /// `tts.api_key` when `api_key` is empty and `use_saved_key` is set.
    /// Resolves two sample models in headless test mode.
    ///
    /// # Errors
    ///
    /// Rejects when the base URL is empty, a non-local endpoint has a blank
    /// API key, or the request or response fails.
    pub async fn probe_tts_models(
        base_url: String,
        api_key: String,
        use_saved_key: bool,
    ) -> Result<TtsProbeSnapshot, String> {
        ensure_initialized();
        let key = resolve_tts_key(&api_key, use_saved_key);
        if crate::audio::headless() {
            return Ok(TtsProbeSnapshot::from(
                &crate::tts::backend::parse_openai_tts_models(&serde_json::json!({ "data": [
                    { "id": "sample-tts", "family": "irodori_tts_v5" },
                    { "id": "sample-voice" },
                ] })),
            ));
        }
        probe_openai_tts_models(&base_url, &key)
            .await
            .map(|result| TtsProbeSnapshot::from(&result))
            .map_err(|error| error.to_string())
    }

    /// Speaks a test line (a localized default when blank) through the TTS
    /// backend and Voice-bus path, awaiting synthesis and audio decoding so
    /// endpoint/configuration errors surface directly. Resolves `"ok"` without
    /// touching network or audio hardware in headless test mode.
    ///
    /// # Errors
    ///
    /// Rejects with `voice-disabled` when voice replies are off, a validation
    /// or TTS synthesis/HTTP/decode error, or `tts-unavailable` when no audio
    /// output is available.
    pub async fn test_tts_voice(draft: Option<TtsSettingsInput>) -> Result<String, String> {
        ensure_initialized();
        if crate::audio::headless() {
            return Ok("ok".to_owned());
        }
        let mut settings = global::<Settings>().with(Clone::clone);

        if !settings.app.voice {
            return Err("voice-disabled".to_owned());
        }
        if let Some(input) = draft.as_ref() {
            apply_tts(&mut settings, input)?;
        }
        let text = default_sample(&settings.voice.lang).to_owned();
        let lang = crate::talk::speech_lang(&settings);
        let assets = shared::default_asset_store();
        let prepared = crate::tts::prepare_tts_request(
            &settings.tts,
            &text,
            &lang,
            &settings.state.mode,
            None,
            Some(assets.as_ref()),
        )
        .map_err(|error| error.to_string())?;
        let control = mixer_control().ok_or_else(|| "tts-unavailable".to_owned())?;
        let backend = crate::tts::HttpTtsBackend::with_timeout(Duration::from_secs(60))
            .map_err(|error| error.to_string())?;
        let audio = crate::tts::TtsBackend::synthesize(&backend, prepared.request)
            .await
            .map_err(|error| error.to_string())?;
        let clip = control.load_clip_bytes(audio).map_err(|error| {
            crate::diag::log_error("tts", "test audio decode failed", &error.to_string());
            error.to_string()
        })?;
        crate::talk::interrupt_speech();
        control
            .play_voice(clip)
            .map_err(|error| error.to_string())?;
        Ok("ok".to_owned())
    }

    /// Counts the cached synthesized voice clips and their total size on disk.
    ///
    /// # Errors
    ///
    /// Rejects when the cache directory or an entry cannot be read.
    pub fn tts_cache_stats(_cx: &mut ModuleCx) -> Result<TtsCacheStatsSnapshot, String> {
        ensure_initialized();
        let stats = VoiceCache::new(tts_cache_dir())
            .stats()
            .map_err(|error| error.to_string())?;
        Ok(TtsCacheStatsSnapshot {
            entry_count: stats.entry_count,
            total_bytes: stats.total_bytes,
        })
    }

    /// Deletes every cached synthesized voice clip and resolves with how
    /// many files were removed.
    ///
    /// # Errors
    ///
    /// Rejects when the cache directory or an entry cannot be read or removed.
    pub fn clear_tts_cache(_cx: &mut ModuleCx) -> Result<u64, String> {
        ensure_initialized();
        let removed = VoiceCache::new(tts_cache_dir()).clear();
        // A clear that failed halfway still removed clips.
        crate::nsh_exports::republish_session();
        let removed = removed.map_err(|error| error.to_string())?;
        crate::ai::translator::shared_translator().clear_cache();
        Ok(removed)
    }

    /// Factory reset: resets all 11 stores to defaults, persists every store,
    /// and republishes every signal including `uiLanguage`.
    ///
    /// # Errors
    ///
    /// Rejects with a storage error; the live state is then unchanged unless
    /// an earlier store write had already succeeded.
    pub fn reset_all_state(_cx: &mut ModuleCx) -> Result<(), String> {
        reset_all_stores()
    }
}

#[cfg(test)]
mod tests;
