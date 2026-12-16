// The shared avatar-stage handle: `<AvatarStage/>` is mounted once by
// `AppShell`; views (Task 4.2's `TalkLoop`) drive it through these signals and
// commands, so switching views never remounts the Spine stage.
import { signal } from "nsh";
import type { AvatarStageHandle } from "../components/AvatarStage";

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
  emotion: "neutral",
  attitude: "",
  poseType: undefined,
  hidden: false,
  interactive: true,
};

const state = signal<StageUiState>(DEFAULT_STAGE_UI);
const handle = signal<AvatarStageHandle | undefined>(undefined);

/** How many times `<AvatarStage/>` has been created: it must stay 1 for the app's lifetime. */
export const stageMounts = signal(0);

export const stage = {
  /** Current stage inputs (reactive). */
  state,
  /** Merges `patch` into the stage inputs; unchanged values reload nothing. */
  set(patch: Partial<StageUiState>): void {
    state.update((current) => ({ ...current, ...patch }));
  },
  /** Back to the neutral, visible, interactive defaults. */
  reset(): void {
    state.set(DEFAULT_STAGE_UI);
  },
  /** The mounted stage's imperative commands (reactive); `undefined` before it mounts. */
  handle,
  /** Called by `AppShell` with the stage's command handle. */
  attach(next: AvatarStageHandle | undefined): void {
    handle.set(next);
  },
};
