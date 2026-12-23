import { expect, open, test, type App } from 'nsh/test';

/** `probe-state` fields as a map (`stage`, `day`, `stamina`, ...). */
function probe(app: App): Record<string, string> {
  const line = app.texts().find((text) => text.startsWith('stage=')) ?? '';
  return Object.fromEntries(line.split('|').map((pair) => pair.split('=') as [string, string]));
}

function hasText(app: App, needle: string): boolean {
  return app.texts().some((text) => text.includes(needle));
}

/** How many of the fixture's chat-log rows (`hv-1..3`) are on screen. */
function chatLogRows(app: App): number {
  return ['hv-1', 'hv-2', 'hv-3'].filter((id) => app.shows(`id:chat-log-row-${id}`)).length;
}

/** The alarm ids the harness probe lists. */
function alarmIds(app: App): string[] {
  const line = app.texts().find((text) => text.startsWith('alarm-ids:')) ?? 'alarm-ids:';
  return line
    .slice('alarm-ids:'.length)
    .split(',')
    .filter((id) => id.length > 0);
}

/** Presses a map pin once the map has faded in: a fully transparent view takes no presses. */
async function pressPin(app: App, selector: string): Promise<void> {
  const deadline = Date.now() + 4000;
  for (;;) {
    try {
      await app.press(selector);
      return;
    } catch (error) {
      if (!String(error).includes('is covered') || Date.now() > deadline) throw error;
    }
  }
}

/** Waits for toast `message` to leave (the stack sits over view headers). */
async function toastGone(app: App, message: string): Promise<void> {
  await app.waitUntil(() => !hasText(app, message), { timeout: 8000 });
}

/**
 * Opens the views harness, lays the deterministic fixture over the persisted
 * baseline, runs `run`, then restores the baseline (live signals and
 * `.ryza-data/`), so repeated or parallel `nsh test` runs never see each
 * other's claims, alarms or memories.
 */
async function withSeed(
  run: (app: App) => Promise<void>,
  width = 600,
  height = 844,
  platform: 'windows' | 'android' = 'windows'
): Promise<void> {
  const app = await open('./views-harness.tsx', { width, height, platform });
  await app.waitFor('text:ready:yes', { timeout: 8000 });
  await app.press('id:probe-seed');
  await app.waitFor('text:seeded:yes');
  try {
    await run(app);
  } finally {
    // A modal view sheet covers the probe column, so close sheets through the
    // harness's `host` hook before pressing `probe-restore`.
    await app.host.send('probe-reset-ui');
    await app.waitUntil(
      () => !app.shows('id:view-sheet') && !app.shows('id:quick-sheet') && !app.shows('id:chat-log'),
      { timeout: 8000 }
    );
    await app.press('id:probe-restore');
    await app.waitFor('text:restored:yes');
  }
}

/** Closes the open view sheet through the harness `host` hook (presses cannot reach the probe column under a modal). */
async function closeViewSheet(app: App): Promise<void> {
  await app.host.send('probe-close-view');
  await app.waitUntil(() => !app.shows('id:view-sheet'), { timeout: 8000 });
}

test('every ported route renders in the shell over a single avatar stage', async () => {
  await withSeed(async (app) => {
    await app.waitFor('text:stage-mounts:1');
    for (const view of ['world', 'quest', 'daily', 'welcome', 'memory', 'alarm']) {
      await app.host.send('probe-go', view);
      await app.waitFor(`id:view-${view}`);
    }
    await app.setViewport(1400, 800);
    await app.host.send('probe-go', 'world');
    await app.waitFor('id:view-world');
    expect(app.texts()).toContain('stage-mounts:1');
  });
});

test('the avatar stage is hidden while the opaque world map covers it', async () => {
  await withSeed(async (app) => {
    expect(app.shows('id:avatar-stage')).toBe(true);
    await app.host.send('probe-go', 'world');
    await app.waitUntil(() => !app.shows('id:avatar-stage'), { timeout: 8000 });
    await app.host.send('probe-close-view');
    await app.waitUntil(() => app.shows('id:avatar-stage'), { timeout: 8000 });
    expect(app.texts()).toContain('stage-mounts:1');
  });
});

test('the world map opens full-screen and enforces the ship gate', async () => {
  await withSeed(async (app) => {
    await app.press('id:go-world');
    await app.waitFor('id:view-world');
    expect(app.shows('id:view-sheet')).toBe(false);
    await app.waitUntil(
      () =>
        app.shows('id:world-unavailable') ||
        app.shows('id:area-area_01') ||
        app.shows('id:world-area-picker'),
      {
        timeout: 8000,
      }
    );
    if (app.shows('id:world-unavailable')) return; // Asset-free run.
    await app.press('id:world-area-picker');
    await app.waitFor('id:area-area_02');
    await app.press('id:area-area_02');
    await app.waitFor('text:You need a ship to leave Kurken Island. Follow the main quests!');
    expect(app.shows('id:world-area-sheet')).toBe(true);
    expect(probe(app).stage).toBe('stage_01_001_04');
  });
});

test('focusing a field shows stage pins and travelling is free', async () => {
  await withSeed(async (app) => {
    await app.press('id:go-world');
    await app.waitFor('id:view-world');
    await app.waitUntil(() => app.shows('id:world-unavailable') || app.shows('id:field-field_01_002'), {
      timeout: 8000,
    });
    if (app.shows('id:world-unavailable')) return; // Asset-free run: no world index to travel through.
    await pressPin(app, 'id:field-field_01_002');
    await app.waitFor('id:world-field-back');
    expect(app.shows('id:world-close')).toBe(false);
    expect(app.shows('id:world-area-picker')).toBe(false);
    expect(app.layout('id:world-field-back')!.y).toBeLessThan(app.layout('id:world-recenter')!.y);
    await app.waitFor('id:stage-stage_01_002_01');
    await app.press('id:stage-stage_01_002_01');
    await app.waitUntil(() => probe(app).stage === 'stage_01_002_01', { timeout: 8000 });
    expect(probe(app).stamina).toBe('40');
    await app.waitUntil(() => !app.shows('id:view-world'), { timeout: 8000 });
  });
});

test('claiming a finished main quest celebrates and advances the chain', async () => {
  await withSeed(async (app) => {
    await app.press('id:go-quest');
    await app.waitFor('id:claim-main');
    await app.waitUntil(() => app.enabled('id:claim-main'));
    // The goal toast must be gone, or two toasts could show at the end.
    await app.waitUntil(() => !app.shows('id:toast-dismiss'));
    await app.press('id:claim-main');
    await app.waitFor('text:overlay:questClear');
    await app.waitUntil(() => hasText(app, 'Main Quest #2'));
    expect(probe(app).money).toBe(String(500 + 40));
    // The overlay sits above the still-open quest sheet: its button is reachable.
    expect(app.shows('id:view-sheet')).toBe(true);
    await app.press('id:clear-ok');
    await app.waitUntil(() => !app.shows('id:clear-ok'));
    // So does the claim's toast.
    await app.press('id:toast-dismiss');
    await app.waitUntil(() => !app.shows('id:toast-dismiss'));
  });
});

test('the quest board shows a gold cost and the obstacle of a quest made up in chat', async () => {
  await withSeed(async (app) => {
    await app.host.send('probe-seed-quests', {
      chain_no: 20,
      step: 0,
      dynamic_side: {
        title: 'Cliff Herbs',
        goal: 'Find 2 herbs',
        obstacle: 'Slippery rocks',
        complete: true,
      },
    });
    await app.press('id:go-quest');
    await app.waitFor('text:Buy a House on Kurken Island');
    expect(app.shows('text:Costs 500 G')).toBe(true);
    await app.waitUntil(() => app.enabled('id:claim-main'));
    expect(app.shows('text:Obstacle: Slippery rocks')).toBe(true);
    expect(app.enabled('id:claim-side')).toBe(true);
  });
});

test('reaching the main quest goal toasts from anywhere', async () => {
  await withSeed(async (app) => {
    await app.host.send('probe-seed-quests', { chain_no: 2, step: 0 });
    await toastGone(app, 'Quest goal reached!');
    await app.host.send('probe-seed-quests', { chain_no: 2, step: 2 });
    await app.waitUntil(() => hasText(app, 'Quest goal reached!'), { timeout: 8000 });
  });
});

test('side quests start and reroll from the quest board', async () => {
  await withSeed(async (app) => {
    await app.press('id:go-quest');
    await app.waitFor('id:start-side');
    await app.press('id:start-side');
    await app.waitFor('id:quest-side');
    await app.press('id:reroll-side');
    await app.waitFor('text:A new side quest has started!');
    expect(app.enabled('id:claim-side')).toBe(false);
  });
});

test("the daily calendar claims today's reward once", async () => {
  await withSeed(async (app) => {
    await app.press('id:go-daily');
    await app.waitFor('id:daily-day-7');
    await app.waitUntil(() => app.enabled('id:claim-daily'));
    await app.press('id:claim-daily');
    await app.waitFor('text:Already Claimed Today');
    await app.waitFor('text:Streak: 1 days');
    expect(app.enabled('id:claim-daily')).toBe(false);
  });
});

test('a finished welcome step pays out and is marked done', async () => {
  await withSeed(async (app) => {
    await app.press('id:go-welcome');
    await app.waitFor('id:welcome-group-1');
    await app.waitUntil(() => app.enabled('id:claim-welcome-1'));
    expect(app.enabled('id:claim-welcome-2')).toBe(false);
    await app.press('id:claim-welcome-1');
    await app.waitFor('text:Claimed +300 Gold, +40 EXP!');
    await app.waitUntil(() => !app.enabled('id:claim-welcome-1'));
    expect(app.shows('id:milestone-go-alarm')).toBe(true);
  });
});

test('the chat log searches, filters favorites, toggles a favorite and clears behind a confirm', async () => {
  await withSeed(async (app) => {
    await app.press('id:open-chat-log');
    await app.waitFor('id:chat-log');
    await app.waitFor('id:chat-log-list');
    await app.waitUntil(() => chatLogRows(app) === 3);
    expect(hasText(app, 'Chat Log (3)')).toBe(true);
    // The seeded reply has no session reasoning, so it has no thought toggle.
    expect(app.shows('id:chat-log-thought-hv-2')).toBe(false);
    await app.type('id:chat-log-search', 'honey');
    await app.waitUntil(() => chatLogRows(app) === 1);
    expect(hasText(app, 'Honey makes everything sweeter!')).toBe(true);
    await app.clear('id:chat-log-search');
    await app.press('id:filter-favorites');
    await app.waitUntil(() => chatLogRows(app) === 1);
    expect(app.shows('id:chat-log-row-hv-3')).toBe(true);
    await app.press('id:chat-log-favorite-hv-3');
    await app.waitFor('text:Removed from favorites');
    await app.waitFor('id:chat-log-empty');
    // The toast stack sits over the filter row; wait for it to leave first.
    await toastGone(app, 'Removed from favorites');
    await app.press('id:filter-all');
    await app.waitUntil(() => chatLogRows(app) === 3);
    // Rewind drops entries after hv-2; hv-3 (latest) has no rewind button.
    expect(app.shows('id:chat-log-rewind-hv-3')).toBe(false);
    await app.press('id:chat-log-rewind-hv-2');
    await app.waitFor('id:confirm-accept');
    await app.press('id:confirm-accept');
    await app.waitUntil(() => chatLogRows(app) === 2);
    expect(app.shows('id:chat-log-row-hv-3')).toBe(false);
    await toastGone(app, 'Conversation rewound');
    await app.press('id:chat-log-clear');
    await app.waitFor('id:confirm-accept');
    await app.press('id:confirm-accept');
    await app.waitFor('id:chat-log-empty');
  });
});

test('back closes the chat log', async () => {
  await withSeed(
    async (app) => {
      await app.press('id:open-chat-log');
      await app.waitFor('id:chat-log');
      await app.back();
      await app.waitUntil(() => !app.shows('id:chat-log'), { timeout: 8000 });
      expect(app.shows('id:dialogue-box')).toBe(true);
    },
    600,
    844,
    'android'
  );
});

test('memory cards and long-term entries can be edited, pinned, added and deleted', async () => {
  await withSeed(async (app) => {
    await app.press('id:go-memory');
    await app.waitFor('text:We went fishing at dawn');
    await app.press('id:memory-card-edit-mv-1');
    await app.waitFor('id:memory-edit-input');
    await app.clear('id:memory-edit-input');
    await app.type('id:memory-edit-input', 'We went fishing at dusk');
    await app.press('id:memory-edit-save');
    await app.waitFor('text:We went fishing at dusk');
    await toastGone(app, 'Memory saved');

    await app.press('id:memory-tab-long');
    await app.waitFor('text:Ryza likes honey');
    await app.press('id:longmem-pin-lv-1');
    await app.waitUntil(() => hasText(app, 'Importance 5'));
    await app.press('id:add-longmem');
    await app.waitFor('id:memory-edit-input');
    await app.type('id:memory-edit-input', 'Promised a picnic');
    await app.press('id:memory-edit-save');
    await app.waitFor('text:Promised a picnic');
    expect(app.shows('id:longmem-entry-lv-1')).toBe(true);
    await app.press('id:longmem-delete-lv-1');
    await app.press('id:confirm-accept');
    await app.waitUntil(() => !app.shows('id:longmem-entry-lv-1'));
    expect(hasText(app, 'Promised a picnic')).toBe(true);
  });
});

test('alarms are added, toggled and deleted, with the welcome milestone', async () => {
  await withSeed(async (app) => {
    await app.press('id:go-alarm');
    await app.waitFor('id:alarm-empty');
    await app.press('id:new-alarm');
    await app.waitFor('id:alarm-time');
    await app.clear('id:alarm-time');
    await app.type('id:alarm-time', '06:30');
    await app.press('id:alarm-day-1');
    await app.press('id:alarm-type-wellDone');
    await app.press('id:alarm-save');
    await app.waitUntil(() => alarmIds(app).length === 1);
    const id = alarmIds(app)[0] ?? '';
    await app.waitFor(`id:alarm-${id}`);
    expect(hasText(app, 'Well Done · Mon')).toBe(true);
    await app.press(`id:alarm-toggle-${id}`);
    await app.waitUntil(() => app.accessibility(`id:alarm-toggle-${id}`)?.checked === 'false');
    await app.press(`id:alarm-delete-${id}`);
    await app.press('id:confirm-accept');
    await app.waitFor('id:alarm-empty');
    await closeViewSheet(app);
    await app.press('id:go-welcome');
    await app.waitFor('id:milestone-alarm');
    expect(app.shows('id:milestone-go-alarm')).toBe(false);
  });
});

test('an invalid alarm time is refused with a toast', async () => {
  await withSeed(async (app) => {
    await app.press('id:go-alarm');
    await app.press('id:new-alarm');
    await app.waitFor('id:alarm-time');
    await app.clear('id:alarm-time');
    await app.type('id:alarm-time', '25:99');
    await app.press('id:alarm-save');
    await app.waitFor('text:Enter the time as HH:MM (24h).');
    expect(app.shows('id:alarm-save')).toBe(true);
    await app.press('id:alarm-cancel');
    await app.waitUntil(() => !app.shows('id:alarm-save'));
  });
});

test('the studio dock drives posture, rim, expression, motion and camera reset on the shared stage', async () => {
  await withSeed(async (app) => {
    // Wide, so the centered dock clears the probe column on the right.
    await app.setViewport(1400, 800);
    await app.host.send('probe-studio');
    await app.press('id:emotion-happy');
    await app.waitUntil(() => probe(app).emotion === 'happy');
    await app.press('id:studio-posture');
    await app.waitUntil(() => probe(app).posture === 'posture_sitting');
    await app.press('id:studio-posture');
    await app.waitUntil(() => probe(app).posture === 'posture_sitting_agura');
    await app.press('id:studio-posture');
    await app.waitUntil(() => probe(app).posture === 'posture_standing');
    await app.press('id:studio-tab-display');
    await app.press('id:studio-rim');
    await app.waitUntil(() => probe(app).rim === 'false');
    expect(app.enabled('id:studio-nsfw')).toBe(false);
    await app.press('id:studio-tab-motion');
    await app.press('id:motion-1');
    await app.press('id:studio-reset');
    // `nsh-testing 0.10.1`'s `app.nativeEvent` only accepts `nativeComponent`, not `gpuView`.
    await app.host.send('probe-variant-miss');
    await app.waitFor('text:This outfit has no alternate texture.');
    expect(app.texts()).toContain('stage-mounts:1');
  });
});

test('the costume tab equips a built-in outfit', async () => {
  await withSeed(async (app) => {
    // Wide, so the centered dock clears the probe column on the right.
    await app.setViewport(1400, 800);
    await app.host.send('probe-costumes');
    await app.waitUntil(() => probe(app).studio === 'true' && probe(app).tab === 'costume');
    await app.waitFor('id:outfit-crf_skn_002_0002');
    expect(app.accessibility('id:outfit-crf_skn_002_0001')?.selected).toBe(true);
    const worn = app.layout('id:outfit-crf_skn_002_0001');
    const other = app.layout('id:outfit-crf_skn_002_0002');
    // The worn card shows a status line but is no taller than the others.
    expect(worn?.height).toBe(other?.height);
    await app.press('id:outfit-crf_skn_002_0002');
    await app.waitUntil(() => probe(app).skin === 'crf_skn_002_0002');
    await app.waitFor('id:outfit-crf_skn_002_0002 >> text:Equipped');
    expect(app.accessibility('id:outfit-crf_skn_002_0002')?.selected).toBe(true);
    expect(app.accessibility('id:outfit-crf_skn_002_0001')?.selected).toBe(false);
    await app.press('id:go-welcome');
    await app.waitFor('id:milestone-skin');
    expect(app.shows('id:milestone-go-skin')).toBe(false);
  });
});

test("the welcome milestone's Go opens the costume tab and leaves the sheet", async () => {
  await withSeed(async (app) => {
    await app.setViewport(1400, 800);
    await app.press('id:go-welcome');
    await app.waitFor('id:milestone-go-skin');
    await app.press('id:milestone-go-skin');
    await app.waitUntil(() => probe(app).studio === 'true' && probe(app).tab === 'costume');
    await app.waitUntil(() => !app.shows('id:view-sheet'), { timeout: 8000 });
  });
});

// --- A minimal `.crf` archive (stored ZIP) ------------------------------------
// Mirrors `valid_crf_files` in `ext/avatar/src/crfstore.rs`: a single-page
// atlas, a PNG header, a Spine 4.2 `.skel` header and a gesture JSON.

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c >>> 0;
  }
  return table;
})();

function crc32(bytes: Uint8Array): number {
  let crc = 0xffffffff;
  for (const byte of bytes) crc = (CRC_TABLE[(crc ^ byte) & 0xff] ?? 0) ^ (crc >>> 8);
  return (crc ^ 0xffffffff) >>> 0;
}

function storedZip(files: [string, Uint8Array][]): Uint8Array {
  const encoder = new TextEncoder();
  const chunks: Uint8Array[] = [];
  const central: Uint8Array[] = [];
  let offset = 0;
  for (const [name, data] of files) {
    const nameBytes = encoder.encode(name);
    const crc = crc32(data);
    const local = new Uint8Array(30 + nameBytes.length);
    const lv = new DataView(local.buffer);
    lv.setUint32(0, 0x04034b50, true);
    lv.setUint16(4, 20, true);
    lv.setUint32(14, crc, true);
    lv.setUint32(18, data.length, true);
    lv.setUint32(22, data.length, true);
    lv.setUint16(26, nameBytes.length, true);
    local.set(nameBytes, 30);
    const entry = new Uint8Array(46 + nameBytes.length);
    const cv = new DataView(entry.buffer);
    cv.setUint32(0, 0x02014b50, true);
    cv.setUint16(4, 20, true);
    cv.setUint16(6, 20, true);
    cv.setUint32(16, crc, true);
    cv.setUint32(20, data.length, true);
    cv.setUint32(24, data.length, true);
    cv.setUint16(28, nameBytes.length, true);
    cv.setUint32(42, offset, true);
    entry.set(nameBytes, 46);
    chunks.push(local, data);
    central.push(entry);
    offset += local.length + data.length;
  }
  const centralSize = central.reduce((sum, entry) => sum + entry.length, 0);
  const end = new Uint8Array(22);
  const ev = new DataView(end.buffer);
  ev.setUint32(0, 0x06054b50, true);
  ev.setUint16(8, files.length, true);
  ev.setUint16(10, files.length, true);
  ev.setUint32(12, centralSize, true);
  ev.setUint32(16, offset, true);
  const parts = [...chunks, ...central, end];
  const out = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0));
  let at = 0;
  for (const part of parts) {
    out.set(part, at);
    at += part.length;
  }
  return out;
}

function crfArchive(base: string): Uint8Array {
  const encoder = new TextEncoder();
  const png = new Uint8Array([
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 64, 0, 0,
    0, 32, 8, 6, 0, 0, 0,
  ]);
  const version = encoder.encode('4.2.43');
  const skel = new Uint8Array(8 + 1 + version.length + 2);
  skel[8] = version.length + 1;
  skel.set(version, 9);
  return storedZip([
    [
      `${base}.atlas`,
      encoder.encode(`${base}.png\nsize: 64, 32\nformat: RGBA8888\nfilter: Linear, Linear\nrepeat: none\n`),
    ],
    [`${base}.png`, png],
    [`${base}.skel`, skel],
    [`${base}_gesture.json`, encoder.encode('{"emotionalGesture":{"smile":"agree"}}')],
  ]);
}

test('the costume tab imports, equips and deletes a .crf outfit whose id ends in _01', async () => {
  await withSeed(
    async (app) => {
      try {
        app.onPick(() => [
          { name: 'crf_custom_01.crf', type: 'application/zip', data: crfArchive('crf_custom_01') },
        ]);
        await app.host.send('probe-costumes');
        await app.waitFor('id:import-crf');
        expect(probe(app).skin).toBe('crf_skn_002_0001');
        await app.press('id:import-crf');
        await app.waitFor('id:outfit-crf_custom_01', { timeout: 8000 });
        // Import equips it: the `_01` suffix stays (it is not a posture rig).
        await app.waitUntil(() => probe(app).skin === 'crf_custom_01');
        await app.waitFor('id:outfit-crf_custom_01 >> text:Equipped');
        expect(app.accessibility('id:outfit-crf_custom_01')?.selected).toBe(true);

        await app.press('id:delete-crf-crf_custom_01');
        await app.waitFor('id:confirm-accept');
        await app.press('id:confirm-accept');
        await app.waitUntil(() => !app.shows('id:outfit-crf_custom_01'), { timeout: 8000 });
        // Deleting the equipped outfit falls back to the first built-in one.
        await app.waitUntil(() => probe(app).skin.startsWith('crf_skn_'));
        expect(probe(app).skin).not.toBe('crf_custom_01');
      } finally {
        await app.press('id:probe-remove-crf');
        await app.waitFor('text:crf-removed:yes');
      }
    },
    1400,
    800
  );
});

test('views open in a bottom sheet on narrow and a right sheet on wide', async () => {
  await withSeed(async (app) => {
    await app.press('id:go-quest');
    await app.waitFor('id:view-quest');
    const narrow = app.layout('id:view-quest');
    expect(narrow).not.toBeNull();
    if (narrow === null) return;
    expect(narrow.x).toBeLessThan(50);
    expect(narrow.y + narrow.height).toBeGreaterThan(844 - 40);

    await app.setViewport(1400, 800);
    await closeViewSheet(app);
    await app.press('id:go-quest');
    await app.waitFor('id:view-quest');
    await app.waitUntil(() => (app.layout('id:view-quest')?.x ?? 0) > 1400 - 480);
    const wide = app.layout('id:view-quest');
    expect(wide).not.toBeNull();
    if (wide === null) return;
    expect(wide.x).toBeGreaterThan(1400 - 480);
  });
});

test('the view sheet switches side across the breakpoint and keeps its view', async () => {
  await withSeed(async (app) => {
    await app.press('id:go-quest');
    await app.waitFor('id:view-quest');
    const narrow = app.layout('id:view-quest');
    expect(narrow).not.toBeNull();
    expect(narrow?.x ?? 999).toBeLessThan(50);

    await app.setViewport(1400, 800);
    await app.waitUntil(() => (app.layout('id:view-quest')?.x ?? 0) > 1400 - 480);
    expect(app.shows('id:view-quest')).toBe(true);
  });
});

test('back unwinds area sheet, npc sheet, focused field, and world map in order', async () => {
  await withSeed(
    async (app) => {
      await app.press('id:go-world');
      await app.waitFor('id:view-world');
      await app.waitUntil(() => app.shows('id:world-unavailable') || app.shows('id:field-field_01_002'), {
        timeout: 8000,
      });
      if (!app.shows('id:world-unavailable')) {
        await app.press('id:world-area-picker');
        await app.waitFor('id:world-area-sheet');
        await app.back();
        await app.waitUntil(() => !app.shows('id:world-area-sheet'), { timeout: 8000 });
        expect(app.shows('id:view-world')).toBe(true);

        await pressPin(app, 'id:field-field_01_002');
        await app.waitFor('id:world-field-back');
      }

      await app.host.send('probe-open-npc');
      await app.waitFor('id:sheet-npc', { timeout: 8000 });

      await app.back();
      await app.waitUntil(() => !app.shows('id:sheet-npc'), { timeout: 8000 });
      expect(app.shows('id:view-world')).toBe(true);

      if (app.shows('id:world-field-back')) {
        await app.back();
        await app.waitUntil(() => !app.shows('id:world-field-back'), { timeout: 8000 });
        expect(app.shows('id:view-world')).toBe(true);
      }

      await app.back();
      await app.waitUntil(() => !app.shows('id:view-world'), { timeout: 8000 });
      expect(app.shows('id:view-sheet')).toBe(false);
    },
    600,
    844,
    'android'
  );
});

test('the dialogue box stays mounted under an open view sheet', async () => {
  await withSeed(async (app) => {
    await app.press('id:go-settings');
    await app.waitFor('id:view-settings');
    expect(app.count('id:dialogue-box')).toBe(1);
  });
});
