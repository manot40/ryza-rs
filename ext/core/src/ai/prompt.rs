//! System-prompt compiler assembled from Rust domain state.
//!
//! Ports the pure assembly half of
//! `legacy/src/lib/api/{prompt,prompt-context,npc-dialogue,tags}.ts`,
//! but reads directly from the Rust domain structs in `crate::state`
//! instead of Svelte stores. The scoped stage block deliberately lists only the
//! current area plus [`HOME_STAGE`] instead of dumping every stage in
//! the world (~75% token reduction).

use std::fmt::Write as _;

use shared::{Attitude, Emotion, HOME_STAGE, StageId, TimeOfDay};

use crate::SaveSnapshot;
use crate::state::config::{BUNDLED_SKIN_PREFIX, Settings};
use crate::state::game::{GameState, ITEMS};
use crate::state::longmem::{LongMemState, SELECT_LIMIT};
use crate::state::memory::MemoryState;
use crate::state::misc::NsfwState;
use crate::state::quests::{QuestState, pool_def};
use crate::state::world::WorldData;

/// Emotion tags accepted by the Line-1 screen tag.
pub const EMOTIONS: [&str; 9] = [
    "neutral", "happy", "laughing", "tease", "shy", "cuddle", "sad", "crying", "angry",
];

/// Attitude tags accepted by the Line-1 screen tag.
pub const ATTITUDES: [&str; 3] = ["agree", "deny", "question"];

/// Standing-rig gesture names accepted by the Line-1 screen tag.
pub const STANDING_GESTURES: [&str; 9] = [
    "behind_back",
    "hips",
    "crossed",
    "wave",
    "cheek",
    "whisper",
    "cat_paw",
    "sway",
    "bounce",
];

/// Sitting-rig gesture names accepted by the Line-1 screen tag.
pub const SITTING_GESTURES: [&str; 12] = [
    "crossed",
    "hips",
    "chest",
    "clasped",
    "stretch",
    "double_peace",
    "whisper",
    "shush",
    "point",
    "clap",
    "sway",
    "bounce",
];

/// Gesture names available for the current outfit and posture (empty for
/// custom `.crf` outfits, whose additive groups are user-defined).
#[must_use]
pub fn available_gestures(settings: &Settings) -> &'static [&'static str] {
    let skin = settings.state.skin.trim();
    if !skin.is_empty() && !skin.starts_with(BUNDLED_SKIN_PREFIX) {
        return &[];
    }
    // The loaded rig decides, not the posture setting: most outfits only sit.
    let posture = settings.state.posture.as_str();
    let rig = crate::nsh_exports::stage_skin_id(skin, posture, crate::rpg::skin_rig_ids());
    let standing = if rig.ends_with("_99") {
        true
    } else if rig.ends_with("_01") {
        false
    } else {
        posture == "posture_standing"
    };
    if standing {
        &STANDING_GESTURES
    } else {
        &SITTING_GESTURES
    }
}

/// Conversation-mode directives keyed by `state.mode`.
pub const MODES: [(&str, &str); 5] = [
    ("chat", "自由な雑談。相手の話を聞いて、自然に会話を続ける。"),
    (
        "story",
        "短い物語を一緒に進める。情景描写を少し入れつつ、会話を前に進める。",
    ),
    (
        "immersive",
        "いま二人が一緒にいる状況を、五感を交えてゆっくり描く没入型の語り。",
    ),
    (
        "asmr",
        "静かで近い距離感。ゆっくり、やさしく、耳元で囁くような短い言葉。",
    ),
    ("text", "テキストでのやり取り。簡潔にはっきりと。"),
];

const STYLE_SAMPLES: [&str; 4] = [
    "あたしとお喋りでもしてリフレッシュしよっ",
    "今日は眠くなるまであなたとお喋りしたいなー",
    "あたしにも何が起こるか分からない",
    "どんな困難も乗り越えられるはずだから",
];

/// Line-1 screen-tag state for the next turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenTags {
    /// Current avatar emotion.
    pub emotion: Emotion,
    /// Current avatar attitude.
    pub attitude: Attitude,
    /// Current stage id.
    pub stage: StageId,
    /// Current time-of-day bucket.
    pub tod: TimeOfDay,
    /// Whether the alternate (`nsfw`) atlas variant is showing.
    pub nsfw: bool,
    /// Whether the LLM drives the clock (flow mode).
    pub llm_drives_clock: bool,
}

impl Default for ScreenTags {
    fn default() -> Self {
        Self {
            emotion: Emotion::default(),
            attitude: Attitude::default(),
            stage: StageId::home(),
            tod: TimeOfDay::default(),
            nsfw: false,
            llm_drives_clock: false,
        }
    }
}

impl ScreenTags {
    /// The `[emotion:...|attitude:...|...]` cue line.
    #[must_use]
    pub fn tag_line(&self) -> String {
        let mut line = format!(
            "[emotion:{}|attitude:{}|undress:{}|stage:{}",
            self.emotion,
            self.attitude,
            if self.nsfw { "on" } else { "off" },
            self.stage
        );
        if self.llm_drives_clock {
            let _ = write!(line, "|tod:{}", self.tod.code());
        }
        line.push(']');
        line
    }
}

/// Everything the prompt compiler needs, borrowed from one save snapshot.
#[derive(Debug)]
pub struct PromptContext<'a> {
    /// Settings document.
    pub settings: &'a Settings,
    /// RPG state.
    pub game: &'a GameState,
    /// Quest progress.
    pub quests: &'a QuestState,
    /// Working memory (recent turns + cards).
    pub memory: &'a MemoryState,
    /// Episodic long-term memory.
    pub longmem: &'a LongMemState,
    /// Alternate-atlas state (drives `screen_fact`).
    pub nsfw: &'a NsfwState,
    /// Loaded world hierarchy/placement, when assets are available.
    pub world: Option<&'a WorldData>,
    /// Latest player message (long-memory retrieval cue).
    pub user_text: &'a str,
    /// Line-1 tag state for this turn.
    pub screen: ScreenTags,
    /// Resolved reply language code (e.g. `ja`, `en`).
    pub output_lang: &'a str,
}

impl<'a> PromptContext<'a> {
    /// Borrows every domain slice of `snapshot` for prompt assembly.
    #[must_use]
    pub fn from_snapshot(snapshot: &'a SaveSnapshot, user_text: &'a str) -> Self {
        let stage = StageId::parse(&snapshot.settings.state.stage);
        let screen = ScreenTags {
            emotion: Emotion::default(),
            attitude: Attitude::default(),
            stage,
            tod: TimeOfDay::parse(&snapshot.settings.state.tod),
            nsfw: snapshot.nsfw.active,
            llm_drives_clock: snapshot.settings.app.time_mode == "flow",
        };
        let llm_lang = snapshot.settings.llm.lang.trim();
        let output_lang = if !llm_lang.is_empty() && !llm_lang.eq_ignore_ascii_case("auto") {
            llm_lang
        } else {
            let app_lang = snapshot.settings.app.lang.trim();
            if app_lang.is_empty() { "en" } else { app_lang }
        };
        Self {
            settings: &snapshot.settings,
            game: &snapshot.game,
            quests: &snapshot.quests,
            memory: &snapshot.memory,
            longmem: &snapshot.longmem,
            nsfw: &snapshot.nsfw,
            world: None,
            user_text,
            screen,
            output_lang,
        }
    }

    /// Attaches a loaded world hierarchy.
    #[must_use]
    pub fn with_world(mut self, world: &'a WorldData) -> Self {
        self.world = Some(world);
        self
    }

    /// Overrides the live screen tags (emotion/attitude come from the UI).
    #[must_use]
    pub fn with_screen(mut self, screen: ScreenTags) -> Self {
        self.screen = screen;
        self
    }

    /// Overrides the resolved reply language.
    #[must_use]
    pub fn with_output_lang(mut self, output_lang: &'a str) -> Self {
        self.output_lang = output_lang;
        self
    }
}

/// Compiles the complete system prompt for one turn.
#[must_use]
pub fn compile_system_prompt(ctx: &PromptContext<'_>) -> String {
    let mut blocks: Vec<String> = Vec::with_capacity(12);
    blocks.push(persona_block(ctx.settings));
    blocks.push(output_language_block(ctx.output_lang));
    blocks.push(mode_block(
        &ctx.settings.state.mode,
        &ctx.settings.state.style,
    ));
    blocks.push(output_format_block(
        true,
        ctx.screen.llm_drives_clock,
        available_gestures(ctx.settings),
    ));

    let memory = memory_block(ctx.memory, ctx.longmem, ctx.user_text);
    if !memory.is_empty() {
        blocks.push(memory);
    }

    if let Some(world) = ctx.world {
        let scene = scene_block(world, ctx.game, &ctx.screen, ctx.settings.state.day);
        if !scene.is_empty() {
            blocks.push(scene);
        }
        let npc = npc_prompt_block(
            world,
            ctx.screen.stage.as_str(),
            ctx.settings.state.day,
            ctx.screen.tod,
            &ctx.settings.app.npc_frequency,
            !same_language(ctx.output_lang, "ja"),
        );
        if !npc.is_empty() {
            blocks.push(npc);
        }
    }

    blocks.push(ctx.game.prompt_block(ctx.settings.app.cheat));
    blocks.push(quest_block(ctx.quests));
    let slot_empty = ctx.quests.side.is_none() && ctx.quests.dynamic_side.is_none();
    blocks.push(state_schema_block(
        ctx.quests.chain_complete() && slot_empty,
    ));
    blocks.push(format!("## いまの画面\n{}", ctx.nsfw.screen_fact()));
    blocks.push(turn_cue_block(&ctx.screen));
    blocks.join("\n\n")
}

/// Ryza persona block (`legacy/src/lib/api/prompt.ts::persona`).
#[must_use]
pub fn persona_block(settings: &Settings) -> String {
    let chara = &settings.chara;
    let profile = &settings.profile;
    let mut lines = vec![
        "あなたは『ライザ』（ライザリン・シュタウト）です。".to_owned(),
        String::new(),
        "## キャラクター".to_owned(),
        format!(
            "- 一人称は「あたし」。相手は「{}」と呼ぶ。",
            if chara.call_me.trim().is_empty() {
                "君"
            } else {
                chara.call_me.trim()
            }
        ),
        "- 明るく前向きで、少しおっちょこちょいな錬金術士。".to_owned(),
        "- 好奇心旺盛で調合と冒険が好き。困っている人を放っておけない。".to_owned(),
    ];
    push_field(&mut lines, "性格", &chara.personality);
    push_field(&mut lines, "好きなもの", &chara.likes);
    push_field(&mut lines, "苦手なもの", &chara.dislikes);
    push_field(&mut lines, "今の状況", &chara.situation);
    lines.push("- 参考になる実際の言い回し：".to_owned());
    for sample in STYLE_SAMPLES {
        lines.push(format!("  - {sample}"));
    }

    let mut prof = Vec::new();
    push_field(&mut prof, "見た目", &profile.appearance);
    push_field(&mut prof, "経歴", &profile.background);
    push_field(&mut prof, "趣味", &profile.hobby);
    push_field(&mut prof, "関心事", &profile.interest);
    push_field(&mut prof, "今後の目標", &profile.future_goals);
    push_field(&mut prof, "性格", &profile.personality);
    if !prof.is_empty() {
        lines.push(String::new());
        lines.push("## 相手（ユーザー）について".to_owned());
        lines.extend(prof);
    }
    if !chara.extra.trim().is_empty() {
        lines.push(String::new());
        lines.push("## 追加設定（厳守）".to_owned());
        lines.push(chara.extra.trim().to_owned());
    }
    lines.join("\n")
}

fn push_field(lines: &mut Vec<String>, label: &str, value: &str) {
    if !value.trim().is_empty() {
        lines.push(format!("- {label}：{}", value.trim()));
    }
}

/// Output-language directive.
#[must_use]
pub fn output_language_block(output_lang: &str) -> String {
    let mut lines = vec!["## 出力言語（厳守）".to_owned()];
    if same_language(output_lang, "ja") {
        lines.push("日本語で話すこと。".to_owned());
    } else {
        let name = language_name(output_lang);
        lines.push(format!(
            "セリフ本文は必ず「{name}」で書くこと（ライザらしい元気な口調を{name}でも維持）。"
        ));
        lines.push(format!(
            "地名や人名は{name}表記を基本に、必要なら日本語を併記してよい。"
        ));
        lines.push("先頭のタグ行と <state> は英キーのまま。".to_owned());
    }
    lines.join("\n")
}

/// Conversation-mode + voice/style directive.
#[must_use]
pub fn mode_block(mode: &str, style: &str) -> String {
    let directive = MODES
        .iter()
        .find(|(key, _)| *key == mode)
        .map_or(MODES[0].1, |(_, text)| *text);
    let mut lines = vec!["## 今回の会話モード".to_owned(), directive.to_owned()];
    if style == "text" {
        lines.push("音声では読み上げないので、少し長めに書いてもよい。".to_owned());
    } else {
        lines.push("音声で読み上げる。短く、話し言葉だけで書く。".to_owned());
    }
    lines.push(
        "ダッシュ（—・——・―）は使わず、自然な句読点（、。やカンマ・ピリオド、…）で区切る。"
            .to_owned(),
    );
    if mode == "asmr" {
        lines.push("一文は短く。息づかいを意識して、ゆっくり。".to_owned());
    }
    lines.join("\n")
}

/// Line-1 tag + `<state>` output-format rules.
#[must_use]
pub fn output_format_block(has_rpg: bool, llm_drives_clock: bool, gestures: &[&str]) -> String {
    let mut lines = vec![
        "## 出力形式（厳守）".to_owned(),
        "毎ターン1行目から書く。変わる欄だけ直す。".to_owned(),
        "セリフ本文の前に話者名を付けず、セリフだけを直接書くこと。".to_owned(),
        format!("emotion: {}", EMOTIONS.join(" ")),
        format!("attitude: {}", ATTITUDES.join(" ")),
    ];
    if !gestures.is_empty() {
        lines.push(format!(
            "gesture: auto {}（動作を添えたいときだけ。通常は省略か auto）",
            gestures.join(" ")
        ));
    }
    lines.extend([
        "undress: on=脱いだ / off=着た。断るなら値を変えない。セリフで脱いだ/着たなら必ず合わせる。"
            .to_owned(),
        "stage: 移動なら一覧のidか地名。寝るなら sleep。".to_owned(),
    ]);
    if llm_drives_clock {
        lines.push("tod: 時を進めるなら mor|aft|eve|ngt か +N時間。".to_owned());
    }
    if has_rpg {
        lines.push("荷物・金・経験・クエスト・記憶が動いたときだけ末尾に <state>：".to_owned());
        lines.push(
            "<state>{\"stamina_delta\":-2,\"exp_delta\":10,\"money_delta\":50,\"inventory_added\":[{\"id\":\"emeralia\",\"count\":1}],\"quest\":{\"step_add\":1}}</state>"
                .to_owned(),
        );
        lines.push(
            "key: stamina_delta exp_delta money_delta inventory_added|removed ryza_inventory_* memory_add quest{step_add,complete} stage tod undress"
                .to_owned(),
        );
    }
    lines.join("\n")
}

/// Memory assembly: rolled cards and cue-scored long-term entries.
/// Un-summarized recent turns are sent as structured `user`/`assistant` chat
/// messages in [`crate::talk::build_chat_request`] rather than script lines in
/// the system prompt, so the model is not primed to emit speaker prefixes.
#[must_use]
pub fn memory_block(memory: &MemoryState, longmem: &LongMemState, cue: &str) -> String {
    let mut sections: Vec<String> = Vec::new();
    if !memory.summaries.is_empty() || !memory.sessions.is_empty() {
        let mut lines = vec!["## 長期記憶（下ほど新しい。事実だけ参照）".to_owned()];
        lines.extend(
            memory
                .summaries
                .iter()
                .map(|card| format!("- {}", card.text)),
        );
        lines.extend(
            memory
                .sessions
                .iter()
                .map(|card| format!("- {}", card.text)),
        );
        sections.push(lines.join("\n"));
    }

    let mut long = Vec::new();
    if !longmem.digest.trim().is_empty() {
        long.push("## 長期記憶（概略）".to_owned());
        long.push(longmem.digest.trim().to_owned());
    }
    let picked = longmem.select(Some(cue), SELECT_LIMIT);
    if !picked.is_empty() {
        long.push("## 長期記憶（出来事）".to_owned());
        for entry in picked {
            long.push(format!("- [{}] {}", entry.date, entry.summary));
        }
    }
    if !long.is_empty() {
        sections.push(long.join("\n"));
    }
    sections.join("\n\n")
}

/// Scoped stage block: current area plus [`HOME_STAGE`] only.
///
/// Returns an empty string when the current stage is not in the loaded
/// hierarchy (assets missing or a stale save).
#[must_use]
pub fn scoped_stage_block(
    world: &WorldData,
    stage_id: &str,
    tod: TimeOfDay,
    sailed: bool,
) -> String {
    let Some(here) = world.find(stage_id) else {
        return String::new();
    };
    let mut lines = vec![
        "## いまの場所".to_owned(),
        format!(
            "- いま：{}（{}）／{}／{}",
            here.stage, here.stage_id, here.field, here.area
        ),
        format!("- 時間帯：{}（mor=朝 aft=昼 eve=夕 ngt=夜）", tod.code()),
    ];
    if !sailed {
        lines.push("- 船ができるまでクーケン島（area_01）以外は行けない。".to_owned());
    }
    lines.push("- 行ける場所（stage 欄用・現在エリア周辺）：".to_owned());

    let area_id = if here.area_id.is_empty() {
        "area_01"
    } else {
        here.area_id.as_str()
    };
    if area_id != "area_01" {
        lines.push(format!("  おうち（自室）：{HOME_STAGE}（寝る時は sleep）"));
    }
    if let Some(area) = world.areas().iter().find(|area| area.id == area_id) {
        for field in &area.fields {
            if field.stages.is_empty() {
                continue;
            }
            let bits: Vec<String> = field
                .stages
                .iter()
                .map(|stage| format!("{} {}", stage.id, stage.name))
                .collect();
            lines.push(format!("  {}：{}", field.name, bits.join("；")));
        }
    }
    lines.join("\n")
}

/// Scene context: scoped stage block + people + clock.
#[must_use]
pub fn scene_block(world: &WorldData, game: &GameState, screen: &ScreenTags, day: u32) -> String {
    let mut parts: Vec<String> = Vec::new();
    let stage = scoped_stage_block(world, screen.stage.as_str(), screen.tod, game.sailed);
    if !stage.is_empty() {
        parts.push(stage);
    }
    let people = people_block(world, game, screen.stage.as_str(), day, screen.tod);
    if !people.is_empty() {
        parts.push(people);
    }
    parts.push(clock_block(screen.tod, day));
    parts.join("\n\n")
}

/// People block (present NPCs + characters already met).
#[must_use]
pub fn people_block(
    world: &WorldData,
    game: &GameState,
    stage_id: &str,
    day: u32,
    tod: TimeOfDay,
) -> String {
    let mut lines = vec!["## この世界の人々（ライザ以外）".to_owned()];
    let here = world.npcs_at(stage_id, day, tod);
    let names: Vec<String> = here
        .iter()
        .filter(|npc| npc.id != "npc_ryza")
        .map(|npc| {
            if npc.note.is_empty() {
                npc.name.clone()
            } else {
                format!("{}（{}）", npc.name, npc.note)
            }
        })
        .collect();
    lines.push(format!(
        "- いま同じ場所にいる人：{}",
        if names.is_empty() {
            "いない".to_owned()
        } else {
            names.join("、")
        }
    ));

    let met: Vec<String> = game
        .met_charas
        .iter()
        .take(16)
        .map(|id| world.npc_name(id))
        .collect();
    if !met.is_empty() {
        lines.push(format!("- これまでに会った人：{}", met.join("、")));
    }
    lines.join("\n")
}

/// Clock block.
#[must_use]
pub fn clock_block(tod: TimeOfDay, day: u32) -> String {
    format!(
        "## 現在時刻\n- 同伴 {day}日目／{}（約{}時）",
        tod.label(),
        tod.start_hour()
    )
}

/// Active quest block.
#[must_use]
pub fn quest_block(quests: &QuestState) -> String {
    let mut lines =
        vec!["## クエスト（進行度あたしと共有。達成したら <state> で教えて）".to_owned()];
    if let Some(def) = quests.current_def() {
        lines.push(format!(
            "- No.{}「{}」kind={}",
            def.no, def.title, def.quest_type
        ));
        lines.push(format!(
            "  目標：{}（進行 {}/{}）",
            def.goal, quests.step, def.need
        ));
        lines.push(format!("  詳細：{}", def.desc));
        if def.gold_cost() > 0 {
            lines.push(
                "  支払いと達成はプレイヤーがクエスト画面で行う。<state> で money_delta を引いたり達成を報告したりしない。"
                    .to_owned(),
            );
        }
    } else {
        lines.push("- メインクエストはすべて達成済み。".to_owned());
    }
    if let Some((index, step)) = quests.side
        && let Some(def) = pool_def(index)
    {
        lines.push(format!(
            "- サイド「{}」kind={}（進行 {}/{}）",
            def.title, def.quest_type, step, def.need
        ));
    }
    if let Some(quest) = &quests.dynamic_side {
        lines.push(format!(
            "- サイド「{}」kind={}{}",
            quest.title,
            quest.quest_type,
            if quest.complete {
                "（達成済み）"
            } else {
                ""
            }
        ));
        lines.push(format!("  目標：{}", quest.goal));
        if !quest.obstacle.is_empty() {
            lines.push(format!("  障害：{}", quest.obstacle));
        }
        if !quest.complete {
            lines.push(
                "  達成したら <state>{\"dynamic_quest\":{\"complete\":true}}</state>".to_owned(),
            );
        }
    }
    lines.join("\n")
}

/// Constrained `<state>` schema with the 15 catalog item ids; `offer_quest`
/// adds how to propose a side quest.
#[must_use]
pub fn state_schema_block(offer_quest: bool) -> String {
    let ids: Vec<&str> = ITEMS.iter().map(|def| def.id).collect();
    let mut lines = vec![
        "## ゲーム状態の変動（<state>）".to_owned(),
        "アイテム入手・消費、経験値、お金、クエスト進行があった場合のみ、末尾に <state>...</state> を出力："
            .to_owned(),
        format!("- 有効なアイテムID: {}", ids.join(", ")),
        "- スタミナ変動: 通常 -1〜-3、戦闘 -5〜-10（安易にマイナスにしすぎない）".to_owned(),
        "例: <state>{\"stamina_delta\":-2,\"exp_delta\":15,\"money_delta\":20,\"inventory_added\":[{\"id\":\"honey\",\"count\":1}],\"quest\":{\"step_add\":1}}</state>"
            .to_owned(),
    ];
    if offer_quest {
        lines.push("- 会話の流れに合えば、新しいサイドクエストを1つ提案できる: {\"dynamic_quest\":{\"type\":\"gather\",\"title\":\"題名\",\"goal\":\"目標\",\"obstacle\":\"障害\",\"cost\":2}}（type: talk/explore/gather/craft/battle/shop/build）".to_owned());
    }
    lines.join("\n")
}

/// NPC dialogue helper (`legacy/src/lib/api/npc-dialogue.ts::npcPromptBlock`).
///
/// Modernized to list only NPCs placed at the current stage by
/// [`WorldData::npcs_at`] instead of scoring every definition.
#[must_use]
pub fn npc_prompt_block(
    world: &WorldData,
    stage_id: &str,
    day: u32,
    tod: TimeOfDay,
    frequency: &str,
    translate: bool,
) -> String {
    let candidates: Vec<_> = world
        .npcs_at(stage_id, day, tod)
        .into_iter()
        .filter(|npc| npc.id != "npc_ryza")
        .collect();
    if candidates.is_empty() {
        return String::new();
    }
    let mut lines = vec!["## この場面に登場しうる人物（ライザ以外）".to_owned()];
    for npc in &candidates {
        if npc.note.is_empty() {
            lines.push(format!("- {}：{}", npc.id, npc.name));
        } else {
            lines.push(format!("- {}：{}（{}）", npc.id, npc.name, npc.note));
        }
    }
    lines.push(String::new());
    lines.push(npc_frequency(frequency).to_owned());
    lines.push("ライザ自身のセリフには話者名を付けず、そのまま直接書くこと。".to_owned());
    lines.push(
        "NPCを登場させる場合のみ、会話の中で自然に発言させる（一度に登場させるのは1人、多くても2人まで）。"
            .to_owned(),
    );
    lines.push("NPCには表情・動作・音声のタグを付けない（それらの資源は存在しない）。".to_owned());
    if translate {
        lines.push("返答の言語がプレイヤーの表示言語と違う場合、ライザの台詞の直後に「译文：」で訳を1行添えてよい。".to_owned());
        lines.push(
            "「译文：」の行は画面にだけ表示され、音声にはならない（原文が読まれる）。".to_owned(),
        );
    }
    lines.push(
        "上の一覧に無い人物の設定を創作しない。名前と立場以上の細かい設定は渡されていない。"
            .to_owned(),
    );
    lines.push("話題に挙がっただけの人物を、その場にいることにしない。".to_owned());
    lines.join("\n")
}

/// NPC participation directive for a frequency key.
#[must_use]
pub fn npc_frequency(key: &str) -> &'static str {
    match key {
        "restrained" => "NPCの参加は控えめに。本当に必要な時だけ1人まで。",
        "frequent" => "適切なNPCを1人、2〜3ターンに一度は自然に会話に加える。",
        "lively" => "多くの返答で、最も関係のあるNPC1人（必要な時は2人）が自分から話しかける。",
        _ => "話題に関係するNPCがいる時は、1人だけ自然に会話に加わってよい。",
    }
}

/// Turn cue appended after memory/scene blocks.
#[must_use]
pub fn turn_cue_block(tags: &ScreenTags) -> String {
    format!(
        "## 今回の出力\n次の行をコピーし、このターン変わった欄だけ直す：\n{}\nセリフ",
        tags.tag_line()
    )
}

/// Display name for a language code.
#[must_use]
pub fn language_name(code: &str) -> &str {
    let code = code.trim().to_ascii_lowercase();
    match code.as_str() {
        "ja" | "jp" => "日本語",
        "en" => "English",
        "id" => "Bahasa Indonesia",
        "zh" => "简体中文",
        "zh-tw" | "zh_tw" => "繁體中文",
        "hi" => "हिन्दी",
        "pt-br" | "pt_br" => "Português (Brasil)",
        "ko" => "한국어",
        "fr" => "Français",
        "de" => "Deutsch",
        "es" => "Español",
        _ => "English",
    }
}

fn same_language(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::longmem::{EntryStatus, LongMemEntry};
    use crate::state::memory::{CardLayer, MemoryCard};

    fn world() -> WorldData {
        let hierarchy = r#"{"areas":[
            {"id":"area_01","name":"Kurken","fields":[
                {"id":"field_01_001","name":"Island","stages":[
                    {"id":"stage_01_001_04","name":"Home"},
                    {"id":"stage_01_001_01","name":"Tower"}]}]},
            {"id":"area_02","name":"Claire","fields":[
                {"id":"field_02_001","name":"Mine","stages":[
                    {"id":"stage_02_001_01","name":"Pit"}]}]}]}"#;
        let placement = r#"{"npcs":[
            {"id":"npc_ryza","name":"Ryza","resolveOrder":1,
             "bases":[{"stageId":"stage_01_001_04","pct":100}],
             "companions":[],"move":{"area":0,"field":0,"stage":0}},
            {"id":"npc_tao","name":"Tao","resolveOrder":2,
             "bases":[{"stageId":"stage_01_001_01","pct":100}],
             "companions":[],"move":{"area":0,"field":0,"stage":0},"note":"発明家"}]}"#;
        WorldData::from_json(hierarchy, placement).expect("fixture world")
    }

    fn snapshot() -> SaveSnapshot {
        let mut snapshot = SaveSnapshot::default();
        snapshot.settings.state.stage = "stage_02_001_01".to_owned();
        snapshot.game.sailed = true;
        snapshot
    }

    #[test]
    fn gold_quests_tell_ryza_the_quest_board_takes_the_payment() {
        let block = |chain_no| {
            quest_block(&QuestState {
                chain_no,
                ..QuestState::default()
            })
        };
        assert!(block(8).contains("支払い"));
        assert!(block(20).contains("支払い"));
        assert!(!block(7).contains("支払い"));
    }

    #[test]
    fn quest_offer_hint_shows_only_after_the_chain_with_an_empty_side_slot() {
        let prompt = |quests: QuestState| {
            let mut stores = snapshot();
            stores.quests = quests;
            compile_system_prompt(&PromptContext::from_snapshot(&stores, "hi"))
        };
        let done = QuestState {
            chain_no: 25,
            ..QuestState::default()
        };
        let offered = "\"dynamic_quest\":{\"type\"";
        assert!(!prompt(QuestState::default()).contains(offered));
        assert!(prompt(done.clone()).contains(offered));
        let mut busy = done;
        busy.start_side(0);
        assert!(!prompt(busy).contains(offered));
    }

    #[test]
    fn scoped_stage_block_lists_current_area_plus_home_only() {
        let block = scoped_stage_block(&world(), "stage_02_001_01", TimeOfDay::Aft, true);
        assert!(block.contains("stage_02_001_01 Pit"), "{block}");
        assert!(block.contains("Claire"), "{block}");
        assert!(
            block.contains(&format!("おうち（自室）：{HOME_STAGE}")),
            "{block}"
        );
        // Tower lives in area_01 and must not leak into an area_02 block.
        assert!(!block.contains("stage_01_001_01"), "{block}");
        assert!(!block.contains("Tower"), "{block}");
    }

    #[test]
    fn scoped_stage_block_in_home_area_does_not_duplicate_home_line() {
        let block = scoped_stage_block(&world(), HOME_STAGE, TimeOfDay::Mor, false);
        assert!(block.contains("stage_01_001_04 Home"), "{block}");
        assert!(block.contains("stage_01_001_01 Tower"), "{block}");
        assert!(!block.contains("おうち（自室）"), "{block}");
        assert!(!block.contains("stage_02_001_01"), "{block}");
        assert!(block.contains("船ができるまで"), "{block}");
    }

    #[test]
    fn compiled_prompt_contains_all_fifteen_catalog_item_ids() {
        let world = world();
        let snapshot = snapshot();
        let ctx = PromptContext::from_snapshot(&snapshot, "hello").with_world(&world);
        let prompt = compile_system_prompt(&ctx);
        for def in ITEMS {
            assert!(prompt.contains(def.id), "missing item id {}", def.id);
        }
        assert_eq!(ITEMS.len(), 15);
    }

    #[test]
    fn nsfw_screen_fact_tracks_active_atlas_variant() {
        let world = world();
        let mut snapshot = snapshot();
        let ctx = PromptContext::from_snapshot(&snapshot, "hi").with_world(&world);
        let dressing = compile_system_prompt(&ctx);
        assert!(dressing.contains("普段の服を着ている"), "{dressing}");

        snapshot.nsfw.set_enabled(true);
        snapshot.nsfw.apply(true);
        let ctx = PromptContext::from_snapshot(&snapshot, "hi").with_world(&world);
        let undressed = compile_system_prompt(&ctx);
        assert!(undressed.contains("肌が見えている"), "{undressed}");
        assert!(!undressed.contains("普段の服を着ている"), "{undressed}");
    }

    #[test]
    fn prompt_assembles_memory_longmem_and_active_quest() {
        let world = world();
        let mut snapshot = snapshot();
        snapshot.memory.ingest("おはよう", "おはよう！", None, 1);
        snapshot.memory.sessions.push(MemoryCard {
            id: "s1".to_owned(),
            layer: CardLayer::Session,
            text: "昨日は船の部品を集めた".to_owned(),
            at_ms: 2,
            n: 4,
        });
        snapshot.longmem.digest = "クーケン島で一緒に暮らしている".to_owned();
        snapshot.longmem.entries.push(LongMemEntry {
            id: "e1".to_owned(),
            date: "2026-12-14".to_owned(),
            category: "general".to_owned(),
            importance: 4,
            summary: "約束の指輪を探すことにした".to_owned(),
            status: EntryStatus::Active,
            keywords: vec!["指輪".to_owned()],
        });

        let ctx = PromptContext::from_snapshot(&snapshot, "指輪の話をしよう").with_world(&world);
        let prompt = compile_system_prompt(&ctx);
        assert!(prompt.contains("昨日は船の部品を集めた"), "{prompt}");
        assert!(
            !prompt.contains("## 直近の会話"),
            "recent turns belong in chat history messages, not script lines: {prompt}"
        );
        assert!(!prompt.contains("ライザ：おはよう！"), "{prompt}");
        assert!(
            prompt.contains("クーケン島で一緒に暮らしている"),
            "{prompt}"
        );
        assert!(prompt.contains("約束の指輪を探すことにした"), "{prompt}");
        assert!(prompt.contains("まずは会話をしてみよう"), "{prompt}");
    }

    #[test]
    fn tag_line_includes_tod_only_when_llm_drives_clock() {
        let tags = ScreenTags {
            emotion: Emotion::parse("happy"),
            attitude: Attitude::parse("agree"),
            stage: StageId::parse(HOME_STAGE),
            tod: TimeOfDay::Ngt,
            nsfw: false,
            llm_drives_clock: false,
        };
        assert_eq!(
            tags.tag_line(),
            format!("[emotion:happy|attitude:agree|undress:off|stage:{HOME_STAGE}]")
        );
        let flow = ScreenTags {
            llm_drives_clock: true,
            nsfw: true,
            ..tags
        };
        assert!(flow.tag_line().ends_with("|tod:ngt]"));
        assert!(flow.tag_line().contains("undress:on"));
    }

    #[test]
    fn npc_block_lists_placed_guest_but_not_ryza() {
        let block = npc_prompt_block(
            &world(),
            "stage_01_001_01",
            1,
            TimeOfDay::Mor,
            "normal",
            true,
        );
        assert!(block.contains("npc_tao：Tao（発明家）"), "{block}");
        assert!(!block.contains("npc_ryza"), "{block}");
        assert!(!block.contains("莱莎："), "{block}");
        assert!(block.contains("译文："), "{block}");

        let empty = npc_prompt_block(
            &world(),
            "stage_02_001_01",
            1,
            TimeOfDay::Mor,
            "normal",
            false,
        );
        assert!(empty.is_empty(), "{empty}");
    }

    #[test]
    fn language_names_cover_configured_locales() {
        assert_eq!(language_name("ja"), "日本語");
        assert_eq!(language_name("EN"), "English");
        assert_eq!(language_name("zh-tw"), "繁體中文");
        assert_eq!(language_name("unknown"), "English");
    }

    #[test]
    fn from_snapshot_resolves_output_lang_from_llm_or_app_settings() {
        let mut snap = SaveSnapshot::default();
        snap.settings.llm.lang = "auto".to_owned();
        snap.settings.app.lang = "en".to_owned();
        let ctx = PromptContext::from_snapshot(&snap, "hi");
        assert_eq!(ctx.output_lang, "en");

        snap.settings.llm.lang = "ja".to_owned();
        let ctx_explicit = PromptContext::from_snapshot(&snap, "hi");
        assert_eq!(ctx_explicit.output_lang, "ja");

        snap.settings.llm.lang = "auto".to_owned();
        snap.settings.app.lang = String::new();
        let ctx_fallback = PromptContext::from_snapshot(&snap, "hi");
        assert_eq!(ctx_fallback.output_lang, "en");
    }

    #[test]
    fn prompt_lists_posture_gestures_and_omits_custom_crf_outfits() {
        let mut snap = SaveSnapshot::default();
        snap.settings.state.posture = "posture_standing".to_owned();
        snap.settings.state.skin = "crf_skn_002_0001_99".to_owned();
        let standing = compile_system_prompt(&PromptContext::from_snapshot(&snap, "hi"));
        assert!(standing.contains("gesture: auto behind_back"), "{standing}");
        assert!(standing.contains("wave"), "{standing}");
        assert!(!standing.contains("double_peace"), "{standing}");

        snap.settings.state.posture = "posture_sitting".to_owned();
        snap.settings.state.skin = "crf_skn_002_0001_01".to_owned();
        let sitting = compile_system_prompt(&PromptContext::from_snapshot(&snap, "hi"));
        assert!(sitting.contains("gesture: auto crossed"), "{sitting}");
        assert!(sitting.contains("double_peace"), "{sitting}");
        assert!(!sitting.contains("cat_paw"), "{sitting}");

        snap.settings.state.skin = "my_custom_crf".to_owned();
        let custom = compile_system_prompt(&PromptContext::from_snapshot(&snap, "hi"));
        assert!(!custom.contains("gesture: auto"), "{custom}");
    }
}
