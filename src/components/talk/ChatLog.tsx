// Full-screen chat log over the shell (replaces the old `history` route):
// search, favorites filter, voice replay, per-reply "Thought" toggles (keyed
// by history entry id) and clearing behind a confirmation.
import { computed, List, signal, Text, View, type Accessor } from "nsh";
import { RyzaJournal, RyzaTalk, type HistoryEntrySnapshot } from "core";
import { t } from "../../i18n";
import { talkLoop, type TalkLoop } from "../../loop/talk-loop";
import { session } from "../../state/game-loop";
import { confirmDialog } from "../../state/confirm";
import { chatLogOpen } from "../../state/views";
import { toast } from "../../state/toast";
import { Button, Icon, Markdown, Segmented, TextField } from "../../ui";
import { replayReply } from "./replay";

type Filter = "all" | "favorites";

function formatTime(atMs: number): string {
  const date = new Date(atMs);
  const pad = (n: number) => `${n}`.padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

function ChatLogRow(props: {
  row: Accessor<HistoryEntrySnapshot>;
  loop: TalkLoop;
  expanded: Accessor<Record<string, boolean>>;
  onToggleThought: (id: string) => void;
}) {
  const mine = computed(() => props.row().role === "user");
  const thinking = () => props.loop.thinkingFor(props.row().id);
  const thoughtOpen = () => props.expanded()[props.row().id] === true;
  const toggleFavorite = (id: string) => {
    void RyzaTalk.toggleFavorite(id)
      .then((favorite) =>
        toast.show(
          favorite
            ? t("historyview.added_to_favorites")
            : t("historyview.removed_from_favorites"),
        ),
      )
      .catch((error: unknown) => toast.error(String(error)));
  };
  return (
    <If
      when={mine()}
      else={
        <View
          testID={`chat-log-row-${props.row().id}`}
          class="gap-1.5 rounded-xl border border-white/10 bg-white/5 p-2.5"
        >
          <View class="flex-row items-center gap-1.5">
            <Text class="flex-1 text-[11px] font-semibold text-gold">
              {t("talk.ryza_name")}
            </Text>
            <Text class="text-[10px] text-muted-foreground">
              {formatTime(props.row().atMs)}
            </Text>
            <Button
              testID={`chat-log-replay-${props.row().id}`}
              size="sm"
              variant="ghost"
              accessibilityLabel={t("talkview.replay_voice")}
              onPress={() => {
                void replayReply({
                  entryId: props.row().id,
                  text: props.row().text,
                });
              }}
            >
              <Icon name="volume-2" size={12} color="muted-foreground" />
            </Button>
            <Button
              testID={`chat-log-favorite-${props.row().id}`}
              size="sm"
              variant="ghost"
              selected={props.row().favorite}
              accessibilityLabel={
                props.row().favorite
                  ? t("talk.remove_favorite")
                  : t("historyview.add_to_favorites")
              }
              onPress={() => toggleFavorite(props.row().id)}
            >
              <Icon
                name="star"
                size={12}
                color={props.row().favorite ? "gold" : "muted-foreground"}
              />
            </Button>
          </View>
          <If when={thinking().length > 0}>
            <Button
              testID={`chat-log-thought-${props.row().id}`}
              size="sm"
              variant="ghost"
              selected={thoughtOpen()}
              class="self-start"
              accessibilityLabel={
                thoughtOpen()
                  ? t("talk.hide_reasoning")
                  : t("talk.show_reasoning")
              }
              onPress={() => props.onToggleThought(props.row().id)}
            >
              <Icon
                name="brain"
                size={12}
                color={thoughtOpen() ? "gold" : "muted-foreground"}
              />
              <Text class="text-[10px]">{t("talk.thought")}</Text>
            </Button>
            <If when={thoughtOpen()}>
              <View class="rounded-lg border border-white/10 bg-black/50 px-2 py-1.5">
                <Text
                  testID={`chat-log-thought-text-${props.row().id}`}
                  class="text-[10px] italic text-slate-300"
                >
                  {thinking()}
                </Text>
              </View>
            </If>
          </If>
          <Markdown
            testID={`chat-log-text-${props.row().id}`}
            markdown={props.row().text}
          />
        </View>
      }
    >
      <View
        testID={`chat-log-row-${props.row().id}`}
        class="items-end gap-1 px-1 py-1.5"
      >
        <View
          testID={`chat-log-bubble-${props.row().id}`}
          class="max-w-[82%] rounded-2xl rounded-br-sm bg-gold px-3 py-1.5"
        >
          <Text class="text-[11px] font-medium text-primary-foreground">
            {props.row().text}
          </Text>
        </View>
        <View class="flex-row items-center gap-1">
          <Text class="text-[10px] text-muted-foreground">
            {formatTime(props.row().atMs)}
          </Text>
          <Button
            testID={`chat-log-favorite-${props.row().id}`}
            size="sm"
            variant="ghost"
            selected={props.row().favorite}
            accessibilityLabel={
              props.row().favorite
                ? t("talk.remove_favorite")
                : t("historyview.add_to_favorites")
            }
            onPress={() => toggleFavorite(props.row().id)}
          >
            <Icon
              name="star"
              size={12}
              color={props.row().favorite ? "gold" : "muted-foreground"}
            />
          </Button>
        </View>
      </View>
    </If>
  );
}

export interface ChatLogProps {
  /** The talk loop for session reasoning (default: the app's shared loop). */
  loop?: TalkLoop;
}

/** Full-screen chat log over the shell: search, favorites, voice replay, reasoning. */
export function ChatLog(props: ChatLogProps) {
  const loop = props.loop ?? talkLoop();
  const query = signal("");
  const filter = signal<Filter>("all");
  /** Open reasoning sections by history entry id: data keyed by id, never per-cell signals. */
  const expanded = signal<Record<string, boolean>>({});
  const history = () => session().history;
  const favorites = computed(
    () => history().filter((entry) => entry.favorite).length,
  );
  const rows = computed(() => {
    const needle = query().trim().toLowerCase();
    return history()
      .filter((entry) => filter() === "all" || entry.favorite)
      .filter(
        (entry) =>
          needle.length === 0 || entry.text.toLowerCase().includes(needle),
      )
      .slice()
      .reverse();
  });
  const toggleThought = (id: string) =>
    expanded.update((map) => ({ ...map, [id]: !map[id] }));
  const clear = () => {
    void confirmDialog
      .ask({
        title: t("historyview.clear_chat_history"),
        description: t(
          "historyview.are_you_sure_you_want_to_clear_all_dialogue_hist",
        ),
        confirmText: t("historyview.clear"),
        destructive: true,
      })
      .then((confirmed) => {
        if (!confirmed) return;
        void RyzaJournal.clearHistory()
          .then(() => toast.show(t("charaview.chat_history_cleared")))
          .catch((error: unknown) => toast.error(String(error)));
      });
  };

  return (
    <View
      testID="chat-log"
      class="absolute inset-0 gap-2 bg-background/92 p-3.5"
      style={{ backdropFilter: "blur(16px)" }}
    >
      <View class="flex-row items-center gap-1.5">
        <Text role="header" class="flex-1 text-xs font-semibold text-gold">
          {t("talk.chat_log_count", { count: rows().length })}
        </Text>
        <Button
          testID="chat-log-clear"
          size="sm"
          variant="ghost"
          disabled={history().length === 0}
          accessibilityLabel={t("historyview.clear_history")}
          onPress={clear}
        >
          <Icon name="trash" size={14} color="destructive" />
        </Button>
        <Button
          testID="close-chat-log"
          size="sm"
          variant="outline"
          accessibilityLabel={t("talk.close")}
          onPress={() => chatLogOpen.set(false)}
        >
          <Text class="text-[11px]">{t("talk.close")}</Text>
          <Icon name="x" size={12} />
        </Button>
      </View>
      <View class="gap-2">
        <TextField
          testID="chat-log-search"
          value={query()}
          placeholder={t("rpg.search_history")}
          onChange={(value) => query.set(value)}
        />
        <Segmented
          testID="chat-log-filter"
          accessibilityLabel={t("rpg.history_filter")}
          value={filter()}
          onChange={(value) => filter.set(value)}
          options={[
            {
              value: "all",
              label: t("historyview.all_0", { p0: history().length }),
              testID: "filter-all",
            },
            {
              value: "favorites",
              label: t("rpg.favorites_0", { p0: favorites() }),
              testID: "filter-favorites",
            },
          ]}
        />
      </View>
      <If
        when={rows().length > 0}
        else={
          <Text
            testID="chat-log-empty"
            class="p-4 text-center text-sm text-muted-foreground"
          >
            {filter() === "favorites"
              ? t(
                  "historyview.no_favorite_voices_yet_star_any_dialogue_voice_c",
                )
              : t("historyview.no_chat_history")}
          </Text>
        }
      >
        <List
          testID="chat-log-list"
          class="flex-1"
          inverted
          each={rows()}
          keyExtractor={(row) => row.id}
          estimatedItemSize={72}
          keyboardDismissMode="on-drag"
        >
          {(row) => (
            <ChatLogRow
              row={row}
              loop={loop}
              expanded={expanded}
              onToggleThought={toggleThought}
            />
          )}
        </List>
      </If>
    </View>
  );
}
