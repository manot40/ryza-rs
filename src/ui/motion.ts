// The app's motion tokens (NSH Design Guides, "Define motion tokens once"),
// tuned to the VN HUD mockup: durations, easings and the class recipes the
// `ui` controls share. Components take motion from here, never raw numbers.
import type { Easing, MotionSpec } from 'nsh';

/** Durations in ms: a hover wash, a press, moving into place, a reveal. */
export const DURATION = { instant: 120, fast: 180, base: 240, slow: 340 } as const;

/** Soft settle for presses and the HUD layers (`cubic-bezier(0.22, 1, 0.36, 1)`). */
export const EASE_SETTLE: Easing = [0.22, 1, 0.36, 1];
/** Quick-out reveal for lines, popups and panels (`cubic-bezier(0.16, 1, 0.3, 1)`). */
export const EASE_REVEAL: Easing = [0.16, 1, 0.3, 1];

/** A control's hover wash and press: colors and transform ease, then the whole control dips. */
export const PRESS =
  'transition duration-150 ease-out active:scale-95 motion-reduce:transition-none motion-reduce:active:scale-100';
/** An icon button's deeper dip. */
export const PRESS_ICON =
  'transition duration-150 ease-out active:scale-90 motion-reduce:transition-none motion-reduce:active:scale-100';
/** A field's border/background answering focus. */
export const FIELD = 'transition-colors duration-200 ease-out motion-reduce:transition-none';

/** A dialogue line arriving: rises 6 pt and fades in (the mockup's `lineReveal`). */
export const LINE_REVEAL: MotionSpec = {
  keyframes: { opacity: [0, 1], translateY: [6, 0] },
  duration: 280,
  easing: EASE_REVEAL,
};

/** A line leaving, before its replacement arrives: sinks 4 pt and fades (the counterpart of `LINE_REVEAL`). */
export const LINE_LEAVE: MotionSpec = {
  keyframes: { opacity: [1, 0], translateY: [0, -4] },
  duration: 120,
  easing: 'easeIn',
};

/** A card settling when it becomes the chosen one: a small dip back up to full size. */
export const CARD_PICK: MotionSpec = {
  keyframes: { scale: [0.94, 1] },
  duration: 320,
  easing: EASE_SETTLE,
};

/** A panel rising into place: 24 pt and a fade (the mockup's `slideInUp`). */
export const PANEL_RISE: MotionSpec = {
  keyframes: { opacity: [0, 1], translateY: [24, 0] },
  duration: 260,
  easing: EASE_REVEAL,
};
