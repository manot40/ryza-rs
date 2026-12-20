// Hide-HUD ("photo mode") motion state. One `AnimatedValue` drives every HUD
// layer's slide/fade on the UI thread (no per-frame JS crossings), and a second
// value fades the "tap anywhere" pill in after the layers leave. Animations
// finish and leave the values at rest, so the engine goes quiet while idle.
import { batch, createAnimatedValue, platform, type AnimatedValue, type Easing, type ViewStyle } from 'nsh';
import { hudHidden, modePopoverOpen, sidebarOpen } from '../../state/views';

/**
 * Frosted glass style for HUD chips (`backdrop-blur-md`). Disabled on Android
 * because each `backdropFilter` view over a live `TextureView` forces HWUI to
 * replay and GPU-blur the stage into a separate `RenderNode` every frame.
 */
export const HUD_GLASS: ViewStyle | undefined =
  platform.os === 'android' ? undefined : { backdropFilter: 'blur(12px)' };

export const SAFE_OFFSET = Object.freeze({
  TOP:
    platform.os === 'android' ? 'pt-[env(safe-area-inset-top)]' : 'pt-[calc(env(safe-area-inset-top)+12px)]',
  BOTTOM:
    platform.os === 'android'
      ? 'pb-[env(safe-area-inset-bottom)]'
      : 'pb-[calc(env(safe-area-inset-bottom)+12px)]',
});

/** 0 = HUD shown, 1 = HUD hidden; every HUD layer's slide/fade reads it (no per-frame JS). */
export const hudMotion: AnimatedValue = createAnimatedValue(0);
/** The "tap anywhere" pill's entrance, 0 → 1, started 150 ms after the HUD leaves. */
export const pillMotion: AnimatedValue = createAnimatedValue(0);
/** The mockup's `cubic-bezier(0.22, 1, 0.36, 1)`. */
export const HUD_EASING: Easing = [0.22, 1, 0.36, 1];
export const HUD_DURATION_MS = 350;

/** Hides the HUD: closes the sidebar and mode popover, slides layers out, then shows the pill. */
export function hideHud(): void {
  batch(() => {
    hudHidden.set(true);
    sidebarOpen.set(false);
    modePopoverOpen.set(false);
  });
  void hudMotion.timing(1, { duration: HUD_DURATION_MS, easing: HUD_EASING });
  pillMotion.set(0);
  void pillMotion.timing(1, {
    duration: 300,
    easing: HUD_EASING,
    delay: 150,
  });
}

/** Restores the HUD with the reverse transition. */
export function showHud(): void {
  void pillMotion.timing(0, { duration: 250 });
  void hudMotion.timing(0, { duration: HUD_DURATION_MS, easing: HUD_EASING });
  hudHidden.set(false);
}

/** A hidden layer takes no taps (they reach the stage); a shown one passes its empty space through. */
function layerPointerEvents(): ViewStyle['pointerEvents'] {
  return hudHidden() ? 'none' : 'box-none';
}

/** Style for the top bar: slides up 80 pt and fades (reactive: read it in a binding). */
export function hudTopStyle(): ViewStyle {
  return {
    pointerEvents: layerPointerEvents(),
    translate: [0, hudMotion.interpolate({ inputRange: [0, 1], outputRange: [0, -80] })],
    opacity: hudMotion.interpolate({ inputRange: [0, 1], outputRange: [1, 0] }),
  };
}

/** Style for the rail: slides right 80 pt and fades (reactive: read it in a binding). */
export function hudRailStyle(): ViewStyle {
  return {
    pointerEvents: layerPointerEvents(),
    translate: [hudMotion.interpolate({ inputRange: [0, 1], outputRange: [0, 80] }), 0],
    opacity: hudMotion.interpolate({ inputRange: [0, 1], outputRange: [1, 0] }),
  };
}

/** Style for the dialogue box: slides down 320 pt and fades (reactive: read it in a binding). */
export function hudBottomStyle(): ViewStyle {
  return {
    pointerEvents: layerPointerEvents(),
    translate: [0, hudMotion.interpolate({ inputRange: [0, 1], outputRange: [0, 320] })],
    opacity: hudMotion.interpolate({ inputRange: [0, 1], outputRange: [1, 0] }),
  };
}
