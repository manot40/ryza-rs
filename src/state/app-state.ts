// App-level state. Persistent game/config state is owned by Rust
// (`RyzaCore.shellState()`, a `Signal<ShellSnapshot>`); only strictly
// ephemeral UI state (routes, sheets, overlays) lives in TSX signals here.
import { batch, effect, signal, untracked, type Accessor } from "nsh";
import { availableLocales, setLocale } from "nsh/i18n";
import {
  RyzaCore,
  type AlarmSnapshot,
  type ConfigSnapshot,
  type DailySnapshot,
  type GameSnapshot,
  type LongMemSnapshot,
  type MemorySnapshot,
  type NsfwSnapshot,
  type OnboardingSnapshot,
  type QuestSnapshot,
  type SessionSnapshot,
  type ShellSnapshot,
  type WelcomeSnapshot,
} from "core";

export type {
  AlarmSnapshot,
  ConfigSnapshot,
  DailySnapshot,
  GameSnapshot,
  LongMemSnapshot,
  MemorySnapshot,
  NsfwSnapshot,
  OnboardingSnapshot,
  QuestSnapshot,
  SessionSnapshot,
  ShellSnapshot,
  WelcomeSnapshot,
};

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
const lastSheet = signal<SheetKind>("status");
/** The quick sheet open over the shell, if any (reactive). */
export const activeSheet: Accessor<SheetKind | null> = sheet;
/** The last quick sheet opened; its content stays while the sheet animates closed (reactive). */
export const shownSheet: Accessor<SheetKind> = lastSheet;
export function openSheet(kind: SheetKind): void {
  batch(() => {
    if (kind !== "npc") npcFocus.set(null);
    lastSheet.set(kind);
    sheet.set(kind);
  });
}
export function closeSheet(): void {
  sheet.set(null);
}

/** Closes the drawer and opens the language sheet over the shell. */
export function openLanguageSheet(): void {
  batch(() => {
    drawerOpen.set(false);
    openSheet("lang");
  });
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
/** Opens the guests sheet for `stageId` (and highlights `npcId`). */
export function openNpcSheet(stageId: string, npcId?: string): void {
  batch(() => {
    npcFocus.set({ stageId, npcId });
    lastSheet.set("npc");
    sheet.set("npc");
  });
}

/** Full-screen moments that interrupt the shell (rendered by `OverlayHost`). */
export type ActiveOverlay =
  | { kind: "title" }
  | { kind: "prologue" }
  | { kind: "onboarding" }
  | { kind: "faint" }
  | { kind: "alarm"; id?: string; time: string; alarmType: string; snoozeMin?: number }
  | { kind: "questClear"; heading?: string; title: string; praise?: string; rewardSummary?: string };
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
  stageSkin: "",
  mode: "chat",
  day: 1,
  rim: true,
  nsfwActive: false,
  lang: "en",
};

/**
 * A Rust-owned `Signal<T>` bound after startup: reads fall back to `fallback`
 * until the accessor arrives, then track the Rust value.
 */
function rustState<T>(fallback: T) {
  const bound = signal<Accessor<T> | null>(null);
  return {
    read: (): T => {
      const accessor = bound();
      return accessor ? accessor() : fallback;
    },
    bind: (accessor: Accessor<T>): void => bound.set(accessor),
  };
}

const shellState = rustState(DEFAULT_SHELL);
/** The Rust-owned shell state (reactive): stamina, gold, stage, time of day, outfit. */
export const shell = shellState.read;

const configState = rustState<ConfigSnapshot>({
  lang: "en",
  voice: true,
  volume: 1,
  textSpeed: 0,
  vibration: true,
  fullscreen: false,
  rim: true,
  nsfwEnabled: false,
  showBubble: true,
  stt: "off",
  autoSend: false,
  autoSendDelay: 0,
  npcFrequency: "normal",
  bargeIn: false,
  showOriginal: false,
  quickCollapsed: false,
  timeMode: "real",
  flowSpeed: 1,
  cheat: false,
  maxFps: "auto",
  lowRamTextureCap: false,
  voiceLang: "auto",
  llmLang: "auto",
  ttsLang: "auto",
  memoryEnabled: true,
  bgmVolume: 0,
  ambientVolume: 0,
  voiceVolume: 0,
  seVolume: 0,
  playerName: "",
  callMe: "",
  style: "voice",
  welcomeDay: 0,
  onboardingDone: false,
});
/** Preferences (reactive, no provider secrets). */
export const config = configState.read;

const gameState = rustState<GameSnapshot>({
  stamina: 0,
  maxStamina: 0,
  money: 0,
  level: 1,
  expTotal: 0,
  expInto: 0,
  expSpan: 1,
  sailed: false,
  bagYou: "normal",
  bagRyza: "normal",
  bagYouCap: 12,
  bagRyzaCap: 12,
  inventory: [],
  ryzaInventory: [],
  metCharas: [],
  stage: "",
  stageName: "",
  fieldId: "",
  areaId: "",
  welcomeActivity: [],
});
/** Progress, bags and the current location (reactive). */
export const game = gameState.read;

const nsfwState = rustState<NsfwSnapshot>({ enabled: false, active: false, screenFact: "" });
/** The alternate-texture toggle (reactive). */
export const nsfw = nsfwState.read;

const questsState = rustState<QuestSnapshot>({ chainNo: 1, step: 0, sideStep: 0 });
/** Quest progress (reactive). */
export const quests = questsState.read;

const memoryState = rustState<MemorySnapshot>({ pendingCount: 0, sessions: [], summaries: [] });
/** Working memory (reactive). */
export const memory = memoryState.read;

const longmemState = rustState<LongMemSnapshot>({ updatedAt: "", digest: "", entries: [], pendingCount: 0 });
/** Long-term memory (reactive). */
export const longmem = longmemState.read;

const sessionState = rustState<SessionSnapshot>({ history: [], slots: [] });
/** Chat history and save slots (reactive). */
export const session = sessionState.read;

const alarmState = rustState<AlarmSnapshot>({ items: [] });
/** Alarms (reactive). */
export const alarms = alarmState.read;

const dailyState = rustState<DailySnapshot>({ lastDate: "", streak: 0, claimedDays: [] });
/** Daily-login progress (reactive). */
export const daily = dailyState.read;

const welcomeState = rustState<WelcomeSnapshot>({ day: 0, claimed: [], milestones: [] });
/** Welcome-mission progress (reactive). */
export const welcome = welcomeState.read;

const onboardingState = rustState<OnboardingSnapshot>({
  stage: "title",
  questionIndex: 0,
  prologueIndex: 1,
  tutorialIndex: 0,
  done: false,
});
/** Onboarding progress (reactive). */
export const onboarding = onboardingState.read;

/** Applies a persisted language to the catalogs; unknown tags keep the current one. */
function applyLanguage(lang: string): void {
  untracked(() => {
    if (availableLocales().includes(lang)) setLocale(lang);
  });
}

/**
 * Binds every Rust `Signal<T>` and applies the persisted UI language (then
 * keeps the catalogs in step with it); call once at startup. Resolves when
 * state is live.
 */
export async function bindCoreState(): Promise<void> {
  const [shellAccessor, configAccessor, gameAccessor, nsfwAccessor, questsAccessor, memoryAccessor] =
    await Promise.all([
      RyzaCore.shellState(),
      RyzaCore.configState(),
      RyzaCore.gameState(),
      RyzaCore.nsfwState(),
      RyzaCore.questsState(),
      RyzaCore.memoryState(),
    ]);
  const [longmemAccessor, sessionAccessor, alarmAccessor, dailyAccessor, welcomeAccessor, onboardingAccessor] =
    await Promise.all([
      RyzaCore.longmemState(),
      RyzaCore.sessionState(),
      RyzaCore.alarmState(),
      RyzaCore.dailyState(),
      RyzaCore.welcomeState(),
      RyzaCore.onboardingState(),
    ]);
  batch(() => {
    shellState.bind(shellAccessor);
    configState.bind(configAccessor);
    gameState.bind(gameAccessor);
    nsfwState.bind(nsfwAccessor);
    questsState.bind(questsAccessor);
    memoryState.bind(memoryAccessor);
    longmemState.bind(longmemAccessor);
    sessionState.bind(sessionAccessor);
    alarmState.bind(alarmAccessor);
    dailyState.bind(dailyAccessor);
    welcomeState.bind(welcomeAccessor);
    onboardingState.bind(onboardingAccessor);
  });
  effect(() => applyLanguage(shell().lang));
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
