//! Per-engine inline cue vocabularies, fallback insertion, and cue stripping.
//!
//! Ported from `legacy/src/lib/api/text-emotion.ts`. Engines that read
//! emotion or non-verbal cues directly from the spoken text get a vocabulary,
//! a canonical fallback marker, and a prompt section instructing the line
//! preparer how to place them.

use crate::state::config::TtsConfig;

use super::emotion::{drama3_emotion_direction, has_inline_cue, normalize_emotion};
use super::profiles::profile_for;
use super::request::resolve_tts_config;

/// TTS engine families that accept inline emotion/delivery cues in text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CueEngine {
    /// Irodori-TTS v5 (`[direction]` + `<whisper>`).
    IrodoriV5,
    /// Fish Audio Drama 3 (`[direction]`, inline sounds, delivery tags).
    FishDrama3,
    /// Irodori-TTS v4 (emoji markers).
    IrodoriEmoji,
    /// Fish Audio S2 / S2.1-Pro (`[bracket]` cues).
    FishS2,
    /// Higgs Audio v3 (`<|emotion:...|>` special tokens).
    Higgs,
    /// `OmniVoice` (fixed non-verbal `[tag]` set).
    OmniVoice,
}

const IRODORI_VOCAB: &[&str] = &["😊", "😆", "😏", "😳", "🥰", "😢", "😭", "😠"];

const HIGGS_VOCAB: &[&str] = &[
    "<|emotion:elation|>",
    "<|emotion:amusement|>",
    "<|emotion:enthusiasm|>",
    "<|emotion:determination|>",
    "<|emotion:pride|>",
    "<|emotion:contentment|>",
    "<|emotion:affection|>",
    "<|emotion:relief|>",
    "<|emotion:contemplation|>",
    "<|emotion:confusion|>",
    "<|emotion:surprise|>",
    "<|emotion:awe|>",
    "<|emotion:longing|>",
    "<|emotion:arousal|>",
    "<|emotion:anger|>",
    "<|emotion:fear|>",
    "<|emotion:disgust|>",
    "<|emotion:bitterness|>",
    "<|emotion:sadness|>",
    "<|emotion:shame|>",
    "<|emotion:helplessness|>",
];

const OMNIVOICE_VOCAB: &[&str] = &[
    "[laughter]",
    "[sigh]",
    "[confirmation-en]",
    "[question-en]",
    "[question-ah]",
    "[question-oh]",
    "[question-ei]",
    "[question-yi]",
    "[surprise-ah]",
    "[surprise-oh]",
    "[surprise-wa]",
    "[surprise-yo]",
    "[dissatisfaction-hnn]",
];

const FISH_S2_VOCAB: &[&str] = &[
    "[happy]",
    "[delighted]",
    "[laughing]",
    "[sad]",
    "[sobbing]",
    "[angry]",
    "[sarcastic]",
    "[embarrassed]",
    "[whispering]",
    "[soft tone]",
];

const FISH_DRAMA3_VOCAB: &[&str] = &[
    "[cheerful and bright, upbeat tone]",
    "[laughing warmly, barely containing a giggle]",
    "[playfully teasing, mischievous warmth]",
    "[shy and flustered, speaking hesitantly]",
    "[soft, affectionate, and gentle voice]",
    "[sad and downcast, voice heavy with sorrow]",
    "[teary-eyed, barely holding it together]",
    "[irritated and firm, sharp edge in her voice]",
    "[nervous, barely holding it together]",
    "[shaky breath]",
    "[small laugh]",
    "[sigh]",
    "[short pause]",
    "<whisper>",
    "<emphasis>",
    "<soft>",
    "<fast>",
    "<slow>",
    "<stress>",
    "<forceful>",
];

const IRODORI_V5_VOCAB: &[&str] = &[
    "[cheerful and bright, upbeat tone]",
    "[laughing warmly, barely containing a giggle]",
    "[playfully teasing, mischievous warmth]",
    "[shy and flustered, speaking hesitantly]",
    "[soft, affectionate, and gentle voice]",
    "[sad and downcast, voice heavy with sorrow]",
    "[teary-eyed, barely holding it together]",
    "[irritated and firm, sharp edge in her voice]",
    "[nervous, barely holding it together]",
    "<whisper>",
];

const HIGGS_PROMPT: &str = "It reads inline <|emotion:...|> tokens embedded in the text: {VOCAB}. Place tokens where the tone naturally shifts — lead the line with one when the whole line is emotional, or insert one mid-sentence for a change of feeling. Use as few or as many as the line needs (usually one), and omit them entirely if the words already carry the feeling. Never translate or reword the tokens.";

const OMNIVOICE_PROMPT: &str = "It supports inline non-verbal tags embedded in the text: {VOCAB}. It has no general emotion tags. Only insert a tag where the line naturally contains that sound (a laugh, a sigh, an interjection), placed right where the sound would occur, and leave lines without any such moment completely untouched. Never translate or reword the tags.";

const FISH_S2_PROMPT: &str = "It reads [bracket] cues with free-form natural-language descriptions embedded in the text, e.g. {VOCAB}. Sentence-level cues usually work best at the beginning of the sentence they control; you may layer up to three cues; place [emphasis] right before the word to stress. Use your judgment — skip cues entirely when the line is short or already expressive. Never translate or reword the cues.";

const FISH_DRAMA3_PROMPT: &str = "It is a directed voice performance engine that reads plain-language acting directions in [square brackets] before a line (emotion, intent, pacing, e.g. [nervous, barely holding it together]), inline sound and pause cues in brackets where they happen (e.g. [shaky breath], [small laugh], [sigh], [short pause]), and paired word-level delivery tags (<whisper>...</whisper>, <emphasis>...</emphasis>, <soft>...</soft>, <fast>...</fast>, <slow>...</slow>, <stress>...</stress>, <forceful>...</forceful>) to change the delivery of specific words only; it also supports mid-sentence language switching (<japanese>...</japanese>, <english>...</english>, etc.), phoneme tags (<|phoneme_start|>...<|phoneme_end|>) for pinning pronunciation of names and terms, and multi-speaker tags (<|speaker:0|>). Supported cues and tags include: {VOCAB}. Lead the line with a brief natural-language [direction] before the sentence (in any language), add inline sounds/pauses or paired delivery tags like <whisper> only where they fit naturally, and skip cues if the line needs none. Never translate or strip the tags.";

const IRODORI_PROMPT: &str = "It conveys emotion through emoji embedded in the text, e.g. {VOCAB}. Place the emoji where it feels natural — typically appended after the phrase it colors, usually once per line — and skip it when the line does not warrant one.";

const IRODORI_V5_PROMPT: &str = "It reads a brief plain-language acting direction in [square brackets] before the line (emotion, intent, pacing), and <whisper>...</whisper> around words that should be whispered. Supported cues include: {VOCAB}. Lead the line with one short [direction], use <whisper> only where it fits, and never translate or strip the cues.";

/// The cue engine of the configured TTS model and a display label
/// (the model id, else the engine name).
#[must_use]
pub fn cue_engine_for(tts: &TtsConfig) -> Option<(CueEngine, String)> {
    let resolved = resolve_tts_config(tts);
    let profile = profile_for(&resolved.profile_key());
    let (engine, default_label) = match profile.id {
        "irodori-v5" => (CueEngine::IrodoriV5, "Irodori-TTS v5"),
        "fish-drama3" => (CueEngine::FishDrama3, "Fish Audio Drama 3"),
        "irodori-v4" => (CueEngine::IrodoriEmoji, "irodori-tts"),
        "fish-s2" => (CueEngine::FishS2, "Fish Audio S2"),
        "higgs" => (CueEngine::Higgs, "Higgs Audio"),
        "omnivoice" => (CueEngine::OmniVoice, "OmniVoice"),
        _ => return None,
    };
    let model = resolved.model.trim();
    let label = if model.is_empty() {
        default_label.to_owned()
    } else {
        model.to_owned()
    };
    Some((engine, label))
}

/// Supported inline cue strings for `engine`.
#[must_use]
pub fn vocabulary(engine: CueEngine) -> &'static [&'static str] {
    match engine {
        CueEngine::IrodoriV5 => IRODORI_V5_VOCAB,
        CueEngine::FishDrama3 => FISH_DRAMA3_VOCAB,
        CueEngine::IrodoriEmoji => IRODORI_VOCAB,
        CueEngine::FishS2 => FISH_S2_VOCAB,
        CueEngine::Higgs => HIGGS_VOCAB,
        CueEngine::OmniVoice => OMNIVOICE_VOCAB,
    }
}

/// System-prompt guidance on `engine`'s cue vocabulary, naming the voice `label`.
#[must_use]
pub fn cue_prompt(engine: CueEngine, label: &str) -> String {
    let template = match engine {
        CueEngine::IrodoriV5 => IRODORI_V5_PROMPT,
        CueEngine::FishDrama3 => FISH_DRAMA3_PROMPT,
        CueEngine::IrodoriEmoji => IRODORI_PROMPT,
        CueEngine::FishS2 => FISH_S2_PROMPT,
        CueEngine::Higgs => HIGGS_PROMPT,
        CueEngine::OmniVoice => OMNIVOICE_PROMPT,
    };
    format!("The line will be spoken by {label}. {template}")
        .replace("{VOCAB}", &vocabulary(engine).join(", "))
}

/// `engine`'s canonical marker for `emotion`, or `None` for neutral/unknown
/// emotions and emotions the engine has no marker for.
#[must_use]
pub fn cue_marker(engine: CueEngine, emotion: &str) -> Option<String> {
    let norm = normalize_emotion(emotion);
    Some(match engine {
        CueEngine::IrodoriEmoji => match norm {
            "happy" => "😊",
            "laughing" => "😆",
            "tease" => "😏",
            "shy" => "😳",
            "cuddle" => "🥰",
            "sad" => "😢",
            "crying" => "😭",
            "angry" => "😠",
            _ => return None,
        }
        .to_owned(),
        CueEngine::Higgs => {
            let token = match norm {
                "happy" => "elation",
                "laughing" | "tease" => "amusement",
                "shy" => "shame",
                "cuddle" => "affection",
                "sad" | "crying" => "sadness",
                "angry" => "anger",
                _ => return None,
            };
            format!("<|emotion:{token}|>")
        }
        CueEngine::OmniVoice => match norm {
            "laughing" => "[laughter]",
            "sad" | "crying" => "[sigh]",
            _ => return None,
        }
        .to_owned(),
        CueEngine::FishS2 => match norm {
            "happy" => "[happy]",
            "laughing" => "[laughing]",
            "tease" => "[sarcastic]",
            "shy" => "[embarrassed]",
            "cuddle" => "[delighted]",
            "sad" => "[sad]",
            "crying" => "[sobbing]",
            "angry" => "[angry]",
            _ => return None,
        }
        .to_owned(),
        CueEngine::FishDrama3 | CueEngine::IrodoriV5 => {
            format!("[{}]", drama3_emotion_direction(norm)?)
        }
    })
}

/// Adds the canonical marker for `emotion` only when `text` carries none of
/// the engine's cues. Markers lead the line they color, except Irodori emoji.
#[must_use]
pub fn apply_cue_fallback(text: &str, engine: CueEngine, emotion: &str) -> String {
    let line = text.trim();
    // Engines that take free-form directions, not only the listed cues.
    let freeform = matches!(
        engine,
        CueEngine::FishDrama3 | CueEngine::IrodoriV5 | CueEngine::FishS2
    );
    if line.is_empty()
        || vocabulary(engine).iter().any(|cue| line.contains(cue))
        || (freeform && has_inline_cue(line))
    {
        return line.to_owned();
    }
    match cue_marker(engine, emotion) {
        None => line.to_owned(),
        Some(marker) if engine == CueEngine::IrodoriEmoji => format!("{line} {marker}"),
        Some(marker) => format!("{marker} {line}"),
    }
}

/// Removes every inline cue (`[brackets]`, `<tags>`, `<|tokens|>`, Irodori
/// emoji) from `text`, collapsing whitespace to single spaces and trimming.
#[must_use]
pub fn strip_cues(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        if let Some(after_open) = rest.strip_prefix("<|")
            && let Some(end) = after_open.find("|>")
        {
            i += 2 + end + 2;
            continue;
        }
        if let Some(after_open) = rest.strip_prefix('[')
            && let Some(end) = after_open.find(']')
        {
            i += 1 + end + 1;
            continue;
        }
        if let Some(after_open) = rest.strip_prefix('<')
            && let Some(end) = after_open.find('>')
        {
            let inner = &after_open[..end];
            let name = inner.strip_prefix('/').unwrap_or(inner);
            if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphabetic()) {
                i += 1 + end + 1;
                continue;
            }
        }
        if let Some(ch) = rest.chars().next() {
            let mut buf = [0_u8; 4];
            if !IRODORI_VOCAB.contains(&&*ch.encode_utf8(&mut buf)) {
                out.push(ch);
            }
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::config::TtsConfig;
    use crate::tts::TtsWireStyle;
    use crate::tts::profiles::{TtsProfileKey, profile_for};

    #[test]
    fn markers_follow_the_emotion_and_neutral_has_none() {
        let marker = |engine, emotion| cue_marker(engine, emotion);
        assert_eq!(marker(CueEngine::Higgs, "neutral"), None);
        assert_eq!(marker(CueEngine::OmniVoice, "happy"), None);
        assert_eq!(
            marker(CueEngine::Higgs, "angry").as_deref(),
            Some("<|emotion:anger|>")
        );
        assert_eq!(
            marker(CueEngine::IrodoriV5, "shy").as_deref(),
            Some("[shy and flustered, speaking hesitantly]")
        );
    }

    #[test]
    fn cue_prompts_leave_no_placeholder() {
        for engine in [
            CueEngine::IrodoriV5,
            CueEngine::FishDrama3,
            CueEngine::IrodoriEmoji,
            CueEngine::FishS2,
            CueEngine::Higgs,
            CueEngine::OmniVoice,
        ] {
            let prompt = cue_prompt(engine, "voice-x");
            assert!(prompt.starts_with("The line will be spoken by voice-x. "));
            assert!(!prompt.contains('{'), "{prompt}");
        }
    }

    #[test]
    fn fallback_inserts_the_marker_only_when_no_cue_is_present() {
        let s2 = |text| apply_cue_fallback(text, CueEngine::FishS2, "sad");
        assert_eq!(s2("I miss you."), "[sad] I miss you.");
        assert_eq!(s2("[sobbing] I miss you."), "[sobbing] I miss you.");
        assert_eq!(
            s2("[voice trembling] I miss you."),
            "[voice trembling] I miss you."
        );
        assert_eq!(
            apply_cue_fallback("やあ", CueEngine::IrodoriEmoji, "happy"),
            "やあ 😊"
        );
        assert_eq!(
            apply_cue_fallback("Hi.", CueEngine::FishS2, "neutral"),
            "Hi."
        );
    }

    #[test]
    fn strip_cues_removes_every_cue_kind() {
        assert_eq!(
            strip_cues("[happy] Hi <whisper>there</whisper> <|emotion:elation|> 😊 friend"),
            "Hi there friend"
        );
    }

    #[test]
    fn higgs_and_omnivoice_models_resolve_their_profiles() {
        let higgs = profile_for(&TtsProfileKey {
            provider: "openai",
            model: "higgs-audio-v3",
            model_family: "",
            wire_style: TtsWireStyle::Auto,
        });
        assert_eq!(higgs.id, "higgs");

        let omnivoice = profile_for(&TtsProfileKey {
            provider: "omnivoice",
            model: "",
            model_family: "",
            wire_style: TtsWireStyle::Auto,
        });
        assert_eq!(omnivoice.id, "omnivoice");
    }

    #[test]
    fn cue_engine_for_maps_profiles_and_ignores_instruction_engines() {
        let qwen = TtsConfig {
            provider: "qwen".to_owned(),
            ..TtsConfig::default()
        };
        assert_eq!(cue_engine_for(&qwen), None);

        let fish_s2 = TtsConfig {
            provider: "fish".to_owned(),
            fish_model: "s2-pro".to_owned(),
            ..TtsConfig::default()
        };
        let (engine, label) = cue_engine_for(&fish_s2).expect("fish-s2 cue engine");
        assert_eq!(engine, CueEngine::FishS2);
        assert_eq!(label, "s2-pro");
    }
}
