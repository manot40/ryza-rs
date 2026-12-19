// Route `"memory"` (legacy `MemoryView.svelte`): working memory (session and
// summary cards) and long-term memory (digest and episodic entries) with
// edit, add, pin (importance 5), retire and delete.
import { signal, Text, View } from "nsh";
import {
  RyzaJournal,
  type LongMemEntrySnapshot,
  type MemoryCardSnapshot,
} from "core";
import { t } from "../i18n";
import { longmem, memory } from "../state/game-loop";
import { confirmDialog } from "../state/confirm";
import { toast } from "../state/toast";
import { Button, Dialog, Icon, Segmented, TextField } from "../ui";
import { Section, ViewPanel } from "./ViewPanel";

type Tab = "working" | "long";
type CardKind = "sessions" | "summaries";

/** What the edit dialog is editing (its text lives in the dialog's own signals). */
type Target =
  | { mode: "card"; kind: CardKind; id: string }
  | { mode: "entry"; entry: LongMemEntrySnapshot }
  | { mode: "new" };

const PINNED = 5;

const fail = (error: unknown) => toast.error(String(error));

function confirmDelete(run: () => Promise<void>): void {
  void confirmDialog
    .ask({
      title: t("rpg.delete_memory"),
      description: t("rpg.delete_memory_hint"),
      destructive: true,
    })
    .then((confirmed) => {
      if (confirmed) void run().catch(fail);
    });
}

function CardRow(props: {
  card: MemoryCardSnapshot;
  kind: CardKind;
  onEdit: () => void;
}) {
  return (
    <View
      testID={`memory-card-${props.card.id}`}
      class="gap-1 rounded-(--radius) border border-border p-2"
    >
      <Text class="text-sm text-card-foreground">{props.card.text}</Text>
      <View class="flex-row items-center justify-end gap-1">
        <Text class="flex-1 text-xs text-muted-foreground">
          {t("memoryview.summary_0_turns", { p0: props.card.n })}
        </Text>
        <Button
          testID={`memory-card-edit-${props.card.id}`}
          size="sm"
          variant="ghost"
          accessibilityLabel={t("rpg.edit")}
          onPress={props.onEdit}
        >
          <Icon name="pencil" size={14} color="muted-foreground" />
        </Button>
        <Button
          testID={`memory-card-delete-${props.card.id}`}
          size="sm"
          variant="ghost"
          accessibilityLabel={t("rpg.delete")}
          onPress={() =>
            confirmDelete(() =>
              RyzaJournal.deleteMemoryCard(props.kind, props.card.id),
            )
          }
        >
          <Icon name="trash" size={14} color="destructive" />
        </Button>
      </View>
    </View>
  );
}

function EntryRow(props: { entry: LongMemEntrySnapshot; onEdit: () => void }) {
  const entry = () => props.entry;
  const pinned = () => entry().importance >= PINNED;
  const retired = () => entry().status === "retired";
  const save = (importance: number, status: string) =>
    void RyzaJournal.updateLongMemEntry(
      entry().id,
      entry().summary,
      importance,
      status,
    ).catch(fail);
  return (
    <View
      testID={`longmem-entry-${entry().id}`}
      class={`gap-1 rounded-(--radius) border border-border p-2 ${retired() ? "opacity-60" : ""}`}
    >
      <Text class="text-sm text-card-foreground">{entry().summary}</Text>
      <View class="flex-row items-center gap-1">
        <Text class="flex-1 text-xs text-muted-foreground">
          {`${entry().category} · ${entry().date} · ${t("rpg.importance_0", { p0: entry().importance })}`}
        </Text>
        <Button
          testID={`longmem-pin-${entry().id}`}
          size="sm"
          variant="ghost"
          selected={pinned()}
          accessibilityLabel={pinned() ? t("rpg.unpin") : t("worldmapview.pin")}
          onPress={() => save(pinned() ? 3 : PINNED, entry().status)}
        >
          <Icon
            name={pinned() ? "pin-off" : "pin"}
            size={14}
            color={pinned() ? "gold" : "muted-foreground"}
          />
        </Button>
        <Button
          testID={`longmem-retire-${entry().id}`}
          size="sm"
          variant="ghost"
          selected={retired()}
          accessibilityLabel={retired() ? t("rpg.restore") : t("rpg.retire")}
          onPress={() =>
            save(entry().importance, retired() ? "active" : "retired")
          }
        >
          <Icon
            name={retired() ? "eye" : "eye-off"}
            size={14}
            color="muted-foreground"
          />
        </Button>
        <Button
          testID={`longmem-edit-${entry().id}`}
          size="sm"
          variant="ghost"
          accessibilityLabel={t("rpg.edit")}
          onPress={props.onEdit}
        >
          <Icon name="pencil" size={14} color="muted-foreground" />
        </Button>
        <Button
          testID={`longmem-delete-${entry().id}`}
          size="sm"
          variant="ghost"
          accessibilityLabel={t("rpg.delete")}
          onPress={() =>
            confirmDelete(() => RyzaJournal.deleteLongMemEntry(entry().id))
          }
        >
          <Icon name="trash" size={14} color="destructive" />
        </Button>
      </View>
    </View>
  );
}

export function MemoryView() {
  const tab = signal<Tab>("working");
  const target = signal<Target | null>(null);
  /** The last target, kept while the dialog fades out so its title does not change. */
  const shown = signal<Target>({ mode: "new" });
  const text = signal("");
  const category = signal("");
  const open = (next: Target, initial: string) => {
    text.set(initial);
    category.set("");
    shown.set(next);
    target.set(next);
  };
  const close = () => target.set(null);
  const save = () => {
    const current = target();
    const value = text().trim();
    if (!current || value.length === 0) return;
    const run =
      current.mode === "card"
        ? RyzaJournal.updateMemoryCard(current.kind, current.id, value)
        : current.mode === "entry"
          ? RyzaJournal.updateLongMemEntry(
              current.entry.id,
              value,
              current.entry.importance,
              current.entry.status,
            )
          : RyzaJournal.addLongMemEntry(
              category().trim() || "general",
              value,
              3,
              [],
            ).then(() => undefined);
    void run
      .then(() => {
        close();
        toast.show(t("rpg.memory_saved"));
      })
      .catch(fail);
  };

  return (
    <ViewPanel testID="view-memory" title={t("drawer.memories")}>
      <Segmented
        testID="memory-tabs"
        accessibilityLabel={t("drawer.memories")}
        value={tab()}
        onChange={(value) => tab.set(value)}
        options={[
          {
            value: "working",
            label: t("memoryview.session_window"),
            testID: "memory-tab-working",
          },
          {
            value: "long",
            label: t("memoryview.episodic_records"),
            testID: "memory-tab-long",
          },
        ]}
      />
      <If
        when={tab() === "long"}
        else={
          <View class="gap-3">
            <Section
              title={t("memoryview.recent_conversation_sessions")}
              testID="memory-sessions"
            >
              <If when={memory().sessions.length === 0}>
                <Text class="text-sm text-muted-foreground">
                  {t("memoryview.no_active_session_cards")}
                </Text>
              </If>
              <Each of={memory().sessions} key={(card) => card.id}>
                {(card) => (
                  <CardRow
                    card={card()}
                    kind="sessions"
                    onEdit={() =>
                      open(
                        { mode: "card", kind: "sessions", id: card().id },
                        card().text,
                      )
                    }
                  />
                )}
              </Each>
            </Section>
            <Section
              title={t("memoryview.long_term_summaries")}
              testID="memory-summaries"
            >
              <If when={memory().summaries.length === 0}>
                <Text class="text-sm text-muted-foreground">
                  {t(
                    "memoryview.no_long_term_summaries_yet_conversations_will_fo",
                  )}
                </Text>
              </If>
              <Each of={memory().summaries} key={(card) => card.id}>
                {(card) => (
                  <CardRow
                    card={card()}
                    kind="summaries"
                    onEdit={() =>
                      open(
                        { mode: "card", kind: "summaries", id: card().id },
                        card().text,
                      )
                    }
                  />
                )}
              </Each>
            </Section>
          </View>
        }
      >
        <View class="gap-3">
          <Section title={t("memoryview.story_digest")}>
            <Text testID="longmem-digest" class="text-sm text-card-foreground">
              {longmem().digest || t("rpg.no_digest")}
            </Text>
          </Section>
          <Section
            title={t("memoryview.0_records", { p0: longmem().entries.length })}
            testID="longmem-entries"
          >
            <Button
              testID="add-longmem"
              variant="outline"
              class="w-full"
              onPress={() => open({ mode: "new" }, "")}
            >
              <Icon name="plus" size={14} />
              <Text class="text-sm">{t("rpg.add_memory")}</Text>
            </Button>
            <Each of={longmem().entries} key={(entry) => entry.id}>
              {(entry) => (
                <EntryRow
                  entry={entry()}
                  onEdit={() =>
                    open({ mode: "entry", entry: entry() }, entry().summary)
                  }
                />
              )}
            </Each>
          </Section>
        </View>
      </If>
      <Dialog
        open={target() !== null}
        onOpenChange={(next) => {
          if (!next) close();
        }}
        title={
          shown().mode === "new" ? t("rpg.add_memory") : t("rpg.edit_memory")
        }
        footer={
          <>
            <Button
              testID="memory-edit-cancel"
              variant="outline"
              onPress={close}
            >
              <Text class="text-sm">{t("shell.cancel")}</Text>
            </Button>
            <Button testID="memory-edit-save" variant="default" onPress={save}>
              <Text class="text-sm">{t("charaview.save")}</Text>
            </Button>
          </>
        }
      >
        <View class="gap-2">
          <TextField
            testID="memory-edit-input"
            value={text()}
            placeholder={t("rpg.memory_text")}
            onChange={(value) => text.set(value)}
            onSubmit={save}
          />
          <If when={shown().mode === "new"}>
            <TextField
              testID="memory-edit-category"
              value={category()}
              placeholder={t("rpg.memory_category")}
              onChange={(value) => category.set(value)}
            />
          </If>
        </View>
      </Dialog>
    </ViewPanel>
  );
}
