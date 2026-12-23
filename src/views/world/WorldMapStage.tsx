// Wraps the `"ryza.worldMap"` `nsh-gpu` plate renderer and handles pan/pinch/wheel gestures.
// Synchronizes camera, spotlight, and blackout straight to `RyzaAvatar.setMapCamera` so GPU
// rendering and screen-projected TSX pins share the exact same coordinates with zero idle wakes.
import { effect, gpuView, type Accessor } from 'nsh';
import { RyzaAvatar } from 'avatar';
import type { MapCameraState } from './camera';

interface WorldMapNativeProps {
  mapId?: number;
  areaId?: string;
  lowRamTextureCap?: boolean;
}

const GpuWorldMap = gpuView<WorldMapNativeProps, { plateReady: null }>('ryza.worldMap', {
  props: ['mapId', 'areaId', 'lowRamTextureCap'],
  events: ['plateReady'],
});

let nextMapId = 1;

const DRAG_SLOP = 6;
const PINCH_SENSITIVITY = 1.6;
const WHEEL_ZOOM_STEP = 0.14;

function pinchDistance(touches: readonly { pageX: number; pageY: number }[]): number {
  if (touches.length < 2) return 0;
  return Math.hypot(touches[1].pageX - touches[0].pageX, touches[1].pageY - touches[0].pageY);
}

export function WorldMapStage(props: {
  areaId: string;
  lowRamTextureCap: boolean;
  camera: Accessor<MapCameraState>;
  panLocked: Accessor<boolean>;
  zoomLocked: Accessor<boolean>;
  inputDisabled: Accessor<boolean>;
  /** The first area plate is drawn (or missing), so the map can be shown. */
  onPlateReady: () => void;
  onResize: (width: number, height: number) => void;
  onPanDelta: (dx: number, dy: number) => void;
  onZoomDelta: (delta: number) => void;
  onTapEmpty: () => void;
}) {
  const mapId = nextMapId++;

  effect(() => {
    const c = props.camera();
    RyzaAvatar.setMapCamera(
      mapId,
      c.panX,
      c.panY,
      c.zoom,
      c.spotU,
      c.spotV,
      c.spotRadius,
      c.spotStrength,
      c.blackout
    );
  });

  let startX = 0;
  let startY = 0;
  let lastX = 0;
  let lastY = 0;
  let tracking = false;
  let moved = false;
  let pinching = false;
  let lastPinchDist = 0;

  return (
    <GpuWorldMap
      class="absolute inset-0"
      mapId={mapId}
      areaId={props.areaId}
      lowRamTextureCap={props.lowRamTextureCap}
      onPlateReady={() => props.onPlateReady()}
      onLayout={(e) => props.onResize(e.bounds.size.width, e.bounds.size.height)}
      onTouchStart={(e) => {
        if (props.inputDisabled()) return;
        if (e.touches.length >= 2) {
          pinching = true;
          tracking = false;
          lastPinchDist = pinchDistance(e.touches);
          return;
        }
        pinching = false;
        tracking = true;
        moved = false;
        startX = e.locationX;
        startY = e.locationY;
        lastX = e.locationX;
        lastY = e.locationY;
      }}
      onTouchMove={(e) => {
        if (props.inputDisabled()) return;
        if (e.touches.length >= 2) {
          const dist = pinchDistance(e.touches);
          if (!pinching) {
            pinching = true;
            tracking = false;
            lastPinchDist = dist;
            return;
          }
          if (!props.zoomLocked() && lastPinchDist > 0 && dist > 0) {
            props.onZoomDelta(Math.log(dist / lastPinchDist) * PINCH_SENSITIVITY);
          }
          lastPinchDist = dist;
          return;
        }
        if (pinching || !tracking) return;
        const dx = e.locationX - lastX;
        const dy = e.locationY - lastY;
        lastX = e.locationX;
        lastY = e.locationY;
        if (!moved && Math.hypot(e.locationX - startX, e.locationY - startY) >= DRAG_SLOP) {
          moved = true;
        }
        if (moved && !props.panLocked() && (dx !== 0 || dy !== 0)) {
          props.onPanDelta(dx, dy);
        }
      }}
      onTouchEnd={(e) => {
        if (pinching) {
          lastPinchDist = 0;
          if (e.touches.length === 0) pinching = false;
          return;
        }
        const wasTap = tracking && !moved;
        tracking = false;
        moved = false;
        if (wasTap && !props.inputDisabled()) {
          props.onTapEmpty();
        }
      }}
      onTouchCancel={() => {
        tracking = false;
        moved = false;
        pinching = false;
        lastPinchDist = 0;
      }}
      onWheel={(e) => {
        if (props.inputDisabled() || props.zoomLocked()) return;
        if (e.delta.y === 0) return;
        const step = e.delta.y < 0 ? WHEEL_ZOOM_STEP : -WHEEL_ZOOM_STEP;
        props.onZoomDelta(step);
      }}
      onPinch={(e) => {
        if (props.inputDisabled() || props.zoomLocked() || e.delta === 0) return;
        props.onZoomDelta(e.delta * PINCH_SENSITIVITY);
      }}
    />
  );
}
