// Ephemeral toast queue (UI-only state: nothing here is persisted). The
// lifecycle (enter, auto-hide, exit) is `nsh/base`'s `ToastManager`; `ToastHost`
// renders `toastQueue()` in a `ToastStack`.
import { RyzaCore } from 'core';
import { signal, type Accessor } from 'nsh';
import { ToastManager, type ToastEntry } from 'nsh/base';

export interface ToastValue {
  message: string;
  isError: boolean;
}

const ERROR_MS = 4200;
const INFO_MS = 2400;
const TICK_MS = 100;
const MAX_TOAST_CHARS = 140;

function formatToastMessage(message: string, isError: boolean): string {
  if (!isError) return message;
  const compact = message.replace(/\s+/g, ' ').trim();
  if (compact.length <= MAX_TOAST_CHARS) return compact;
  return `${compact.slice(0, MAX_TOAST_CHARS - 1)}…`;
}

const manager = new ToastManager();
const entries = signal<ToastEntry[]>([]);
const paused = signal(false);
let ticker: ReturnType<typeof setInterval> | undefined;
let nextId = 1;

/** The mounted toasts, oldest first, with their lifecycle `status` (reactive). */
export const toastQueue: Accessor<ToastEntry[]> = entries;

/** What an entry shows. */
export function toastValue(entry: ToastEntry): ToastValue {
  const value = entry.value;
  if (typeof value === 'object' && value !== null && 'message' in value && 'isError' in value) {
    return { message: String(value.message), isError: value.isError === true };
  }
  return { message: '', isError: false };
}

function sync(): void {
  entries.set(manager.entries());
  if (manager.isEmpty() && ticker !== undefined) {
    clearInterval(ticker);
    ticker = undefined;
  }
}

function startTicker(): void {
  if (ticker !== undefined) return;
  ticker = setInterval(() => {
    if (manager.advance(paused()).changed) sync();
  }, TICK_MS);
}

export const toast = {
  /** Shows `message`; it hides itself after a few seconds. Returns its id. */
  show(message: string, isError = false, detail?: unknown): string {
    if (isError) {
      if (detail !== undefined) {
        console.error('[ryza]', message, detail);
      } else {
        console.error('[ryza]', message);
      }
    }
    const id = `toast-${nextId++}`;
    const display = formatToastMessage(message, isError);
    manager.push(id, { message: display, isError } satisfies ToastValue, {
      timeout: isError ? ERROR_MS : INFO_MS,
    });
    // Announce once from the event handler rather than `<Toast accessibilityLabel>`,
    // which triggers a component-body signal write inside `nsh-base 0.10.1` (`toast/root.rs::announce_once`).
    RyzaCore.announce(display);
    sync();
    startTicker();
    return id;
  },
  /** Shows a lean error toast while logging the full error detail to the dev console. */
  error(message: string, detail?: unknown): string {
    return toast.show(message, true, detail);
  },
  /** Starts toast `id`'s exit (a no-op when it is gone). */
  dismiss(id: string): void {
    if (manager.dismiss(id)) sync();
  },
  /** Starts the exit of the newest toast still showing (a no-op when none is). */
  dismissNewest(): void {
    const mounted = manager.entries();
    for (let index = mounted.length - 1; index >= 0; index--) {
      const entry = mounted[index];
      if (entry && manager.dismiss(entry.id)) {
        sync();
        return;
      }
    }
  },
  /** Starts every toast's exit. */
  clear(): void {
    if (manager.dismissAll().length > 0) sync();
  },
  /** Holds auto-hide while the user hovers or touches the stack. */
  setPaused(value: boolean): void {
    paused.set(value);
  },
};
