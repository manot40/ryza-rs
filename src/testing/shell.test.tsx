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
  expect(app.shows('id:sidebar-avatar')).toBe(true);
  expect(app.shows('id:sidebar-days')).toBe(true);
  expect(app.shows('id:sidebar-close')).toBe(false);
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
  // The labels come in at the wide breakpoint (`layout.ts` `WIDE_BREAKPOINT`).
  await app.setViewport(672, 800);
  await app.waitUntil(
    () => app.shows('id:studio-posture >> text:Stand') || app.shows('id:studio-posture >> text:Sit')
  );

  await app.press('id:rail-studio');
  await app.waitFor('text:studio:false');
});

test('the HUD shows every chip on narrow and wide, with no mode chip', async () => {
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

    // Stamina and gold form the left rail, level with the right one; both stay
    // inside the centred column the top bar uses.
    expect(app.count('id:left-rail-menus >> id:stamina-chip')).toBe(1);
    expect(app.count('id:left-rail-menus >> id:gold-chip')).toBe(1);
    const left = app.layout('id:left-rail-menus')!;
    const right = app.layout('id:right-rail-menus')!;
    const column = app.layout('id:top-bar')!;
    expect(left.y).toBe(right.y);
    expect(left.x + left.width).toBeLessThan(right.x);
    expect(left.x).toBeGreaterThan(column.x);
    expect(right.x + right.width).toBeLessThan(column.x + column.width);
  }
});

test('the empty space of the rails and photo controls passes taps through', async () => {
  // Those layers alone over one full-screen button, which stands in for the stage.
  const app = await open('./harness.tsx', {
    width: 390,
    height: 844,
    platform: 'windows',
    host: { params: { underRail: true } },
  });
  await app.waitFor('id:gold-chip');
  const gold = app.layout('id:gold-chip')!;
  const [quest, studio] = [app.layout('id:rail-quest')!, app.layout('id:rail-studio')!];
  // A press rejects (`ERR_NSH_TEST_COVERED`) when another view sits over that point.
  const points = [
    // Below the gold chip, still level with the right rail.
    { x: gold.x + gold.width / 2, y: gold.y + gold.height + 20 },
    // The gap between two right-rail buttons.
    { x: quest.x + quest.width / 2, y: (quest.y + quest.height + studio.y) / 2 },
  ];
  for (const position of points) {
    await app.press('id:under-rail', { position });
  }

  // Photo mode: the row the two buttons sit in, left of them.
  await app.host.send('probe-hide-hud');
  await app.waitFor('id:photo-show-hud');
  const show = app.layout('id:photo-show-hud')!;
  await app.press('id:under-rail', { position: { x: 40, y: show.y + show.height / 2 } });
});

test('the location name stays inside its chip when the top bar runs out of room', async () => {
  // 300 px is too narrow for the default stage's name, with or without `.assets/`.
  for (const width of [300, 390]) {
    const app = await open('./harness.tsx', { width, height: 844, platform: 'windows' });
    await app.waitFor('id:location-name');
    const chip = app.layout('id:location-chip')!;
    const name = app.layout('id:location-name')!;
    const tod = app.layout('id:tod-toggle')!;
    const hide = app.layout('id:rail-hide-hud')!;
    expect(name.x).toBeGreaterThan(chip.x);
    expect(name.x + name.width).toBeLessThan(chip.x + chip.width);
    expect(chip.x + chip.width).toBeLessThanOrEqual(tod.x);
    expect(tod.x + tod.width).toBeLessThanOrEqual(hide.x);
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

test('photo mode toggles the dialogue box, swaps with studio, and back closes it before restoring the HUD', async () => {
  const app = await open('./harness.tsx', { width: 390, height: 844, platform: 'android' });
  await app.waitFor('id:rail-hide-hud');
  await app.press('id:rail-hide-hud');
  await app.waitFor('text:hud:true');
  await app.waitFor('text:photo-dialogue:false');

  // Toggle the dialogue box on while HUD stays hidden.
  await app.press('id:photo-dialogue');
  await app.waitFor('text:photo-dialogue:true');
  expect(app.accessibility('id:photo-dialogue')?.selected).toBe(true);
  expect(app.texts()).toContain('hud:true');

  // Opening studio swaps out the photo dialogue box; toggling dialogue back swaps studio out.
  await app.press('id:photo-studio');
  await app.waitFor('text:studio:true');
  await app.waitFor('text:photo-dialogue:false');
  await app.press('id:photo-dialogue');
  await app.waitFor('text:photo-dialogue:true');
  await app.waitFor('text:studio:false');

  // Hardware back closes the dialogue box first, then restores the HUD.
  await app.back();
  await app.waitFor('text:photo-dialogue:false');
  expect(app.texts()).toContain('hud:true');
  await app.back();
  await app.waitFor('text:hud:false');
});

test('Show HUD keeps an open studio dock until closed manually', async () => {
  const app = await open('./harness.tsx', { width: 390, height: 844, platform: 'windows' });
  await app.waitFor('id:rail-studio');
  await app.press('id:rail-studio');
  await app.waitFor('text:studio:true');
  await app.press('id:rail-hide-hud');
  await app.waitFor('text:hud:true');
  expect(app.texts()).toContain('studio:true');
  await app.press('id:photo-show-hud');
  await app.waitFor('text:hud:false');
  expect(app.texts()).toContain('studio:true');
  await app.press('id:rail-studio');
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

test('studio motion tab lists #1-#7 standing and #1-#34 sitting, persists on close, and resets via auto', async () => {
  const app = await open('./harness.tsx', {
    width: 1280,
    height: 800,
    platform: 'windows',
    host: { params: { dataDir: '.ryza-data/shell-studio-pose-test' } },
  });
  await app.waitFor('id:rail-studio');
  await app.press('id:rail-studio');
  await app.waitFor('text:studio:true');
  await app.press('id:studio-tab-motion');
  await app.waitFor('id:pose-auto');
  await app.waitFor('id:motion-1');
  expect(app.shows('text:#1')).toBe(true);
  expect(app.accessibility('id:pose-auto')?.selected).toBe(true);
  expect(app.accessibility('id:motion-1')?.selected).toBe(false);

  // Cycle posture until sitting so all 34 sitting idle poses appear.
  for (let i = 0; i < 3 && !app.shows('id:motion-34'); i++) {
    await app.press('id:studio-posture');
    await app.wait(50);
  }
  await app.waitFor('id:motion-34');
  expect(app.shows('text:#34')).toBe(true);

  await app.press('id:motion-1');
  await app.waitUntil(() => app.accessibility('id:motion-1')?.selected === true);
  expect(app.accessibility('id:pose-auto')?.selected).toBe(false);

  // Closing and reopening Studio keeps the last picked pose.
  await app.press('id:rail-studio');
  await app.waitFor('text:studio:false');
  await app.press('id:rail-studio');
  await app.waitFor('text:studio:true');
  await app.waitFor('id:motion-1');
  expect(app.accessibility('id:motion-1')?.selected).toBe(true);
  expect(app.accessibility('id:pose-auto')?.selected).toBe(false);

  // Unrelated shell changes (here the rim light) leave the pin alone.
  await app.press('id:studio-tab-display');
  await app.waitFor('id:studio-rim');
  const rim = app.accessibility('id:studio-rim')?.selected;
  await app.press('id:studio-rim');
  await app.waitUntil(() => app.accessibility('id:studio-rim')?.selected !== rim);
  await app.press('id:studio-tab-motion');
  await app.waitFor('id:motion-1');
  expect(app.accessibility('id:motion-1')?.selected).toBe(true);

  // Pressing Auto manually resets back to automatic idle cycling.
  await app.press('id:pose-auto');
  await app.waitUntil(() => app.accessibility('id:pose-auto')?.selected === true);
  expect(app.accessibility('id:motion-1')?.selected).toBe(false);
});

test('studio gesture tab lists standing and sitting presets, persists on close, and resets via auto', async () => {
  const app = await open('./harness.tsx', {
    width: 1280,
    height: 800,
    platform: 'windows',
    host: { params: { dataDir: '.ryza-data/shell-studio-gesture-test' } },
  });
  await app.waitFor('id:rail-studio');
  await app.press('id:rail-studio');
  await app.waitFor('text:studio:true');
  await app.press('id:studio-tab-gesture');
  await app.waitFor('id:gesture-auto');
  expect(app.accessibility('id:gesture-auto')?.selected).toBe(true);

  // Standing rig shows hands-behind-back (`grp_fg_004`) and sway (`grp_eh_11`).
  // An earlier run left its posture in the data dir.
  for (let i = 0; i < 3 && !app.shows('id:gesture-grp_fg_004'); i++) {
    await app.press('id:studio-posture');
    await app.wait(50);
  }
  await app.waitFor('id:gesture-grp_fg_004');
  await app.press('id:gesture-grp_fg_004');
  await app.waitUntil(() => app.accessibility('id:gesture-grp_fg_004')?.selected === true);
  expect(app.accessibility('id:gesture-auto')?.selected).toBe(false);

  // Closing and reopening Studio keeps the last picked gesture.
  await app.press('id:rail-studio');
  await app.waitFor('text:studio:false');
  await app.press('id:rail-studio');
  await app.waitFor('text:studio:true');
  await app.waitFor('id:gesture-grp_fg_004');
  expect(app.accessibility('id:gesture-grp_fg_004')?.selected).toBe(true);

  // Pressing Auto resets back to automatic gestures.
  await app.press('id:gesture-auto');
  await app.waitUntil(() => app.accessibility('id:gesture-auto')?.selected === true);

  // Cycling to sitting switches the preset list to sitting gestures (`grp_b_05`).
  for (let i = 0; i < 3 && !app.shows('id:gesture-grp_b_05'); i++) {
    await app.press('id:studio-posture');
    await app.wait(50);
  }
  await app.waitFor('id:gesture-grp_b_05');
});
