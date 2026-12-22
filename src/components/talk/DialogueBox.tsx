// The visual-novel dialogue box over the bottom vignette: the speaker's latest
// reply (plain text up to three lines tall, then it scrolls; the box grows and
// shrinks smoothly with it), Back/Next paging through the
// whole session with a sliding window of at most five turn dots,
// reasoning/reward/failure lines, the mode chip + chat-log button and the slim
// composer. It stays mounted across route switches (photo mode and the studio
// dock slide it away); a turn stays in flight
// through `TalkLoop` even while a sheet is open over it.
import { cn } from 'cn';
import {
  cleanup,
  computed,
  createMotion,
  effect,
  keyboardFrame,
  LayoutAnimation,
  reduceMotion,
  safeArea,
  Scroll,
  signal,
  Text,
  View,
} from 'nsh';
import { t } from '../../i18n';
import { DEFAULT_TYPE_MS } from '../../loop/typewriter';
import { talkLoop, type LiveTurn, type TalkLoop, type TurnFailure } from '../../loop/talk-loop';
import { config, session } from '../../state/game-loop';
import { chatLogOpen, openSheet, setView, showOverlay } from '../../state/views';
import { toast } from '../../state/toast';
import { Button, DURATION, Icon, LINE_REVEAL, TextField, type IconName } from '../../ui';
import { HUD_GLASS, HUD_VIGNETTE } from '../shell/hud';
import { VoiceToggle, type VoiceFailure, type VoiceListener } from '../fx/VoiceToggle';
import { rewardBadge } from './chat-rows';
import { dialogueTurns, dotWindowStart, MAX_TURN_DOTS, type DialogueTurn } from './dialogue-turns';
import { ModePopover } from './ModePopover';
import { replayReply } from './replay';

/** Text shadow mapped from the mockup's `.text-shadow-vn`. */
const TEXT_SHADOW = [{ x: 0, y: 1, blur: 3, color: '#000000d9' }];

const VOICE_ERROR = {
  'no-stt': 'talk.no_stt',
  'mic-denied': 'talk.mic_denied',
  'mic-unavailable': 'talk.mic_unavailable',
} as const satisfies Record<VoiceFailure, string>;

/** Animates the layout change made in this turn (nothing under reduced motion). */
function animateLayout(duration: number) {
  if (reduceMotion()) return;
  LayoutAnimation.configureNext(LayoutAnimation.create(duration, LayoutAnimation.Types.easeInEaseOut));
}

function failureText(turn: LiveTurn): string {
  switch (turn.failure) {
    case 'cancelled':
      return t('talk.cancelled');
    case 'no-key':
      return t('gamecontent.api_key_is_not_configured');
    case 'no-stamina':
      return t('gamecontent.not_enough_stamina');
    default:
      return t('talkview.reply_could_not_be_retrieved');
  }
}

/** Toasts a failed turn and opens whatever resolves it. */
function reportFailure(failure: TurnFailure, message: string) {
  if (failure === 'no-key') {
    toast.error(t('gamecontent.api_key_is_not_configured'));
    setView('settings');
  } else if (failure === 'no-stamina') {
    toast.error(t('gamecontent.not_enough_stamina'));
    showOverlay({ kind: 'faint' });
  } else if (failure === 'network') {
    toast.error(t('gamecontent.network_error_0', { p0: message }));
  }
}

function RewardBadges(props: { tags: string[] }) {
  const badges = computed(() =>
    props.tags.flatMap((tag, index) => {
      const badge = rewardBadge(tag);
      return badge ? [{ key: `${index}:${tag}`, ...badge }] : [];
    })
  );
  return (
    <If when={badges().length > 0}>
      <View testID="reward-badges" class="flex-row flex-wrap gap-1">
        <Each of={badges()} key={(badge) => badge.key}>
          {(badge) => (
            <View class="flex-row items-center gap-1 rounded-full border border-border bg-muted px-2 py-0.5">
              <Icon name={badge().icon} size={12} color="gold" />
              <Text class="text-xs text-foreground">{badge().label}</Text>
            </View>
          )}
        </Each>
      </View>
    </If>
  );
}

/** The reply's reasoning, in a panel that rises into place as it mounts. */
function ReasoningPanel(props: { text: string }) {
  const motion = createMotion({ enter: LINE_REVEAL });
  return (
    <View
      class="mb-1.5 rounded-xl border border-white/10 bg-black/75 px-2.5 py-1.5"
      style={{ ...HUD_GLASS, ...motion.style }}>
      <Text testID="reasoning-text" class="text-sm italic text-slate-300">
        {props.text}
      </Text>
    </View>
  );
}

const ThinkingIndicator = () => (
  <Text testID="thinking-indicator" class="mb-1 text-sm italic text-slate-300">
    {t('talkview.ryza_is_thinking')}
  </Text>
);

/** A small glass icon button in the box's header. */
function HeaderButton(props: { testID: string; icon: IconName; label: string; onPress: () => void }) {
  return (
    <Button
      testID={props.testID}
      size="icon"
      variant="toggle"
      class="size-8"
      style={HUD_GLASS}
      accessibilityLabel={props.label}
      onPress={props.onPress}>
      <Icon name={props.icon} size={14} />
    </Button>
  );
}

/** Back or Next: `label` is announced, `text` adds the arrow. */
function PageButton(props: {
  testID: string;
  label: string;
  text: string;
  disabled: boolean;
  onPress: () => void;
}) {
  return (
    <Button
      testID={props.testID}
      variant="ghost"
      size="sm"
      disabled={props.disabled}
      class="h-6 px-1.5"
      accessibilityLabel={props.label}
      onPress={props.onPress}>
      <Text class="text-xs font-medium text-gold">{props.text}</Text>
    </Button>
  );
}

/** The sliding window of at most `MAX_TURN_DOTS` turn dots. */
function TurnDots(props: { turns: DialogueTurn[]; index: number; onPick: (index: number) => void }) {
  const start = () => dotWindowStart(props.index, props.turns.length);
  return (
    <View class="flex-row items-center gap-1.5">
      <Each of={props.turns.slice(start(), start() + MAX_TURN_DOTS)} key={(turn) => turn.key}>
        {(_turn, at) => {
          const turnIndex = () => start() + at();
          const selected = () => turnIndex() === props.index;
          return (
            <Button
              testID={`turn-dot-${at()}`}
              selected={selected()}
              accessibilityLabel={t('talkview.message_0', { p0: turnIndex() + 1 })}
              class={cn(
                'h-1.5 rounded-full p-0',
                selected() ? 'w-4 bg-gold!' : 'w-1.5 bg-white/25 hover:bg-white/50'
              )}
              onPress={() => props.onPick(turnIndex())}
            />
          );
        }}
      </Each>
    </View>
  );
}

/** Mic, text field and the send/stop button. */
function Composer(props: { loop: TalkLoop; voice?: VoiceListener; onSend: () => void }) {
  const draft = signal('');
  const send = (text: string) => {
    const message = text.trim();
    if (!message || props.loop.busy()) return;
    draft.set('');
    props.onSend();
    void props.loop.send(message);
  };
  return (
    <View class="flex-row items-center gap-1.5">
      <VoiceToggle
        testID="voice-toggle"
        listener={props.voice}
        disabled={props.loop.busy()}
        onTranscript={send}
        onError={(failure) => toast.error(t(VOICE_ERROR[failure]))}
        class="absolute left-px -top-px z-10"
      />
      <TextField
        testID="talk-input"
        class="h-10 flex-1 rounded-full border-white/15 bg-black/65 px-3.5 text-xs text-white pl-10"
        value={draft()}
        placeholder={t('talkview.say_something_to_ryza')}
        returnKeyType="send"
        onChange={(value) => draft.set(value)}
        onSubmit={send}
      />
      <If
        when={props.loop.busy()}
        else={
          <Button
            testID="send-message"
            size="icon"
            variant="default"
            disabled={draft().trim().length === 0}
            accessibilityLabel={t('talkview.send')}
            class="size-9 shrink-0"
            onPress={() => send(draft())}>
            <Icon name="send" size={16} color="primary-foreground" />
          </Button>
        }>
        <Button
          testID="abort-turn"
          size="icon"
          variant="destructive"
          accessibilityLabel={t('talk.stop')}
          class="size-9 shrink-0"
          onPress={() => void props.loop.abort()}>
          <Icon name="square" size={16} color="destructive-foreground" />
        </Button>
      </If>
    </View>
  );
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
  const previousFailureHandler = loop.setFailureHandler(reportFailure);
  cleanup(() => loop.setFailureHandler(previousFailureHandler));
  loop.attach();
  effect(() => loop.typewriter.setIntervalMs(config().textSpeed || DEFAULT_TYPE_MS));

  // Which turn is shown.
  /** The turn key the player picked (`null` = follow the newest turn). */
  const picked = signal<string | null>(null);
  const turns = computed(() => dialogueTurns(session().history, loop.live()));
  const lastIndex = () => turns().length - 1;
  const index = () => {
    const at = turns().findIndex((turn) => turn.key === picked());
    return at >= 0 ? at : lastIndex();
  };
  const shown = () => turns()[index()];

  // The shown turn's content: the live turn reads the loop, older ones the history.
  const live = () => (shown()?.live ? loop.live() : null);
  const entryId = () => shown()?.replyEntryId ?? '';
  const replyText = () => (shown()?.live ? loop.typewriter.shown() : (shown()?.replyText ?? ''));
  const thinking = () => live()?.thinking ?? loop.thinkingFor(entryId());
  const rewards = () => live()?.rewards ?? loop.rewardsFor(entryId());
  const awaitingText = () => {
    const status = live()?.status;
    return (status === 'pending' || status === 'streaming') && replyText().length === 0;
  };
  const pendingPrompt = () => (awaitingText() ? (shown()?.prompt ?? '') : '');
  const failed = () => {
    const turn = live();
    return turn?.status === 'error' || turn?.status === 'cancelled' ? turn : null;
  };
  const canReplay = () => !shown()?.live && replyText().length > 0;

  /** The reply whose reasoning is open, by history id once recorded so it survives the live→history handover. */
  const reasoningKey = signal<string | null>(null);
  const replyKey = () => entryId() || shown()?.key || null;
  const reasoningOpen = () => replyKey() !== null && reasoningKey() === replyKey();
  const toggleReasoning = () => reasoningKey.set(reasoningOpen() ? null : replyKey());

  /** The reply line's arrival: rises and fades in when the shown turn changes. */
  const line = createMotion();
  /** Shows turn `at` (the newest follows new turns); the dots glide and the line reveals. */
  const pick = (at: number) => {
    const turn = turns()[at];
    if (!turn) return;
    animateLayout(DURATION.base);
    picked.set(at === lastIndex() ? null : turn.key);
    void line.play(LINE_REVEAL);
  };
  // The reply area is up to three lines tall: as the text wraps onto a new line
  // (or the shown turn changes), the box grows or shrinks smoothly instead of
  // jumping.
  effect(() => {
    replyText();
    awaitingText();
    animateLayout(DURATION.fast);
  });
  // A new reply's first text reveals its line as the thinking indicator leaves.
  let wasAwaiting = false;
  effect(() => {
    const awaiting = awaitingText();
    if (wasAwaiting && !awaiting) void line.play(LINE_REVEAL);
    wasAwaiting = awaiting;
  });

  /** The home indicator / navigation bar, or the software keyboard when it is taller. */
  const bottomInset = () => Math.max(safeArea().bottom, keyboardFrame().height);

  return (
    <View
      testID="dialogue-box"
      class="px-3 pb-3 pt-16"
      style={{ pointerEvents: 'box-none', backgroundImage: HUD_VIGNETTE }}>
      <View class="max-w-2xl w-full mx-auto">
        <View class="mb-2 flex-row items-center justify-between gap-1.5 px-0.5">
          <View class="min-w-0 flex-row items-center gap-1">
            <Text
              testID="speaker-name"
              class="text-sm font-bold text-gold px-1"
              style={{ textShadow: TEXT_SHADOW }}>
              {t('talk.ryza_name')}
            </Text>
            <If when={canReplay()}>
              <Button
                testID="replay-voice"
                size="icon"
                variant="ghost"
                class="size-6 shrink-0 mt-1"
                accessibilityLabel={t('talkview.replay_voice')}
                onPress={() => void replayReply(entryId())}>
                <Icon name="volume-2" size={14} color="foreground" />
              </Button>
            </If>
          </View>
          <View class="flex-row items-center gap-1.5">
            <ModePopover />
            <HeaderButton
              testID="open-chat-log"
              icon="history"
              label={t('talk.chat_log')}
              onPress={() => chatLogOpen.set(true)}
            />
            <HeaderButton
              testID="sidebar-lang"
              icon="languages"
              label={t('drawer.language')}
              onPress={() => openSheet('lang')}
            />
          </View>
        </View>

        <If when={reasoningOpen() && thinking().length > 0}>
          <ReasoningPanel text={thinking()} />
        </If>
        <If when={failed()}>
          {(turn) => (
            <View class="mb-1.5 flex-row items-center gap-2">
              <Text testID="turn-failure" class="flex-1 text-xs text-destructive">
                {failureText(turn())}
              </Text>
              <If when={turn().failure !== 'cancelled' && turn().failure !== 'no-key'}>
                <Button
                  testID="retry-turn"
                  size="sm"
                  variant="outline"
                  onPress={() => void loop.send(turn().userText)}>
                  <Icon name="rotate-cw" size={14} />
                  <Text class="text-xs">{t('talkview.retry')}</Text>
                </Button>
              </If>
            </View>
          )}
        </If>
        <RewardBadges tags={rewards()} />

        <View class="mb-1.5 px-1.5 py-1">
          <If when={pendingPrompt().length > 0}>
            <Text testID="pending-prompt" class="mb-1 line-clamp-1 text-xs text-white/50">
              {pendingPrompt()}
            </Text>
          </If>
          <If when={!awaitingText()} else={ThinkingIndicator}>
            <Scroll testID="reply-scroll" class="max-h-16" style={line.style}>
              <Text testID="reply-text" class="text-sm text-slate-50" style={{ textShadow: TEXT_SHADOW }}>
                {replyText()}
              </Text>
            </Scroll>
          </If>
          <View class="flex items-center justify-between pt-1.5">
            <View class="flex items-center gap-2">
              <TurnDots turns={turns()} index={index()} onPick={pick} />
              <If when={thinking().length > 0}>
                <Text class="text-xs text-white/15 mb-0.5">|</Text>
                <Button
                  testID="reasoning-toggle"
                  size="icon"
                  variant="ghost"
                  selected={reasoningOpen()}
                  class="size-5 p-0"
                  accessibilityLabel={reasoningOpen() ? t('talk.hide_reasoning') : t('talk.show_reasoning')}
                  onPress={toggleReasoning}>
                  <Icon name="brain" size={12} color={reasoningOpen() ? 'gold' : 'muted-foreground'} />
                </Button>
              </If>
            </View>
            <View class="flex items-center gap-2">
              <PageButton
                testID="turn-back"
                label={t('talk.back')}
                text={`◂ ${t('talk.back')}`}
                disabled={index() <= 0}
                onPress={() => pick(index() - 1)}
              />
              <PageButton
                testID="turn-next"
                label={t('talk.next')}
                text={`${t('talk.next')} ▸`}
                disabled={index() >= lastIndex()}
                onPress={() => pick(index() + 1)}
              />
            </View>
          </View>
        </View>

        <Composer loop={loop} voice={props.voice} onSend={() => picked.set(null)} />
        <View style={{ height: bottomInset() }} />
      </View>
    </View>
  );
}
