// HUD choreography: photo mode (hide HUD) and the character studio dock. Each
// layer slides/fades on its own `AnimatedValue` on the UI thread (no per-frame
// JS crossings). Photo mode moves the top bar, rail and dialogue box out and
// the photo controls in; the studio swaps the dialogue box for the dock, in
// either mode. Animations finish and leave the values at rest, so the engine
// goes quiet while idle.
import {
  batch,
  createAnimatedValue,
  platform,
  untracked,
  type AnimatedValue,
  type Easing,
  type ViewStyle,
} from 'nsh';
import {
  closeView,
  hudHidden,
  modePopoverOpen,
  photoDialogueOpen,
  sidebarOpen,
  studioOpen,
  studioTab,
} from '../../state/views';

/**
 * Frosted glass style for HUD chips (`backdrop-blur-md`). Disabled on Android
 * because each `backdropFilter` view over a live `TextureView` forces HWUI to
 * replay and GPU-blur the stage into a separate `RenderNode` every frame.
 */
export const HUD_GLASS: ViewStyle | undefined =
  platform.os === 'android' ? undefined : { backdropFilter: 'blur(12px)' };

/** Bottom vignette scrim shared by the dialogue box and the studio dock (the mockup's `.vignette-scrim`). */
export const HUD_VIGNETTE =
  'linear-gradient(to top, rgba(5, 5, 15, 0.9) 0%, rgba(5, 10, 20, 0.8) 30%, rgba(5, 15, 20, 0.5) 70%, rgba(9, 10, 20, 0) 90%)';

export const SAFE_OFFSET = Object.freeze({
  TOP:
    platform.os === 'android' ? 'pt-[env(safe-area-inset-top)]' : 'pt-[calc(env(safe-area-inset-top)+12px)]',
  BOTTOM:
    platform.os === 'android'
      ? 'pb-[env(safe-area-inset-bottom)]'
      : 'pb-[calc(env(safe-area-inset-bottom)+12px)]',
});

/** 0 = top bar and rail shown, 1 = hidden (photo mode). */
export const hudMotion: AnimatedValue = createAnimatedValue(0);
/** 0 = dialogue box shown, 1 = moved out (photo mode or the studio dock). */
export const dialogueMotion: AnimatedValue = createAnimatedValue(0);
/** 0 = studio dock out, 1 = in. */
export const studioMotion: AnimatedValue = createAnimatedValue(0);
/** 0 = photo controls out, 1 = in (they follow the HUD out after a short delay). */
export const photoMotion: AnimatedValue = createAnimatedValue(0);
/** The mockup's `cubic-bezier(0.22, 1, 0.36, 1)`. */
export const HUD_EASING: Easing = [0.22, 1, 0.36, 1];
export const HUD_DURATION_MS = 350;

/** Whether the bottom dialogue box is currently shown (normal HUD or toggled on in photo mode, unless studio is open). */
export function dialogueVisible(): boolean {
  return (!hudHidden() || photoDialogueOpen()) && !studioOpen();
}

/** Moves every layer toward the state the signals describe. */
function syncHudMotion(): void {
  const hidden = untracked(hudHidden);
  const studio = untracked(studioOpen);
  const dialogue = untracked(dialogueVisible);
  const timing = { duration: HUD_DURATION_MS, easing: HUD_EASING };
  void hudMotion.timing(hidden ? 1 : 0, timing);
  void dialogueMotion.timing(dialogue ? 0 : 1, timing);
  void studioMotion.timing(studio ? 1 : 0, timing);
  void photoMotion.timing(
    hidden ? 1 : 0,
    hidden ? { duration: 300, easing: HUD_EASING, delay: 150 } : { duration: 250 }
  );
}

/** Hides the HUD (photo mode): closes the sidebar, mode popover and photo dialogue; the studio dock stays as it was. */
export function hideHud(): void {
  batch(() => {
    hudHidden.set(true);
    photoDialogueOpen.set(false);
    sidebarOpen.set(false);
    modePopoverOpen.set(false);
  });
  syncHudMotion();
}

/** Restores the HUD, clearing the photo dialogue toggle; the studio dock stays as it was. */
export function showHud(): void {
  batch(() => {
    hudHidden.set(false);
    photoDialogueOpen.set(false);
  });
  syncHudMotion();
}

/** Opens or closes the studio dock, which takes the dialogue box's place. */
export function setStudioOpen(open: boolean): void {
  batch(() => {
    studioOpen.set(open);
    if (open) {
      photoDialogueOpen.set(false);
      modePopoverOpen.set(false);
    }
  });
  syncHudMotion();
}

/** Shows or hides the dialogue box while in photo mode (swaps with the studio dock). */
export function setPhotoDialogueOpen(open: boolean): void {
  batch(() => {
    photoDialogueOpen.set(open);
    if (open) studioOpen.set(false);
    else modePopoverOpen.set(false);
  });
  syncHudMotion();
}

/** Flips the dialogue box while in photo mode. */
export function togglePhotoDialogue(): void {
  setPhotoDialogueOpen(!untracked(photoDialogueOpen));
}

/** Closes the photo-mode dialogue box. */
export function closePhotoDialogue(): void {
  setPhotoDialogueOpen(false);
}

/** Opens the studio dock on its costume tab, clearing the sidebar and any view sheet out of the way. */
export function openCostumes(): void {
  batch(() => {
    studioTab.set('costume');
    sidebarOpen.set(false);
    closeView();
  });
  setStudioOpen(true);
}

/** Flips the studio dock. */
export function toggleStudio(): void {
  setStudioOpen(!untracked(studioOpen));
}

/** Closes the studio dock. */
export function closeStudio(): void {
  setStudioOpen(false);
}

/** A hidden layer takes no taps (they reach the stage); a shown one passes its empty space through. */
function pointerEventsWhen(shown: boolean): ViewStyle['pointerEvents'] {
  return shown ? 'box-none' : 'none';
}
export const pointerEventsWhenHidden = () => pointerEventsWhen(!hudHidden());

/** Slides `value` (0 → 1) out by `[dx, dy]` and fades it. */
function slideOut(value: AnimatedValue, dx: number, dy: number): ViewStyle {
  return {
    translate: [
      dx === 0 ? 0 : value.interpolate({ inputRange: [0, 1], outputRange: [0, dx] }),
      dy === 0 ? 0 : value.interpolate({ inputRange: [0, 1], outputRange: [0, dy] }),
    ],
    opacity: value.interpolate({ inputRange: [0, 1], outputRange: [1, 0] }),
  };
}

/** Style for the top bar: slides up 80 pt and fades (reactive: read it in a binding). */
export function hudTopStyle(): ViewStyle {
  return { pointerEvents: pointerEventsWhenHidden(), ...slideOut(hudMotion, 0, -80) };
}

/** A rail slides `dx` pt off its own edge and fades; its empty space passes taps to the stage. */
function railStyle(dx: number): ViewStyle {
  return { pointerEvents: pointerEventsWhenHidden(), ...slideOut(hudMotion, dx, 0) };
}

/** Style for the left rail (reactive: read it in a binding). */
export const hudLeftRailStyle = (): ViewStyle => railStyle(-80);

/** Style for the right rail (reactive: read it in a binding). */
export const hudRightRailStyle = (): ViewStyle => railStyle(80);

/** Style for the dialogue box: slides down 320 pt and fades (reactive: read it in a binding). */
export function hudBottomStyle(): ViewStyle {
  return {
    pointerEvents: pointerEventsWhen(dialogueVisible()),
    ...slideOut(dialogueMotion, 0, 320),
  };
}

/** Style for the studio dock: rises 240 pt (its costume tab is the tallest) and fades in (reactive: read it in a binding). */
export function studioDockStyle(): ViewStyle {
  return {
    pointerEvents: pointerEventsWhen(studioOpen()),
    translate: [0, studioMotion.interpolate({ inputRange: [0, 1], outputRange: [240, 0] })],
    opacity: studioMotion,
  };
}

/** Style for the photo controls: slide diagonally from the top-right, grow from 92 % and fade in (reactive: read it in a binding). */
export function photoControlsStyle(): ViewStyle {
  return {
    pointerEvents: pointerEventsWhen(hudHidden()),
    translate: [
      photoMotion.interpolate({ inputRange: [0, 1], outputRange: [24, 0] }),
      photoMotion.interpolate({ inputRange: [0, 1], outputRange: [-16, 0] }),
    ],
    scale: photoMotion.interpolate({ inputRange: [0, 1], outputRange: [0.92, 1] }),
    opacity: photoMotion,
  };
}
