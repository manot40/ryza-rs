//! Splits one reply into the beats that are prepared and synthesized
//! separately.
//!
//! Very short clips make neural TTS speak unevenly fast or slow, so a reply
//! becomes one stable opening beat and one coalesced tail, not one clip per
//! sentence. Joining the beats' [`SpeechBeat::raw_text`] always gives back
//! the input verbatim.

use super::prepare::is_cjk;

/// Spoken units Beat 0 needs before it may end at a sentence (4-5 s of
/// speech). A CJK character counts as 2 units, any other as 1; spaces and
/// `*actions*` are free.
pub const BEAT0_MIN_UNITS: usize = 50;
/// Spoken units after which Beat 0 may also end at a comma.
pub const BEAT0_MAX_UNITS: usize = 140;
/// Spoken units every later beat needs before it may end at a sentence.
pub const TAIL_MAX_UNITS: usize = 260;
/// Extra units after which a later beat may also end at a comma.
const TAIL_CLAUSE_MARGIN: usize = 60;

/// One separately spoken part of a reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechBeat {
    /// Position in the reply, from 0.
    pub index: u32,
    /// The exact slice of the reply, whitespace and `*actions*` included.
    pub raw_text: String,
}

/// Whether a reply may be split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BeatMode {
    /// Split into beats: the engine continues its own audio across them.
    Split,
    /// Speak the whole reply as one clip.
    Whole,
}

/// Incremental splitter over streamed dialogue.
#[derive(Debug)]
pub struct ProsodicChunker {
    mode: BeatMode,
    buf: String,
    next_index: u32,
}

impl ProsodicChunker {
    /// Creates a chunker for one reply.
    #[must_use]
    pub fn new(mode: BeatMode) -> Self {
        Self {
            mode,
            buf: String::new(),
            next_index: 0,
        }
    }

    /// Adds streamed text and returns the beats it completed.
    pub fn push(&mut self, chunk: &str) -> Vec<SpeechBeat> {
        self.buf.push_str(chunk);
        self.take_closed(false)
    }

    /// Ends the reply and returns whatever is left.
    pub fn finish(&mut self) -> Vec<SpeechBeat> {
        let mut beats = self.take_closed(true);
        if !self.buf.is_empty() {
            let end = self.buf.len();
            beats.push(self.take(end));
        }
        beats
    }

    /// Takes every beat that is already complete in the buffer.
    fn take_closed(&mut self, ended: bool) -> Vec<SpeechBeat> {
        let mut beats = Vec::new();
        if self.mode == BeatMode::Whole {
            return beats;
        }
        loop {
            let (sentence_units, clause_units) = if self.next_index == 0 {
                (BEAT0_MIN_UNITS, BEAT0_MAX_UNITS)
            } else {
                (TAIL_MAX_UNITS, TAIL_MAX_UNITS + TAIL_CLAUSE_MARGIN)
            };
            let Some(end) = beat_end(&self.buf, sentence_units, clause_units, ended) else {
                return beats;
            };
            beats.push(self.take(end));
        }
    }

    fn take(&mut self, end: usize) -> SpeechBeat {
        let beat = SpeechBeat {
            index: self.next_index,
            raw_text: self.buf.drain(..end).collect(),
        };
        self.next_index += 1;
        beat
    }
}

fn is_sentence_end(c: char) -> bool {
    matches!(c, '.' | '!' | '?' | '。' | '！' | '？' | '…' | '\n')
}

fn is_clause_end(c: char) -> bool {
    matches!(c, ',' | ';' | ':' | '、' | '；' | '：')
}

/// Spoken units of `text`, punctuation aside.
pub(super) fn word_units(text: &str) -> usize {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .map(units)
        .sum()
}

fn units(c: char) -> usize {
    if c.is_whitespace() {
        0
    } else if is_cjk(c) {
        2
    } else {
        1
    }
}

/// Which quotes are open at the scan position.
#[derive(Default)]
struct Quotes {
    straight: bool,
    depth: usize,
}

impl Quotes {
    fn read(&mut self, c: char) {
        match c {
            '"' => self.straight = !self.straight,
            '「' | '『' | '“' => self.depth += 1,
            '」' | '』' | '”' => self.depth = self.depth.saturating_sub(1),
            _ => {}
        }
    }

    fn open(&self) -> bool {
        self.straight || self.depth > 0
    }

    /// Whether `c` right after a sentence end still belongs to that sentence.
    fn attaches(&self, c: char) -> bool {
        match c {
            '"' => self.straight,
            '\'' | '’' | ')' | ']' | '」' | '』' | '）' | '”' => true,
            _ => is_sentence_end(c),
        }
    }
}

/// Byte offset right after the first beat in `buf`: past a sentence end once
/// `sentence_units` are spoken, or a clause end once `clause_units` are.
/// `None` while no beat is complete, which includes a boundary the next chunk
/// could still extend (`。` + `」`, `3.` + `5`) unless the reply has `ended`.
fn beat_end(buf: &str, sentence_units: usize, clause_units: usize, ended: bool) -> Option<usize> {
    let mut spoken = 0;
    let mut quotes = Quotes::default();
    let mut at = 0;
    while let Some(c) = buf[at..].chars().next() {
        at += c.len_utf8();
        if c == '*' {
            match buf[at..].find('*') {
                Some(close) => {
                    at += close + 1;
                    continue;
                }
                None if !ended => return None,
                None => {}
            }
        }
        spoken += units(c);
        quotes.read(c);
        let sentence = is_sentence_end(c);
        if !sentence && !is_clause_end(c) {
            continue;
        }
        let next = buf[at..].chars().next();
        // `3.5`, `1,000`, `12:30`, `ryza.txt`
        if matches!(c, '.' | ',' | ':') && next.is_some_and(|n| n.is_ascii_alphanumeric()) {
            continue;
        }
        if sentence {
            while let Some(n) = buf[at..].chars().next().filter(|n| quotes.attaches(*n)) {
                at += n.len_utf8();
                spoken += units(n);
                quotes.read(n);
            }
        }
        if at == buf.len() && !ended {
            return None;
        }
        let floor = if sentence {
            sentence_units
        } else {
            clause_units
        };
        if spoken >= floor && !quotes.open() {
            let rest = &buf[at..];
            return Some(at + rest.len() - rest.trim_start().len());
        }
    }
    None
}

/// Splits a complete reply (replay, regenerate).
#[must_use]
pub fn chunk_text(text: &str, mode: BeatMode) -> Vec<SpeechBeat> {
    let mut chunker = ProsodicChunker::new(mode);
    let mut beats = chunker.push(text);
    beats.extend(chunker.finish());
    beats
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds `chunks` one by one; returns the beats emitted while streaming
    /// and those left for `finish`, after checking nothing was lost.
    fn stream<'a>(
        chunks: impl IntoIterator<Item = &'a str>,
        mode: BeatMode,
    ) -> (Vec<String>, Vec<String>) {
        let mut chunker = ProsodicChunker::new(mode);
        let mut input = String::new();
        let mut early = Vec::new();
        for chunk in chunks {
            input.push_str(chunk);
            early.extend(chunker.push(chunk));
        }
        let late = chunker.finish();
        let all: Vec<&SpeechBeat> = early.iter().chain(&late).collect();
        let joined: String = all.iter().map(|beat| beat.raw_text.as_str()).collect();
        assert_eq!(joined, input, "beats must join back to the input");
        for (index, beat) in all.iter().enumerate() {
            assert_eq!(beat.index as usize, index);
        }
        let texts = |beats: Vec<SpeechBeat>| beats.into_iter().map(|b| b.raw_text).collect();
        (texts(early), texts(late))
    }

    /// `text` one character at a time.
    fn chars(text: &str) -> impl Iterator<Item = &str> {
        text.char_indices()
            .map(|(at, ch)| &text[at..at + ch.len_utf8()])
    }

    /// Ten sentences of 40 units each.
    fn long_story() -> String {
        "The old cauldron hummed all through the long night. ".repeat(9)
            + "The old cauldron hummed all through the long night."
    }

    #[test]
    fn short_reply_stays_a_single_beat() {
        let (early, late) = stream(["Hi! ", "How ", "are ", "you?"], BeatMode::Split);
        assert_eq!(early, [""; 0]);
        assert_eq!(late, ["Hi! How are you?"]);
    }

    #[test]
    fn typical_multi_sentence_latin_reply_splits_into_two_beats_past_floor() {
        let first = "Good morning! I already set the cauldron up for today's brand new recipe. ";
        let tail = "We still need two bundles of herbs from the forest. Bring your basket along. I will race you there!";
        let text = format!("{first}{tail}");
        let (early, late) = stream(chars(&text), BeatMode::Split);
        assert_eq!(early, [first]);
        assert_eq!(late, [tail]);
    }

    #[test]
    fn cjk_characters_count_as_two_spoken_units() {
        let first = "今日はいい天気だから一緒に採取へ出かけて素材を探そうよ。";
        let tail = "それから工房に戻って、昨日の調合の続きをゆっくり進めようね。";
        let (early, late) = stream([first, tail], BeatMode::Split);
        assert_eq!(early, [first]);
        assert_eq!(late, [tail]);
    }

    #[test]
    fn stage_directions_do_not_count_toward_spoken_weight_and_never_split_inside() {
        let text = "*waves excitedly across the whole atelier while juggling three glowing flasks* Hi! Let's start mixing the ingredients for our brand new recipe right now. We have plenty of time.";
        let (early, late) = stream(text.split_inclusive(' '), BeatMode::Split);
        assert_eq!(early.len(), 1, "{early:?}");
        assert!(early[0].ends_with("right now. "), "{early:?}");
        assert_eq!(late, ["We have plenty of time."]);
    }

    #[test]
    fn a_stage_direction_with_punctuation_is_never_cut() {
        let text = "We should really gather the ingredients before the sun goes down *grins. Then she winks! Twice* right?";
        let (early, late) = stream(chars(text), BeatMode::Split);
        assert_eq!(early, [""; 0]);
        assert_eq!(late, [text]);
    }

    #[test]
    fn attached_closing_quotes_and_decimals_stay_intact_across_chunk_boundaries() {
        let quoted = "「今日はいい天気だから、一緒に採取に出かけて新しい素材を探そうよ。」それから工房に戻って調合の続きをしようね。";
        let (early, _) = stream(chars(quoted), BeatMode::Split);
        assert_eq!(early.len(), 1, "{early:?}");
        assert!(early[0].ends_with("。」"), "{early:?}");

        let priced = "We spent the whole long morning collecting herbs, and the total is 3.5 gold! That is quite cheap for alchemy supplies today.";
        let (early, _) = stream(chars(priced), BeatMode::Split);
        assert_eq!(early.len(), 1, "{early:?}");
        assert!(early[0].ends_with("3.5 gold! "), "{early:?}");
    }

    #[test]
    fn run_on_sentence_splits_at_clause_boundary_past_max_units() {
        let text = "I looked behind every single shelf in the atelier, under the old table, inside the storage chest, behind the cauldron, on top of the roof, next to the garden fence, beside the well, and still found nothing at all";
        let (early, late) = stream(chars(text), BeatMode::Split);
        assert_eq!(early.len(), 1, "{early:?}");
        assert!(early[0].ends_with("beside the well, "), "{early:?}");
        assert_eq!(late, ["and still found nothing at all"]);
    }

    #[test]
    fn long_story_tail_splits_past_tail_max_units() {
        let text = long_story();
        let (early, late) = stream(chars(&text), BeatMode::Split);
        let sentences: Vec<usize> = early
            .iter()
            .chain(&late)
            .map(|beat| beat.matches('.').count())
            .collect();
        assert_eq!(sentences, [2, 7, 1]);
    }

    #[test]
    fn an_unpaired_asterisk_is_literal_once_the_reply_ends() {
        let text = "Five * three is how many flasks we filled during the festival, right? That was a good day.";
        let (early, late) = stream(chars(text), BeatMode::Split);
        assert_eq!(early, [""; 0]);
        assert_eq!(late.len(), 2, "{late:?}");
        assert!(late[0].ends_with("right? "), "{late:?}");
    }

    #[test]
    fn whole_mode_returns_the_entire_reply_as_one_beat() {
        let text = long_story();
        let (early, late) = stream(chars(&text), BeatMode::Whole);
        assert_eq!(early, [""; 0]);
        assert_eq!(late, [text]);
    }

    #[test]
    fn chunking_a_complete_reply_matches_streaming_it() {
        let text = long_story();
        let (mut streamed, late) = stream(chars(&text), BeatMode::Split);
        streamed.extend(late);
        let whole: Vec<String> = chunk_text(&text, BeatMode::Split)
            .into_iter()
            .map(|beat| beat.raw_text)
            .collect();
        assert_eq!(whole, streamed);
        assert_eq!(chunk_text("", BeatMode::Whole), []);
    }
}
