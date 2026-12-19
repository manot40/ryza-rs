// The persistent visual-novel dialogue box over the bottom vignette: the
// speaker's latest reply (scrollable plain text), turn dots with Back/Next,
// reasoning/reward/failure lines, the mode chip + chat-log button and the slim
// composer. It stays mounted across route switches; a turn stays in flight
// through `TalkLoop` even while a sheet is open over it.
import {
  cleanup,
  computed,
  effect,
  keyboardFrame,
  safeArea,
  Scroll,
  signal,
  Text,
  View,
  type Accessor,
} from "nsh";
import { t } from "../../i18n";
import { DEFAULT_TYPE_MS } from "../../loop/typewriter";
import {
  talkLoop,
  type LiveTurn,
  type TalkLoop,
  type TurnFailure,
} from "../../loop/talk-loop";
import { config, session, shell } from "../../state/game-loop";
import {
  chatLogOpen,
  modePopoverOpen,
  setView,
  showOverlay,
} from "../../state/views";
import { toast } from "../../state/toast";
import {
  Button,
  Icon,
  TextField,
  type IconName,
} from "../../ui";
import {
  VoiceToggle,
  type VoiceFailure,
  type VoiceListener,
} from "../fx/VoiceToggle";
import { currentMode, modeLabel } from "../sheets/ModeSheet";
import { rewardBadge } from "./chat-rows";
import { dialogueTurns } from "./dialogue-turns";
import { replayReply } from "./replay";

/** Bottom vignette scrim mapped from the mockup's `.vignette-scrim`. */
const VIGNETTE =
  "linear-gradient(to bottom, rgba(0,0,0,0) 0%, rgba(0,0,0,0.55) 35%, rgba(0,0,0,0.85) 100%)";
/** Text shadow mapped from the mockup's `.text-shadow-vn`. */
const TEXT_SHADOW = [{ x: 0, y: 1, blur: 3, color: "#000000d9" }];
/** Backdrop blur mapped from the mockup's `backdrop-blur-md`. */
const GLASS = { backdropFilter: "blur(12px)" } as const;

function RewardBadges(props: { tags: Accessor<string[]> }) {
  const badges = computed(() =>
    props
      .tags()
      .map((tag, index) => ({
        key: `${index}:${tag}`,
        badge: rewardBadge(tag),
      }))
      .filter(
        (
          entry,
        ): entry is { key: string; badge: { icon: IconName; label: string } } =>
          entry.badge !== null,
      ),
  );
  return (
    <If when={badges().length > 0}>
      <View testID="reward-badges" class="flex-row flex-wrap gap-1">
        <Each of={badges()} key={(entry) => entry.key}>
          {(entry) => (
            <View class="flex-row items-center gap-1 rounded-full border border-border bg-muted px-2 py-0.5">
              <Icon name={entry().badge.icon} size={12} color="gold" />
              <Text class="text-xs text-foreground">{entry().badge.label}</Text>
            </View>
          )}
        </Each>
      </View>
    </If>
  );
}

function failureText(turn: LiveTurn): string {
  switch (turn.failure) {
    case "cancelled":
      return t("talk.cancelled");
    case "no-key":
      return t("gamecontent.api_key_is_not_configured");
    case "no-stamina":
      return t("gamecontent.not_enough_stamina");
    default:
      return t("talkview.reply_could_not_be_retrieved");
  }
}

export interface DialogueBoxProps {
  /** The loop to drive (default: the app's shared loop). */
  loop?: TalkLoop;
  /** The mic controller (default: Rust's `RyzaAudio`). */
  voice?: VoiceListener;
}

/** The persistent VN dialogue box: reply text, turn dots/Back/Next, composer and tools. */
export function DialogueBox(props: DialogueBoxProps) {
  const loop = props.loop ?? talkLoop();
  const draft = signal("");
  /** The turn key the player picked (`null` = follow the newest turn). */
  const picked = signal<string | null>(null);
  /** The reply identity whose reasoning box is open (history id once recorded). */
  const reasoningKey = signal<string | null>(null);

  const previousFailureHandler = loop.setFailureHandler(
    (failure: TurnFailure, message: string) => {
      if (failure === "no-key") {
        toast.error(t("gamecontent.api_key_is_not_configured"));
        setView("settings");
      } else if (failure === "no-stamina") {
        toast.error(t("gamecontent.not_enough_stamina"));
        showOverlay({ kind: "faint" });
      } else if (failure === "network") {
        toast.error(t("gamecontent.network_error_0", { p0: message }));
      }
    },
  );
  cleanup(() => loop.setFailureHandler(previousFailureHandler));
  loop.attach();
  effect(() =>
    loop.typewriter.setIntervalMs(config().textSpeed || DEFAULT_TYPE_MS),
  );

  const turns = computed(() => dialogueTurns(session().history, loop.live()));
  const index = () => {
    const list = turns();
    const key = picked();
    const at = key === null ? -1 : list.findIndex((turn) => turn.key === key);
    return at >= 0 ? at : list.length - 1;
  };
  const shown = () => turns()[index()];
  /** The shown reply's identity, keyed by the history id once recorded so per-reply UI survives the live→history handover. */
  const identity = () => {
    const turn = shown();
    return turn ? turn.replyEntryId || turn.key : null;
  };
  const liveShown = () => {
    const turn = shown();
    return turn?.live ? loop.live() : null;
  };
  const replyText = () => {
    const turn = shown();
    if (!turn) return "";
    return turn.live ? loop.typewriter.shown() : turn.replyText;
  };
  const awaitingText = () => {
    const live = liveShown();
    if (!live) return false;
    return (
      (live.status === "pending" || live.status === "streaming") &&
      replyText().length === 0
    );
  };
  const pendingPrompt = () => (awaitingText() ? (shown()?.prompt ?? "") : "");
  const thinking = () => {
    const turn = shown();
    if (!turn) return "";
    return turn.live
      ? (loop.live()?.thinking ?? "")
      : loop.thinkingFor(turn.replyEntryId);
  };
  const rewards = () => {
    const turn = shown();
    if (!turn) return [];
    return turn.live
      ? (loop.live()?.rewards ?? [])
      : loop.rewardsFor(turn.replyEntryId);
  };
  const failure = () => {
    const live = liveShown();
    return live && (live.status === "error" || live.status === "cancelled")
      ? live
      : null;
  };
  const canRetry = () => {
    const live = failure();
    return (
      live !== null && live.failure !== "cancelled" && live.failure !== "no-key"
    );
  };
  const reasoningOpen = () => {
    const key = identity();
    return key !== null && reasoningKey() === key;
  };
  const toggleReasoning = () => {
    const key = identity();
    if (!key) return;
    reasoningKey.update((current) => (current === key ? null : key));
  };
  const canReplay = () => {
    const turn = shown();
    return turn !== undefined && !turn.live && turn.replyText.length > 0;
  };
  const replay = () => {
    const turn = shown();
    if (!turn) return;
    void replayReply({ entryId: turn.replyEntryId, text: turn.replyText });
  };
  const back = () => {
    const turn = turns()[index() - 1];
    if (turn) picked.set(turn.key);
  };
  const next = () => {
    const list = turns();
    const at = index();
    const turn = list[at + 1];
    if (turn) picked.set(at + 1 === list.length - 1 ? null : turn.key);
  };
  const send = (text: string) => {
    const message = text.trim();
    if (!message || loop.busy()) return;
    draft.set("");
    picked.set(null);
    void loop.send(message);
  };
  const voiceError = (voiceFailure: VoiceFailure) => {
    toast.error(
      voiceFailure === "no-stt"
        ? t("talk.no_stt")
        : voiceFailure === "mic-denied"
          ? t("talk.mic_denied")
          : t("talk.mic_unavailable"),
    );
  };
  const keyboardInset = () =>
    Math.max(0, keyboardFrame().height - safeArea().bottom);

  return (
    <View
      testID="dialogue-box"
      class="px-3 pb-3 pt-16"
      style={{ pointerEvents: "box-none", backgroundImage: VIGNETTE }}
    >
      <View class="mb-2 flex-row items-center justify-between gap-1.5 px-0.5">
        <View class="min-w-0 flex-row items-center gap-1">
          <View class="h-7 items-center px-1">
            <Text
              testID="speaker-name"
              class="text-[13px] font-bold text-gold"
              style={{ textShadow: TEXT_SHADOW }}
            >
              {t("talk.ryza_name")}
            </Text>
          </View>
          <If when={canReplay()}>
            <Button
              testID="replay-voice"
              size="icon"
              variant="ghost"
              class="size-6 shrink-0"
              accessibilityLabel={t("talkview.replay_voice")}
              onPress={replay}
            >
              <Icon name="volume-2" size={14} color="foreground" />
            </Button>
          </If>
        </View>
        <View class="flex-row items-center gap-1.5">
          <Button
            testID="mode-trigger"
            variant="outline"
            size="sm"
            class="h-7 gap-1 rounded-full border border-white/15 bg-black/65 px-2.5 text-[10px] text-slate-200 hover:bg-black/75 active:bg-black/75"
            style={GLASS}
            accessibilityLabel={t("talk.change_mode")}
            onPress={() => modePopoverOpen.set(true)}
          >
            <Text class="text-[10px] font-medium text-slate-200">
              {modeLabel(currentMode(shell().mode))}
            </Text>
            <Icon name="chevron-down" size={10} color="muted-foreground" />
          </Button>
          <Button
            testID="open-chat-log"
            size="icon"
            variant="ghost"
            class="size-7 rounded-full border border-white/15 bg-black/65 hover:bg-black/75 active:bg-black/75"
            style={GLASS}
            accessibilityLabel={t("talk.chat_log")}
            onPress={() => chatLogOpen.set(true)}
          >
            <Icon name="history" size={14} />
          </Button>
        </View>
      </View>

      <If when={reasoningOpen() && thinking().length > 0}>
        <View
          class="mb-1.5 rounded-xl border border-white/10 bg-black/75 px-2.5 py-1.5"
          style={GLASS}
        >
          <Text
            testID="reasoning-text"
            class="text-[10px] italic text-slate-300"
          >
            {thinking()}
          </Text>
        </View>
      </If>

      <If when={failure() !== null}>
        <View class="mb-1.5 flex-row items-center gap-2">
          <Text testID="turn-failure" class="flex-1 text-xs text-destructive">
            {failure() ? failureText(failure()!) : ""}
          </Text>
          <If when={canRetry()}>
            <Button
              testID="retry-turn"
              size="sm"
              variant="outline"
              onPress={() => {
                const text = failure()?.userText ?? "";
                void loop.send(text);
              }}
            >
              <Icon name="rotate-cw" size={14} />
              <Text class="text-xs">{t("talkview.retry")}</Text>
            </Button>
          </If>
        </View>
      </If>
      <RewardBadges tags={rewards} />

      <View class="mb-2.5 px-1.5 py-1">
        <If when={pendingPrompt().length > 0}>
          <Text
            testID="pending-prompt"
            class="mb-1 line-clamp-1 text-xs text-white/50"
          >
            {pendingPrompt()}
          </Text>
        </If>
        <If when={awaitingText()}>
          <Text
            testID="thinking-indicator"
            class="mb-1 text-sm italic text-slate-300"
          >
            {t("talkview.ryza_is_thinking")}
          </Text>
        </If>
        <Scroll class="max-h-16">
          <Text
            testID="reply-text"
            class="text-sm text-slate-50"
            style={{ textShadow: TEXT_SHADOW }}
          >
            {replyText()}
          </Text>
        </Scroll>
        <View class="mt-2 flex-row items-center justify-between pt-1.5">
          <View class="flex-row items-center gap-2">
            <View class="flex-row items-center gap-1.5">
              <Each of={turns()} key={(turn) => turn.key}>
                {(turn, at) => (
                  <Button
                    testID={`turn-dot-${at()}`}
                    selected={at() === index()}
                    accessibilityLabel={t("talkview.message_0", {
                      p0: at() + 1,
                    })}
                    class={`h-1.5 rounded-full p-0 ${at() === index() ? "w-4 bg-gold" : "w-1.5 bg-white/25"}`}
                    onPress={() =>
                      picked.set(
                        at() === turns().length - 1 ? null : turn().key,
                      )
                    }
                  />
                )}
              </Each>
            </View>
            <If when={thinking().length > 0}>
              <Text class="text-[10px] text-white/15">|</Text>
              <Button
                testID="reasoning-toggle"
                size="icon"
                variant="ghost"
                selected={reasoningOpen()}
                class="h-5 w-5 p-0"
                accessibilityLabel={
                  reasoningOpen()
                    ? t("talk.hide_reasoning")
                    : t("talk.show_reasoning")
                }
                onPress={toggleReasoning}
              >
                <Icon
                  name="brain"
                  size={12}
                  color={reasoningOpen() ? "gold" : "muted-foreground"}
                />
              </Button>
            </If>
          </View>
          <View class="flex-row items-center gap-2">
            <Button
              testID="turn-back"
              variant="ghost"
              size="sm"
              disabled={index() <= 0}
              class="h-6 px-1.5"
              accessibilityLabel={t("talk.back")}
              onPress={back}
            >
              <Text class="text-[10.5px] font-medium text-gold">
                {`◂ ${t("talk.back")}`}
              </Text>
            </Button>
            <Button
              testID="turn-next"
              variant="ghost"
              size="sm"
              disabled={index() >= turns().length - 1}
              class="h-6 px-1.5"
              accessibilityLabel={t("talk.next")}
              onPress={next}
            >
              <Text class="text-[10.5px] font-medium text-gold">
                {`${t("talk.next")} ▸`}
              </Text>
            </Button>
          </View>
        </View>
      </View>

      <View class="flex-row items-center gap-1.5">
        <VoiceToggle
          testID="voice-toggle"
          listener={props.voice}
          disabled={loop.busy()}
          onTranscript={(text) => send(text)}
          onError={voiceError}
        />
        <TextField
          testID="talk-input"
          class="h-9 flex-1 rounded-full border-white/15 bg-black/65 px-3.5 text-[11px] text-white"
          value={draft()}
          placeholder={t("talkview.say_something_to_ryza")}
          returnKeyType="send"
          onChange={(value) => draft.set(value)}
          onSubmit={(text) => send(text)}
        />
        <If
          when={loop.busy()}
          else={
            <Button
              testID="send-message"
              size="icon"
              variant="default"
              disabled={draft().trim().length === 0}
              accessibilityLabel={t("talkview.send")}
              class="size-8 shrink-0"
              onPress={() => send(draft())}
            >
              <Icon name="send" size={16} color="primary-foreground" />
            </Button>
          }
        >
          <Button
            testID="abort-turn"
            size="icon"
            variant="destructive"
            accessibilityLabel={t("talk.stop")}
            class="size-8 shrink-0"
            onPress={() => void loop.abort()}
          >
            <Icon name="square" size={16} color="destructive-foreground" />
          </Button>
        </If>
      </View>
      <View style={{ height: keyboardInset() }} />
    </View>
  );
}
