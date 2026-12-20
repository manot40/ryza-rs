// Triggers for the full-screen FX canvases (`ConfettiCanvas`, `FireCanvas`).
// UI-only state: a burst is an event (a counter the canvas watches), the
// hearth fire is a level. Neither is persisted.
import { signal, type Accessor } from 'nsh';

const bursts = signal(0);
let lastBurstAt = -Infinity;
/** A burst this recent still plays on a canvas that mounts after it (the FX move to the topmost layer as an overlay opens). */
const FRESH_BURST_MS = 400;
/** How many confetti bursts were requested so far; the canvas starts one per increment (reactive). */
export const confettiBursts: Accessor<number> = bursts;
/** Requests one confetti burst. */
export function triggerConfetti(): void {
  lastBurstAt = Date.now();
  bursts.update((count) => count + 1);
}
/** Whether the latest burst was requested just now (a canvas mounting now should still play it). */
export function burstIsFresh(): boolean {
  return Date.now() - lastBurstAt < FRESH_BURST_MS;
}

const fire = signal(false);
/** Whether the hearth embers rise (reactive). */
export const fireActive: Accessor<boolean> = fire;
/** Turns the rising embers on or off. */
export function setFireActive(on: boolean): void {
  fire.set(on);
}
