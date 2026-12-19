// Route `"history"` (legacy `HistoryView.svelte`): the whole chat history in a
// virtualized list (newest first) with search, a favorites filter, voice
// replay, favorite toggles, and clearing behind a confirmation.
import { computed, List, signal, Text, View, type Accessor } from "nsh";
import { RyzaJournal, RyzaTalk, type HistoryEntrySnapshot } from "core";
import { t } from "../i18n";
import { session } from "../state/game-loop";
import { confirmDialog } from "../state/confirm";
import { toast } from "../state/toast";
import { Button, Icon, Segmented, TextField } from "../ui";
import { ViewPanel } from "./ViewPanel";

type Filter = "all" | "favorites";

function formatTime(atMs: number): string {
  const date = new Date(atMs);
  const pad = (n: number) => `${n}`.padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

function HistoryRow(props: { row: Accessor<HistoryEntrySnapshot> }) {
  const mine = () => props.row().role === "user";
  return (
    <View
      testID={`history-row-${props.row().id}`}
      class="gap-1 border-b border-border px-1 py-2"
    >
      <View class="flex-row items-center gap-2">
        <Text
          class={`text-xs font-semibold ${mine() ? "text-primary" : "text-gold"}`}
        >
          {mine() ? t("talk.you") : t("talkview.text")}
        </Text>
        <Text class="flex-1 text-xs text-muted-foreground">
          {formatTime(props.row().atMs)}
        </Text>
        <If when={!mine()}>
          <Button
            testID={`history-replay-${props.row().id}`}
            size="sm"
            variant="ghost"
            accessibilityLabel={t("talkview.replay_voice")}
            onPress={() => {
              void RyzaTalk.replayLine(props.row().text, "").then((spoken) => {
                if (!spoken) toast.show(t("talk.voice_unavailable"));
              });
            }}
          >
            <Icon name="play" size={14} color="muted-foreground" />
          </Button>
        </If>
        <Button
          testID={`history-favorite-${props.row().id}`}
          size="sm"
          variant="ghost"
          selected={props.row().favorite}
          accessibilityLabel={
            props.row().favorite
              ? t("talk.remove_favorite")
              : t("historyview.add_to_favorites")
          }
          onPress={() => {
            void RyzaTalk.toggleFavorite(props.row().id)
              .then((favorite) =>
                toast.show(
                  favorite
                    ? t("historyview.added_to_favorites")
                    : t("historyview.removed_from_favorites"),
                ),
              )
              .catch((error: unknown) => toast.error(String(error)));
          }}
        >
          <Icon
            name="star"
            size={14}
            color={props.row().favorite ? "gold" : "muted-foreground"}
          />
        </Button>
      </View>
      <Text class="text-sm text-card-foreground">{props.row().text}</Text>
    </View>
  );
}

export function HistoryView() {
  const query = signal("");
  const filter = signal<Filter>("all");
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
    <ViewPanel
      testID="view-history"
      title={t("drawer.chat_history")}
      scroll={false}
      actions={
        <Button
          testID="clear-history"
          size="icon"
          variant="ghost"
          disabled={history().length === 0}
          accessibilityLabel={t("historyview.clear_history")}
          onPress={clear}
        >
          <Icon name="trash" size={18} color="destructive" />
        </Button>
      }
    >
      <View class="gap-2 pb-2">
        <TextField
          testID="history-search"
          value={query()}
          placeholder={t("rpg.search_history")}
          onChange={(value) => query.set(value)}
        />
        <Segmented
          testID="history-filter"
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
            testID="history-empty"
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
          testID="history-list"
          class="flex-1"
          each={rows()}
          keyExtractor={(row) => row.id}
          estimatedItemSize={64}
          keyboardDismissMode="on-drag"
        >
          {(row) => <HistoryRow row={row} />}
        </List>
      </If>
    </ViewPanel>
  );
}
