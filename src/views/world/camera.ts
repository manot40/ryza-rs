// Shared camera & screen-projection math mirroring `ext/avatar/src/world_map/camera.rs`
// and `world_map.wgsl` so the GPU map plate and constant-size TSX pins stay aligned.
import { reduceMotion, untracked } from 'nsh';

export const MAP_ASPECT = 2048 / 1152;
export const ZOOM_MIN = 1.0;
export const ZOOM_MAX = 3.2;

const BASE_SPOT_RADIUS = 0.19;
const STAGE_PAD_X = 88;
const STAGE_PAD_TOP = 104;
const STAGE_PAD_BOTTOM = 128;

export interface MapCameraPose {
  panX: number;
  panY: number;
  zoom: number;
}

export interface MapCameraState extends MapCameraPose {
  spotU: number;
  spotV: number;
  spotRadius: number;
  spotStrength: number;
  blackout: number;
}

export const DEFAULT_CAMERA: MapCameraState = {
  panX: 0,
  panY: 0,
  zoom: ZOOM_MIN,
  spotU: 0.5,
  spotV: 0.5,
  spotRadius: 0.22,
  spotStrength: 0,
  blackout: 0,
};

/** Cover-fit plate dimensions `(layerW, layerH)` for viewport `(vw, vh)`. */
export function coverSize(vw: number, vh: number): { layerW: number; layerH: number } {
  if (!Number.isFinite(vw) || !Number.isFinite(vh) || vw <= 0 || vh <= 0) {
    return { layerW: 0, layerH: 0 };
  }
  if (vw / vh >= MAP_ASPECT) {
    return { layerW: vw, layerH: vw / MAP_ASPECT };
  }
  return { layerW: vh * MAP_ASPECT, layerH: vh };
}

/** Clamps `(panX, panY)` so the scaled map plate never detaches from viewport edges. */
export function clampPan(
  panX: number,
  panY: number,
  zoom: number,
  vw: number,
  vh: number
): { panX: number; panY: number } {
  const { layerW, layerH } = coverSize(vw, vh);
  if (layerW <= 0 || layerH <= 0) {
    return { panX: 0, panY: 0 };
  }
  const z = Number.isFinite(zoom) ? Math.max(ZOOM_MIN, zoom) : ZOOM_MIN;
  const maxX = Math.max(0, (layerW * z - vw) / 2);
  const maxY = Math.max(0, (layerH * z - vh) / 2);
  const px = Number.isFinite(panX) ? Math.min(maxX, Math.max(-maxX, panX)) : 0;
  const py = Number.isFinite(panY) ? Math.min(maxY, Math.max(-maxY, panY)) : 0;
  return { panX: px === 0 ? 0 : px, panY: py === 0 ? 0 : py };
}

/** Projects normalized plate UV `(u, v)` into screen CSS coordinates `(x, y)`. */
export function uvToScreen(
  u: number,
  v: number,
  cam: MapCameraPose,
  vw: number,
  vh: number
): { x: number; y: number } {
  const { layerW, layerH } = coverSize(vw, vh);
  if (layerW <= 0 || layerH <= 0) {
    return { x: 0, y: 0 };
  }
  const z = Number.isFinite(cam.zoom) ? Math.max(ZOOM_MIN, cam.zoom) : ZOOM_MIN;
  return {
    x: vw / 2 + cam.panX + (u - 0.5) * layerW * z,
    y: vh / 2 + cam.panY + (v - 0.5) * layerH * z,
  };
}

/** Computes clamped pan + zoom to center normalized point `(u, v)` in the viewport. */
export function focusTarget(
  u: number,
  v: number,
  focusZoom: number,
  vw: number,
  vh: number
): MapCameraPose {
  const { layerW, layerH } = coverSize(vw, vh);
  const zoom = Number.isFinite(focusZoom) ? Math.max(ZOOM_MIN, focusZoom) : ZOOM_MIN;
  if (layerW <= 0 || layerH <= 0) {
    return { panX: 0, panY: 0, zoom };
  }
  const rawPanX = -(u - 0.5) * layerW * zoom;
  const rawPanY = -(v - 0.5) * layerH * zoom;
  const clamped = clampPan(rawPanX, rawPanY, zoom, vw, vh);
  return {
    panX: clamped.panX === 0 ? 0 : clamped.panX,
    panY: clamped.panY === 0 ? 0 : clamped.panY,
    zoom,
  };
}

/**
 * Spotlight radius in aspect-corrected UV units (matching `world_map.wgsl`) so
 * every stage pin in the focused field stays inside the lit region.
 */
export function focusSpotRadius(
  centerU: number,
  centerV: number,
  stageUvs: readonly { u: number; v: number }[]
): number {
  let maxDist = 0;
  for (const pt of stageUvs) {
    const du = (pt.u - centerU) * MAP_ASPECT;
    const dv = pt.v - centerV;
    const dist = Math.hypot(du, dv);
    if (dist > maxDist) maxDist = dist;
  }
  return Math.max(BASE_SPOT_RADIUS, maxDist * 1.25);
}

export interface FocusPanBounds {
  minPanX: number;
  maxPanX: number;
  minPanY: number;
  maxPanY: number;
  /** `true` when every stage pin already fits inside the viewport (no pan slack). */
  locked: boolean;
}

/**
 * Tight pan bounds for a focused field: keeps pan completely locked (`locked: true`)
 * whenever every stage pin fits comfortably inside the viewport, and otherwise grants
 * only enough slack on each clipped side to bring the outer pins (plus HUD margins)
 * into view — never allowing free scrolling across the whole area plate.
 */
export function focusPanBounds(
  vw: number,
  vh: number,
  focusCam: MapCameraPose,
  stageUvs: readonly { u: number; v: number }[]
): FocusPanBounds {
  const locked: FocusPanBounds = {
    minPanX: focusCam.panX,
    maxPanX: focusCam.panX,
    minPanY: focusCam.panY,
    maxPanY: focusCam.panY,
    locked: true,
  };
  if (!Number.isFinite(vw) || !Number.isFinite(vh) || vw <= 0 || vh <= 0 || stageUvs.length === 0) {
    return locked;
  }
  const { layerW, layerH } = coverSize(vw, vh);
  if (layerW <= 0 || layerH <= 0) return locked;
  const maxPlateX = Math.max(0, (layerW * focusCam.zoom - vw) / 2);
  const maxPlateY = Math.max(0, (layerH * focusCam.zoom - vh) / 2);

  let deltaLeft = 0;
  let deltaRight = 0;
  let deltaUp = 0;
  let deltaDown = 0;
  for (const pt of stageUvs) {
    const pos = uvToScreen(pt.u, pt.v, focusCam, vw, vh);
    if (pos.x - STAGE_PAD_X < 0) deltaRight = Math.max(deltaRight, STAGE_PAD_X - pos.x);
    if (pos.x + STAGE_PAD_X > vw) deltaLeft = Math.max(deltaLeft, pos.x + STAGE_PAD_X - vw);
    if (pos.y - STAGE_PAD_TOP < 0) deltaDown = Math.max(deltaDown, STAGE_PAD_TOP - pos.y);
    if (pos.y + STAGE_PAD_BOTTOM > vh) deltaUp = Math.max(deltaUp, pos.y + STAGE_PAD_BOTTOM - vh);
  }

  const minPanX = Math.max(-maxPlateX, Math.min(focusCam.panX, focusCam.panX - deltaLeft));
  const maxPanX = Math.min(maxPlateX, Math.max(focusCam.panX, focusCam.panX + deltaRight));
  const minPanY = Math.max(-maxPlateY, Math.min(focusCam.panY, focusCam.panY - deltaUp));
  const maxPanY = Math.min(maxPlateY, Math.max(focusCam.panY, focusCam.panY + deltaDown));
  const isLocked = maxPanX - minPanX < 1 && maxPanY - minPanY < 1;

  return {
    minPanX: minPanX === 0 ? 0 : minPanX,
    maxPanX: maxPanX === 0 ? 0 : maxPanX,
    minPanY: minPanY === 0 ? 0 : minPanY,
    maxPanY: maxPanY === 0 ? 0 : maxPanY,
    locked: isLocked,
  };
}

function lerp(a: number, b: number, t: number): number {
  return a + (b - a) * t;
}

/** Soft cubic-out approximation of `EASE_SETTLE` (`[0.22, 1, 0.36, 1]`). */
function easeSettle(t: number): number {
  const inv = 1 - Math.min(1, Math.max(0, t));
  return 1 - inv * inv * inv;
}

function lerpCamera(from: MapCameraState, to: MapCameraState, k: number): MapCameraState {
  return {
    panX: lerp(from.panX, to.panX, k),
    panY: lerp(from.panY, to.panY, k),
    zoom: lerp(from.zoom, to.zoom, k),
    spotU: lerp(from.spotU, to.spotU, k),
    spotV: lerp(from.spotV, to.spotV, k),
    spotRadius: lerp(from.spotRadius, to.spotRadius, k),
    spotStrength: lerp(from.spotStrength, to.spotStrength, k),
    blackout: lerp(from.blackout, to.blackout, k),
  };
}

export interface CameraTween {
  start(from: MapCameraState, to: MapCameraState, durationMs: number, onDone?: () => void): void;
  cancel(): void;
}

/** Cancellable `requestAnimationFrame` tween that snaps instantly under `reduceMotion()`. */
export function createCameraTween(onFrame: (next: MapCameraState) => void): CameraTween {
  let rafId: number | undefined;
  let token = 0;

  const cancel = () => {
    token += 1;
    if (rafId !== undefined) {
      cancelAnimationFrame(rafId);
      rafId = undefined;
    }
  };

  const start = (
    from: MapCameraState,
    to: MapCameraState,
    durationMs: number,
    onDone?: () => void
  ) => {
    cancel();
    if (durationMs <= 0 || untracked(reduceMotion)) {
      onFrame(to);
      onDone?.();
      return;
    }
    const myToken = token;
    const startedAt = performance.now();
    const tick = (now: number) => {
      if (myToken !== token) return;
      const elapsed = Math.max(0, now - startedAt);
      const rawT = Math.min(1, elapsed / durationMs);
      onFrame(lerpCamera(from, to, easeSettle(rawT)));
      if (rawT < 1) {
        rafId = requestAnimationFrame(tick);
      } else {
        rafId = undefined;
        onDone?.();
      }
    };
    rafId = requestAnimationFrame(tick);
  };

  return { start, cancel };
}
