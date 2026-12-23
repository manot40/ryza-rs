// The shared avatar-stage handle: `<AvatarStage/>` is mounted once by
// `AppShell`; views (Task 4.2's `TalkLoop`) drive it through these signals and
// commands, so switching views never remounts the Spine stage.
import { signal, untracked } from 'nsh';
import type { AvatarStageHandle } from '../components/AvatarStage';
import { shell } from './game-loop';

/** Curated additive arm/sway `MotionGroups` ids for the standing rig (`_99`). */
export const STANDING_GESTURE_IDS: Readonly<Record<string, string>> = {
  behind_back: 'grp_fg_004',
  hips: 'grp_fg_001',
  crossed: 'grp_fg_002',
  wave: 'grp_fg_003',
  cheek: 'grp_fg_g_009',
  whisper: 'grp_fg_g_008',
  cat_paw: 'grp_fg_g_006',
  sway: 'grp_eh_11',
  bounce: 'grp_eh_21',
};

/** Curated additive arm/sway `MotionGroups` ids for the sitting rigs (`_01`). */
export const SITTING_GESTURE_IDS: Readonly<Record<string, string>> = {
  crossed: 'grp_b_05',
  hips: 'grp_b_03',
  chest: 'grp_b_07',
  clasped: 'grp_b_02',
  stretch: 'grp_b_12',
  double_peace: 'grp_fg_016',
  whisper: 'grp_fg_018',
  shush: 'grp_fg_020',
  point: 'grp_fg_021',
  clap: 'grp_fg_024',
  sway: 'grp_eh_10',
  bounce: 'grp_eh_30',
};

/** Whether the active rig uses the standing (`_99`) animation set. */
export function isStandingRig(skin: string, stageSkin: string, posture: string): boolean {
  const loaded = stageSkin || skin;
  if (loaded.endsWith('_99')) return true;
  if (loaded.endsWith('_01')) return false;
  return posture === 'posture_standing';
}

/** Resolves a semantic gesture name (from LLM Line-1 tags) to a rig `MotionGroups` id. */
export function resolveGestureId(name: string | null | undefined, standing: boolean): string | null {
  if (!name || name === 'auto') return null;
  const table = standing ? STANDING_GESTURE_IDS : SITTING_GESTURE_IDS;
  return table[name] ?? null;
}

/** Ephemeral stage inputs that are not persisted state (the LLM sets them per turn). */
export interface StageUiState {
  emotion: string;
  attitude: string;
  /** Forced idle pose (`posetype_*`), `undefined` for the skin's default. */
  poseType: string | undefined;
  /** Hide the character (the "Toggle Character" quick action). */
  hidden: boolean;
  /** Pointer input reaches the stage. */
  interactive: boolean;
}

const DEFAULT_STAGE_UI: StageUiState = {
  emotion: 'neutral',
  attitude: '',
  poseType: undefined,
  hidden: false,
  interactive: true,
};

const state = signal<StageUiState>(DEFAULT_STAGE_UI);
const handle = signal<AvatarStageHandle | undefined>(undefined);
/** Active pinned additive gesture (`grp_*` id), or `null` when automatic. */
const gesture = signal<string | null>(null);
/** Monotonic token so a delayed LLM auto-release never clears a newer manual Studio pick. */
let gestureVersion = 0;
let llmGestureVersion = -1;

/** How many times `<AvatarStage/>` has been created: it must stay 1 for the app's lifetime. */
export const stageMounts = signal(0);

export const stage = {
  /** Current stage inputs (reactive). */
  state,
  /** Active pinned additive gesture id (`null` = automatic). */
  gesture,
  /** Merges `patch` into the stage inputs; unchanged values reload nothing. */
  set(patch: Partial<StageUiState>): void {
    state.update((current) => ({ ...current, ...patch }));
  },
  /** Pins a raw `MotionGroups` id (Studio dock) or `null` for automatic gestures. */
  setGestureId(groupId: string | null): void {
    gestureVersion += 1;
    gesture.set(groupId);
    handle()?.setGesture(groupId);
  },
  /** Applies an LLM-chosen semantic gesture name (overrides any manual Studio pin). */
  setGesture(name: string | null): void {
    const snap = untracked(shell);
    const groupId = resolveGestureId(name, isStandingRig(snap.skin, snap.stageSkin, snap.posture));
    // Clearing an unpinned stage would still reroll its arm poses.
    if (groupId === null && untracked(gesture) === null) return;
    gestureVersion += 1;
    llmGestureVersion = gestureVersion;
    gesture.set(groupId);
    handle()?.setGesture(groupId);
  },
  /** Releases an LLM-set gesture only if no newer manual Studio pick replaced it. */
  clearLlmGesture(): void {
    if (gestureVersion !== llmGestureVersion || untracked(gesture) === null) return;
    gestureVersion += 1;
    gesture.set(null);
    handle()?.setGesture(null);
  },
  /** Back to the neutral, visible, interactive defaults. */
  reset(): void {
    state.set(DEFAULT_STAGE_UI);
    gestureVersion += 1;
    llmGestureVersion = -1;
    gesture.set(null);
  },
  /** The mounted stage's imperative commands (reactive); `undefined` before it mounts. */
  handle,
  /** Called by `AppShell` with the stage's command handle. */
  attach(next: AvatarStageHandle | undefined): void {
    handle.set(next);
  },
};
