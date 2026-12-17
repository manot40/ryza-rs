// The concurrent talk loop: one chat turn at a time, driven by `RyzaAi` stream
// events. Ported from `legacy/src/lib/talk-loop.svelte.ts`
// (`TalkLoopController.say`), modernized:
// - Rust prepares the turn (`RyzaTalk.beginTurn`: prompt, history, provider
//   secrets) and owns every store; TSX never patches state JSON.
// - Line-1 tags reach the avatar the moment they stream (`tags`), not after
//   the whole reply arrives.
// - Each `sentence` starts TTS + Voice-bus playback in Rust immediately while
//   the typewriter reveals the text, so audio and text run concurrently.
// - `<state>` deltas apply in Rust as they stream (`RyzaTalk.applyState`); the
//   Rust signals republish and the UI follows.
//
// The loop holds only ephemeral, per-session UI data (the in-flight turn,
// reasoning text and reward tags keyed by history id). Every Rust call goes
// through a `TalkBackend`, so tests feed scripted `JsStreamEvent`s.
import { batch, cleanup, signal, type Accessor } from "nsh";
import { RyzaAi, RyzaTalk, type JsStreamEvent, type JsTurnIds, type JsTurnRecord } from "core";
import { stage, type StageUiState } from "../state/stage-handle";
import { TypewriterBuffer, type TypewriterOptions } from "./typewriter";

/** The Rust operations one turn uses (the real modules in the app, fakes in tests). */
export interface TalkBackend {
  onStream(cb: (event: JsStreamEvent) => void): Promise<() => void>;
  beginTurn(turnId: string, userText: string, emotion: string, attitude: string): Promise<boolean>;
  abortTurn(turnId: string): Promise<boolean>;
  applyState(stateJson: string): Promise<string[]>;
  finishTurn(record: JsTurnRecord): Promise<JsTurnIds>;
  speakSentence(turnId: string, index: number, text: string, emotion: string): Promise<boolean>;
  stopSpeech(): void;
}

/** The decoupled `RyzaAi` / `RyzaTalk` ops. */
export const rustTalkBackend: TalkBackend = {
  onStream: (cb) => RyzaAi.onStream(cb),
  beginTurn: (turnId, userText, emotion, attitude) =>
    RyzaTalk.beginTurn(turnId, userText, emotion, attitude),
  abortTurn: (turnId) => RyzaAi.abortTurn(turnId),
  applyState: (stateJson) => RyzaTalk.applyState(stateJson),
  finishTurn: (record) => RyzaTalk.finishTurn(record),
  speakSentence: (turnId, index, text, emotion) => RyzaTalk.speakSentence(turnId, index, text, emotion),
  stopSpeech: () => RyzaTalk.stopSpeech(),
};

/** Where Line-1 tags go (the shared avatar stage in the app). */
export interface StageSink {
  set(patch: Partial<Pick<StageUiState, "emotion" | "attitude">>): void;
  /** Current avatar tags (the shared stage exposes `state()`). */
  state?: () => Pick<StageUiState, "emotion" | "attitude">;
}

export type TurnStatus = "pending" | "streaming" | "done" | "error" | "cancelled";

/** Why a turn failed, for the view's message: Rust's codes plus transport failures. */
export type TurnFailure = "no-key" | "no-stamina" | "network" | "cancelled";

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
  /** A turn could not start or failed (the view toasts and routes). */
  onFailure?: (failure: TurnFailure, message: string) => void;
}

let turnCounter = 0;
const defaultTurnId = () => `t${Date.now().toString(36)}-${(turnCounter += 1)}`;

/** Maps a Rust rejection or `error` event to a failure kind. */
export function failureOf(message: string): TurnFailure {
  if (message.includes("no-key")) return "no-key";
  if (message.includes("no-stamina")) return "no-stamina";
  return "network";
}

interface TurnRun {
  id: string;
  reply: string;
  thinking: string;
  questReported: boolean;
  rewards: string[];
  pendingState: Promise<unknown>[];
}

export class TalkLoop {
  readonly typewriter: TypewriterBuffer;
  readonly #live = signal<LiveTurn | null>(null);
  /** Reasoning text by assistant history id (ephemeral: this session only). */
  readonly #thinkingById = signal<Record<string, string>>({});
  /** Reward tags by assistant history id (ephemeral: this session only). */
  readonly #rewardsById = signal<Record<string, string[]>>({});
  #backend: TalkBackend;
  readonly #stage: StageSink;
  readonly #nextTurnId: () => string;
  #onFailure: ((failure: TurnFailure, message: string) => void) | undefined;
  #run: TurnRun | null = null;
  #finalizeTask: Promise<void> | null = null;
  #lastEmotion = "neutral";
  #lastAttitude = "";
  #subscribers = 0;

  constructor(options: TalkLoopOptions = {}) {
    this.#backend = options.backend ?? rustTalkBackend;
    this.#stage = options.stage ?? stage;
    this.#nextTurnId = options.nextTurnId ?? defaultTurnId;
    this.#onFailure = options.onFailure;
    this.typewriter = new TypewriterBuffer({ ...options.typewriter, onIdle: () => this.#settleIfRevealed() });
  }

  /** The in-flight or last unsettled turn (reactive). */
  get live(): Accessor<LiveTurn | null> {
    return this.#live;
  }

  /** A turn is starting or streaming (reactive). */
  readonly busy: Accessor<boolean> = () => {
    const status = this.#live()?.status;
    return status === "pending" || status === "streaming";
  };

  /** Reasoning of a finished reply by its history id (reactive). */
  thinkingFor(entryId: string): string {
    return this.#thinkingById()[entryId] ?? "";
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
    handler: ((failure: TurnFailure, message: string) => void) | undefined,
  ): ((failure: TurnFailure, message: string) => void) | undefined {
    const previous = this.#onFailure;
    this.#onFailure = handler;
    return previous;
  }

  /** Current avatar tags for the next prompt. */
  #screen(): { emotion: string; attitude: string } {
    const current = this.#stage.state?.();
    if (current) return { emotion: current.emotion || "neutral", attitude: current.attitude };
    return { emotion: this.#lastEmotion, attitude: this.#lastAttitude };
  }

  /**
   * Subscribes to the stream for the calling component's lifetime: the
   * returned `Stop` runs on unmount, and an in-flight turn is aborted then
   * (nothing else would receive its terminal event).
   */
  attach(): void {
    let stop: (() => void) | undefined;
    let detached = false;
    this.#subscribers += 1;
    void this.#backend
      .onStream((event) => this.handle(event))
      .then((dispose) => {
        if (detached) dispose();
        else stop = dispose;
      })
      .catch(() => undefined);
    cleanup(() => {
      detached = true;
      this.#subscribers -= 1;
      stop?.();
      if (this.#subscribers > 0) return;
      if (this.busy()) void this.#abortDetached();
      // Nothing will tick for an unmounted view: show the rest at once.
      this.typewriter.flush();
      this.#settleIfRevealed();
    });
  }

  /**
   * Ends an in-flight turn after the last view unmounts: the stream
   * subscription is gone, so no `cancelled` event can arrive to finalize it.
   */
  async #abortDetached(): Promise<void> {
    const turn = this.#live();
    if (!turn || !this.busy()) return;
    this.#backend.stopSpeech();
    await this.#backend.abortTurn(turn.id).catch(() => false);
    if (this.busy()) await this.#finalize(turn.id, "cancelled");
  }

  /** Sends `text` as the player's next message. Ignored while a turn is in flight. */
  async send(text: string): Promise<void> {
    const userText = text.trim();
    if (!userText || this.busy()) return;
    // A finished turn may still be recording (`applyState`/`finishTurn`);
    // let it settle before replacing the live turn.
    if (this.#finalizeTask) await this.#finalizeTask;
    if (this.busy()) return;
    const id = this.#nextTurnId();
    this.#settle();
    this.#backend.stopSpeech();
    const run: TurnRun = {
      id,
      reply: "",
      thinking: "",
      questReported: false,
      rewards: [],
      pendingState: [],
    };
    this.#run = run;
    this.typewriter.reset();
    this.#live.set({
      id,
      userText,
      thinking: "",
      emotion: "",
      attitude: "",
      rewards: [],
      status: "pending",
      recorded: null,
    });
    const { emotion, attitude } = this.#screen();
    try {
      const started = await this.#backend.beginTurn(id, userText, emotion, attitude);
      // `false` means Rust already broadcast an `error` event for this turn.
      if (started) this.#patch(id, (turn) => (turn.status === "pending" ? { ...turn, status: "streaming" } : turn));
    } catch (error) {
      const message = String(error);
      // Rejected before anything streamed: nothing to record in history.
      this.#patch(id, (turn) => ({ ...turn, status: "error", failure: failureOf(message), error: message }));
      this.#onFailure?.(failureOf(message), message);
    }
  }

  /** Aborts the in-flight turn; its `cancelled` event finalizes it. */
  async abort(): Promise<void> {
    const turn = this.#live();
    if (!turn || !this.busy()) return;
    this.#backend.stopSpeech();
    const cancelled = await this.#backend.abortTurn(turn.id).catch(() => false);
    // Nothing in flight in Rust (already finished, or never started):
    // finalize here so the view never waits for an event that won't come.
    if (!cancelled && this.busy()) await this.#finalize(turn.id, "cancelled");
  }

  /** Reveals the current reply at once (a tap on the bubble). */
  skipTypewriter(): void {
    this.typewriter.flush();
    this.#settleIfRevealed();
  }

  /** Applies one stream event (the `onStream` callback; tests call it directly). */
  handle(event: JsStreamEvent): void {
    const turn = this.#live();
    if (!turn || event.turnId !== turn.id) return;
    if (turn.status !== "pending" && turn.status !== "streaming") return;
    const run = this.#run?.id === turn.id ? this.#run : null;
    if (!run) return;
    switch (event.kind) {
      case "thinking": {
        const chunk = event.text ?? "";
        run.thinking += chunk;
        this.#patch(turn.id, (live) => ({ ...live, status: "streaming", thinking: run.thinking }));
        break;
      }
      case "tags": {
        const emotion = event.emotion ?? "";
        const attitude = event.attitude ?? "";
        this.#lastEmotion = emotion || "neutral";
        this.#lastAttitude = attitude;
        this.#stage.set({ emotion: emotion || "neutral", attitude });
        this.#patch(turn.id, (live) => ({ ...live, status: "streaming", emotion, attitude }));
        break;
      }
      case "text": {
        const chunk = event.text ?? "";
        run.reply += chunk;
        this.typewriter.push(chunk);
        if (turn.status === "pending") this.#patch(turn.id, (live) => ({ ...live, status: "streaming" }));
        break;
      }
      case "sentence":
        void this.#backend
          .speakSentence(turn.id, event.sentenceIndex ?? 0, event.text ?? "", event.emotion ?? turn.emotion)
          .catch(() => false);
        break;
      case "state":
        if (event.stateJson) this.#applyState(run, event.stateJson);
        break;
      case "done":
        void this.#finalize(turn.id, "done");
        break;
      case "error":
        void this.#finalize(turn.id, "error", event.error ?? "");
        break;
      case "cancelled":
        void this.#finalize(turn.id, "cancelled", event.error ?? "");
        break;
      default:
        break;
    }
  }

  #applyState(run: TurnRun, stateJson: string): void {
    const applied = this.#backend
      .applyState(stateJson)
      .then((tags) => {
        // Drop a stale delta if this turn's run has already been replaced.
        if (this.#run?.id !== run.id) return;
        if (tags.includes("quest")) run.questReported = true;
        if (tags.length) {
          run.rewards.push(...tags);
          this.#patch(run.id, (live) => ({ ...live, rewards: [...run.rewards] }));
        }
      })
      .catch(() => undefined);
    run.pendingState.push(applied);
  }

  #finalize(turnId: string, status: "done" | "error" | "cancelled", error = ""): Promise<void> {
    if (this.#finalizeTask) return this.#finalizeTask;
    const task = this.#finalizeTurn(turnId, status, error);
    this.#finalizeTask = task;
    void task.then(
      () => {
        if (this.#finalizeTask === task) this.#finalizeTask = null;
      },
      () => {
        if (this.#finalizeTask === task) this.#finalizeTask = null;
      },
    );
    return task;
  }

  async #finalizeTurn(turnId: string, status: "done" | "error" | "cancelled", error = ""): Promise<void> {
    const turn = this.#live();
    if (!turn || turn.id !== turnId || !(turn.status === "pending" || turn.status === "streaming")) return;
    const run = this.#run?.id === turnId ? this.#run : null;
    const failure: TurnFailure | undefined =
      status === "done" ? undefined : status === "cancelled" ? "cancelled" : failureOf(error);
    this.#patch(turnId, (live) => ({ ...live, status, failure, error: error || undefined }));
    if (status !== "done") {
      this.typewriter.flush();
      this.#backend.stopSpeech();
      if (status === "error") this.#onFailure?.(failure ?? "network", error);
    }
    // Rewards and quest reporting land on the reply's history id, so wait for
    // this turn's in-flight deltas only (snapshotted at finalize).
    const pending = run ? [...run.pendingState] : [];
    await Promise.all(pending);
    const record: JsTurnRecord = {
      userText: turn.userText,
      replyText: run?.reply ?? "",
      emotion: turn.emotion,
      attitude: turn.attitude,
      completed: status === "done",
      questReported: run?.questReported ?? false,
    };
    try {
      const ids = await this.#backend.finishTurn(record);
      const thinking = run?.thinking ?? turn.thinking;
      const rewards = run?.rewards ?? turn.rewards;
      batch(() => {
        if (ids.replyId) {
          if (thinking) this.#thinkingById.update((map) => ({ ...map, [ids.replyId]: thinking }));
          if (rewards.length) this.#rewardsById.update((map) => ({ ...map, [ids.replyId]: rewards }));
        }
        this.#patch(turnId, (live) => ({ ...live, recorded: ids }));
      });
    } catch (persistError) {
      this.#onFailure?.("network", String(persistError));
    }
    if (this.#run === run) this.#run = null;
    this.#settleIfRevealed();
  }

  /** A finished turn whose text is fully shown hands over to the history list. */
  #settleIfRevealed(): void {
    const turn = this.#live();
    if (turn?.status === "done" && turn.recorded && !this.typewriter.typing) this.#settle();
  }

  /**
   * Drops a finished live turn: a completed one once history holds it, a
   * failed one (which keeps its error row) when the next message is sent.
   */
  #settle(): void {
    const turn = this.#live();
    if (!turn || turn.status === "pending" || turn.status === "streaming") return;
    batch(() => {
      this.typewriter.reset();
      this.#run = null;
      this.#live.set(null);
    });
  }

  #patch(turnId: string, change: (turn: LiveTurn) => LiveTurn): void {
    this.#live.update((turn) => (turn && turn.id === turnId ? change(turn) : turn));
  }
}

let shared: TalkLoop | undefined;

/** The app's talk loop (survives view switches; its stream subscription follows `TalkView`). */
export function talkLoop(): TalkLoop {
  shared ??= new TalkLoop();
  return shared;
}
