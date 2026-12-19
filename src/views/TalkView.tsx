// The talk view: the chat log and composer over the avatar stage. Ported from
// `legacy/src/components/views/TalkView.svelte`, modernized:
// - the log is a virtualized, inverted `List` (newest at the bottom) of
//   persisted history plus the live turn, replies rendered as Markdown with
//   `TextView` and their `<think>` reasoning in a collapsible;
// - the stage area above the panel passes taps through to `<AvatarStage/>`;
// - the composer rises with the software keyboard (`keyboardFrame`) instead of
//   legacy's `ime-viewport.ts` DOM hacks.
import {
  cleanup,
  computed,
  effect,
  keyboardFrame,
  List,
  safeArea,
  signal,
  Text,
  View,
  type Accessor,
} from "nsh";
import { RyzaTalk } from "core";
import {
  VoiceToggle,
  type VoiceFailure,
  type VoiceListener,
} from "../components/fx/VoiceToggle";
import { t } from "../i18n";
import { DEFAULT_TYPE_MS } from "../loop/typewriter";
import {
  talkLoop,
  type LiveTurn,
  type TalkLoop,
  type TurnFailure,
} from "../loop/talk-loop";
import { config, session } from "../state/game-loop";
import { setView, showOverlay } from "../state/views";
import { toast } from "../state/toast";
import {
  Button,
  Disclosure,
  Icon,
  Markdown,
  TextField,
  type IconName,
} from "../ui";
import { Header } from "./Header";

const PASS_THROUGH = { pointerEvents: "box-none" } as const;

/** One chat bubble. Rows are recycled by `List`: everything a row shows comes from here or from data keyed by `id`. */
export interface ChatRow {
  id: string;
  kind: "user" | "reply" | "live-user" | "live-reply";
  text: string;
  /** History entry id (persisted rows). */
  entryId: string;
  favorite: boolean;
}

/** History rows (minus those the live turn still renders) then the live turn, newest first for the inverted list. */
export function chatRows(
  history: readonly {
    id: string;
    role: string;
    text: string;
    favorite: boolean;
  }[],
  live: LiveTurn | null,
): ChatRow[] {
  const hidden = new Set<string>();
  if (live?.recorded) {
    if (live.recorded.userId) hidden.add(live.recorded.userId);
    if (live.recorded.replyId) hidden.add(live.recorded.replyId);
  }
  const rows: ChatRow[] = [];
  for (const entry of history) {
    if (hidden.has(entry.id)) continue;
    rows.push({
      id: entry.id,
      kind: entry.role === "user" ? "user" : "reply",
      text: entry.text,
      entryId: entry.id,
      favorite: entry.favorite,
    });
  }
  if (live) {
    rows.push({
      id: `${live.id}:user`,
      kind: "live-user",
      text: live.userText,
      entryId: "",
      favorite: false,
    });
    rows.push({
      id: `${live.id}:reply`,
      kind: "live-reply",
      text: "",
      entryId: live.recorded?.replyId ?? "",
      favorite: false,
    });
  }
  return rows.reverse();
}

/** Short label + icon of an applied `<state>` tag (`exp+5`, `money-10`, `inventory_added:uni`, `quest`, ...). */
export function rewardBadge(
  tag: string,
): { icon: IconName; label: string } | null {
  const amount = /^(exp|money|stamina)([+-]\d+|=\d+)$/.exec(tag);
  if (amount) {
    const [, kind, raw = ""] = amount;
    const n = raw.startsWith("=") ? `= ${raw.slice(1)}` : raw;
    if (kind === "exp")
      return { icon: "sparkles", label: t("talk.reward_exp", { n }) };
    if (kind === "money")
      return { icon: "coins", label: t("talk.reward_gold", { n }) };
    return { icon: "zap", label: t("talk.reward_stamina", { n }) };
  }
  const item = /^(?:ryza_)?inventory_add(?:ed)?:(.+)$/.exec(tag);
  if (item)
    return {
      icon: "package",
      label: t("talk.reward_item", { item: item[1] ?? "" }),
    };
  if (tag === "quest") return { icon: "trophy", label: t("talk.reward_quest") };
  return null;
}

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

/** The collapsible `<think>` section of a reply; its open state is keyed by the row id. */
function Reasoning(props: {
  rowId: Accessor<string>;
  text: Accessor<string>;
  expanded: Accessor<Record<string, boolean>>;
  onToggle: (id: string) => void;
}) {
  const open = () => props.expanded()[props.rowId()] === true;
  return (
    <If when={props.text().length > 0}>
      <Disclosure
        testID="reasoning"
        triggerTestID="reasoning-toggle"
        open={open()}
        onToggle={() => props.onToggle(props.rowId())}
        icon="brain"
        label={t("talk.reasoning")}
        accessibilityLabel={
          open() ? t("talk.hide_reasoning") : t("talk.show_reasoning")
        }
      >
        <Text
          testID="reasoning-text"
          class="text-xs italic text-muted-foreground"
        >
          {props.text()}
        </Text>
      </Disclosure>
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

function ChatBubble(props: {
  row: Accessor<ChatRow>;
  loop: TalkLoop;
  expanded: Accessor<Record<string, boolean>>;
  onToggleReasoning: (id: string) => void;
}) {
  const loop = props.loop;
  const kind = computed(() => props.row().kind);
  const mine = () => kind() === "user" || kind() === "live-user";
  const live = () => (kind() === "live-reply" ? loop.live() : null);
  const replyText = () =>
    kind() === "live-reply" ? loop.typewriter.shown() : props.row().text;
  const thinking = () =>
    kind() === "live-reply"
      ? (live()?.thinking ?? "")
      : loop.thinkingFor(props.row().entryId);
  const rewards = () =>
    kind() === "live-reply"
      ? (live()?.rewards ?? [])
      : loop.rewardsFor(props.row().entryId);
  const status = () => live()?.status;
  const failureLabel = () => {
    const turn = live();
    return turn ? failureText(turn) : "";
  };

  return (
    <View class={`w-full px-2 py-1 ${mine() ? "items-end" : "items-start"}`}>
      <If
        when={!mine()}
        else={
          <View
            testID="bubble-user"
            class="max-w-[85%] rounded-(--radius) bg-primary px-3 py-2"
          >
            <Text class="text-sm text-primary-foreground">
              {props.row().text}
            </Text>
          </View>
        }
      >
        <View
          testID="bubble-reply"
          class="max-w-[92%] gap-1.5 rounded-(--radius) border border-border bg-card px-3 py-2"
        >
          <Text class="text-xs font-semibold text-gold">
            {t("talkview.text")}
          </Text>
          <Reasoning
            // Key by the history id once recorded: the live row hands over to a
            // history row with another id when the typewriter finishes, and an
            // open section must stay open across that swap.
            rowId={() => props.row().entryId || props.row().id}
            text={thinking}
            expanded={props.expanded}
            onToggle={props.onToggleReasoning}
          />
          <If
            when={
              (status() === "pending" || status() === "streaming") &&
              replyText().length === 0
            }
          >
            <Text
              testID="thinking-indicator"
              class="text-sm italic text-muted-foreground"
            >
              {t("talkview.ryza_is_thinking")}
            </Text>
          </If>
          <If when={replyText().length > 0}>
            <View onPress={() => loop.skipTypewriter()}>
              <Markdown
                testID="reply-text"
                markdown={replyText()}
                streaming={kind() === "live-reply"}
              />
            </View>
          </If>
          <If when={status() === "error" || status() === "cancelled"}>
            {(_) => (
              <View class="flex-row items-center gap-2">
                <Text
                  testID="turn-failure"
                  class="flex-1 text-xs text-destructive"
                >
                  {failureLabel()}
                </Text>
                <If
                  when={
                    live()?.failure !== "cancelled" &&
                    live()?.failure !== "no-key"
                  }
                >
                  <Button
                    testID="retry-turn"
                    size="sm"
                    variant="outline"
                    onPress={() => {
                      const text = live()?.userText ?? "";
                      void loop.send(text);
                    }}
                  >
                    <Icon name="rotate-cw" size={14} />
                    <Text class="text-xs">{t("talkview.retry")}</Text>
                  </Button>
                </If>
              </View>
            )}
          </If>
          <RewardBadges tags={rewards} />
          <If when={kind() === "reply"}>
            <View class="flex-row items-center gap-1">
              <Button
                testID="replay-voice"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("talkview.replay_voice")}
                onPress={() => {
                  void RyzaTalk.replayLine(props.row().text, "").then(
                    (spoken) => {
                      if (!spoken) toast.show(t("talk.voice_unavailable"));
                    },
                  );
                }}
              >
                <Icon name="play" size={14} color="muted-foreground" />
              </Button>
              <Button
                testID="favorite-voice"
                size="sm"
                variant="ghost"
                selected={props.row().favorite}
                accessibilityLabel={
                  props.row().favorite
                    ? t("talk.remove_favorite")
                    : t("talkview.favorite_voice")
                }
                onPress={() => {
                  void RyzaTalk.toggleFavorite(props.row().entryId).catch(
                    (error: unknown) => toast.error(String(error)),
                  );
                }}
              >
                <Icon
                  name="star"
                  size={14}
                  color={props.row().favorite ? "gold" : "muted-foreground"}
                />
              </Button>
            </View>
          </If>
        </View>
      </If>
    </View>
  );
}

const QUICK_REPLIES = [
  "talk.quick_hello",
  "talk.quick_today",
  "talk.quick_gather",
] as const;

export interface TalkViewProps {
  /** The loop to drive (default: the app's shared loop). */
  loop?: TalkLoop;
  /** The mic controller (default: Rust's `RyzaAudio`). */
  voice?: VoiceListener;
}

export function TalkView(props: TalkViewProps) {
  const loop = props.loop ?? talkLoop();
  const draft = signal("");
  const collapsed = signal(true);
  /** Open reasoning sections by row id: data keyed by id, never per-cell signals. */
  const expanded = signal<Record<string, boolean>>({});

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

  const rows = computed(() => chatRows(session().history, loop.live()));
  const keyboardInset = () =>
    Math.max(0, keyboardFrame().height - safeArea().bottom);

  const send = (text: string) => {
    const message = text.trim();
    if (!message || loop.busy()) return;
    draft.set("");
    void loop.send(message);
  };
  const toggleReasoning = (id: string) =>
    expanded.update((map) => ({ ...map, [id]: !map[id] }));
  const voiceError = (failure: VoiceFailure) => {
    toast.error(
      failure === "no-stt"
        ? t("talk.no_stt")
        : failure === "mic-denied"
          ? t("talk.mic_denied")
          : t("talk.mic_unavailable"),
    );
  };

  return (
    <View testID="view-talk" class="flex-1" style={PASS_THROUGH}>
      {/* The stage area: empty space passes taps to the avatar's hit-testing. */}
      <View testID="talk-stage-area" class="flex-1" style={PASS_THROUGH} />
      <View
        testID="talk-panel"
        class="mx-2 mb-2 gap-1 rounded-(--radius) border border-border bg-card py-1"
      >
        <Header testID="talk-header" title={t("talk.conversation")}>
          <Button
            testID="toggle-log"
            size="icon"
            variant="ghost"
            selected={!collapsed()}
            accessibilityLabel={t("talkview.toggle_log_panel")}
            onPress={() => collapsed.update((value) => !value)}
          >
            <Icon
              name={collapsed() ? "chevron-up" : "chevron-down"}
              size={18}
            />
          </Button>
        </Header>
        <If when={!collapsed()}>
          <List
            testID="chat-list"
            class="h-72"
            inverted
            each={rows()}
            keyExtractor={(row) => row.id}
            estimatedItemSize={72}
            keyboardDismissMode="on-drag"
          >
            {(row) => (
              <ChatBubble
                row={row}
                loop={loop}
                expanded={expanded}
                onToggleReasoning={toggleReasoning}
              />
            )}
          </List>
        </If>
        <If when={!loop.busy() && draft().length === 0}>
          <View testID="quick-replies" class="flex-row flex-wrap gap-1.5 px-2">
            <Each of={[...QUICK_REPLIES]}>
              {(key) => (
                <Button
                  size="sm"
                  variant="outline"
                  testID={`quick-${key()}`}
                  onPress={() => send(t(key()))}
                >
                  <Text class="text-xs">{t(key())}</Text>
                </Button>
              )}
            </Each>
          </View>
        </If>
        <View class="flex-row items-center gap-1 px-1">
          <VoiceToggle
            testID="voice-toggle"
            listener={props.voice}
            disabled={loop.busy()}
            onTranscript={(text) => send(text)}
            onError={voiceError}
          />
          <TextField
            testID="talk-input"
            class="flex-1"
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
                onPress={() => send(draft())}
              >
                <Icon name="send" size={18} color="primary-foreground" />
              </Button>
            }
          >
            <Button
              testID="abort-turn"
              size="icon"
              variant="destructive"
              accessibilityLabel={t("talk.stop")}
              onPress={() => void loop.abort()}
            >
              <Icon name="square" size={18} color="destructive-foreground" />
            </Button>
          </If>
        </View>
      </View>
      <View style={{ height: keyboardInset() }} />
    </View>
  );
}
