import { expect, open, test, type App, type OpenOptions } from 'nsh/test';
import { normalizeAppleFills } from '../components/StaminaAppleRow';

type Json = Record<string, any>;

function probe(app: App, prefix: string): Json {
  const line = app.texts().find((text) => text.startsWith(prefix)) ?? '';
  return JSON.parse(line.slice(prefix.length)) as Json;
}

test('apple fills are always five numbers in 0..1', () => {
  expect(normalizeAppleFills(undefined)).toEqual([0, 0, 0, 0, 0]);
  expect(normalizeAppleFills([1, 0.5])).toEqual([1, 0.5, 0, 0, 0]);
  expect(normalizeAppleFills([Number.NaN, -1, 2, 1, 1, 1])).toEqual([0, 0, 1, 1, 1]);
});

const shellOf = (app: App): Json => probe(app, 'shell:');
const configOf = (app: App): Json => probe(app, 'config:');
const gameOf = (app: App): Json => probe(app, 'game:');

function hasText(app: App, needle: string): boolean {
  return app.texts().some((text) => text.includes(needle));
}

/** `overlay:<kind>|sheet:<kind>` as a pair. */
function ui(app: App): { overlay: string; sheet: string } {
  const line = app.texts().find((text) => text.startsWith('overlay:')) ?? 'overlay:none|sheet:none';
  const [overlay = '', sheet = ''] = line.split('|').map((part) => part.split(':')[1] ?? '');
  return { overlay, sheet };
}

/** Opens the harness over an isolated, factory-reset data dir. */
async function openHarness(name: string, options: OpenOptions = {}): Promise<App> {
  const app = await open('./overlays-sheets-harness.tsx', {
    width: 1200,
    height: 900,
    platform: 'windows',
    ...options,
    host: { params: { dataDir: `.ryza-data/overlays-sheets-test/${name}` } },
  });
  await app.waitFor('text:ready:yes', { timeout: 8000 });
  await app.waitFor('id:app-shell', { timeout: 8000 });
  return app;
}

async function openSheetFromProbe(app: App, probeID: string, sheetID: string): Promise<void> {
  await app.press(`id:${probeID}`);
  await app.waitFor(`id:${sheetID}`, { timeout: 8000 });
}

/** Closes the open sheet the way a user does: a swipe down on its panel. */
async function closeSheet(app: App, sheetID: string): Promise<void> {
  await app.drag('id:quick-sheet', { y: 500 });
  await app.waitUntil(() => !app.shows(`id:${sheetID}`), { timeout: 8000 });
}

test('every quick sheet opens with its content and closes cleanly', async () => {
  const app = await openHarness('sheets');
  const sheets = [
    ['probe-open-status', 'sheet-status'],
    ['probe-open-inv', 'sheet-inventory'],
    ['probe-open-npc', 'sheet-npc'],
  ] as const;
  for (const [trigger, sheetID] of sheets) {
    await openSheetFromProbe(app, trigger, sheetID);
    const box = app.layout('id:quick-sheet');
    const content = app.layout(`id:${sheetID}`);
    expect(box).toBeTruthy();
    expect(box!.width).toBeLessThanOrEqual(520);
    expect(content).toBeTruthy();
    expect(content!.clipped).toBe(false);
    expect(box!.height).toBeGreaterThan(content!.height);
    await closeSheet(app, sheetID);
    expect(ui(app).sheet).toBe('none');
  }
});

test('the status sheet reports level, exp and stamina, and offers sleep once stamina is spent', async () => {
  const app = await openHarness('status');
  await openSheetFromProbe(app, 'probe-open-status', 'sheet-status');
  await app.waitFor('id:status-level');
  expect(app.shows('id:status-stamina-apples')).toBe(true);
  expect(hasText(app, 'Lv.1')).toBe(true);
  expect(app.shows('id:status-sleep')).toBe(false);
  await closeSheet(app, 'sheet-status');

  await app.press('id:probe-drain');
  await app.waitUntil(() => gameOf(app).stamina === 0, { timeout: 8000 });
  await openSheetFromProbe(app, 'probe-open-status', 'sheet-status');
  await app.waitFor('id:status-sleep');
  await app.press('id:status-sleep');
  await app.waitUntil(() => gameOf(app).stamina === gameOf(app).max, { timeout: 8000 });
  await app.waitUntil(() => ui(app).sheet === 'none', { timeout: 8000 });
  expect(shellOf(app).day).toBe(2);
});

test('the inventory sheet switches between the two bags and shows capacity', async () => {
  const app = await openHarness('inventory');
  await openSheetFromProbe(app, 'probe-open-inv', 'sheet-inventory');
  await app.waitFor('id:bag-capacity');
  expect(hasText(app, '/ 12')).toBe(true);
  expect(app.shows('id:bag-items') || app.shows('id:bag-empty')).toBe(true);
  await app.press('id:bag-ryza');
  await app.waitUntil(() => app.shows('id:bag-items') || app.shows('id:bag-empty'));
  await app.press('id:bag-you');
  await app.waitFor('id:bag-capacity');
});

test('the mode popover persists the conversation mode and output style', async () => {
  const app = await openHarness('mode');
  expect(shellOf(app).mode).toBe('chat');
  await app.press('id:mode-trigger');
  await app.waitFor('id:mode-popover');
  expect(hasText(app, 'Relaxed everyday chat')).toBe(true);
  await app.press('id:mode-option-story');
  await app.waitUntil(() => !app.shows('id:mode-popover'), { timeout: 8000 });
  await app.waitUntil(() => shellOf(app).mode === 'story', { timeout: 8000 });
  await app.waitFor('text:Story');
  await app.press('id:mode-trigger');
  await app.waitFor('id:mode-popover');
  await app.press('id:style-option-text');
  await app.waitUntil(() => configOf(app).style === 'text', { timeout: 8000 });
});

test("the guests sheet names its stage and lists or explains today's guests", async () => {
  const app = await openHarness('npc');
  await openSheetFromProbe(app, 'probe-open-npc-stage', 'sheet-npc');
  await app.waitFor('id:npc-stage');
  await app.waitUntil(() => app.texts().some((text) => text.startsWith('Guests in')), { timeout: 8000 });
  await closeSheet(app, 'sheet-npc');
});

test('an open guests sheet refreshes its map when the time of day changes', async () => {
  const app = await openHarness('npc-tod');
  await openSheetFromProbe(app, 'probe-open-npc-stage', 'sheet-npc');
  await app.waitUntil(() => shellOf(app).mapQueries > 0, { timeout: 8000 });
  const { mapQueries, tod } = shellOf(app);
  await app.host.send('probe-next-tod');
  await app.waitUntil(() => shellOf(app).tod !== tod, { timeout: 8000 });
  await app.waitUntil(() => shellOf(app).mapQueries > mapQueries, { timeout: 8000 });
  expect(app.shows('id:sheet-npc')).toBe(true);
});

test('the real clock moves the time of day and leaves a chosen one alone', async () => {
  const app = await openHarness('clock', { clock: { time: new Date(2026, 11, 23, 22) } });
  await app.waitUntil(() => shellOf(app).tod === 'ngt', { timeout: 8000 });
  app.clock!.setSystemTime(new Date(2026, 11, 24, 8));
  await app.clock!.runFor(31_000);
  expect(shellOf(app).tod).toBe('mor');

  await app.press('id:tod-toggle');
  await app.waitUntil(() => shellOf(app).tod === 'aft', { timeout: 8000 });
  await app.clock!.runFor(31_000);
  expect(shellOf(app).tod).toBe('aft');
});

test('title, prologue and onboarding flow saves the profile and finishes onboarding', async () => {
  const app = await openHarness('onboarding');
  expect(configOf(app).onboardingDone).toBe(false);
  await app.press('id:probe-title');
  await app.waitFor('id:overlay-title');
  await app.press('id:title-start');
  await app.waitFor('id:overlay-prologue');
  await app.press('id:prologue-next');
  await app.waitUntil(() => hasText(app, '2 / 4'));
  await app.press('id:prologue-skip');
  await app.waitFor('id:overlay-onboarding');

  // A name is required before the wizard moves on.
  await app.press('id:onboarding-next');
  await app.waitFor('text:Please enter your name first.');
  expect(app.shows('id:onboarding-name')).toBe(true);

  await app.type('id:onboarding-name', 'Kevin');
  await app.press('id:onboarding-next');
  await app.waitFor('id:onboarding-call-me');
  await app.type('id:onboarding-call-me', 'Kev');
  await app.press('id:onboarding-next');
  await app.waitFor('id:onboarding-interests');
  await app.type('id:onboarding-interests', 'baking');
  await app.press('id:onboarding-next');
  await app.waitUntil(() => ui(app).overlay === 'none', { timeout: 8000 });

  await app.waitUntil(() => configOf(app).onboardingDone === true, { timeout: 8000 });
  expect(configOf(app).playerName).toBe('Kevin');
  expect(configOf(app).callMe).toBe('Kev');
  expect(app.texts()).toContain('onboarding:done');
});

test("a returning player's title screen closes straight into the shell", async () => {
  const app = await openHarness('title-returning');
  await app.press('id:probe-title');
  await app.waitFor('id:overlay-title');
  await app.press('id:title-start');
  await app.waitFor('id:overlay-prologue');
  await app.press('id:prologue-skip');
  await app.waitFor('id:onboarding-skip');
  await app.press('id:onboarding-skip');
  await app.waitUntil(() => configOf(app).onboardingDone === true, { timeout: 8000 });
  await app.press('id:probe-title');
  await app.waitFor('id:overlay-title');
  await app.waitFor('text:Continue');
  await app.press('id:title-start');
  await app.waitUntil(() => ui(app).overlay === 'none', { timeout: 8000 });
});

test('the alarm overlay shows its time and type, snoozes and dismisses', async () => {
  const app = await openHarness('alarm');
  await app.press('id:probe-alarm');
  await app.waitFor('id:overlay-alarm');
  expect(app.texts()).toContain('07:30');
  expect(app.texts()).toContain('Good Morning');
  await app.press('id:alarm-snooze');
  await app.waitUntil(() => ui(app).overlay === 'none', { timeout: 8000 });

  await app.press('id:probe-alarm');
  await app.waitFor('id:overlay-alarm');
  await app.press('id:alarm-dismiss');
  await app.waitUntil(() => !app.shows('id:overlay-alarm'), { timeout: 8000 });
  expect(ui(app).overlay).toBe('none');
});

test("the faint overlay's rest at home refills stamina and closes", async () => {
  const app = await openHarness('faint');
  await app.press('id:probe-drain');
  await app.waitUntil(() => gameOf(app).stamina === 0, { timeout: 8000 });
  await app.press('id:probe-faint');
  await app.waitFor('id:overlay-faint');
  await app.press('id:faint-rest');
  await app.waitUntil(() => gameOf(app).stamina === gameOf(app).max && gameOf(app).max > 0, {
    timeout: 8000,
  });
  await app.waitUntil(() => ui(app).overlay === 'none', { timeout: 8000 });
  expect(shellOf(app).day).toBe(2);

  await app.press('id:probe-faint');
  await app.waitFor('id:overlay-faint');
  await app.press('id:faint-dismiss');
  await app.waitUntil(() => ui(app).overlay === 'none', { timeout: 8000 });
});

test('the quest clear overlay shows the claim and dismisses; the fx canvases never block the shell', async () => {
  const app = await openHarness('clear-fx');
  await app.waitFor('id:fx-confetti');
  await app.waitFor('id:fx-fire');

  await app.press('id:probe-clear');
  await app.waitFor('id:overlay-quest-clear');
  expect(app.texts()).toContain('Gather Herbs');
  expect(app.texts()).toContain('Well done!');
  expect(app.texts()).toContain('+40 EXP · +100 G');
  await app.press('id:clear-ok');
  await app.waitUntil(() => !app.shows('id:overlay-quest-clear'), { timeout: 8000 });

  // Confetti and embers are over the shell, yet its controls still take presses.
  await app.press('id:probe-confetti');
  await app.press('id:probe-fire-on');
  await app.press('id:stamina-chip');
  await app.waitFor('id:sheet-status');
  await closeSheet(app, 'sheet-status');
  await app.press('id:probe-fire-off');
  expect(app.shows('id:fx-confetti')).toBe(true);
  expect(app.shows('id:fx-fire')).toBe(true);
});

test('the confirm overlay resolves true on accept and false on cancel', async () => {
  const app = await openHarness('confirm');
  await app.press('id:probe-confirm');
  await app.waitFor('id:overlay-confirm');
  await app.press('id:confirm-accept');
  await app.waitFor('text:answer:yes');
  await app.press('id:probe-confirm');
  await app.waitFor('id:confirm-cancel');
  await app.press('id:confirm-cancel');
  await app.waitFor('text:answer:no');
});
