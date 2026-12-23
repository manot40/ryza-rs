// Ephemeral UI state for views, quick sheets, overlays, and shell panels.
// Persistent game/config state lives in Rust via `src/state/game-loop.ts`.
import { batch, signal, type Accessor } from 'nsh';

/** A transient surface whose content stays pinned to the last opened kind while animating out. */
export interface Presented<K> {
  /** The currently open kind, or `null` when closed (reactive). */
  active: Accessor<K | null>;
  /** The last opened kind, kept after `close()` until another kind opens (reactive). */
  shown: Accessor<K | null>;
  /** Opens `kind` and records it as the last shown kind. */
  open(kind: K): void;
  /** Closes the surface without clearing `shown`. */
  close(): void;
}

/** Creates a reactive open/closed pair that remembers its last opened kind. */
export function createPresented<K>(): Presented<K> {
  const active = signal<K | null>(null);
  const shown = signal<K | null>(null);
  return {
    active,
    shown,
    open(kind: K): void {
      batch(() => {
        shown.set(kind);
        active.set(kind);
      });
    },
    close(): void {
      active.set(null);
    },
  };
}

export const VIEWS = ['world', 'quest', 'daily', 'welcome', 'memory', 'alarm', 'settings'] as const;

export type AppView = (typeof VIEWS)[number];

/** Whether the slide-over navigation sidebar is open. */
export const sidebarOpen = signal(false);
/** Whether the HUD chrome is hidden for unobstructed stage viewing. */
export const hudHidden = signal(false);
/** Whether the dialogue box is toggled visible while `hudHidden` is active. */
export const photoDialogueOpen = signal(false);
/** Whether the character studio dock (expression, motion, display, posture) replaces the dialogue box. */
export const studioOpen = signal(false);
/** The studio dock's tabs. */
export type StudioTab = 'expression' | 'motion' | 'gesture' | 'costume' | 'display';
/** The studio dock's active tab. */
export const studioTab = signal<StudioTab>('expression');
/** Whether the expandable VN chat log overlay is open. */
export const chatLogOpen = signal(false);
/** Whether the dialogue box's conversation-mode popover is open. */
export const modePopoverOpen = signal(false);

const view = createPresented<AppView>();
/** The view sheet currently open over the stage, if any (reactive). */
export const activeView: Accessor<AppView | null> = view.active;
/** The last opened view; stays set while the view sheet animates closed (reactive). */
export const shownView: Accessor<AppView | null> = view.shown;

/** Opens the view sheet for `next` and closes the sidebar. */
export function setView(next: AppView): void {
  batch(() => {
    view.open(next);
    sidebarOpen.set(false);
  });
}

/** Closes the active view sheet, keeping `shownView` for its exit animation. */
export function closeView(): void {
  view.close();
}

/** Internal back-button hook registered by `WorldMapScreen` to unwind sub-states before closing. */
export const worldBackHandler = signal<(() => boolean) | null>(null);
/** Whether `WorldMapScreen`'s modal `AreaBottomSheet` is currently open (for `TopLayerFx`). */
export const worldAreaSheetOpen = signal(false);
/** Whether the world map has faded in fully, so the avatar stage under it can stop rendering. */
export const worldCovers = signal(false);

export type SheetKind = 'inv' | 'status' | 'npc';

const sheet = createPresented<SheetKind>();
/** The quick sheet open over the shell, if any (reactive). */
export const activeSheet: Accessor<SheetKind | null> = sheet.active;
/** The last quick sheet opened; its content stays while the sheet animates closed (reactive). */
export const shownSheet: Accessor<SheetKind | null> = sheet.shown;

/** Opens the quick sheet `kind` and closes the sidebar without closing the active view. */
export function openSheet(kind: SheetKind): void {
  batch(() => {
    if (kind !== 'npc') npcFocus.set(null);
    sheet.open(kind);
    sidebarOpen.set(false);
  });
}

/** Closes the active quick sheet, keeping `shownSheet` for its exit animation. */
export function closeSheet(): void {
  sheet.close();
}

/** What the guests sheet shows: a stage's guests, optionally with one highlighted. */
export interface NpcFocus {
  stageId: string;
  /** The guest whose badge was tapped, if any. */
  npcId?: string;
}

const npcFocus = signal<NpcFocus | null>(null);
/** The stage the guests sheet was opened for; `null` means the current stage (reactive). */
export const activeNpc: Accessor<NpcFocus | null> = npcFocus;

/** Opens the guests sheet for `stageId` (and optionally highlights `npcId`). */
export function openNpcSheet(stageId: string, npcId?: string): void {
  batch(() => {
    npcFocus.set({ stageId, npcId });
    sheet.open('npc');
    sidebarOpen.set(false);
  });
}

/** Full-screen moments that interrupt the shell (rendered by `OverlayHost`). */
export type ActiveOverlay =
  | { kind: 'title' }
  | { kind: 'prologue' }
  | { kind: 'onboarding' }
  | { kind: 'faint' }
  | {
      kind: 'alarm';
      id?: string;
      time: string;
      alarmType: string;
      snoozeMin?: number;
    }
  | {
      kind: 'questClear';
      heading?: string;
      title: string;
      praise?: string;
      rewardSummary?: string;
    };
const overlay = signal<ActiveOverlay | null>(null);
export const activeOverlay: Accessor<ActiveOverlay | null> = overlay;
export function showOverlay(next: ActiveOverlay): void {
  overlay.set(next);
}
export function closeOverlay(): void {
  overlay.set(null);
}
