// The concurrent talk loop: one chat turn at a time, driven by `RyzaAi` stream
// events. Ported from `legacy/src/lib/talk-loop.svelte.ts`
// (`TalkLoopController.say`), modernized:
// - Rust prepares the turn (`RyzaTalk.beginTurn`: prompt, history, provider
//   secrets) and owns every store; TSX never patches state JSON.
// - Each turn subscribes to the stream before starting, reads its own events
//   in order with `for await` (`TurnEvents`), awaits `<state>` deltas inline
//   and records the turn exactly once when the stream ends.
// - A turn outlives the talk view: switching away leaves it streaming in the
//   background (and recorded to history), with text revealed at once while no
//   view is mounted.
// - The reply is fed to a speech session (`RyzaTalk.beginSpeech`) while it
//   streams. Rust speaks it in one or more beats; Line-1 tags (`emotion`,
//   `attitude`, `gesture`) and the text are held until the first beat plays,
//   and each later beat's text until that beat plays, so expression, gesture,
//   voice and text stay together.
// - Every session ends with one `speech_done` or `speech_error`. Whatever the
//   voice did not cover by then (voice off, failed, or stopped by something
//   else) is shown at the player's own text speed.
// - `<state>` deltas apply in Rust as they stream (`RyzaTalk.applyState`); the
//   Rust signals republish and the UI follows.
//
// The loop holds only ephemeral, per-session UI data (the in-flight turn,
// reasoning text and reward tags keyed by history id). Every Rust call goes
// through a `TalkBackend`, so tests feed scripted `JsStreamEvent`s.
import { batch, cleanup, signal, type Accessor, type Signal } from 'nsh';
import {
  RyzaAi,
  RyzaTalk,
  type JsSpeechEvent,
  type JsStreamEvent,
  type JsTurnIds,
  type JsTurnRecord,
} from 'core';
import { stage, type StageUiState } from '../state/stage-handle';
import { TypewriterBuffer, type TypewriterOptions } from './typewriter';
import { TurnEvents, type TurnEnd } from './turn-events';

/** The Rust operations one turn uses (the real modules in the app, fakes in tests). */
export interface TalkBackend {
  onStream(cb: (event: JsStreamEvent) => void): Promise<() => void>;
  onSpeechEvent(cb: (event: JsSpeechEvent) => void): Promise<() => void>;
  beginTurn(turnId: string, userText: string, emotion: string, attitude: string): Promise<boolean>;
  abortTurn(turnId: string): Promise<boolean>;
  applyState(stateJson: string): Promise<string[]>;
  finishTurn(record: JsTurnRecord): Promise<JsTurnIds>;
  /** Opens the reply's speech; `false` when it stays unspoken (no speech event will come). */
  beginSpeech(turnId: string, userText: string, emotion: string): Promise<boolean>;
  pushSpeechText(turnId: string, chunk: string): void;
  finishSpeechText(turnId: string): void;
  stopSpeech(): void;
}

/** The decoupled `RyzaAi` / `RyzaTalk` ops. */
export const rustTalkBackend: TalkBackend = {
  onStream: (cb) => RyzaAi.onStream(cb),
  onSpeechEvent: (cb) => RyzaTalk.onSpeechEvent(cb),
  beginTurn: (turnId, userText, emotion, attitude) => RyzaTalk.beginTurn(turnId, userText, emotion, attitude),
  abortTurn: (turnId) => RyzaAi.abortTurn(turnId),
  applyState: (stateJson) => RyzaTalk.applyState(stateJson),
  finishTurn: (record) => RyzaTalk.finishTurn(record),
  beginSpeech: (turnId, userText, emotion) => RyzaTalk.beginSpeech(turnId, userText, emotion),
  pushSpeechText: (turnId, chunk) => RyzaTalk.pushSpeechText(turnId, chunk),
  finishSpeechText: (turnId) => RyzaTalk.finishSpeechText(turnId),
  stopSpeech: () => RyzaTalk.stopSpeech(),
};

/** Where Line-1 tags go (the shared avatar stage in the app). */
export interface StageSink {
  set(patch: Partial<Pick<StageUiState, 'emotion' | 'attitude'>>): void;
  /** Current avatar tags (the shared stage exposes `state()`). */
  state?: () => Pick<StageUiState, 'emotion' | 'attitude'>;
  /** Applies an LLM-chosen semantic gesture (`null` returns to automatic gestures). */
  setGesture?: (gesture: string | null) => void;
  /** Releases an LLM-set gesture (no-op if Studio overrode it). */
  clearLlmGesture?: () => void;
}

export type TurnStatus = 'pending' | 'streaming' | 'done' | 'error' | 'cancelled';

/** Why a turn failed, for the view's message: Rust's codes plus transport failures. */
export type TurnFailure = 'no-key' | 'no-stamina' | 'network' | 'cancelled';

/** What the failure listener hears: a failed turn, or a finished one whose voice failed (`voice`). */
export type LoopFailure = TurnFailure | 'voice';

/** The in-flight (or last unsettled) turn. */
export interface LiveTurn {
  id: string;
  userText: string;
  /** Accumulated `<think>` reasoning. */
  thinking: string;
  emotion: string;
  attitude: string;
  /** Applied `<state>` change tags (reward badges). */
  rewards: string[];
  status: TurnStatus;
  failure?: TurnFailure;
  /** The raw failure message from Rust, if any. */
  error?: string;
  /** History ids written by `finishTurn`, so the chat can hide them while this turn still renders live. */
  recorded: JsTurnIds | null;
}

export interface TalkLoopOptions {
  backend?: TalkBackend;
  stage?: StageSink;
  typewriter?: TypewriterOptions;
  /** Turn-id generator (tests pin it). */
  nextTurnId?: () => string;
  /** Extra hold after reply audio before an LLM gesture auto-releases (ms; default 4000). */
  gestureHoldMs?: number;
  /** A turn could not start or failed, or its voice did (the view toasts and routes). */
  onFailure?: (failure: LoopFailure, message: string) => void;
}

const DEFAULT_GESTURE_HOLD_MS = 4000;

let turnCounter = 0;
const defaultTurnId = () => `t${Date.now().toString(36)}-${(turnCounter += 1)}`;

/** Maps a Rust rejection or `error` event to a failure kind. */
export function failureOf(message: string): TurnFailure {
  if (message.includes('no-key')) return 'no-key';
  if (message.includes('no-stamina')) return 'no-stamina';
  return 'network';
}

/** Picks a comfortable ms/char pace so the reveal finishes just ahead of audio. */
function syncedIntervalMs(text: string, durationMs: number): number | undefined {
  if (durationMs <= 0) return undefined;
  const chars = Array.from(text).length;
  if (chars <= 0) return undefined;
  return Math.max(14, Math.min(70, Math.round((durationMs * 0.9) / chars)));
}

/**
 * How far a turn's voice is:
 * - `idle`: no dialogue yet;
 * - `active`: a session is open and will send a terminal event;
 * - `off`: this reply is not spoken, its text waits for the dialogue to end;
 * - `ended`: no more beats will come, text is shown as it arrives.
 */
type SpeechPhase = 'idle' | 'active' | 'off' | 'ended';

/** One chat turn: its reactive snapshot, its event queue and mutable accumulators. */
class Turn {
  readonly id: string;
  readonly events: TurnEvents;
  readonly state: Signal<LiveTurn>;
  reply = '';
  questReported = false;
  sawTags = false;
  gesture: string | null = null;
  speech: SpeechPhase = 'idle';
  /** The avatar took this reply's tags and its text may show: its first beat plays, or none will. */
  started = false;
  /** Length of the reply the started beats cover. */
  beatEnd = 0;
  /** Length of the reply handed to the voice. */
  voiced = 0;
  /** The voice was told that the reply is complete. */
  inputClosed = false;
  /** Every beat started: the last one may still be speaking. */
  covered = false;
  /** Dialogue arrived too late for the voice, so its clips do not cover the reply. */
  unspoken = false;
  /** Length of the reply already handed to the typewriter. */
  revealed = 0;
  /** The player tapped the text away: show the rest as it arrives. */
  skipped = false;
  /** The player stopped the turn. */
  aborted = false;
  /** The reply is complete but `started` is still false. */
  awaitingVoice = false;
  /** Resolves once `started`. */
  readonly start: Promise<void>;
  #start: () => void = () => {};
  #unlisten: (() => void) | null = null;

  constructor(id: string, userText: string) {
    this.id = id;
    this.events = new TurnEvents(id);
    this.start = new Promise((resolve) => {
      this.#start = resolve;
    });
    this.state = signal<LiveTurn>({
      id,
      userText,
      thinking: '',
      emotion: '',
      attitude: '',
      rewards: [],
      status: 'pending',
      recorded: null,
    });
  }

  get busy(): boolean {
    const status = this.state().status;
    return status === 'pending' || status === 'streaming';
  }

  patch(change: Partial<LiveTurn>): void {
    this.state.update((turn) => ({ ...turn, ...change }));
  }

  markStarted(): void {
    this.started = true;
    this.#start();
  }

  /** Holds the speech subscription until {@link closeSpeech}. */
  listen(unlisten: () => void): void {
    this.#unlisten = unlisten;
    if (this.speech === 'ended') this.closeSpeech();
  }

  /** No more speech events matter to this turn. */
  closeSpeech(): void {
    this.speech = 'ended';
    this.#unlisten?.();
    this.#unlisten = null;
  }
}

export class TalkLoop {
  readonly typewriter: TypewriterBuffer;
  readonly #turn = signal<Turn | null>(null);
  /** Reasoning text by assistant history id (ephemeral: this session only). */
  readonly #thinkingById = signal<Record<string, string>>({});
  /** Reward tags by assistant history id (ephemeral: this session only). */
  readonly #rewardsById = signal<Record<string, string[]>>({});
  #backend: TalkBackend;
  readonly #stage: StageSink;
  readonly #nextTurnId: () => string;
  readonly #gestureHoldMs: number;
  #onFailure: ((failure: LoopFailure, message: string) => void) | undefined;
  /** The current turn's consume-and-record task, awaited before the next send. */
  #current: Promise<void> | null = null;
  #gestureTimer: ReturnType<typeof setTimeout> | null = null;
  #lastEmotion = 'neutral';
  #lastAttitude = '';
  /** Mounted talk views (`attach()`). */
  #views = 0;
  /** A talk view unmounted since the last attach: streamed text is revealed at once. */
  #away = false;

  constructor(options: TalkLoopOptions = {}) {
    this.#backend = options.backend ?? rustTalkBackend;
    this.#stage = options.stage ?? stage;
    this.#nextTurnId = options.nextTurnId ?? defaultTurnId;
    this.#gestureHoldMs = options.gestureHoldMs ?? DEFAULT_GESTURE_HOLD_MS;
    this.#onFailure = options.onFailure;
    this.typewriter = new TypewriterBuffer({ ...options.typewriter, onIdle: () => this.#settleIfRevealed() });
  }

  /** The in-flight or last unsettled turn (reactive). */
  get live(): Accessor<LiveTurn | null> {
    return () => this.#turn()?.state() ?? null;
  }

  /** A turn is starting or streaming (reactive). */
  readonly busy: Accessor<boolean> = () => this.#turn()?.busy ?? false;

  /** Reasoning of a finished reply by its history id (reactive). */
  thinkingFor(entryId: string): string {
    return this.#thinkingById()[entryId] ?? '';
  }

  /** Reward tags of a finished reply by its history id (reactive). */
  rewardsFor(entryId: string): string[] {
    return this.#rewardsById()[entryId] ?? [];
  }

  /** Replaces the backend (the test harness swaps in a scripted one before mounting). */
  setBackend(backend: TalkBackend): void {
    this.#backend = backend;
  }

  /** Sets the failure listener (the view's toasts); returns the replaced handler for unmount cleanup. */
  setFailureHandler(
    handler: ((failure: LoopFailure, message: string) => void) | undefined
  ): ((failure: LoopFailure, message: string) => void) | undefined {
    const previous = this.#onFailure;
    this.#onFailure = handler;
    return previous;
  }

  /** Current avatar tags for the next prompt. */
  #screen(): { emotion: string; attitude: string } {
    const current = this.#stage.state?.();
    if (current) return { emotion: current.emotion || 'neutral', attitude: current.attitude };
    return { emotion: this.#lastEmotion, attitude: this.#lastAttitude };
  }

  /**
   * Tracks a mounted talk view. While none is mounted, streamed text is
   * revealed at once (nothing ticks) and a completed turn settles straight to
   * history. Leaving the view does not abort the in-flight turn.
   */
  attach(): void {
    this.#views += 1;
    this.#away = false;
    cleanup(() => {
      this.#views -= 1;
      if (this.#views > 0) return;
      this.#away = true;
      this.typewriter.flush();
      this.#settleIfRevealed();
    });
  }

  /** Sends `text` as the player's next message. Ignored while a turn is streaming. */
  async send(text: string): Promise<void> {
    const userText = text.trim();
    if (!userText) return;
    // A turn whose terminal event is already queued is still finishing its
    // events and history write: wait for it; a streaming turn ignores sends.
    const current = this.#turn();
    if (current?.busy && !current.events.closed) return;
    if (this.#current) await this.#current;
    if (this.busy()) return;
    const id = this.#nextTurnId();
    this.#settle();
    this.#clearGestureTimer();
    this.#backend.stopSpeech();
    const turn = new Turn(id, userText);
    this.typewriter.reset();
    this.#turn.set(turn);
    // Subscribe before `beginTurn` so no early event is lost.
    let stop = () => {};
    try {
      stop = await this.#backend.onStream((event) => turn.events.push(event));
      turn.listen(await this.#backend.onSpeechEvent((event) => this.#onSpeech(turn, event)));
      // The reply keeps the avatar's current tags unless its own tag line changes them.
      const { emotion, attitude } = this.#screen();
      turn.patch({ emotion, attitude });
      const started = await this.#backend.beginTurn(id, userText, emotion, attitude);
      if (turn.events.closed) {
        // Aborted while pending: stop a late start so Rust does not stream on.
        if (started) void this.#backend.abortTurn(id).catch(() => false);
      } else if (started && turn.state().status === 'pending') {
        // `false` means Rust already broadcast an `error` event for this turn.
        turn.patch({ status: 'streaming' });
      }
    } catch (error) {
      stop();
      this.#fail(turn, String(error));
      return;
    }
    const consuming = this.#consume(turn, stop);
    this.#current = consuming;
    const clear = () => {
      if (this.#current === consuming) this.#current = null;
    };
    void consuming.then(clear, clear);
  }

  /** Aborts the in-flight turn; its `cancelled` event (or this call's close) records it. */
  async abort(): Promise<void> {
    const turn = this.#turn();
    if (!turn || !turn.busy) return;
    this.#clearGestureTimer();
    // Closed before the voice stops: the session's own end must not reveal or
    // tag a turn the player stopped.
    turn.aborted = true;
    turn.closeSpeech();
    this.#backend.stopSpeech();
    const cancelled = await this.#backend.abortTurn(turn.id).catch(() => false);
    // Only its voice was still missing: the finished reply is kept, unspoken.
    if (turn.awaitingVoice) this.#endSpeech(turn);
    // Nothing in flight in Rust: no `cancelled` event will come, end it here.
    if (!cancelled) {
      turn.events.close('cancelled');
      if (this.#current) await this.#current;
    }
  }

  /** Reveals the current reply at once (a tap on the bubble). Text never runs ahead of the voice's start. */
  skipTypewriter(): void {
    const turn = this.#turn();
    if (turn?.started) {
      turn.skipped = true;
      this.#revealTo(turn, turn.reply.length);
    }
    this.typewriter.flush();
    this.#settleIfRevealed();
  }

  /** Applies one stream event (the `onStream` callback; tests call it directly). */
  handle(event: JsStreamEvent): void {
    this.#turn()?.events.push(event);
  }

  /** Rejected before anything streamed: nothing to record in history. */
  #fail(turn: Turn, message: string): void {
    const failure = failureOf(message);
    turn.closeSpeech();
    turn.patch({ status: 'error', failure, error: message });
    // `send` cancelled the previous turn's release timer.
    this.#stage.clearLlmGesture?.();
    this.#onFailure?.(failure, message);
  }

  /** Reads the turn's events in order, then records the turn once. */
  async #consume(turn: Turn, stop: () => void): Promise<void> {
    try {
      for await (const event of turn.events) {
        switch (event.kind) {
          case 'thinking':
            turn.patch({ status: 'streaming', thinking: turn.state().thinking + (event.text ?? '') });
            break;
          case 'tags': {
            const current = this.#screen();
            const emotion = event.emotion || current.emotion;
            const attitude = event.attitude || current.attitude;
            // Held until the first beat plays, so emotion, gesture, voice and
            // text begin together.
            turn.gesture = event.gesture && event.gesture !== 'auto' ? event.gesture : null;
            turn.sawTags = true;
            turn.patch({ status: 'streaming', emotion, attitude });
            break;
          }
          case 'text': {
            const chunk = event.text ?? '';
            turn.reply += chunk;
            if (turn.state().status === 'pending') turn.patch({ status: 'streaming' });
            await this.#speakChunk(turn, chunk);
            break;
          }
          case 'dialogue_end':
            // Only a head start on `done`: more dialogue may follow it.
            if (turn.speech === 'active') this.#closeInput(turn);
            else if (turn.speech === 'off') this.#endSpeech(turn);
            break;
          case 'state': {
            if (!event.stateJson) break;
            const tags = await this.#backend.applyState(event.stateJson).catch(() => [] as string[]);
            if (tags.includes('quest')) turn.questReported = true;
            if (tags.length) turn.patch({ rewards: [...turn.state().rewards, ...tags] });
            break;
          }
          default:
            break;
        }
      }
    } catch (error) {
      // A throwing handler must not strand the turn as busy: end it as an error.
      turn.events.close('error', String(error));
    } finally {
      stop();
    }
    await this.#record(turn, turn.events.ended ?? { kind: 'cancelled', error: '' });
  }

  /** Hands one streamed chunk to the voice, or to the reader when no voice will cover it. */
  async #speakChunk(turn: Turn, chunk: string): Promise<void> {
    if (turn.aborted) return;
    if (turn.inputClosed && chunk.trim()) turn.unspoken = true;
    if (turn.speech === 'idle' && turn.reply.trim()) {
      // `active` before the answer: the session may end while it opens.
      turn.speech = 'active';
      const { userText, emotion } = turn.state();
      const open = await this.#backend.beginSpeech(turn.id, userText, emotion).catch(() => false);
      if (turn.aborted) {
        // The stop came before the session existed.
        if (open) this.#backend.stopSpeech();
      } else if (turn.speech === 'active') {
        if (open) this.#feedVoice(turn, turn.reply);
        else turn.speech = 'off';
      } else {
        this.#endSpeech(turn);
      }
      return;
    }
    if (turn.speech === 'active') {
      if (!turn.inputClosed) this.#feedVoice(turn, chunk);
      if (turn.skipped) this.#revealTo(turn, turn.reply.length);
    } else if (turn.speech === 'ended') {
      this.#endSpeech(turn);
    }
  }

  #feedVoice(turn: Turn, text: string): void {
    turn.voiced += text.length;
    this.#backend.pushSpeechText(turn.id, text);
  }

  /** Tells the voice that the reply is complete. */
  #closeInput(turn: Turn): void {
    turn.inputClosed = true;
    this.#backend.finishSpeechText(turn.id);
  }

  /** Applies one event of the turn's speech session. */
  #onSpeech(turn: Turn, event: JsSpeechEvent): void {
    if (event.turnId !== turn.id || turn.speech !== 'active') return;
    switch (event.kind) {
      case 'beat_started': {
        const text = event.text ?? '';
        const first = !turn.started;
        if (first) this.#start(turn);
        turn.beatEnd += text.length;
        if (event.durationMs > 0) {
          // Text must not lag behind the voice. (A beat with nothing to say
          // comes while the one before it still speaks: it only appends.)
          if (!first) this.typewriter.flush();
          if (turn.sawTags && turn.gesture !== null) {
            this.#scheduleGestureRelease(event.durationMs + this.#gestureHoldMs);
          }
          this.typewriter.setSyncedIntervalMs(syncedIntervalMs(text, event.durationMs));
        }
        this.#revealTo(turn, turn.beatEnd);
        break;
      }
      case 'speech_error':
        this.#onFailure?.('voice', event.error ?? 'voice-failed');
        this.#endSpeech(turn);
        break;
      case 'speech_done':
        // Otherwise something else stopped the voice.
        turn.covered = turn.inputClosed && turn.beatEnd >= turn.voiced;
        this.#endSpeech(turn);
        break;
      default:
        break;
    }
  }

  /** The reply's first moment: the avatar takes its tags and the text may show. */
  #start(turn: Turn): void {
    if (turn.started) return;
    if (turn.sawTags) {
      const { emotion, attitude } = turn.state();
      this.#lastEmotion = emotion;
      this.#lastAttitude = attitude;
      this.#stage.set({ emotion, attitude });
      // Every reply takes over the gesture: without one, even a studio pick is reset.
      this.#stage.setGesture?.(turn.gesture);
      if (turn.gesture !== null) this.#scheduleGestureRelease(this.#gestureHoldMs);
    } else {
      this.#stage.setGesture?.(null);
    }
    turn.markStarted();
  }

  /** No more beats will come: shows what the voice did not cover, at the player's text speed. */
  #endSpeech(turn: Turn): void {
    turn.closeSpeech();
    this.#start(turn);
    const rest = turn.reply.slice(turn.revealed);
    if (rest) {
      // A late remainder must not make the last beat's text run ahead of its voice.
      if (!turn.covered || (rest.trim() && !this.typewriter.typing))
        this.typewriter.setSyncedIntervalMs(undefined);
      this.#revealTo(turn, turn.reply.length);
    }
    this.#settleIfRevealed();
  }

  /** Hands the reply up to `end` to the typewriter; every reveal goes through here, so no text shows twice. */
  #revealTo(turn: Turn, end: number): void {
    if (end > turn.revealed) {
      this.typewriter.push(turn.reply.slice(turn.revealed, end));
      turn.revealed = end;
    }
    if (turn.skipped || this.#away) this.typewriter.flush();
  }

  async #record(turn: Turn, end: TurnEnd): Promise<void> {
    const live = turn.state();
    const failure: TurnFailure | undefined =
      end.kind === 'done' ? undefined : end.kind === 'cancelled' ? 'cancelled' : failureOf(end.error);
    if (end.kind === 'done') {
      if (turn.speech === 'active') this.#closeInput(turn);
      else this.#endSpeech(turn);
      // Busy until the voice starts, so the view keeps its thinking indicator.
      turn.awaitingVoice = true;
      await turn.start;
      turn.awaitingVoice = false;
      turn.patch({ status: 'done' });
    } else {
      turn.closeSpeech();
      turn.patch({ status: end.kind, failure, error: end.error || undefined });
      this.#revealTo(turn, turn.reply.length);
      this.typewriter.flush();
      this.#backend.stopSpeech();
      this.#stage.setGesture?.(null);
      if (end.kind === 'error') this.#onFailure?.(failure ?? 'network', end.error);
    }
    const record: JsTurnRecord = {
      turnId: turn.unspoken ? '' : turn.id,
      userText: live.userText,
      replyText: turn.reply,
      emotion: live.emotion,
      attitude: live.attitude,
      completed: end.kind === 'done',
      questReported: turn.questReported,
    };
    try {
      const ids = await this.#backend.finishTurn(record);
      batch(() => {
        if (ids.replyId) {
          if (live.thinking) {
            this.#thinkingById.update((map) => ({ ...map, [ids.replyId]: live.thinking }));
          }
          if (live.rewards.length) {
            this.#rewardsById.update((map) => ({ ...map, [ids.replyId]: live.rewards }));
          }
        }
        turn.patch({ recorded: ids });
      });
    } catch (persistError) {
      this.#onFailure?.('network', String(persistError));
    }
    this.#settleIfRevealed();
  }

  /** A finished turn whose beats all started and whose text is fully shown hands over to the history list. */
  #settleIfRevealed(): void {
    const turn = this.#turn();
    if (turn?.speech !== 'ended' || this.typewriter.typing) return;
    const live = turn.state();
    if (live.status === 'done' && live.recorded) this.#settle();
  }

  #clearGestureTimer(): void {
    if (this.#gestureTimer !== null) {
      clearTimeout(this.#gestureTimer);
      this.#gestureTimer = null;
    }
  }

  #scheduleGestureRelease(delayMs: number): void {
    this.#clearGestureTimer();
    this.#gestureTimer = setTimeout(() => {
      this.#gestureTimer = null;
      this.#stage.clearLlmGesture?.();
    }, delayMs);
  }

  /**
   * Drops a finished live turn: a completed one once history holds it, a
   * failed one (which keeps its error row) when the next message is sent.
   */
  #settle(): void {
    const turn = this.#turn();
    if (!turn || turn.busy) return;
    turn.closeSpeech();
    batch(() => {
      this.typewriter.reset();
      this.#turn.set(null);
    });
  }
}

let shared: TalkLoop | undefined;

/** The app's talk loop (survives view switches; a turn keeps streaming in the background). */
export function talkLoop(): TalkLoop {
  shared ??= new TalkLoop();
  return shared;
}
