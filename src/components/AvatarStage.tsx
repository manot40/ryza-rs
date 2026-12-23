// `"ryza.avatarStage"` (ext/avatar): the dual-Spine avatar stage, hosted via
// `nsh-gpu` (`gpuView`). Mount it ONCE (see `AppShell`); every prop below is
// diffed natively, so changing one never reloads rigs it does not touch. Props
// mirror `ext/avatar/src/platform/mod.rs` (`StageProps::NAMES`, `StageEvent::NAMES`).
import { cleanup, gpuView, split, type GpuViewProps } from 'nsh';
import { RyzaAvatar } from 'avatar';
import { stageMounts } from '../state/stage-handle';
import { accumulateWheel, heldToHover } from './avatar-input';

export type AtlasVariant = 'default' | 'nsfw';
export type StageTimeOfDay = 'mor' | 'aft' | 'eve' | 'ngt';
export type MaxFps = '60' | '120' | 'native';

/** Props the GPU stage reads. Omitted props fall back to the engine's defaults. */
export interface AvatarStageNativeProps {
  /** Internal instance identifier linking `RyzaAvatar` commands/input to this stage. */
  stageId?: number;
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
  /** Requested posture (`posture_sitting`, `posture_sitting_agura`, `posture_standing`). */
  posture?: string;
  /** Scene lighting bucket. */
  timeOfDay?: StageTimeOfDay;
  /** Rim-light post-process (default true). */
  rimEnabled?: boolean;
  /** Frame-rate cap (default `native` on desktop, `60` on Android). */
  maxFps?: MaxFps;
  /** Downscale outfit/scene atlases to 2048px (auto-enabled on < 6 GiB Android). */
  lowRamTextureCap?: boolean;
  /** Pointer input reaches the stage (default true). */
  interactive?: boolean;
  /** Hide the character: no avatar draw, rim, or taps. */
  hidden?: boolean;
  /** ASMR mode: softer expressions and a close-up camera. */
  asmr?: boolean;
}

/** Body zone of a tap (`BB_head`, `BB_breast`, `BB_weast`, `BB_arm_L`, `BB_arm_R`, `BB_body`). */
export interface TapZoneEvent {
  zone: string;
  x: number;
  y: number;
  /** The tap-reaction overlay that played, if any. */
  overlay: string | null;
}

/** Events the GPU stage emits (`GpuFrame::emit` → `on<Name>`). */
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

const GpuStage = gpuView<AvatarStageNativeProps, AvatarStageEvents>('ryza.avatarStage', {
  props: [
    'stageId',
    'skinId',
    'sceneKey',
    'atlasVariant',
    'emotion',
    'attitude',
    'poseType',
    'posture',
    'timeOfDay',
    'rimEnabled',
    'maxFps',
    'lowRamTextureCap',
    'interactive',
    'hidden',
    'asmr',
  ],
  events: ['ready', 'tapZone', 'variantMiss', 'error'],
});

/** Imperative stage commands (forwarded via `RyzaAvatar.sendCommand`). Safe before mount. */
export interface AvatarStageHandle {
  /** Pins an idle base pose on track 0; `null` resumes automatic idle cycling. */
  setPose(name: string | null): void;
  /** Pins an additive gesture `MotionGroup` by id; `null` resumes automatic gestures. */
  setGesture(groupId: string | null): void;
  /** Zoom 1, pan 0. */
  zoomReset(): void;
  /** Looks at a CSS point; `null` releases. */
  setGazeTarget(point: { x: number; y: number } | null): void;
  /** Hit-tests a CSS point as a tap (for hosts without native input). */
  tapAt(x: number, y: number): void;
}

let nextStageId = 1;

function makeHandle(stageId: number): AvatarStageHandle {
  return {
    setPose: (name) => RyzaAvatar.sendCommand(stageId, 'setPose', name),
    setGesture: (groupId) => RyzaAvatar.sendCommand(stageId, 'setGesture', groupId),
    zoomReset: () => RyzaAvatar.sendCommand(stageId, 'zoomReset', null),
    setGazeTarget: (point) => RyzaAvatar.sendCommand(stageId, 'setGazeTarget', point),
    tapAt: (x, y) => RyzaAvatar.sendCommand(stageId, 'tapAt', { x, y }),
  };
}

export type AvatarStageProps = Omit<
  GpuViewProps<AvatarStageNativeProps, AvatarStageEvents>,
  'ref' | 'stageId'
> & {
  /** Receives the command handle once, when the stage is created. */
  ref?: (handle: AvatarStageHandle) => void;
};

/** Multiplier converting `ln(newDist / oldDist)` to additive zoom delta (`1.0..=2.5`). */
const PINCH_ZOOM_SENSITIVITY = 2.0;

function pinchDistance(touches: readonly { pageX: number; pageY: number }[]): number {
  if (touches.length < 2) return 0;
  return Math.hypot(touches[1].pageX - touches[0].pageX, touches[1].pageY - touches[0].pageY);
}

/** The avatar stage. Components run once: this body executes on mount only. */
export function AvatarStage(props: AvatarStageProps) {
  const [own, rest] = split(props, ['ref']);
  const stageId = nextStageId++;
  stageMounts.update((count) => count + 1);
  own.ref?.(makeHandle(stageId));

  // Coalesce high-rate touch/mouse moves and pinch deltas (120–240 Hz on Android)
  // to one bridge crossing per display frame while keeping down/up/leave immediate.
  let pendingMove: { x: number; y: number } | null = null;
  let moveRaf: number | undefined;
  let pendingZoom = 0;
  let zoomRaf: number | undefined;
  let pinching = false;
  let lastPinchDist = 0;
  let pressStartedAt: number | null = null;
  let wheelPending = 0;

  const leave = () => RyzaAvatar.sendPointer(stageId, 'leave', 0, 0);

  const cancelMove = () => {
    pendingMove = null;
    if (moveRaf !== undefined) {
      cancelAnimationFrame(moveRaf);
      moveRaf = undefined;
    }
  };
  const flushMove = () => {
    if (moveRaf !== undefined) {
      cancelAnimationFrame(moveRaf);
      moveRaf = undefined;
    }
    if (pendingMove !== null) {
      const next = pendingMove;
      pendingMove = null;
      RyzaAvatar.sendPointer(stageId, 'move', next.x, next.y);
    }
  };
  const queueMove = (x: number, y: number) => {
    pendingMove = { x, y };
    moveRaf ??= requestAnimationFrame(flushMove);
  };
  const cancelZoom = () => {
    pendingZoom = 0;
    if (zoomRaf !== undefined) {
      cancelAnimationFrame(zoomRaf);
      zoomRaf = undefined;
    }
  };
  const flushZoom = () => {
    if (zoomRaf !== undefined) {
      cancelAnimationFrame(zoomRaf);
      zoomRaf = undefined;
    }
    if (pendingZoom !== 0) {
      const delta = pendingZoom;
      pendingZoom = 0;
      RyzaAvatar.sendCommand(stageId, 'zoomBy', delta);
    }
  };
  const queueZoom = (delta: number) => {
    pendingZoom += delta;
    zoomRaf ??= requestAnimationFrame(flushZoom);
  };
  const startPinch = () => {
    cancelMove();
    cancelZoom();
    pinching = true;
    pressStartedAt = null;
    leave();
  };
  cleanup(() => {
    cancelMove();
    cancelZoom();
  });

  return (
    <GpuStage
      {...rest}
      stageId={stageId}
      onTouchStart={(e) => {
        if (e.touches.length >= 2) {
          startPinch();
          lastPinchDist = pinchDistance(e.touches);
          return;
        }
        cancelMove();
        pinching = false;
        lastPinchDist = 0;
        pressStartedAt = e.timestamp;
        RyzaAvatar.sendPointer(stageId, 'down', e.locationX, e.locationY);
      }}
      onTouchMove={(e) => {
        if (e.touches.length >= 2) {
          const dist = pinchDistance(e.touches);
          if (!pinching) {
            startPinch();
            lastPinchDist = dist;
            return;
          }
          if (lastPinchDist > 0 && dist > 0) {
            queueZoom(Math.log(dist / lastPinchDist) * PINCH_ZOOM_SENSITIVITY);
          }
          lastPinchDist = dist;
          return;
        }
        if (pinching) return;
        queueMove(e.locationX, e.locationY);
      }}
      onTouchEnd={(e) => {
        if (pinching) {
          flushZoom();
          lastPinchDist = 0;
          if (e.touches.length === 0) {
            pinching = false;
          }
          return;
        }
        flushMove();
        const held = heldToHover(pressStartedAt, e.timestamp);
        pressStartedAt = null;
        if (held) {
          // Holding a finger simulates hover/gaze; lifting releases without poking.
          leave();
          return;
        }
        RyzaAvatar.sendPointer(stageId, 'up', e.locationX, e.locationY);
      }}
      onTouchCancel={() => {
        cancelMove();
        cancelZoom();
        pinching = false;
        lastPinchDist = 0;
        pressStartedAt = null;
        leave();
      }}
      onMouseMove={(e) => {
        // Active drags already stream through `onTouchMove`; only forward hover gaze here.
        if (e.pressedButton === null) queueMove(e.position.x, e.position.y);
      }}
      onMouseLeave={() => {
        cancelMove();
        leave();
      }}
      onWheel={(e) => {
        const { pending, notches } = accumulateWheel(wheelPending, {
          y: e.delta.y,
          deltaMode: e.deltaMode,
        });
        wheelPending = pending;
        if (notches !== 0) RyzaAvatar.sendWheel(stageId, notches);
      }}
      onPinch={(e) => {
        if (e.delta !== 0) queueZoom(e.delta * PINCH_ZOOM_SENSITIVITY);
      }}
    />
  );
}
