// App-level state. Persistent game/config state is owned by Rust
// (`RyzaCore.shellState()`, a `Signal<ShellSnapshot>`); only strictly
// ephemeral UI state (routes, sheets, overlays) lives in TSX signals here.
import { batch, signal, type Accessor } from "nsh";
import { RyzaCore, type ShellSnapshot } from "core";

export type { ShellSnapshot };

export const PRIMARY_VIEWS = ["talk", "world", "quest", "chara", "settings"] as const;
export const SECONDARY_VIEWS = ["history", "memory", "alarm", "daily", "skin", "welcome"] as const;
export const VIEWS = [...PRIMARY_VIEWS, ...SECONDARY_VIEWS] as const;

export type AppView = (typeof VIEWS)[number];
export type PrimaryView = (typeof PRIMARY_VIEWS)[number];

export function isPrimaryView(view: AppView): view is PrimaryView {
  return (PRIMARY_VIEWS as readonly AppView[]).includes(view);
}

const view = signal<AppView>("talk");
/** The route on screen (reactive). */
export const activeView: Accessor<AppView> = view;

/** The secondary-routes drawer of the narrow layout. */
export const drawerOpen = signal(false);
/** The desktop side menu shows icons only. */
export const sideMenuCollapsed = signal(false);

/** Navigates to `next` and closes the drawer. */
export function setView(next: AppView): void {
  batch(() => {
    view.set(next);
    drawerOpen.set(false);
  });
}

export type SheetKind = "mode" | "inv" | "status" | "npc" | "lang";
const sheet = signal<SheetKind | null>(null);
/** The quick sheet open over the shell, if any (reactive). */
export const activeSheet: Accessor<SheetKind | null> = sheet;
export function openSheet(kind: SheetKind): void {
  sheet.set(kind);
}
export function closeSheet(): void {
  sheet.set(null);
}

/** Full-screen moments that interrupt the shell (rendered by the views that own them). */
export type ActiveOverlay =
  | { kind: "faint" }
  | { kind: "alarm"; time: string; alarmType: string }
  | { kind: "questClear"; title: string; praise?: string };
const overlay = signal<ActiveOverlay | null>(null);
export const activeOverlay: Accessor<ActiveOverlay | null> = overlay;
export function showOverlay(next: ActiveOverlay): void {
  overlay.set(next);
}
export function closeOverlay(): void {
  overlay.set(null);
}

/** Shown until Rust publishes the persisted state. */
export const DEFAULT_SHELL: ShellSnapshot = {
  stamina: 0,
  maxStamina: 0,
  money: 0,
  level: 1,
  stage: "",
  stageName: "",
  tod: "aft",
  skin: "",
  posture: "",
  mode: "chat",
  day: 1,
  rim: true,
  nsfwActive: false,
  lang: "en",
};

const shellAccessor = signal<Accessor<ShellSnapshot> | null>(null);

/** The Rust-owned shell state (reactive): stamina, gold, stage, time of day, outfit. */
export function shell(): ShellSnapshot {
  const accessor = shellAccessor();
  return accessor ? accessor() : DEFAULT_SHELL;
}

/** Binds the Rust `Signal<ShellSnapshot>`; call once at startup. Resolves when state is live. */
export async function bindCoreState(): Promise<void> {
  shellAccessor.set(await RyzaCore.shellState());
}

export const TIMES_OF_DAY = ["mor", "aft", "eve", "ngt"] as const;
export type TimeOfDayCode = (typeof TIMES_OF_DAY)[number];

/** Narrows a Rust time-of-day code; unknown codes read as afternoon, as Rust does. */
export function timeOfDayCode(raw: string): TimeOfDayCode {
  return TIMES_OF_DAY.find((code) => code === raw) ?? "aft";
}

/** The next bucket in the cycle, wrapping night to morning. */
export function nextTimeOfDay(current: TimeOfDayCode): TimeOfDayCode {
  return TIMES_OF_DAY[(TIMES_OF_DAY.indexOf(current) + 1) % TIMES_OF_DAY.length] ?? "aft";
}

/** Persists the time of day in Rust; the shell snapshot republishes. */
export function setTimeOfDay(tod: TimeOfDayCode): Promise<void> {
  return RyzaCore.setTimeOfDay(tod);
}
