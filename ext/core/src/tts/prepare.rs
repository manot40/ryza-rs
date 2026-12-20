//! Speech-line preparation: action stripping, optional translation or
//! inline-cue enrichment via [`Translator`], reword guard, and cue fallback.

use futures_util::future::BoxFuture;

use crate::ai::translator::{
    LineTask, LlmTranslationBackend, TranslationBackend, TranslationCacheKey, TranslationRequest,
    Translator, shared_translator,
};
use crate::state::config::Settings;

use super::cues::{CueEngine, CueHint, apply_cue_fallback, cue_engine_for, cue_hint, strip_cues};
use super::{emotion_prompt, normalize_emotion};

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

/// Inputs used to plan and build instructions for one spoken line.
#[derive(Debug, Clone, Copy)]
pub struct LineInput<'a> {
    /// Current sentence text.
    pub text: &'a str,
    /// Immediately preceding sentence, if any.
    pub previous: Option<&'a str>,
    /// Line emotion tag.
    pub emotion: &'a str,
    /// Language Ryza replied in.
    pub reply_lang: &'a str,
    /// Target speech language.
    pub speech_lang: &'a str,
}

/// Planned preparation step for one line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinePlan {
    /// Do not call the translator; speak the action-stripped text as-is.
    Skip,
    /// Run `task` with an optional inline cue hint.
    Run {
        /// Whether to translate or only enrich with delivery cues.
        task: LineTask,
        /// Inline cue hint for the target TTS engine, when applicable.
        hint: Option<CueHint>,
    },
}

/// Decides whether a line should be skipped, translated, or enriched.
#[must_use]
pub fn plan_line(
    input: &LineInput<'_>,
    cue: Option<(CueEngine, &str)>,
    has_backend: bool,
) -> LinePlan {
    if !has_backend || strip_actions(input.text).is_empty() {
        return LinePlan::Skip;
    }
    let hint = cue.and_then(|(engine, label)| cue_hint(engine, label, input.emotion));
    if !same_language(input.reply_lang, input.speech_lang) {
        LinePlan::Run {
            task: LineTask::Translate,
            hint,
        }
    } else if let Some(hint) = hint {
        LinePlan::Run {
            task: LineTask::Enrich,
            hint: Some(hint),
        }
    } else {
        LinePlan::Skip
    }
}

/// Builds the system prompt for translating or enriching `input`.
#[must_use]
pub fn build_instructions(task: LineTask, input: &LineInput<'_>, hint: Option<&CueHint>) -> String {
    let mut out = match task {
        LineTask::Translate => format!(
            "You are a translator for a Japanese anime game character (Ryza, cheerful young alchemist). Translate her line into {}, keeping the playful spoken tone, first-person feel and emotion.",
            lang_name(input.speech_lang)
        ),
        LineTask::Enrich => "You prepare spoken lines for a text-to-speech engine. The line is said by Ryza, a cheerful young alchemist from a Japanese anime game. Keep every word of the line exactly as written, in the same language and order; only add the delivery cues described below.".to_owned(),
    };
    let norm = normalize_emotion(input.emotion);
    if norm != "neutral" {
        out.push_str(" She is currently feeling \"");
        out.push_str(norm);
        out.push('"');
        let directive = emotion_prompt(norm, input.speech_lang);
        if !directive.is_empty() {
            out.push_str(": deliver the line ");
            out.push_str(directive);
        }
        out.push_str(". Keep this feeling.");
    }
    if let Some(prev) = input.previous {
        let prev_spoken = strip_actions(prev);
        if !prev_spoken.is_empty() {
            out.push_str(" The previous line was: \"");
            out.push_str(&prev_spoken);
            out.push_str(
                "\". Keep the tone consistent with it, but do not repeat or translate it.",
            );
        }
    }
    out.push_str(" Lines may contain stage directions wrapped in *asterisks*; they are actions, not speech; never include them. Do not use em-dashes; use natural commas, periods, or ellipses instead. Output ONLY the line: no quotes, notes, or linebreaks.");
    if let Some(hint) = hint {
        out.push_str("\n\n");
        out.push_str(&hint.prompt_section);
    }
    out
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

/// Validates and finalizes model output, returning `None` when the caller
/// should speak `original` instead.
#[must_use]
pub fn finish_line(
    task: LineTask,
    original: &str,
    output: &str,
    hint: Option<&CueHint>,
) -> Option<String> {
    let collapsed = sanitize_dashes(&strip_actions(output).replace('\n', " "));
    let out = collapsed.trim();
    if out.is_empty() {
        return None;
    }
    if task == LineTask::Enrich && words(&strip_cues(out)) != words(original) {
        return None;
    }
    Some(match hint {
        Some(h) => apply_cue_fallback(out, h),
        None => out.to_owned(),
    })
}

/// Prepares one spoken sentence; never fails (falls back to the
/// action-stripped text).
pub trait LinePreparer: Send + Sync {
    /// Returns the text to synthesize for `text`.
    fn prepare<'a>(
        &'a self,
        text: &'a str,
        previous: Option<&'a str>,
        emotion: &'a str,
    ) -> BoxFuture<'a, String>;
}

/// Returns the text unchanged (tests, replays with preparation disabled).
#[derive(Debug, Default, Clone, Copy)]
pub struct PassThroughPreparer;

impl LinePreparer for PassThroughPreparer {
    fn prepare<'a>(
        &'a self,
        text: &'a str,
        _previous: Option<&'a str>,
        _emotion: &'a str,
    ) -> BoxFuture<'a, String> {
        let owned = text.to_owned();
        Box::pin(async move { owned })
    }
}

/// Prepares spoken lines via [`Translator`] with optional inline cue guidance.
#[derive(Debug)]
pub struct SpeechLinePreparer<B: TranslationBackend = LlmTranslationBackend> {
    translator: &'static Translator,
    backend: Option<B>,
    cue: Option<(CueEngine, String)>,
    reply_lang: String,
    speech_lang: String,
    llm_max_tokens: u32,
}

impl SpeechLinePreparer {
    /// Builds a preparer wired to the shared translator, `settings`' LLM
    /// translation backend, and the configured TTS cue engine.
    #[must_use]
    pub fn from_settings(settings: &Settings, reply_lang: &str, speech_lang: &str) -> Self {
        Self::new(
            shared_translator(),
            LlmTranslationBackend::from_settings(settings),
            cue_engine_for(&settings.tts),
            reply_lang,
            speech_lang,
            settings.llm.max_tokens,
        )
    }
}

impl<B: TranslationBackend> SpeechLinePreparer<B> {
    /// Creates a preparer with explicit translator, backend, cue engine, and
    /// language configuration.
    #[must_use]
    pub fn new(
        translator: &'static Translator,
        backend: Option<B>,
        cue: Option<(CueEngine, String)>,
        reply_lang: &str,
        speech_lang: &str,
        llm_max_tokens: u32,
    ) -> Self {
        Self {
            translator,
            backend,
            cue,
            reply_lang: reply_lang.to_owned(),
            speech_lang: speech_lang.to_owned(),
            llm_max_tokens,
        }
    }
}

impl<B: TranslationBackend> LinePreparer for SpeechLinePreparer<B> {
    fn prepare<'a>(
        &'a self,
        text: &'a str,
        previous: Option<&'a str>,
        emotion: &'a str,
    ) -> BoxFuture<'a, String> {
        let spoken = sanitize_dashes(&strip_actions(text));
        let prev_owned = previous.map(str::to_owned);
        let emotion_owned = emotion.to_owned();
        Box::pin(async move {
            if spoken.is_empty() {
                return spoken;
            }
            let input = LineInput {
                text: &spoken,
                previous: prev_owned.as_deref(),
                emotion: &emotion_owned,
                reply_lang: &self.reply_lang,
                speech_lang: &self.speech_lang,
            };
            let cue_ref = self
                .cue
                .as_ref()
                .map(|(engine, label)| (*engine, label.as_str()));
            let LinePlan::Run { task, hint } = plan_line(&input, cue_ref, self.backend.is_some())
            else {
                return spoken;
            };
            let Some(backend) = self.backend.as_ref() else {
                return spoken;
            };
            let instructions = build_instructions(task, &input, hint.as_ref());
            let engine = self
                .cue
                .as_ref()
                .map_or_else(String::new, |(_, label)| label.clone());
            let request = TranslationRequest {
                instructions: &instructions,
                text: &spoken,
                key: TranslationCacheKey {
                    task,
                    text: spoken.clone(),
                    target_lang: self.speech_lang.clone(),
                    emotion: normalize_emotion(&emotion_owned).to_owned(),
                    engine,
                },
            };
            let Some(out) = self
                .translator
                .translate(&request, backend, self.llm_max_tokens)
                .await
            else {
                return spoken;
            };
            finish_line(task, &spoken, &out, hint.as_ref()).unwrap_or(spoken)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::ai::translator::{
        LineTask, TranslationBackend, TranslationError, TranslationFuture, TranslationRequest,
        Translator,
    };
    use crate::tts::cues::{CueEngine, cue_hint};

    struct ScriptedBackend {
        calls: Arc<AtomicUsize>,
        result: Result<&'static str, ()>,
    }

    impl ScriptedBackend {
        fn ok(text: &'static str) -> Self {
            Self {
                calls: Arc::new(AtomicUsize::new(0)),
                result: Ok(text),
            }
        }

        fn fail() -> Self {
            Self {
                calls: Arc::new(AtomicUsize::new(0)),
                result: Err(()),
            }
        }
    }

    impl TranslationBackend for ScriptedBackend {
        fn translate<'a>(
            &'a self,
            _request: &'a TranslationRequest<'a>,
            _max_tokens: u32,
        ) -> TranslationFuture<'a, Result<String, TranslationError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let result = self.result;
            Box::pin(async move {
                result
                    .map(str::to_owned)
                    .map_err(|()| TranslationError::Backend("scripted failure".to_owned()))
            })
        }
    }

    fn leaked_translator() -> &'static Translator {
        Box::leak(Box::new(Translator::new()))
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
    fn plan_line_matrix() {
        let cases = [
            (
                "en",
                "ja",
                "happy",
                Some((CueEngine::FishS2, "s2")),
                true,
                "Hi",
                Some(LineTask::Translate),
                true,
            ),
            (
                "en",
                "ja",
                "neutral",
                None,
                true,
                "Hi",
                Some(LineTask::Translate),
                false,
            ),
            (
                "en",
                "en",
                "happy",
                Some((CueEngine::FishS2, "s2")),
                true,
                "Hi",
                Some(LineTask::Enrich),
                true,
            ),
            (
                "en",
                "en",
                "neutral",
                Some((CueEngine::FishS2, "s2")),
                true,
                "Hi",
                None,
                false,
            ),
            ("en", "en", "happy", None, true, "Hi", None, false),
            (
                "en",
                "ja",
                "happy",
                Some((CueEngine::FishS2, "s2")),
                false,
                "Hi",
                None,
                false,
            ),
            (
                "en",
                "ja",
                "happy",
                Some((CueEngine::FishS2, "s2")),
                true,
                "*sigh*",
                None,
                false,
            ),
        ];

        for (
            reply_lang,
            speech_lang,
            emotion,
            cue,
            has_backend,
            text,
            expected_task,
            expect_hint,
        ) in cases
        {
            let input = LineInput {
                text,
                previous: None,
                emotion,
                reply_lang,
                speech_lang,
            };
            let plan = plan_line(&input, cue, has_backend);
            match expected_task {
                None => assert_eq!(
                    plan,
                    LinePlan::Skip,
                    "text={text} {reply_lang}->{speech_lang}"
                ),
                Some(task) => match plan {
                    LinePlan::Run { task: actual, hint } => {
                        assert_eq!(actual, task);
                        assert_eq!(hint.is_some(), expect_hint);
                    }
                    LinePlan::Skip => {
                        panic!("expected Run({task:?}) for {reply_lang}->{speech_lang}")
                    }
                },
            }
        }
    }

    #[test]
    fn translate_instructions_name_the_language_feeling_and_cues() {
        let hint = cue_hint(CueEngine::FishS2, "s2", "happy").expect("hint");
        let input = LineInput {
            text: "Ready to go!",
            previous: Some("Hello."),
            emotion: "happy",
            reply_lang: "en",
            speech_lang: "ja",
        };
        let instructions = build_instructions(LineTask::Translate, &input, Some(&hint));
        assert!(instructions.contains("into Japanese"), "{instructions}");
        assert!(
            instructions.contains("currently feeling \"happy\""),
            "{instructions}"
        );
        assert!(
            instructions.contains("previous line was: \"Hello.\""),
            "{instructions}"
        );
        assert!(
            instructions.ends_with(&format!("\n\n{}", hint.prompt_section)),
            "{instructions}"
        );
    }

    #[test]
    fn enrich_output_that_rewords_the_line_is_discarded() {
        let fish_s2_sad = cue_hint(CueEngine::FishS2, "s2", "sad").expect("hint");
        assert_eq!(
            finish_line(
                LineTask::Enrich,
                "I missed you.",
                "[sad] I really missed you.",
                Some(&fish_s2_sad)
            ),
            None
        );
        assert_eq!(
            finish_line(
                LineTask::Enrich,
                "I missed you.",
                "[sad] I missed you.",
                Some(&fish_s2_sad)
            ),
            Some("[sad] I missed you.".to_owned())
        );
    }

    #[test]
    fn finish_line_adds_the_fallback_marker_when_the_model_placed_none() {
        let irodori_happy = cue_hint(CueEngine::IrodoriEmoji, "irodori", "happy").expect("hint");
        assert_eq!(
            finish_line(LineTask::Translate, "Hi", "やあ", Some(&irodori_happy)),
            Some("やあ 😊".to_owned())
        );
    }

    #[tokio::test]
    async fn preparer_falls_back_to_the_spoken_text_when_the_backend_fails() {
        let preparer = SpeechLinePreparer::new(
            leaked_translator(),
            Some(ScriptedBackend::fail()),
            None,
            "en",
            "ja",
            600,
        );
        assert_eq!(preparer.prepare("*waves* Hi", None, "happy").await, "Hi");
    }

    #[tokio::test]
    async fn preparer_without_a_backend_never_calls_the_translator() {
        let backend = ScriptedBackend::ok("やあ");
        let calls = Arc::clone(&backend.calls);
        let preparer: SpeechLinePreparer<ScriptedBackend> =
            SpeechLinePreparer::new(leaked_translator(), None, None, "en", "ja", 600);
        assert_eq!(preparer.prepare("*waves* Hi", None, "happy").await, "Hi");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}
