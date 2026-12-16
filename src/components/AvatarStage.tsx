// `"ryza.avatarStage"` (ext/avatar): the dual-Spine avatar stage. Mount it ONCE
// (see `AppShell`); every prop below is diffed natively, so changing one never
// reloads rigs it does not touch. Props mirror `ext/avatar/src/platform/mod.rs`
// (`StageProps::NAMES`, `StageEvent::NAMES`).
import { nativeComponent, split, type NativeComponentRef, type NativeComponentProps } from "nsh";
import { stageMounts } from "../state/stage-handle";

export type AtlasVariant = "default" | "nsfw";
export type StageTimeOfDay = "mor" | "aft" | "eve" | "ngt";
export type MaxFps = "60" | "120" | "native";

/** Props the native stage reads. Omitted props fall back to the engine's defaults. */
export interface AvatarStageNativeProps {
  /** Skin id (`crf_skn_...` or an imported `.crf` outfit id). */
  skinId?: string;
  /** Stage id (`stage_01_001_04`), mapped natively to its background scene. */
  sceneKey?: string;
  /** Costume texture variant, swapped in place without rebuilding the skeleton. */
  atlasVariant?: AtlasVariant;
  /** Expression tag (`happy`, `neutral`, ...). */
  emotion?: string;
  /** Gesture attitude tag. */
  attitude?: string;
  /** Forced idle pose type (`posetype_01_freehand`). */
  poseType?: string;
  /** Scene lighting bucket. */
  timeOfDay?: StageTimeOfDay;
  /** Rim-light post-process (default true). */
  rimEnabled?: boolean;
  /** Frame-rate cap (default `native` on desktop, `60` on Android). */
  maxFps?: MaxFps;
  /** Pointer input reaches the stage (default true). */
  interactive?: boolean;
  /** Hide the character: no avatar draw, rim, or taps. */
  hidden?: boolean;
}

/** Body zone of a tap (`BB_head`, `BB_breast`, `BB_weast`, `BB_arm_L`, `BB_arm_R`, `BB_body`). */
export interface TapZoneEvent {
  zone: string;
  x: number;
  y: number;
  /** The tap-reaction overlay that played, if any. */
  overlay: string | null;
}

/** Events the native stage emits. */
export interface AvatarStageEvents {
  /** The requested scene and skin finished loading and are drawn. */
  ready: Record<string, never>;
  /** A tap hit a body zone. */
  tapZone: TapZoneEvent;
  /** The outfit has no texture for the requested variant. */
  variantMiss: { skin: string; variant: string };
  /** Loading or a command failed. */
  error: { message: string };
}

const NativeStage = nativeComponent<AvatarStageNativeProps, AvatarStageEvents>("ryza.avatarStage", {
  props: [
    "skinId",
    "sceneKey",
    "atlasVariant",
    "emotion",
    "attitude",
    "poseType",
    "timeOfDay",
    "rimEnabled",
    "maxFps",
    "interactive",
    "hidden",
  ],
  events: ["ready", "tapZone", "variantMiss", "error"],
});

/** Imperative stage commands (`ref.command(name, args)` natively). Safe before the stage mounts. */
export interface AvatarStageHandle {
  /** Plays a one-shot animation now. */
  triggerMotion(name: string): void;
  /** Adds to the player zoom (`1.0..=2.5` natively). */
  zoomBy(delta: number): void;
  /** Zoom 1, pan 0. */
  zoomReset(): void;
  /** Drags the camera by CSS pixels. */
  panBy(dx: number, dy: number): void;
  /** Looks at a CSS point; `null` releases. */
  setGazeTarget(point: { x: number; y: number } | null): void;
  /** Hit-tests a CSS point as a tap (for hosts without native input). */
  tapAt(x: number, y: number): void;
}

function makeHandle(node: () => NativeComponentRef | undefined): AvatarStageHandle {
  return {
    triggerMotion: (name) => node()?.command("triggerMotion", name),
    zoomBy: (delta) => node()?.command("zoomBy", delta),
    zoomReset: () => node()?.command("zoomReset"),
    panBy: (dx, dy) => node()?.command("panBy", { dx, dy }),
    setGazeTarget: (point) => node()?.command("setGazeTarget", point),
    tapAt: (x, y) => node()?.command("tapAt", { x, y }),
  };
}

export type AvatarStageProps = Omit<NativeComponentProps<AvatarStageNativeProps, AvatarStageEvents>, "ref"> & {
  /** Receives the command handle once, when the stage is created. */
  ref?: (handle: AvatarStageHandle) => void;
};

/** The avatar stage. Components run once: this body executes on mount only. */
export function AvatarStage(props: AvatarStageProps) {
  const [own, rest] = split(props, ["ref"]);
  let node: NativeComponentRef | undefined;
  stageMounts.update((count) => count + 1);
  own.ref?.(makeHandle(() => node));
  return (
    <NativeStage
      {...rest}
      ref={(next) => {
        node = next;
      }}
    />
  );
}
