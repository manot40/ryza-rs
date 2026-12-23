// Streaming typewriter: text arrives in chunks (`push`) faster or slower than
// it should appear, and `shown` reveals it at a steady pace. Ported from
// `legacy/src/lib/typewriter.ts` (`TypewriterController`), but fed
// incrementally while the reply streams instead of started once with the
// whole reply, so reveal and TTS playback run concurrently.
import { signal, type Accessor } from 'nsh';

/** Timer source; tests inject a manual clock to step the reveal deterministically. */
export interface TypewriterClock {
  setInterval(handler: () => void, ms: number): number;
  clearInterval(id: number): void;
}

const SYSTEM_CLOCK: TypewriterClock = {
  setInterval: (handler, ms) => setInterval(handler, ms),
  clearInterval: (id) => clearInterval(id),
};

/** Default milliseconds per revealed character (legacy `×1`). */
export const DEFAULT_TYPE_MS = 28;

export interface TypewriterOptions {
  /** Milliseconds per character (`app.textSpeed`); clamped to at least 1. */
  intervalMs?: number;
  clock?: TypewriterClock;
  /** The reveal caught up with everything pushed. */
  onIdle?: () => void;
}

/** Reveals pushed text one code point per tick into a reactive `shown`. */
export class TypewriterBuffer {
  readonly #target = signal('');
  readonly #shown = signal('');
  /** Code points of the target, so a reveal never splits an emoji or surrogate pair. */
  #chars: string[] = [];
  #index = 0;
  #timer: number | undefined;
  /** The player's text speed. */
  #baseIntervalMs: number;
  /** The pace of the voice being played, which wins over the text speed. */
  #syncedIntervalMs: number | undefined;
  /** The pace the running timer was started with. */
  #intervalMs: number;
  readonly #clock: TypewriterClock;
  readonly #onIdle: (() => void) | undefined;

  constructor(options: TypewriterOptions = {}) {
    this.#baseIntervalMs = Math.max(1, options.intervalMs ?? DEFAULT_TYPE_MS);
    this.#intervalMs = this.#baseIntervalMs;
    this.#clock = options.clock ?? SYSTEM_CLOCK;
    this.#onIdle = options.onIdle;
  }

  /** The text revealed so far (reactive). */
  get shown(): Accessor<string> {
    return this.#shown;
  }

  /** Everything pushed so far (reactive). */
  get target(): Accessor<string> {
    return this.#target;
  }

  /** Characters are still waiting to be revealed. */
  get typing(): boolean {
    return this.#index < this.#chars.length;
  }

  /** Changes the text speed; applies from the next tick unless a synced pace is set. */
  setIntervalMs(ms: number): void {
    this.#baseIntervalMs = Math.max(1, ms);
    this.#applyPace();
  }

  /** Follows the voice at `ms` per character, or returns to the text speed (`undefined`). */
  setSyncedIntervalMs(ms: number | undefined): void {
    this.#syncedIntervalMs = ms === undefined ? undefined : Math.max(1, ms);
    this.#applyPace();
  }

  #applyPace(): void {
    const next = this.#syncedIntervalMs ?? this.#baseIntervalMs;
    // Restarting an unchanged timer on every streamed chunk would stall it.
    if (next === this.#intervalMs) return;
    this.#intervalMs = next;
    if (this.#timer !== undefined) {
      this.#stopTimer();
      this.#startTimer();
    }
  }

  /** Appends a streamed chunk and keeps revealing. */
  push(chunk: string): void {
    if (!chunk) return;
    this.#chars.push(...Array.from(chunk));
    this.#target.update((text) => text + chunk);
    this.#startTimer();
  }

  /** Reveals everything pushed so far at once (a tap on the bubble, the end of a turn). */
  flush(): void {
    this.#stopTimer();
    this.#index = this.#chars.length;
    this.#shown.set(this.#target());
  }

  /** Clears the buffer for the next turn and restores the text speed. */
  reset(): void {
    this.#stopTimer();
    this.setSyncedIntervalMs(undefined);
    this.#chars = [];
    this.#index = 0;
    this.#target.set('');
    this.#shown.set('');
  }

  #tick = (): void => {
    if (this.#index < this.#chars.length) {
      const next = this.#chars[this.#index] ?? '';
      this.#index += 1;
      this.#shown.update((text) => text + next);
    }
    if (this.#index >= this.#chars.length) {
      this.#stopTimer();
      this.#onIdle?.();
    }
  };

  #startTimer(): void {
    if (this.#timer !== undefined) return;
    this.#timer = this.#clock.setInterval(this.#tick, this.#intervalMs);
  }

  #stopTimer(): void {
    if (this.#timer === undefined) return;
    this.#clock.clearInterval(this.#timer);
    this.#timer = undefined;
  }
}
