import { expect, open, test } from 'nsh/test';

test('the hamburger opens the sidebar on narrow and wide', async () => {
  for (const width of [390, 1280]) {
    const app = await open('./harness.tsx', { width, height: 844, platform: 'windows' });
    await app.waitFor('id:open-sidebar');
    await app.press('id:open-sidebar');
    await app.waitFor('id:sidebar');
    expect(app.count('id:sidebar >> id:sidebar-memory')).toBe(1);
    expect(app.shows('id:sidebar-history')).toBe(false);
    expect(app.shows('id:mobile-tab-bar')).toBe(false);
    expect(app.shows('id:side-menu')).toBe(false);
  }
});

test('choosing a sidebar entry opens its view and closes the sidebar', async () => {
  const app = await open('./harness.tsx', { width: 390, height: 844, platform: 'windows' });
  await app.waitFor('id:open-sidebar');
  await app.press('id:open-sidebar');
  await app.waitFor('id:sidebar');
  await app.press('id:sidebar-memory');
  await app.waitFor('id:view-memory');
  await app.waitUntil(() => !app.shows('id:sidebar'));
});

test('the gold chip opens the inventory sheet and the sidebar no longer lists quick sheets', async () => {
  const app = await open('./harness.tsx', { width: 390, height: 844, platform: 'windows' });
  await app.waitFor('id:gold-chip');
  await app.press('id:gold-chip');
  await app.waitFor('id:sheet-inventory');
  await app.drag('id:quick-sheet', { y: 500 });
  await app.waitUntil(() => !app.shows('id:sheet-inventory'));

  await app.press('id:open-sidebar');
  await app.waitFor('id:sidebar');
  expect(app.count('id:sidebar >> id:sidebar-inv')).toBe(0);
  expect(app.count('id:sidebar >> id:sidebar-lang')).toBe(0);
});

test('the rail opens missions and toggles the studio dock in place of the dialogue box', async () => {
  const app = await open('./harness.tsx', { width: 390, height: 844, platform: 'windows' });
  await app.waitFor('id:rail-quest');
  await app.waitFor('id:rail-hide-hud');
  await app.waitFor('id:rail-settings');
  await app.press('id:rail-quest');
  await app.waitFor('id:view-quest');
  await app.back();
  await app.waitUntil(() => !app.shows('id:view-sheet'));

  await app.press('id:rail-studio');
  await app.waitFor('text:studio:true');
  expect(app.accessibility('id:rail-studio')?.selected).toBe(true);
  // Hovering the on toggle keeps it gold: the off state's dark wash must not win.
  await app.hover('id:rail-studio');
  expect(app.viewStyle('id:rail-studio')?.backgroundColor?.startsWith('#000000')).toBe(false);
  // The dock settles: nothing keeps committing while it sits open.
  await app.wait(500);
  const before = app.workCounts();
  await app.wait(500);
  const after = app.workCounts();
  expect(after.commits - before.commits).toBe(0);
  expect(after.ops - before.ops).toBe(0);
  await app.press('id:emotion-happy');
  expect(app.accessibility('id:emotion-happy')?.selected).toBe(true);
  // Narrow width: tabs scroll while icon-only Stand and Reset stay inside the viewport.
  const tabs = app.layout('id:studio-tabs');
  const posture = app.layout('id:studio-posture');
  const reset = app.layout('id:studio-reset');
  expect(tabs && posture && reset).toBeTruthy();
  expect(tabs!.x + tabs!.width).toBeLessThanOrEqual(posture!.x);
  expect(reset!.x + reset!.width).toBeLessThanOrEqual(390);
  expect(posture!.width).toBe(reset!.width);
  expect(app.shows('id:studio-posture >> text:Stand')).toBe(false);
  expect(app.shows('id:studio-posture >> text:Sit')).toBe(false);
  await app.setViewport(1280, 800);
  await app.waitUntil(
    () => app.shows('id:studio-posture >> text:Stand') || app.shows('id:studio-posture >> text:Sit')
  );

  await app.press('id:rail-studio');
  await app.waitFor('text:studio:false');
});

test('the top bar shows every chip on narrow and wide, with no mode chip', async () => {
  for (const [width, height] of [
    [390, 844],
    [1280, 800],
  ] as const) {
    const app = await open('./harness.tsx', { width, height, platform: 'windows' });
    await app.waitFor('id:top-bar');
    for (const id of ['location-chip', 'tod-toggle', 'stamina-chip', 'gold-chip', 'rail-hide-hud']) {
      expect(app.shows(`id:${id}`)).toBe(true);
    }
    expect(app.shows('id:mode-chip')).toBe(false);
    const hide = app.layout('id:rail-hide-hud');
    const tod = app.layout('id:tod-toggle');
    const stamina = app.layout('id:stamina-chip');
    const gold = app.layout('id:gold-chip');
    expect(tod!.x + tod!.width).toBeLessThanOrEqual(hide!.x);
    expect(stamina!.y).toBeGreaterThanOrEqual(tod!.y + tod!.height);
    expect(gold!.y).toBeGreaterThanOrEqual(stamina!.y + stamina!.height);
    expect(gold!.x).toBe(stamina!.x);
    expect(hide!.x + hide!.width).toBeLessThanOrEqual(width);
  }
});

test('the top bar shows the Rust-owned state once it binds', async () => {
  const app = await open('./harness.tsx', { width: 1280, height: 800, platform: 'windows' });
  await app.waitFor('id:stamina-chip');
  await app.waitUntil(() => /: \d+\/[1-9]\d*$/.test(app.accessibility('id:stamina-chip')?.label ?? ''), {
    timeout: 8000,
  });
  expect(app.shows('id:top-stamina-apples')).toBe(true);
});

test('the avatar stage is created once across route switches and resizes', async () => {
  const app = await open('./harness.tsx', { width: 390, height: 844, platform: 'windows' });
  await app.waitFor('text:stage-mounts:1');
  await app.press('id:rail-quest');
  await app.waitFor('id:view-quest');
  await app.back();
  await app.waitUntil(() => !app.shows('id:view-sheet'));

  await app.press('id:open-sidebar');
  await app.waitFor('id:sidebar');
  await app.press('id:sidebar-world');
  await app.waitFor('id:view-world');
  await app.back();
  await app.waitUntil(() => !app.shows('id:view-world'));

  await app.setViewport(1280, 800);
  await app.press('id:open-sidebar');
  await app.waitFor('id:sidebar');
  await app.press('id:sidebar-skin');
  await app.waitFor('text:studio:true');
  await app.waitUntil(() => !app.shows('id:sidebar'));
  expect(app.shows('id:outfit-crf_skn_002_0001')).toBe(true);
  expect(app.texts()).toContain('stage-mounts:1');
});

test('the time-of-day toggle cycles to the next bucket', async () => {
  const app = await open('./harness.tsx', { width: 1280, height: 800, platform: 'windows' });
  await app.waitFor('id:tod-toggle');
  const order = ['Morning', 'Noon', 'Evening', 'Night'];
  const current = order.find((label) => app.shows(`text:${label}`));
  expect(current).toBeDefined();
  const next = order[(order.indexOf(current ?? 'Morning') + 1) % order.length] ?? 'Morning';
  await app.press('id:tod-toggle');
  await app.waitFor(`text:${next}`);
});

test('toasts appear and can be dismissed', async () => {
  const app = await open('./harness.tsx', { width: 1280, height: 800, platform: 'windows' });
  await app.press('id:probe-toast');
  await app.waitFor('Probe toast');
  await app.press('label:Dismiss');
  await app.waitUntil(() => !app.shows('Probe toast'));
});

test('confirmDialog.ask resolves true on confirm and false on cancel', async () => {
  const app = await open('./harness.tsx', { width: 1280, height: 800, platform: 'windows' });
  await app.press('id:probe-confirm');
  await app.waitFor('Delete save?');
  await app.press('id:confirm-accept');
  await app.waitFor('text:answer:yes');
  await app.press('id:probe-confirm');
  await app.waitFor('Delete save?');
  await app.press('id:confirm-cancel');
  await app.waitFor('text:answer:no');
});

test('the persisted UI language is applied when the app starts', async () => {
  // Saves of its own (`harness.tsx` `dataDir`): other test files rewrite the
  // shared `.ryza-data/` config while they run, which would race this check.
  const options = {
    width: 1280,
    height: 800,
    platform: 'windows' as const,
    host: { params: { dataDir: '.ryza-data/shell-lang-test' } },
  };
  const previous = await open('./harness.tsx', options);
  await previous.waitFor('id:open-sidebar');
  await previous.press('id:probe-lang-en');
  await previous.waitFor('text:saved-lang:en');
  await previous.press('id:open-sidebar');
  await previous.waitFor('text:Quests');
  await previous.back();
  await previous.waitUntil(() => !previous.shows('id:sidebar'));
  await previous.press('id:probe-lang-id');
  await previous.waitFor('text:saved-lang:id');

  const restarted = await open('./harness.tsx', options);
  try {
    await restarted.waitFor('id:open-sidebar');
    await restarted.press('id:open-sidebar');
    await restarted.waitFor('text:Misi', { timeout: 8000 });
    expect(restarted.shows('text:Quests')).toBe(false);
  } finally {
    // Leave the isolated save in English for the next run.
    await restarted.back();
    await restarted.waitUntil(() => !restarted.shows('id:sidebar'));
    await restarted.press('id:probe-lang-en');
    await restarted.waitFor('text:saved-lang:en');
  }
});

test('the idle shell does no work while nothing happens', async () => {
  const app = await open('./harness.tsx', { width: 1280, height: 800, platform: 'windows' });
  await app.waitFor('text:stage-mounts:1');
  await app.waitFor('id:dialogue-box');
  await app.wait(300); // let entry transitions finish
  const before = app.workCounts();
  await app.wait(500);
  const after = app.workCounts();
  // `commits` catches Rust-driven AnimatedRef writes (they send no JS ops);
  // `ops` catches JS signal/AnimatedValue writes.
  expect(after.commits - before.commits).toBe(0);
  expect(after.ops - before.ops).toBe(0);
});

test('hiding the HUD keeps the avatar tappable and Show HUD restores it', async () => {
  const app = await open('./harness.tsx', { width: 390, height: 844, platform: 'windows' });
  await app.waitFor('id:rail-hide-hud');
  await app.press('id:rail-hide-hud');
  await app.waitFor('id:photo-show-hud');
  await app.waitFor('text:hud:true');

  // The choreography must end: once the hide transition settles nothing keeps
  // committing or writing AnimatedValues while idle.
  await app.wait(500);
  const before = app.workCounts();
  await app.wait(500);
  const after = app.workCounts();
  expect(after.commits - before.commits).toBe(0);
  expect(after.ops - before.ops).toBe(0);

  // No full-screen catcher sits over the avatar stage any more: taps reach it
  // (the hidden layers are faded, slid away and take no pointer events).
  expect(app.shows('id:photo-catcher')).toBe(false);
  expect(app.texts()).toContain('hud:true');

  await app.press('id:photo-show-hud');
  await app.waitFor('text:hud:false');
  // A step waits for the app to go quiet, so the rail has slid back in first.
  await app.press('id:rail-quest');
  await app.waitFor('id:view-quest');
});

test('back restores a hidden HUD before leaving', async () => {
  const app = await open('./harness.tsx', { width: 390, height: 844, platform: 'android' });
  await app.waitFor('id:rail-hide-hud');
  await app.press('id:rail-hide-hud');
  await app.waitFor('text:hud:true');
  await app.back();
  await app.waitFor('text:hud:false');
  expect(app.quit()).toBe(false);
});

test('photo mode opens the studio dock; back closes it before restoring the HUD', async () => {
  const app = await open('./harness.tsx', { width: 390, height: 844, platform: 'android' });
  await app.waitFor('id:rail-hide-hud');
  await app.press('id:rail-hide-hud');
  await app.waitFor('text:hud:true');
  await app.press('id:photo-studio');
  await app.waitFor('text:studio:true');
  expect(app.accessibility('id:photo-studio')?.selected).toBe(true);
  await app.press('id:studio-tab-motion');
  await app.waitFor('id:motion-1');
  await app.back();
  await app.waitFor('text:studio:false');
  expect(app.texts()).toContain('hud:true');
  await app.back();
  await app.waitFor('text:hud:false');
});

test('Show HUD closes an open studio dock', async () => {
  const app = await open('./harness.tsx', { width: 390, height: 844, platform: 'windows' });
  await app.waitFor('id:rail-studio');
  await app.press('id:rail-studio');
  await app.waitFor('text:studio:true');
  await app.press('id:rail-hide-hud');
  await app.waitFor('text:hud:true');
  expect(app.texts()).toContain('studio:true');
  await app.press('id:photo-show-hud');
  await app.waitFor('text:hud:false');
  await app.waitFor('text:studio:false');
});

test('hiding the HUD closes the sidebar and the mode popover', async () => {
  const app = await open('./harness.tsx', { width: 390, height: 844, platform: 'windows' });
  await app.waitFor('id:probe-open-mode-popover');
  await app.press('id:probe-open-mode-popover');
  await app.waitFor('text:mode-popover:true');
  await app.waitFor('id:mode-popover');
  // The open popover covers the probe column, so the sidebar opens via its
  // `host` hook.
  await app.host.send('probe-open-sidebar');
  await app.waitFor('id:sidebar');
  // The open sidebar modal covers the probe column, so the hide probe arrives
  // as a `host` event.
  await app.host.send('probe-hide-hud');
  await app.waitUntil(() => !app.shows('id:sidebar'));
  await app.waitFor('text:hud:true');
  await app.waitFor('text:mode-popover:false');
  await app.waitUntil(() => !app.shows('id:mode-popover'));
  await app.press('id:photo-show-hud');
  await app.waitFor('text:hud:false');
  expect(app.shows('id:sidebar')).toBe(false);
  expect(app.shows('id:mode-popover')).toBe(false);
  expect(app.texts()).toContain('mode-popover:false');
});
