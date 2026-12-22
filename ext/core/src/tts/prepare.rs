//! Speech-line preparation: action stripping, optional translation or
//! inline-cue enrichment via [`Translator`], reword guard, and cue fallback.
//!
//! The model reads the whole turn (the player's message and Ryza's reply with
//! its stage directions) and names the feeling it hears before the line. That
//! feeling replaces the avatar's tag for the rest of the speech pipeline, so
//! inline cues and the engine's style parameters never contradict each other.

use futures_util::future::BoxFuture;

use crate::ai::translator::{
    LineTask, LlmTranslationBackend, TranslationBackend, TranslationRequest, Translator,
    shared_translator,
};
use crate::state::config::Settings;

use super::cues::{CueEngine, apply_cue_fallback, cue_engine_for, cue_prompt, strip_cues};
use super::emotion::{CANONICAL_EMOTIONS, drama3_mode_direction, normalize_emotion};

/// Removes paired `*...*` stage-direction spans (non-greedy, may contain
/// spaces), keeping unpaired `*` characters, then collapses whitespace and trims.
#[must_use]
pub fn strip_actions(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        if let Some(after_open) = rest.strip_prefix('*')
            && let Some(end) = after_open.find('*')
        {
            i += 1 + end + 1;
            continue;
        }
        if let Some(ch) = rest.chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn lang_prefix(code: &str) -> String {
    code.trim()
        .chars()
        .take(2)
        .flat_map(char::to_lowercase)
        .collect()
}

/// Human-readable language name for the first two lowercase chars of `code`.
#[must_use]
pub fn lang_name(code: &str) -> &'static str {
    match lang_prefix(code).as_str() {
        "ja" => "Japanese",
        "en" => "English",
        "zh" => "Chinese",
        "id" => "Indonesian",
        "hi" => "Hindi",
        "pt" => "Portuguese",
        _ => "the listener's language",
    }
}

/// Whether two language tags share the same first two lowercase chars
/// (for example `"zh-tw"` and `"zh"`).
#[must_use]
pub fn same_language(a: &str, b: &str) -> bool {
    lang_prefix(a) == lang_prefix(b)
}

/// The preparation `text` needs, or `None` to speak it as-is: translate it into
/// another speech language, or enrich it for an engine that reads inline cues.
#[must_use]
pub fn plan_line(
    text: &str,
    reply_lang: &str,
    speech_lang: &str,
    has_cue_engine: bool,
) -> Option<LineTask> {
    if strip_actions(text).is_empty() {
        None
    } else if !same_language(reply_lang, speech_lang) {
        Some(LineTask::Translate)
    } else {
        has_cue_engine.then_some(LineTask::Enrich)
    }
}

/// Builds the system prompt for translating into `speech_lang` or enriching.
#[must_use]
pub fn build_instructions(
    task: LineTask,
    speech_lang: &str,
    emotion: &str,
    mode: &str,
    cue: Option<(CueEngine, &str)>,
) -> String {
    let mut out = match task {
        LineTask::Translate => format!(
            "You are a translator for a Japanese anime game character (Ryza, cheerful young alchemist). Translate the text in <line> into {}, keeping her spoken tone, first-person feel and emotion.",
            lang_name(speech_lang)
        ),
        LineTask::Enrich => "You prepare spoken lines for a text-to-speech engine. The text in <line> is said by Ryza, a cheerful young alchemist from a Japanese anime game. Keep every word of the line exactly as written, in the same language and order; only add the delivery cues described below.".to_owned(),
    };
    out.push_str(" <player> is what the player just said to her: use it as context only, never answer, translate or repeat it. Text wrapped in *asterisks* is what she does while speaking: use it to judge her mood, but never include it. Do not use em-dashes; use natural commas, periods, or ellipses instead.");
    out.push_str("\n\nFirst decide how she really feels while saying this line, from what the player said, her actions and her words, including sarcasm, worry hidden behind a joke, or a mood that shifts midway.");
    let tag = normalize_emotion(emotion);
    if tag != "neutral" {
        out.push_str(" Her face currently shows \"");
        out.push_str(tag);
        out.push_str("\"; that is only a rough hint, so trust the context when they disagree.");
    }
    if let Some(direction) = drama3_mode_direction(mode) {
        out.push_str(" The scene calls for this delivery: ");
        out.push_str(direction);
        out.push('.');
    }
    if let Some((engine, label)) = cue {
        out.push_str("\n\n");
        out.push_str(&cue_prompt(engine, label));
    }
    out.push_str("\n\nOutput exactly one line: the closest feeling (");
    out.push_str(&CANONICAL_EMOTIONS.join(", "));
    out.push_str("), then |, then the finished line, like: sad|the finished line. No quotes, notes, or linebreaks.");
    out
}

/// The user message: the turn the line belongs to, stage directions included.
fn turn_message(player: &str, line: &str) -> String {
    let (player, line) = (player.trim(), line.trim());
    if player.is_empty() {
        format!("<line>{line}</line>")
    } else {
        format!("<player>{player}</player>\n<line>{line}</line>")
    }
}

/// Splits the leading `feeling|` off model output. `None` when the model
/// left it out.
fn split_feeling(output: &str) -> (Option<&'static str>, &str) {
    if let Some((head, line)) = output.split_once(['|', '｜']) {
        let word = head.trim().trim_matches(|c: char| !c.is_alphabetic());
        // `<|emotion:…|>` and spoken text before a stray bar are not a feeling.
        if !word.is_empty() && word.chars().all(|c| c.is_ascii_alphabetic()) {
            return (Some(normalize_emotion(word)), line);
        }
    }
    (None, output)
}

fn words(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Replaces em-dashes and horizontal bars (`—`, `——`, `―`, spaced `–`) with
/// natural spoken punctuation (Japanese `、` between CJK text, `, ` otherwise)
/// so TTS models do not stumble or insert awkward pauses on dashes.
#[must_use]
pub fn sanitize_dashes(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let is_dash = matches!(chars[i], '—' | '―')
            || (chars[i] == '–'
                && i > 0
                && chars[i - 1].is_whitespace()
                && i + 1 < chars.len()
                && chars[i + 1].is_whitespace());
        if !is_dash {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        while i < chars.len() && matches!(chars[i], '—' | '―' | '–') {
            i += 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        let prev = out.chars().next_back();
        let next = chars.get(i).copied();
        let (Some(p), Some(n)) = (prev, next) else {
            continue;
        };
        let already_punct = matches!(
            p,
            ',' | '.' | '!' | '?' | ';' | ':' | '、' | '。' | '！' | '？' | '…'
        );
        let cjk = is_cjk(p) || is_cjk(n);
        if already_punct {
            if !cjk {
                out.push(' ');
            }
        } else if cjk {
            out.push('、');
        } else {
            out.push_str(", ");
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3000..=0x30FF | 0x3400..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF
    )
}

/// A line ready to synthesize.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedLine {
    /// Text to speak, with inline cues when the engine reads them.
    pub text: String,
    /// The feeling to deliver it with.
    pub emotion: String,
}

/// Validates and finalizes model output, returning `None` when the caller
/// should speak `original` instead. `emotion` is used when the model named no
/// feeling.
#[must_use]
pub fn finish_line(
    task: LineTask,
    original: &str,
    output: &str,
    emotion: &str,
    engine: Option<CueEngine>,
) -> Option<PreparedLine> {
    let output = output.replace("<line>", "").replace("</line>", "");
    let (feeling, line) = split_feeling(&output);
    let emotion = feeling.unwrap_or(emotion);
    let line = sanitize_dashes(&strip_actions(line));
    if line.is_empty() || (task == LineTask::Enrich && words(&strip_cues(&line)) != words(original))
    {
        return None;
    }
    Some(PreparedLine {
        text: match engine {
            Some(engine) => apply_cue_fallback(&line, engine, emotion),
            None => line,
        },
        emotion: emotion.to_owned(),
    })
}

/// Prepares one spoken reply; never fails (falls back to the
/// action-stripped text and the given emotion).
pub trait LinePreparer: Send + Sync {
    /// Returns what to synthesize for `text`.
    fn prepare<'a>(&'a self, text: &'a str, emotion: &'a str) -> BoxFuture<'a, PreparedLine>;
}

/// Returns the line unchanged (tests, replays with preparation disabled).
#[derive(Debug, Default, Clone, Copy)]
pub struct PassThroughPreparer;

impl LinePreparer for PassThroughPreparer {
    fn prepare<'a>(&'a self, text: &'a str, emotion: &'a str) -> BoxFuture<'a, PreparedLine> {
        Box::pin(async move {
            PreparedLine {
                text: text.to_owned(),
                emotion: emotion.to_owned(),
            }
        })
    }
}

/// Prepares one turn's reply via [`Translator`] with optional inline cue guidance.
#[derive(Debug)]
pub struct SpeechLinePreparer<B: TranslationBackend = LlmTranslationBackend> {
    translator: &'static Translator,
    backend: Option<B>,
    cue: Option<(CueEngine, String)>,
    reply_lang: String,
    speech_lang: String,
    mode: String,
    player_text: String,
    llm_max_tokens: u32,
}

impl SpeechLinePreparer {
    /// Builds a preparer for the reply to `player_text`, wired to the shared
    /// translator, `settings`' LLM translation backend, and the configured
    /// TTS cue engine.
    #[must_use]
    pub fn from_settings(
        settings: &Settings,
        reply_lang: &str,
        speech_lang: &str,
        player_text: &str,
    ) -> Self {
        Self {
            translator: shared_translator(),
            backend: LlmTranslationBackend::from_settings(settings),
            cue: cue_engine_for(&settings.tts),
            reply_lang: reply_lang.to_owned(),
            speech_lang: speech_lang.to_owned(),
            mode: settings.state.mode.clone(),
            player_text: player_text.to_owned(),
            llm_max_tokens: settings.llm.max_tokens,
        }
    }
}

impl<B: TranslationBackend> SpeechLinePreparer<B> {
    /// The model's version of the line, or `None` to speak it as-is.
    async fn run(&self, text: &str, spoken: &str, emotion: &str) -> Option<PreparedLine> {
        let backend = self.backend.as_ref()?;
        let task = plan_line(
            text,
            &self.reply_lang,
            &self.speech_lang,
            self.cue.is_some(),
        )?;
        let cue = self
            .cue
            .as_ref()
            .map(|(engine, label)| (*engine, label.as_str()));
        let instructions = build_instructions(task, &self.speech_lang, emotion, &self.mode, cue);
        let message = turn_message(&self.player_text, text);
        let request = TranslationRequest {
            instructions: &instructions,
            text: &message,
        };
        let out = self
            .translator
            .translate(&request, backend, self.llm_max_tokens)
            .await?;
        finish_line(task, spoken, &out, emotion, cue.map(|(engine, _)| engine))
    }
}

impl<B: TranslationBackend> LinePreparer for SpeechLinePreparer<B> {
    fn prepare<'a>(&'a self, text: &'a str, emotion: &'a str) -> BoxFuture<'a, PreparedLine> {
        Box::pin(async move {
            let spoken = sanitize_dashes(&strip_actions(text));
            match self.run(text, &spoken, emotion).await {
                Some(line) => line,
                None => PreparedLine {
                    text: spoken,
                    emotion: emotion.to_owned(),
                },
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::ai::translator::{
        LineTask, TranslationBackend, TranslationError, TranslationFuture, TranslationRequest,
        Translator,
    };

    /// Answers every request with `result` and records the user messages.
    struct ScriptedBackend {
        messages: Arc<Mutex<Vec<String>>>,
        result: Result<&'static str, ()>,
    }

    impl TranslationBackend for ScriptedBackend {
        fn translate<'a>(
            &'a self,
            request: &'a TranslationRequest<'a>,
            _max_tokens: u32,
        ) -> TranslationFuture<'a, Result<String, TranslationError>> {
            self.messages
                .lock()
                .expect("messages")
                .push(request.text.to_owned());
            let result = self.result;
            Box::pin(async move {
                result
                    .map(str::to_owned)
                    .map_err(|()| TranslationError::Backend("scripted failure".to_owned()))
            })
        }
    }

    /// An `en` reply to "Did you sleep?", spoken in `speech_lang` by Fish S2.
    fn preparer(
        speech_lang: &str,
        result: Result<&'static str, ()>,
    ) -> (SpeechLinePreparer<ScriptedBackend>, Arc<Mutex<Vec<String>>>) {
        let messages = Arc::new(Mutex::new(Vec::new()));
        let preparer = SpeechLinePreparer {
            translator: Box::leak(Box::new(Translator::new())),
            backend: Some(ScriptedBackend {
                messages: Arc::clone(&messages),
                result,
            }),
            cue: Some((CueEngine::FishS2, "s2".to_owned())),
            reply_lang: "en".to_owned(),
            speech_lang: speech_lang.to_owned(),
            mode: "chat".to_owned(),
            player_text: "Did you sleep?".to_owned(),
            llm_max_tokens: 600,
        };
        (preparer, messages)
    }

    fn line(text: &str, emotion: &str) -> PreparedLine {
        PreparedLine {
            text: text.to_owned(),
            emotion: emotion.to_owned(),
        }
    }

    #[test]
    fn strip_actions_drops_starred_stage_directions() {
        assert_eq!(strip_actions("*waves* Hi *smiles* there"), "Hi there");
        assert_eq!(strip_actions("5 * 3"), "5 * 3");
    }

    #[test]
    fn sanitize_dashes_replaces_em_dashes_for_latin_and_japanese() {
        assert_eq!(
            sanitize_dashes("Good timing — I was just sitting here!"),
            "Good timing, I was just sitting here!"
        );
        assert_eq!(
            sanitize_dashes("とにかく、やるしかないね——今夜はここでお笑い対決だよ！"),
            "とにかく、やるしかないね、今夜はここでお笑い対決だよ！"
        );
        assert_eq!(sanitize_dashes("Wait! — Really?"), "Wait! Really?");
        assert_eq!(
            sanitize_dashes("multi-word stays intact"),
            "multi-word stays intact"
        );
    }

    #[test]
    fn plan_line_translates_enriches_or_skips() {
        assert_eq!(
            plan_line("Hi", "en", "ja", false),
            Some(LineTask::Translate)
        );
        assert_eq!(plan_line("Hi", "zh-tw", "zh", true), Some(LineTask::Enrich));
        assert_eq!(plan_line("Hi", "en", "en", false), None);
        assert_eq!(plan_line("*sigh*", "en", "ja", true), None);
    }

    #[test]
    fn instructions_name_the_language_tag_mode_and_cues() {
        let text = build_instructions(
            LineTask::Translate,
            "ja",
            "happy",
            "asmr",
            Some((CueEngine::FishS2, "s2")),
        );
        for part in [
            "into Japanese",
            "currently shows \"happy\"",
            "whispering softly",
            "spoken by s2",
        ] {
            assert!(text.contains(part), "missing {part}: {text}");
        }
    }

    #[test]
    fn enrich_output_that_rewords_the_line_is_discarded() {
        let finish = |output| {
            finish_line(
                LineTask::Enrich,
                "I missed you.",
                output,
                "happy",
                Some(CueEngine::FishS2),
            )
        };
        assert_eq!(finish("sad|[sad] I really missed you."), None);
        assert_eq!(
            finish("sad|[sad] I missed you."),
            Some(line("[sad] I missed you.", "sad"))
        );
    }

    #[test]
    fn the_judged_feeling_is_split_off_and_missing_ones_keep_the_tag() {
        let finish =
            |output, engine| finish_line(LineTask::Translate, "Hi", output, "happy", Some(engine));
        assert_eq!(
            finish("Sad ｜やあ", CueEngine::IrodoriEmoji),
            Some(line("やあ 😢", "sad"))
        );
        assert_eq!(
            finish("<line>sad|やあ</line>", CueEngine::IrodoriEmoji),
            Some(line("やあ 😢", "sad"))
        );
        assert_eq!(
            finish("やあ", CueEngine::IrodoriEmoji),
            Some(line("やあ 😊", "happy"))
        );
        assert_eq!(
            finish("<|emotion:sadness|> やあ", CueEngine::Higgs),
            Some(line("<|emotion:sadness|> やあ", "happy"))
        );
    }

    #[tokio::test]
    async fn the_model_sees_the_whole_turn_and_its_feeling_wins_over_the_tag() {
        let (preparer, messages) = preparer("en", Ok("sad|[voice trembling] I'm fine."));
        assert_eq!(
            preparer.prepare("*looks away* I'm fine.", "neutral").await,
            line("[voice trembling] I'm fine.", "sad")
        );
        assert_eq!(
            *messages.lock().expect("messages"),
            ["<player>Did you sleep?</player>\n<line>*looks away* I'm fine.</line>"]
        );
    }

    #[tokio::test]
    async fn a_failing_or_missing_backend_speaks_the_plain_line() {
        let (mut preparer, _) = preparer("ja", Err(()));
        assert_eq!(
            preparer.prepare("*waves* Hi", "happy").await,
            line("Hi", "happy")
        );
        preparer.backend = None;
        assert_eq!(
            preparer.prepare("*waves* Hi", "happy").await,
            line("Hi", "happy")
        );
    }
}
