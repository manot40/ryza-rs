use super::*;

use crate::nsh_exports::{ConfigSnapshot, NsfwSnapshot, ShellSnapshot, ensure_initialized};
use crate::state::game::GameState;
use crate::state::misc::DailyState;
use crate::state::quests::QuestState;
use crate::storage::JsonStore;
use crate::tts::cache::VoiceCacheKey;
use serde_json::json;

/// An entered NSH runtime whose engine `data_dir` is a temp dir, so
/// `global::<T>()` signals and `store()` work in a plain unit test.
struct Engine {
    dir: tempfile::TempDir,
    _context: nsh_core::element::EngineContextGuard,
    _entered: nsh_core::element::reactive::Entered,
    _runtime: Box<nsh_core::element::Runtime>,
}

impl Engine {
    fn start() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut dirs = nsh_core::element::AppDirs::default();
        dirs.data_dir = Some(dir.path().to_path_buf());
        let context = nsh_core::element::EngineContext::default()
            .with(dirs)
            .enter();
        let runtime = Box::new(nsh_core::element::Runtime::default());
        let entered = runtime.enter();
        Self {
            dir,
            _context: context,
            _entered: entered,
            _runtime: runtime,
        }
    }

    fn state_file(&self, name: &str) -> std::path::PathBuf {
        self.dir.path().join("state").join(format!("{name}.json"))
    }
}

fn base_llm_input() -> LlmSettingsInput {
    LlmSettingsInput {
        base_url: " https://llm.example/v1 ".to_owned(),
        api_key: " sk-main ".to_owned(),
        clear_api_key: false,
        model: " openai/gpt-6 ".to_owned(),
        temperature: 0.7,
        max_tokens: 800,
        history_turns: 16,
        context_window: 32_000,
        reasoning: "medium".to_owned(),
        translator_reasoning: "high".to_owned(),
        translator_base_url: " https://translate.example/v1 ".to_owned(),
        translator_api_key: " sk-trans ".to_owned(),
        translator_clear_api_key: false,
        translator_model: " gpt-4o-mini ".to_owned(),
        memory_enabled: false,
        memory_turns_per_session: 12,
        memory_session_cap: 6,
        memory_summary_cap: 4,
    }
}

#[test]
fn llm_save_clamps_bounds_and_preserves_or_clears_keys() {
    let mut settings = Settings::default();
    let input = base_llm_input();
    apply_llm(&mut settings, &input);
    assert_eq!(settings.llm.base_url, "https://llm.example/v1");
    assert_eq!(settings.llm.api_key, "sk-main");
    assert_eq!(settings.llm.model, "openai/gpt-6");
    assert!((settings.llm.temperature - 0.7).abs() < f64::EPSILON);
    assert_eq!(settings.llm.max_tokens, 800);
    assert_eq!(settings.llm.history_turns, 16);
    assert_eq!(settings.llm.context_window, 32_000);
    assert_eq!(settings.llm.reasoning, "medium");
    assert_eq!(settings.translator_llm.reasoning, "high");
    assert_eq!(settings.translator_llm.api_key, "sk-trans");
    assert!(!settings.memory.enabled);
    assert_eq!(settings.memory.turns_per_session, 12);
    assert_eq!(settings.memory.session_cap, 6);
    assert_eq!(settings.memory.summary_cap, 4);

    // Empty key leaves stored keys alone.
    let keep = LlmSettingsInput {
        api_key: "   ".to_owned(),
        translator_api_key: String::new(),
        temperature: -5.0,
        max_tokens: 1,
        history_turns: 500,
        memory_turns_per_session: 0,
        memory_session_cap: 0,
        memory_summary_cap: 500,
        reasoning: "xhigh".to_owned(),
        translator_reasoning: "xhigh".to_owned(),
        ..base_llm_input()
    };
    apply_llm(&mut settings, &keep);
    assert_eq!(settings.llm.api_key, "sk-main", "blank key keeps saved key");
    assert_eq!(
        settings.translator_llm.api_key, "sk-trans",
        "blank translator key keeps saved key"
    );
    assert_eq!(settings.llm.temperature, 0.0);
    assert_eq!(settings.llm.max_tokens, 64);
    assert_eq!(settings.llm.history_turns, 100);
    assert_eq!(settings.memory.turns_per_session, 2);
    assert_eq!(settings.memory.session_cap, 1);
    assert_eq!(settings.memory.summary_cap, 50);
    assert_eq!(settings.llm.reasoning, "provider-default");
    assert_eq!(settings.translator_llm.reasoning, "low");

    let clamp_high = LlmSettingsInput {
        temperature: 99.0,
        max_tokens: 999_999,
        history_turns: 0,
        memory_turns_per_session: 999,
        memory_session_cap: 999,
        memory_summary_cap: 0,
        translator_reasoning: "minimal".to_owned(),
        ..base_llm_input()
    };
    apply_llm(&mut settings, &clamp_high);
    assert_eq!(settings.llm.temperature, 2.0);
    assert_eq!(settings.llm.max_tokens, 32_768);
    assert_eq!(settings.llm.history_turns, 1);
    assert_eq!(settings.memory.turns_per_session, 50);
    assert_eq!(settings.memory.session_cap, 50);
    assert_eq!(settings.memory.summary_cap, 1);
    assert_eq!(settings.translator_llm.reasoning, "minimal");

    let clear = LlmSettingsInput {
        api_key: "sk-ignored".to_owned(),
        clear_api_key: true,
        translator_api_key: String::new(),
        translator_clear_api_key: true,
        ..base_llm_input()
    };
    apply_llm(&mut settings, &clear);
    assert_eq!(settings.llm.api_key, "");
    assert_eq!(settings.translator_llm.api_key, "");
}

#[test]
fn tts_save_validates_and_merges_profile_secrets() {
    let mut settings = Settings::default();
    let input = TtsSettingsInput {
        provider: "qwen".to_owned(),
        wire_style: "audio-cpp".to_owned(),
        base_url: " http://127.0.0.1:1234/v1 ".to_owned(),
        api_key: " sk-openai ".to_owned(),
        clear_api_key: false,
        mode: "preset".to_owned(),
        model: " irodori-tts-v5 ".to_owned(),
        model_family: " irodori_tts_v5 ".to_owned(),
        preset_voice: " Chloe ".to_owned(),
        reference: " assets/ref.wav ".to_owned(),
        style_hint: " cheerful ".to_owned(),
        qwen_base_url: " https://qwen.example ".to_owned(),
        qwen_api_key: " sk-qwen ".to_owned(),
        qwen_clear_api_key: false,
        qwen_model: " qwen3-tts-flash ".to_owned(),
        qwen_voice: " Cherry ".to_owned(),
        qwen_clone_target: " qwen3-tts-vc ".to_owned(),
        fish_model: " s2.1-pro-free ".to_owned(),
        fish_voice: " fish-voice ".to_owned(),
        voicevox_base_url: " http://127.0.0.1:50021/ ".to_owned(),
        voicevox_voice: " 3 ".to_owned(),
        aivis_base_url: " http://127.0.0.1:10101/ ".to_owned(),
        aivis_voice: " 888 ".to_owned(),
    };
    apply_tts(&mut settings, &input).expect("valid tts");
    assert_eq!(settings.tts.provider, "qwen");
    assert_eq!(settings.tts.wire_style, "audio-cpp");
    assert_eq!(settings.tts.base_url, "http://127.0.0.1:1234/v1");
    assert_eq!(settings.tts.api_key, "sk-openai");
    assert_eq!(settings.tts.mode, "preset");
    assert_eq!(settings.tts.model, "irodori-tts-v5");
    assert_eq!(settings.tts.model_family, "irodori_tts_v5");
    assert_eq!(settings.tts.qwen_api_key, "sk-qwen");
    assert_eq!(settings.tts.voicevox_voice, "3");
    assert_eq!(settings.tts.aivis_voice, "888");

    let keep = TtsSettingsInput {
        api_key: String::new(),
        qwen_api_key: "  ".to_owned(),
        ..input.clone()
    };
    apply_tts(&mut settings, &keep).expect("keep secrets");
    assert_eq!(settings.tts.api_key, "sk-openai");
    assert_eq!(settings.tts.qwen_api_key, "sk-qwen");

    let clear = TtsSettingsInput {
        api_key: "sk-new".to_owned(),
        clear_api_key: true,
        qwen_api_key: "sk-q-new".to_owned(),
        qwen_clear_api_key: true,
        ..input.clone()
    };
    apply_tts(&mut settings, &clear).expect("clear secrets");
    assert_eq!(settings.tts.api_key, "");
    assert_eq!(settings.tts.qwen_api_key, "");

    let before = settings.tts.clone();
    for (field, value, expected) in [
        ("provider", "openai-speech", "invalid-provider"),
        ("wire_style", "manual", "invalid-wire-style"),
        ("mode", "speech", "invalid-mode"),
    ] {
        let mut bad = input.clone();
        match field {
            "provider" => bad.provider = value.to_owned(),
            "wire_style" => bad.wire_style = value.to_owned(),
            _ => bad.mode = value.to_owned(),
        }
        assert_eq!(apply_tts(&mut settings, &bad), Err(expected.to_owned()));
    }
    assert_eq!(settings.tts, before, "rejected saves change nothing");
}

#[test]
fn stt_save_preserves_key_normalizes_mode_and_clamps_delay() {
    let mut settings = Settings::default();
    let input = SttSettingsInput {
        provider: " whisper ".to_owned(),
        base_url: " http://localhost:9000/v1 ".to_owned(),
        api_key: " sk-stt ".to_owned(),
        clear_api_key: false,
        model: " whisper-large ".to_owned(),
        stt: "ON".to_owned(),
        auto_send: true,
        auto_send_delay: 999_999,
        barge_in: true,
    };
    apply_stt(&mut settings, &input);
    assert_eq!(settings.stt.provider, "whisper");
    assert_eq!(settings.stt.base_url, "http://localhost:9000/v1");
    assert_eq!(settings.stt.api_key, "sk-stt");
    assert_eq!(settings.stt.model, "whisper-large");
    assert_eq!(settings.app.stt, "on");
    assert!(settings.app.auto_send);
    assert_eq!(settings.app.auto_send_delay, 60_000);
    assert!(settings.app.barge_in);

    let keep = SttSettingsInput {
        provider: String::new(),
        api_key: "  ".to_owned(),
        model: "  ".to_owned(),
        stt: "whatever".to_owned(),
        auto_send: false,
        auto_send_delay: 1500,
        barge_in: false,
        ..input.clone()
    };
    apply_stt(&mut settings, &keep);
    assert_eq!(settings.stt.api_key, "sk-stt");
    assert_eq!(settings.stt.provider, "whisper");
    assert_eq!(settings.stt.model, "whisper-1");
    assert_eq!(settings.app.stt, "off");
    assert_eq!(settings.app.auto_send_delay, 1500);

    let clear = SttSettingsInput {
        clear_api_key: true,
        ..input
    };
    apply_stt(&mut settings, &clear);
    assert_eq!(settings.stt.api_key, "");
}

#[test]
fn audio_save_clamps_gains_and_updates_voice_reply_flag() {
    let mut settings = Settings::default();
    let input = AudioSettingsInput {
        voice: false,
        volume: 1.5,
        bgm: -0.2,
        ambient: 0.4,
        voice_volume: 0.75,
        se: f64::NAN,
    };
    apply_audio(&mut settings, &input);
    assert!(!settings.app.voice);
    assert!((settings.app.volume - 1.0).abs() < f32::EPSILON);
    assert!((settings.audio.bgm - 0.0).abs() < f32::EPSILON);
    assert!((settings.audio.ambient - 0.4).abs() < f32::EPSILON);
    assert!((settings.audio.voice - 0.75).abs() < f32::EPSILON);
    assert!((settings.audio.se - 0.0).abs() < f32::EPSILON);

    apply_audio(
        &mut settings,
        &AudioSettingsInput {
            voice: true,
            volume: 0.6,
            bgm: 0.5,
            ambient: 0.3,
            voice_volume: 0.9,
            se: 0.8,
        },
    );
    assert!(settings.app.voice);
    assert!((settings.app.volume - 0.6).abs() < f32::EPSILON);
    assert!((settings.audio.bgm - 0.5).abs() < f32::EPSILON);
    assert!((settings.audio.se - 0.8).abs() < f32::EPSILON);
}

#[test]
fn game_save_updates_fields_and_disabling_nsfw_clears_active_variant() {
    let mut settings = Settings::default();
    let mut nsfw = NsfwState::new(true);
    nsfw.apply(true);
    assert!(nsfw.active);

    let input = GameSettingsInput {
        player_name: " Kai ".to_owned(),
        call_me: " Master ".to_owned(),
        nsfw_enabled: false,
        rim: false,
        max_fps: "120".to_owned(),
        low_ram_texture_cap: true,
        text_speed: 12,
        vibration: false,
        show_bubble: false,
        show_original: true,
        npc_frequency: "high".to_owned(),
        time_mode: "flow".to_owned(),
        flow_speed: 180.0,
        cheat: true,
    };
    apply_game(&mut settings, &mut nsfw, &input, 1_000);
    assert_eq!(settings.profile.name, "Kai");
    assert_eq!(settings.chara.call_me, "Master");
    assert!(!settings.app.nsfw_enabled);
    assert!(!nsfw.enabled, "turning nsfw off disables the opt-in");
    assert!(!nsfw.active, "turning nsfw off exits the active variant");
    assert!(!settings.app.rim);
    assert_eq!(settings.app.max_fps, "120");
    assert!(settings.app.low_ram_texture_cap);
    assert_eq!(settings.app.text_speed, 12);
    assert!(!settings.app.vibration);
    assert!(!settings.app.show_bubble);
    assert!(settings.app.show_original);
    assert_eq!(settings.app.npc_frequency, "high");
    assert_eq!(settings.app.time_mode, "flow");
    assert!((settings.app.flow_speed - 180.0).abs() < f64::EPSILON);
    assert!(settings.app.cheat);

    let fallback = GameSettingsInput {
        call_me: "  ".to_owned(),
        max_fps: "bogus".to_owned(),
        text_speed: 0,
        npc_frequency: "restrained".to_owned(),
        time_mode: "bogus".to_owned(),
        flow_speed: f64::NAN,
        nsfw_enabled: true,
        ..GameSettingsInput::default()
    };
    apply_game(&mut settings, &mut nsfw, &fallback, 1_000);
    assert_eq!(settings.chara.call_me, "君");
    assert_eq!(settings.app.max_fps, "auto");
    assert_eq!(settings.app.text_speed, 1);
    assert_eq!(settings.app.npc_frequency, "low");
    assert_eq!(settings.app.time_mode, "real");
    assert!((settings.app.flow_speed - 180.0).abs() < f64::EPSILON);
    assert!(nsfw.enabled);
}

#[test]
fn lang_save_updates_four_independent_languages_and_validates() {
    let mut settings = Settings::default();
    let input = LangSettingsInput {
        ui_lang: " ja ".to_owned(),
        voice_lang: "zh-tw".to_owned(),
        llm_lang: "en".to_owned(),
        tts_lang: "id".to_owned(),
    };
    apply_lang(&mut settings, &input).expect("valid languages");
    assert_eq!(settings.app.lang, "ja");
    assert_eq!(settings.voice.lang, "zh-tw");
    assert_eq!(settings.llm.lang, "en");
    assert_eq!(settings.tts.lang, "id");

    let before = settings.clone();
    for (field, value) in [
        ("ui", "fr"),
        ("voice", "zh"),
        ("llm", "zh-tw"),
        ("tts", "hi"),
    ] {
        let mut bad = input.clone();
        match field {
            "ui" => bad.ui_lang = value.to_owned(),
            "voice" => bad.voice_lang = value.to_owned(),
            "llm" => bad.llm_lang = value.to_owned(),
            _ => bad.tts_lang = value.to_owned(),
        }
        assert_eq!(
            apply_lang(&mut settings, &bad),
            Err("invalid-language".to_owned())
        );
    }
    assert_eq!(settings, before, "rejected saves change nothing");
}

#[test]
fn voice_cache_stats_and_clear_count_only_audio_entries() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cache = VoiceCache::new(dir.path());
    assert_eq!(
        cache.stats().expect("missing stats"),
        crate::tts::cache::VoiceCacheStats::default()
    );
    assert_eq!(cache.clear().expect("missing clear"), 0);

    let first = VoiceCacheKey::new("openai", "Chloe", "happy", "Hello");
    let second = VoiceCacheKey::new("qwen", "Cherry", "sad", "Hello");
    cache.put(&first, &[1_u8; 10]).expect("put first");
    cache.put(&second, &[2_u8; 4]).expect("put second");
    std::fs::write(cache.dir().join("notes.txt"), b"not audio").expect("write non-audio");

    let stats = cache.stats().expect("stats");
    assert_eq!(stats.entry_count, 2, "only *.audio files count");
    assert_eq!(stats.total_bytes, 14);

    assert_eq!(cache.clear().expect("clear"), 2);
    assert!(
        cache.dir().join("notes.txt").exists(),
        "non-audio files are kept"
    );
    assert_eq!(
        cache.stats().expect("empty stats"),
        crate::tts::cache::VoiceCacheStats::default()
    );
}

#[test]
fn llm_models_url_adds_v1_only_when_missing_and_parses_sorted_ids() {
    assert_eq!(
        models_url("https://api.example/v1/"),
        "https://api.example/v1/models"
    );
    assert_eq!(
        models_url("https://api.example"),
        "https://api.example/v1/models"
    );
    assert_eq!(
        models_url("https://api.example/api/v1"),
        "https://api.example/api/v1/models"
    );
    assert_eq!(
        models_url("https://g.example/v1beta"),
        "https://g.example/v1beta/models"
    );
    let body = json!({
        "data": [
            {"id": "zeta"},
            {"id": "alpha"},
            {"name": "beta"},
            "gamma",
            {"id": "alpha"},
        ]
    });
    assert_eq!(
        parse_model_ids(&body),
        vec![
            "alpha".to_owned(),
            "beta".to_owned(),
            "gamma".to_owned(),
            "zeta".to_owned()
        ]
    );
}

#[test]
fn save_lang_and_audio_through_runtime_persist_and_publish_signals() {
    let engine = Engine::start();
    ensure_initialized();
    let mut cx = ModuleCx::default();

    RyzaSettings::save_lang(
        LangSettingsInput {
            ui_lang: "ja".to_owned(),
            voice_lang: "ja".to_owned(),
            llm_lang: "ja".to_owned(),
            tts_lang: "ja".to_owned(),
        },
        &mut cx,
    )
    .expect("save lang");

    let saved: Settings = JsonStore::new(engine.dir.path().join("state"))
        .load("config")
        .expect("load")
        .expect("config.json");
    assert_eq!(saved.app.lang, "ja");
    assert_eq!(saved.voice.lang, "ja");
    assert_eq!(saved.llm.lang, "ja");
    assert_eq!(saved.tts.lang, "ja");
    assert_eq!(
        global::<ConfigSnapshot>().with(|config| config.lang.clone()),
        "ja"
    );
    assert_eq!(
        global::<ShellSnapshot>().with(|shell| shell.lang.clone()),
        "ja"
    );

    RyzaSettings::save_audio(
        AudioSettingsInput {
            voice: false,
            volume: 0.5,
            bgm: 0.25,
            ambient: 0.35,
            voice_volume: 0.8,
            se: 0.6,
        },
        &mut cx,
    )
    .expect("save audio");
    assert!(
        !global::<ConfigSnapshot>().with(|config| config.voice),
        "voice replies toggled off"
    );
    assert!((global::<ConfigSnapshot>().with(|config| config.volume) - 0.5).abs() < f64::EPSILON);
    assert!(
        (global::<ConfigSnapshot>().with(|config| config.bgm_volume) - 0.25).abs() < f64::EPSILON
    );
}

#[test]
fn save_game_disabling_nsfw_publishes_config_and_shell_signals() {
    let _engine = Engine::start();
    ensure_initialized();
    transact(|stores| {
        stores.nsfw.set_enabled(true);
        stores.nsfw.apply(true);
        Ok(())
    })
    .expect("enable nsfw");
    assert!(global::<NsfwSnapshot>().with(|nsfw| nsfw.active));

    let mut cx = ModuleCx::default();
    RyzaSettings::save_game(
        GameSettingsInput {
            player_name: "Kai".to_owned(),
            call_me: "Captain".to_owned(),
            nsfw_enabled: false,
            rim: false,
            max_fps: "60".to_owned(),
            low_ram_texture_cap: true,
            text_speed: 18,
            vibration: false,
            show_bubble: true,
            show_original: true,
            npc_frequency: "low".to_owned(),
            time_mode: "manual".to_owned(),
            flow_speed: 15.0,
            cheat: true,
        },
        &mut cx,
    )
    .expect("save game");

    let config = global::<ConfigSnapshot>().with(Clone::clone);
    assert_eq!(config.player_name, "Kai");
    assert_eq!(config.call_me, "Captain");
    assert!(!config.nsfw_enabled);
    assert!(!config.rim);
    assert_eq!(config.max_fps, "60");
    assert!(config.low_ram_texture_cap);
    assert_eq!(config.text_speed, 18);
    assert!(!config.vibration);
    assert!(config.show_original);
    assert_eq!(config.npc_frequency, "low");
    assert_eq!(config.time_mode, "manual");
    assert!((config.flow_speed - 15.0).abs() < f64::EPSILON);
    assert!(config.cheat);
    let nsfw = global::<NsfwSnapshot>().with(Clone::clone);
    assert!(!nsfw.enabled);
    assert!(!nsfw.active);
    let shell = global::<ShellSnapshot>().with(Clone::clone);
    assert!(!shell.rim);
    assert!(!shell.nsfw_active);
}

#[test]
fn reset_all_state_restores_defaults_and_republishes_every_signal() {
    let engine = Engine::start();
    ensure_initialized();
    transact(|stores| {
        stores.settings.app.lang = "ja".to_owned();
        stores.settings.app.cheat = true;
        stores.settings.profile.name = "Kai".to_owned();
        stores.game.money = 999;
        stores.quests = QuestState {
            chain_no: 4,
            step: 3,
            ..QuestState::default()
        };
        stores.daily = DailyState {
            streak: 4,
            last_date: "2026-12-18".to_owned(),
            claimed_days: vec![0, 1],
            ..DailyState::default()
        };
        stores.nsfw.set_enabled(true);
        stores.nsfw.apply(true);
        Ok(())
    })
    .expect("seed non-default state");

    let mut cx = ModuleCx::default();
    RyzaSettings::reset_all_state(&mut cx).expect("reset");

    assert_eq!(
        global::<Settings>().with(Clone::clone),
        Settings::default(),
        "the Settings store is default"
    );
    assert_eq!(
        global::<GameState>().with(Clone::clone),
        GameState::default(),
        "the Game store is default"
    );
    let config = global::<ConfigSnapshot>().with(Clone::clone);
    assert_eq!(config.lang, "en");
    assert!(!config.cheat);
    assert_eq!(config.player_name, "");
    let shell = global::<ShellSnapshot>().with(Clone::clone);
    assert_eq!(shell.lang, "en");
    assert!(shell.rim);
    assert_eq!(
        shell.money,
        GameState::default().money,
        "shared starter gold"
    );
    assert!(!shell.nsfw_active);
    assert!(!global::<NsfwSnapshot>().with(|nsfw| nsfw.enabled));
    assert_eq!(global::<QuestState>().with(|quests| quests.chain_no), 1);
    assert_eq!(
        global::<GameState>().with(|game| game.money),
        GameState::default().money
    );

    for name in [
        "config",
        "game",
        "quests",
        "memory",
        "longmem",
        "session",
        "alarms",
        "daily",
        "welcome",
        "onboarding",
        "nsfw",
    ] {
        assert!(
            engine.state_file(name).exists(),
            "{name}.json is written by the reset"
        );
    }
    let store = JsonStore::new(engine.dir.path().join("state"));
    let saved: Settings = store
        .load("config")
        .expect("load config")
        .expect("config.json");
    assert_eq!(saved, Settings::default());
    let saved_game: GameState = store.load("game").expect("load game").expect("game.json");
    assert_eq!(saved_game, GameState::default());
}

#[test]
fn llm_requests_use_the_stored_key_of_the_connection_they_name() {
    let mut settings = Settings::default();
    settings.llm.api_key = "sk-main".to_owned();
    settings.translator_llm.api_key = "sk-trans".to_owned();
    let resolve = |typed: &str, saved: &str| resolve_llm_key(&settings, typed, saved);

    assert_eq!(resolve("", "llm"), "sk-main");
    assert_eq!(resolve("", "translator"), "sk-trans");
    assert_eq!(resolve("", ""), "");
    assert_eq!(resolve(" sk-typed ", "llm"), "sk-typed");
}

#[test]
fn a_reply_offers_replay_only_while_its_clip_is_on_disk() {
    let _engine = Engine::start();
    let mut cx = ModuleCx::default();
    let key = VoiceCacheKey::new("openai", "Chloe", "happy", "Hello");
    VoiceCache::new(tts_cache_dir())
        .put(&key, &[1_u8; 10])
        .expect("put clip");
    crate::nsh_exports::transact(|stores| {
        let id = stores.session.push_history("assistant", "Hello", 1, "");
        stores
            .session
            .attach_voice_clips(&id, vec![key.digest_hex()]);
        Ok(())
    })
    .expect("seed history");
    let has_voice = || {
        global::<crate::nsh_exports::SessionSnapshot>()
            .with(|session| session.history.last().is_some_and(|entry| entry.has_voice))
    };
    assert!(has_voice(), "the clip is cached");

    assert_eq!(RyzaSettings::clear_tts_cache(&mut cx), Ok(1));
    assert!(!has_voice(), "clearing the cache republishes the session");
}
