// Rust query ops (`RyzaRpg.worldMap()`, `questBoard()`, ...) return plain
// Promises, not signals. `liveQuery` re-runs one whenever the Rust signals it
// `track`s change, keeping only the newest answer, and stops with its owner
// (the view that created it).
import { effect, signal, untracked, type Accessor } from "nsh";

export interface LiveQuery<T> {
  /** The latest answer, `fallback` until the first one arrives (reactive). */
  value: Accessor<T>;
  /** True once an answer arrived (reactive). */
  loaded: Accessor<boolean>;
  /** Asks again now (after a mutation whose signals `track` does not read). */
  refresh: () => void;
}

/** Loads `load()` now and again whenever a signal read in `track()` changes. */
export function liveQuery<T>(load: () => Promise<T>, fallback: T, track: () => unknown): LiveQuery<T> {
  const value = signal<T>(fallback);
  const loaded = signal(false);
  const tick = signal(0);
  let latest = 0;
  effect(() => {
    track();
    tick();
    const request = ++latest;
    void untracked(load)
      .then((answer) => {
        if (request !== latest) return;
        value.set(answer);
        loaded.set(true);
      })
      .catch(() => undefined);
  });
  return { value, loaded, refresh: () => tick.update((n) => n + 1) };
}

/** `RyzaRpg`/`RyzaJournal` rejection codes as localized-toast keys' tails. */
export function errorCode(error: unknown): string {
  const text = error instanceof Error ? error.message : String(error);
  return text.replace(/^Error:\s*/, "").trim();
}
