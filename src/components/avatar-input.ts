// Pure input decisions for `AvatarStage`: wheel accumulation and hold-to-hover.
// Kept dependency-free so `nsh test` can cover them without a GPU stage.

/** A wheel/touchpad scroll delta (`"lines"`: wheel notches, `"points"`: touchpad). */
export interface WheelDelta {
  y: number;
  deltaMode: 'points' | 'lines';
}

/** Touchpad points per wheel notch. */
export const WHEEL_POINTS_PER_NOTCH = 40;

/** Minimum hold duration (ms) before lifting releases gaze instead of poking. */
export const HOLD_TO_HOVER_MS = 250;

/** Folds one wheel event into `pending` points; returns the notch sign to send (`-1`/`0`/`1`). */
export function accumulateWheel(
  pending: number,
  event: WheelDelta
): { pending: number; notches: -1 | 0 | 1 } {
  const points = event.deltaMode === 'lines' ? event.y * WHEEL_POINTS_PER_NOTCH : event.y;
  const reversing = pending !== 0 && points !== 0 && Math.sign(points) !== Math.sign(pending);
  const total = reversing ? points : pending + points;
  if (Math.abs(total) < WHEEL_POINTS_PER_NOTCH) return { pending: total, notches: 0 };
  return { pending: 0, notches: total > 0 ? 1 : -1 };
}

/** Whether a press held from `startedAt` to `endedAt` lifts as a hover, not a poke. */
export function heldToHover(startedAt: number | null, endedAt: number): boolean {
  return startedAt !== null && endedAt - startedAt >= HOLD_TO_HOVER_MS;
}
