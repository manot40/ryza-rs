//! Per-engine inline cue vocabularies, fallback insertion, and cue stripping.
//!
//! Ported from `legacy/src/lib/api/text-emotion.ts`. Engines that read
//! emotion or non-verbal cues directly from the spoken text get a vocabulary,
//! a canonical fallback marker, and a prompt section instructing the line
//! preparer how to place them.

use crate::state::config::TtsConfig;

use super::profiles::{TtsProfileKey, profile_for};
use super::{drama3_emotion_direction, has_inline_cue, normalize_emotion, resolve_tts_config};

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

/// Where [`apply_cue_fallback`] inserts a canonical marker when none is present.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CuePlacement {
    /// Insert before the line.
    Prepend,
    /// Insert after the line.
    Append,
}

/// Resolved inline cue guidance for one engine and emotion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CueHint {
    /// Target engine family.
    pub engine: CueEngine,
    /// Canonical fallback marker for the current emotion.
    pub marker: String,
    /// Fallback placement when the prepared line carries no cues.
    pub placement: CuePlacement,
    /// System-prompt guidance describing the engine's cue vocabulary.
    pub prompt_section: String,
}

const IRODORI_EMOJI_CHARS: &[char] = &['😊', '😆', '😏', '😳', '🥰', '😢', '😭', '😠'];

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

const HIGGS_PROMPT: &str = "It reads inline <|emotion:...|> tokens embedded in the text: {VOCAB}. Ryza is currently feeling {EMOTION}; the canonical token is {MARKER}. Place tokens where the tone naturally shifts — lead the line with one when the whole line is emotional, or insert one mid-sentence for a change of feeling. Use as few or as many as the line needs (usually one), and omit them entirely if the words already carry the feeling. Never translate or reword the tokens.";

const OMNIVOICE_PROMPT: &str = "It supports inline non-verbal tags embedded in the text: {VOCAB}. It has no general emotion tags. Ryza is currently feeling {EMOTION}; the canonical tag is {MARKER}. Only insert a tag where the line naturally contains that sound (a laugh, a sigh, an interjection), placed right where the sound would occur, and leave lines without any such moment completely untouched. Never translate or reword the tags.";

const FISH_S2_PROMPT: &str = "It reads [bracket] cues with free-form natural-language descriptions embedded in the text, e.g. {VOCAB}. Ryza is currently feeling {EMOTION}; the canonical cue is {MARKER}. Sentence-level cues usually work best at the beginning of the sentence they control; you may layer up to three cues; place [emphasis] right before the word to stress. Use your judgment — skip cues entirely when the line is short or already expressive. Never translate or reword the cues.";

const FISH_DRAMA3_PROMPT: &str = "It is a directed voice performance engine that reads plain-language acting directions in [square brackets] before a line (emotion, intent, pacing, e.g. [nervous, barely holding it together]), inline sound and pause cues in brackets where they happen (e.g. [shaky breath], [small laugh], [sigh], [short pause]), and paired word-level delivery tags (<whisper>...</whisper>, <emphasis>...</emphasis>, <soft>...</soft>, <fast>...</fast>, <slow>...</slow>, <stress>...</stress>, <forceful>...</forceful>) to change the delivery of specific words only; it also supports mid-sentence language switching (<japanese>...</japanese>, <english>...</english>, etc.), phoneme tags (<|phoneme_start|>...<|phoneme_end|>) for pinning pronunciation of names and terms, and multi-speaker tags (<|speaker:0|>). Supported cues and tags include: {VOCAB}. Ryza is currently feeling {EMOTION}; the canonical pre-line direction is {MARKER}. Lead the line with a brief natural-language [direction] before the sentence (in any language, or use {MARKER}), add inline sounds/pauses or paired delivery tags like <whisper> only where they fit naturally, and skip cues if the line needs none. Never translate or strip the tags.";

const IRODORI_PROMPT: &str = "It conveys emotion through emoji embedded in the text, e.g. {VOCAB}. Ryza is currently feeling {EMOTION}; the canonical emoji is {MARKER}. Place the emoji where it feels natural — typically appended after the phrase it colors, usually once per line — and skip it when the line does not warrant one.";

const IRODORI_V5_PROMPT: &str = "It reads a brief plain-language acting direction in [square brackets] before the line (emotion, intent, pacing), and <whisper>...</whisper> around words that should be whispered. Supported cues include: {VOCAB}. Ryza is currently feeling {EMOTION}; the canonical direction is {MARKER}. Lead the line with one short [direction] (or use {MARKER}), use <whisper> only where it fits, and never translate or strip the cues.";

/// The cue engine of the configured TTS model and a display label
/// (the model id, else the engine name).
#[must_use]
pub fn cue_engine_for(tts: &TtsConfig) -> Option<(CueEngine, String)> {
    let resolved = resolve_tts_config(tts);
    let profile = profile_for(&TtsProfileKey {
        provider: &resolved.provider,
        model: &resolved.model,
        model_family: &resolved.model_family,
        wire_style: resolved.wire_style,
    });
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

fn render_prompt(
    template: &str,
    label: &str,
    engine: CueEngine,
    emotion: &str,
    marker: &str,
) -> String {
    let vocab = vocabulary(engine).join(", ");
    let quoted_emotion = format!("\"{emotion}\"");
    format!("The line will be spoken by {label}. {template}")
        .replace("{VOCAB}", &vocab)
        .replace("{EMOTION}", &quoted_emotion)
        .replace("{MARKER}", marker)
}

/// Returns the cue hint for `(engine, emotion)`, or `None` for neutral/unknown
/// emotions and emotions the engine has no marker for.
#[must_use]
pub fn cue_hint(engine: CueEngine, label: &str, emotion: &str) -> Option<CueHint> {
    let norm = normalize_emotion(emotion);
    if norm == "neutral" {
        return None;
    }
    let (marker, placement, template) = match engine {
        CueEngine::IrodoriEmoji => {
            let emoji = match norm {
                "happy" => "😊",
                "laughing" => "😆",
                "tease" => "😏",
                "shy" => "😳",
                "cuddle" => "🥰",
                "sad" => "😢",
                "crying" => "😭",
                "angry" => "😠",
                _ => return None,
            };
            (emoji.to_owned(), CuePlacement::Append, IRODORI_PROMPT)
        }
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
            (
                format!("<|emotion:{token}|>"),
                CuePlacement::Prepend,
                HIGGS_PROMPT,
            )
        }
        CueEngine::OmniVoice => {
            let tag = match norm {
                "laughing" => "laughter",
                "sad" | "crying" => "sigh",
                _ => return None,
            };
            (format!("[{tag}]"), CuePlacement::Prepend, OMNIVOICE_PROMPT)
        }
        CueEngine::FishS2 => {
            let tag = match norm {
                "happy" => "happy",
                "laughing" => "laughing",
                "tease" => "sarcastic",
                "shy" => "embarrassed",
                "cuddle" => "delighted",
                "sad" => "sad",
                "crying" => "sobbing",
                "angry" => "angry",
                _ => return None,
            };
            (format!("[{tag}]"), CuePlacement::Append, FISH_S2_PROMPT)
        }
        CueEngine::FishDrama3 => {
            let direction = drama3_emotion_direction(norm)?;
            (
                format!("[{direction}]"),
                CuePlacement::Prepend,
                FISH_DRAMA3_PROMPT,
            )
        }
        CueEngine::IrodoriV5 => {
            let direction = drama3_emotion_direction(norm)?;
            (
                format!("[{direction}]"),
                CuePlacement::Prepend,
                IRODORI_V5_PROMPT,
            )
        }
    };
    let prompt_section = render_prompt(template, label, engine, norm, &marker);
    Some(CueHint {
        engine,
        marker,
        placement,
        prompt_section,
    })
}

/// Inserts `hint.marker` at `hint.placement` only when `text` carries none of
/// the engine's cues.
#[must_use]
pub fn apply_cue_fallback(text: &str, hint: &CueHint) -> String {
    let line = text.trim();
    if line.is_empty() {
        return String::new();
    }
    let has_vocab_cue = vocabulary(hint.engine)
        .iter()
        .any(|entry| line.contains(entry));
    let has_freeform =
        matches!(hint.engine, CueEngine::FishDrama3 | CueEngine::IrodoriV5) && has_inline_cue(line);
    if has_vocab_cue || has_freeform {
        return line.to_owned();
    }
    match hint.placement {
        CuePlacement::Prepend => format!("{} {line}", hint.marker),
        CuePlacement::Append => format!("{line} {}", hint.marker),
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
            if !IRODORI_EMOJI_CHARS.contains(&ch) {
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
    fn irodori_v4_gets_an_appended_emoji_marker() {
        let hint = cue_hint(CueEngine::IrodoriEmoji, "irodori", "happy").expect("hint");
        assert_eq!(hint.marker, "😊");
        assert_eq!(hint.placement, CuePlacement::Append);
        assert!(
            hint.prompt_section.starts_with(
                "The line will be spoken by irodori. It conveys emotion through emoji"
            ),
            "{}",
            hint.prompt_section
        );
    }

    #[test]
    fn neutral_and_unmapped_emotions_have_no_hint() {
        assert!(cue_hint(CueEngine::Higgs, "h", "neutral").is_none());
        assert!(cue_hint(CueEngine::OmniVoice, "o", "happy").is_none());
    }

    #[test]
    fn higgs_marker_is_an_emotion_token() {
        assert_eq!(
            cue_hint(CueEngine::Higgs, "h", "angry")
                .expect("hint")
                .marker,
            "<|emotion:anger|>"
        );
    }

    #[test]
    fn irodori_v5_uses_drama3_directions() {
        let hint = cue_hint(CueEngine::IrodoriV5, "v5", "shy").expect("hint");
        assert_eq!(hint.marker, "[shy and flustered, speaking hesitantly]");
        assert_eq!(hint.placement, CuePlacement::Prepend);
    }

    #[test]
    fn fallback_inserts_the_marker_only_when_no_cue_is_present() {
        let sad = cue_hint(CueEngine::FishS2, "s2", "sad").expect("hint");
        assert_eq!(apply_cue_fallback("I miss you.", &sad), "I miss you. [sad]");
        assert_eq!(
            apply_cue_fallback("[sobbing] I miss you.", &sad),
            "[sobbing] I miss you."
        );

        let drama = cue_hint(CueEngine::FishDrama3, "d3", "happy").expect("hint");
        assert_eq!(apply_cue_fallback("[quietly] hi", &drama), "[quietly] hi");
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
