// Full-screen chat log over the shell (replaces the old `history` route):
// search, favorites filter, voice replay, per-reply "Thought" toggles (keyed
// by history entry id) and clearing behind a confirmation.
import type { StyleProp, ViewStyle, Accessor } from 'nsh';
import { computed, createMotion, List, Scroll, signal, Text, View } from 'nsh';
import { RyzaJournal, RyzaTalk, type HistoryEntrySnapshot } from 'core';
import { t } from '../../i18n';
import { cn } from 'cn';
import { talkLoop, type TalkLoop } from '../../loop/talk-loop';
import { config, memory, session } from '../../state/game-loop';
import { confirmDialog } from '../../state/confirm';
import { chatLogOpen } from '../../state/views';
import { toast } from '../../state/toast';
import { Button, Icon, Markdown, PANEL_RISE, Segmented, TextField } from '../../ui';
import { CharaAvatar } from '../CharaAvatar';
import { VoiceButton } from './VoiceButton';
import { SAFE_OFFSET } from '../shell/hud';

type Filter = 'all' | 'favorites';

type ChatLogRowProps = {
  row: Accessor<HistoryEntrySnapshot>;
  loop: TalkLoop;
  expanded: Accessor<Record<string, boolean>>;
  canRewind: Accessor<boolean>;
  onToggleThought: (id: string) => void;
  onRewind: (id: string) => void;
};

function formatTime(atMs: number): string {
  const date = new Date(atMs);
  const pad = (n: number) => `${n}`.padStart(2, '0');
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

function UserResponse(props: { row: Accessor<HistoryEntrySnapshot> }) {
  return (
    <View testID={`chat-log-row-${props.row().id}`} class="w-full items-end gap-1 px-1 py-1.5">
      <View
        testID={`chat-log-bubble-${props.row().id}`}
        class="max-w-[85%] rounded-2xl rounded-br-sm bg-gold px-3 py-1.5">
        <Text class="text-[11px] font-medium text-primary-foreground">{props.row().text}</Text>
      </View>
      <Text class="text-[10px] text-muted-foreground">{formatTime(props.row().atMs)}</Text>
    </View>
  );
}

function ChatLogRow(props: ChatLogRowProps) {
  const mine = computed(() => props.row().role === 'user');
  const thinking = () => props.loop.thinkingFor(props.row().id);
  const thoughtOpen = () => props.expanded()[props.row().id] === true;

  const onFavorite = (id: string) => {
    void RyzaTalk.toggleFavorite(id)
      .then((fav) =>
        toast.show(fav ? t('historyview.added_to_favorites') : t('historyview.removed_from_favorites'))
      )
      .catch((error: unknown) => toast.error(String(error)));
  };

  return (
    <If when={!mine()} else={<UserResponse row={props.row} />}>
      <View class="py-1.5">
        <View
          testID={`chat-log-row-${props.row().id}`}
          class="gap-1.5 rounded-xl border border-white/10 bg-white/5 p-2.5">
          <View class="flex-row items-center gap-2">
            <CharaAvatar id="ryza" size={28} testID={`chat-log-avatar-${props.row().id}`} />
            <Text class="flex-1 text-xs font-semibold text-gold">{t('talk.ryza_name')}</Text>
            <Text class="text-[10px] text-muted-foreground">{formatTime(props.row().atMs)}</Text>
            <If when={props.canRewind()}>
              <Button
                testID={`chat-log-rewind-${props.row().id}`}
                size="sm"
                variant="ghost"
                accessibilityLabel={t('talk.rewind')}
                onPress={() => props.onRewind(props.row().id)}>
                <Icon name="rotate-ccw" size={12} color="muted-foreground" />
              </Button>
            </If>
            <VoiceButton
              testID={`chat-log-replay-${props.row().id}`}
              entryId={props.row().id}
              hasVoice={props.row().hasVoice}
              size="sm"
              iconSize={12}
              color="muted-foreground"
            />
            <Button
              testID={`chat-log-favorite-${props.row().id}`}
              size="sm"
              variant="ghost"
              selected={props.row().favorite}
              accessibilityLabel={
                props.row().favorite ? t('talk.remove_favorite') : t('historyview.add_to_favorites')
              }
              onPress={() => onFavorite(props.row().id)}>
              <Icon name="star" size={12} color={props.row().favorite ? 'gold' : 'muted-foreground'} />
            </Button>
          </View>
          <If when={thinking().length > 0}>
            <Button
              testID={`chat-log-thought-${props.row().id}`}
              size="sm"
              variant="ghost"
              selected={thoughtOpen()}
              class="self-start"
              accessibilityLabel={thoughtOpen() ? t('talk.hide_reasoning') : t('talk.show_reasoning')}
              onPress={() => props.onToggleThought(props.row().id)}>
              <Icon name="brain" size={12} color={thoughtOpen() ? 'gold' : 'muted-foreground'} />
              <Text class="text-[10px]">{t('talk.thought')}</Text>
            </Button>
            <If when={thoughtOpen()}>
              <Scroll
                testID={`chat-log-thought-scroll-${props.row().id}`}
                class="max-h-40 rounded-lg border border-white/10 bg-black/50"
                contentClass="px-2 py-1.5">
                <Text
                  testID={`chat-log-thought-text-${props.row().id}`}
                  class="text-[10px] italic text-slate-300">
                  {thinking()}
                </Text>
              </Scroll>
            </If>
          </If>
          <Markdown testID={`chat-log-text-${props.row().id}`} markdown={props.row().text} />
        </View>
      </View>
    </If>
  );
}

export interface ChatLogProps {
  /** The talk loop for session reasoning (default: the app's shared loop). */
  loop?: TalkLoop;
  style?: StyleProp<ViewStyle>;
}

/** Full-screen chat log over the shell: search, favorites, voice replay, reasoning. */
export function ChatLog(props: ChatLogProps) {
  const loop = props.loop ?? talkLoop();
  const query = signal('');
  const filter = signal<Filter>('all');
  /** Open reasoning sections by history entry id: data keyed by id, never per-cell signals. */
  const expanded = signal<Record<string, boolean>>({});
  const history = () => session().history;
  const favorites = computed(() => history().filter((entry) => entry.favorite).length);
  const rewindable = computed(() => {
    if (loop.busy()) return new Set<string>();
    const list = history();
    let min = 0;
    if (config().memoryEnabled) {
      const m = memory();
      let cutoff = -Infinity;
      for (const card of m.sessions) if (card.atMs > cutoff) cutoff = card.atMs;
      for (const card of m.summaries) if (card.atMs > cutoff) cutoff = card.atMs;
      if (cutoff !== -Infinity) {
        let i = list.length - 1;
        while (i >= 0 && list[i]!.atMs > cutoff) i -= 1;
        min = Math.max(0, i);
      }
    }
    const ids = new Set<string>();
    for (let i = min; i < list.length - 1; i += 1) {
      if (list[i]!.role === 'assistant') ids.add(list[i]!.id);
    }
    return ids;
  });
  const rows = computed(() => {
    const needle = query().trim().toLowerCase();
    return history()
      .filter((entry) => filter() === 'all' || entry.favorite)
      .filter((entry) => needle.length === 0 || entry.text.toLowerCase().includes(needle))
      .slice()
      .reverse();
  });
  const toggleThought = (id: string) => expanded.update((map) => ({ ...map, [id]: !map[id] }));
  const rewind = (id: string) => {
    void confirmDialog
      .ask({
        title: t('talk.rewind_confirm_title'),
        description: t('talk.rewind_confirm_body'),
        confirmText: t('talk.rewind'),
        destructive: true,
      })
      .then((confirmed) => {
        if (!confirmed) return;
        void RyzaJournal.rewindHistory(id)
          .then(() => toast.show(t('talk.rewound')))
          .catch((error: unknown) => toast.error(String(error)));
      });
  };
  const clear = () => {
    void confirmDialog
      .ask({
        title: t('historyview.clear_chat_history'),
        description: t('historyview.are_you_sure_you_want_to_clear_all_dialogue_hist'),
        confirmText: t('historyview.clear'),
        destructive: true,
      })
      .then((confirmed) => {
        if (!confirmed) return;
        void RyzaJournal.clearHistory()
          .then(() => toast.show(t('charaview.chat_history_cleared')))
          .catch((error: unknown) => toast.error(String(error)));
      });
  };

  // Rises 24 pt and fades in as it opens (the mockup's `slideInUp`).
  const panel = createMotion({ enter: PANEL_RISE });
  return (
    <View
      testID="chat-log"
      class={cn('absolute inset-0 gap-2 bg-background/92 px-3.5', SAFE_OFFSET.TOP, SAFE_OFFSET.BOTTOM)}
      style={{ ...props.style, ...panel.style }}>
      <View class="max-w-2xl size-full mx-auto">
        <View class="flex-row items-center gap-1.5 mb-3">
          <Text role="header" class="flex-1 text-sm font-semibold text-gold">
            {t('talk.chat_log_count', { count: rows().length })}
          </Text>
          <Button
            testID="chat-log-clear"
            size="sm"
            variant="ghost"
            disabled={history().length === 0}
            accessibilityLabel={t('historyview.clear_history')}
            onPress={clear}>
            <Icon name="trash" size={14} color="destructive" />
          </Button>
          <Button
            testID="close-chat-log"
            size="sm"
            variant="outline"
            accessibilityLabel={t('talk.close')}
            onPress={() => chatLogOpen.set(false)}>
            <Text class="text-[11px]">{t('talk.close')}</Text>
            <Icon name="x" size={12} />
          </Button>
        </View>
        <View class="gap-2 mb-3">
          <View class="flex-row items-center gap-1.5">
            <TextField
              testID="chat-log-search"
              class="flex-1"
              value={query()}
              placeholder={t('rpg.search_history')}
              onChange={(value) => query.set(value)}
            />
            <If when={query().length > 0}>
              <Button
                testID="chat-log-search-clear"
                size="icon"
                variant="ghost"
                accessibilityLabel={t('shell.close')}
                class="size-9"
                onPress={() => query.set('')}>
                <Icon name="x" size={14} color="muted-foreground" />
              </Button>
            </If>
          </View>
          <Segmented
            testID="chat-log-filter"
            accessibilityLabel={t('rpg.history_filter')}
            value={filter()}
            onChange={(value) => filter.set(value)}
            options={[
              {
                value: 'all',
                label: t('historyview.all_0', { p0: history().length }),
                testID: 'filter-all',
              },
              {
                value: 'favorites',
                label: t('rpg.favorites_0', { p0: favorites() }),
                testID: 'filter-favorites',
              },
            ]}
          />
        </View>
        <If
          when={rows().length > 0}
          else={
            <Text testID="chat-log-empty" class="p-4 text-center text-sm text-muted-foreground">
              {filter() === 'favorites'
                ? t('historyview.no_favorite_voices_yet_star_any_dialogue_voice_c')
                : t('historyview.no_chat_history')}
            </Text>
          }>
          <List
            testID="chat-log-list"
            class="flex-1"
            inverted
            each={rows()}
            keyExtractor={(row) => row.id}
            estimatedItemSize={72}
            keyboardDismissMode="on-drag">
            {(row) => (
              <ChatLogRow
                row={row}
                loop={loop}
                expanded={expanded}
                canRewind={computed(() => rewindable().has(row().id))}
                onToggleThought={toggleThought}
                onRewind={rewind}
              />
            )}
          </List>
        </If>
      </View>
    </View>
  );
}
