// Toasts and the full-screen FX canvases must draw above whatever is open.
// Modal view/quick sheets, the sidebar and overlays each get a native layer of
// their own, above the root view, so one copy in the root would sit under
// them. Every layer mounts a `TopLayerFx`; only the topmost one renders, inside
// an `Overlay` that covers its whole root view and passes taps through.
import { Overlay } from 'nsh';
import {
  activeOverlay,
  activeSheet,
  activeView,
  sidebarOpen,
  worldAreaSheetOpen,
} from '../../state/views';
import { ConfettiCanvas } from '../fx/ConfettiCanvas';
import { FireCanvas } from '../fx/FireCanvas';
import { ToastHost } from './ToastHost';

/** A native layer that can host the toasts and FX, bottom to top. */
export type TopLayer = 'root' | 'sidebar' | 'view' | 'world-sheet' | 'quick' | 'overlay';

/** The topmost open layer (reactive). */
export function topLayer(): TopLayer {
  if (activeOverlay()) return 'overlay';
  if (activeSheet()) return 'quick';
  if (activeView() === 'world') {
    return worldAreaSheetOpen() ? 'world-sheet' : 'root';
  }
  if (activeView() !== null) return 'view';
  if (sidebarOpen()) return 'sidebar';
  return 'root';
}

/** Toasts, confetti and embers, rendered while `layer` is the topmost one. */
export function TopLayerFx(props: { layer: TopLayer }) {
  return (
    <If when={topLayer() === props.layer}>
      <Overlay class="inset-0" style={{ pointerEvents: 'box-none' }}>
        <FireCanvas />
        <ConfettiCanvas />
        <ToastHost />
      </Overlay>
    </If>
  );
}
