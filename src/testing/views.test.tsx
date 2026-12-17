import { expect, open, test, type App } from "nsh/test";

/** `probe-state` fields as a map (`stage`, `day`, `stamina`, ...). */
function probe(app: App): Record<string, string> {
  const line = app.texts().find((text) => text.startsWith("stage=")) ?? "";
  return Object.fromEntries(line.split("|").map((pair) => pair.split("=") as [string, string]));
}

function hasText(app: App, needle: string): boolean {
  return app.texts().some((text) => text.includes(needle));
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
async function withSeed(run: (app: App) => Promise<void>, width = 600, height = 844): Promise<void> {
  const app = await open("./views-harness.tsx", { width, height, platform: "windows" });
  await app.waitFor("text:ready:yes", { timeout: 8000 });
  await app.press("id:probe-seed");
  await app.waitFor("text:seeded:yes");
  try {
    await run(app);
  } finally {
    await app.press("id:probe-restore");
    await app.waitFor("text:restored:yes");
  }
}

test("every ported route renders in the shell over a single avatar stage", async () => {
  await withSeed(async (app) => {
    await app.waitFor("text:stage-mounts:1");
    for (const view of ["world", "quest", "chara", "skin", "daily", "welcome", "history", "memory", "alarm"]) {
      await app.press(`id:go-${view}`);
      await app.waitFor(`id:view-${view}`);
    }
    await app.setViewport(1400, 800);
    await app.press("id:go-world");
    await app.waitFor("id:view-world");
    expect(app.texts()).toContain("stage-mounts:1");
  });
});

test("the world map shows the sailing lock and sleeping at home starts the next day", async () => {
  await withSeed(async (app) => {
    await app.press("id:go-world");
    await app.waitFor("id:world-sail-lock");
    await app.press("id:sleep-home");
    await app.waitUntil(() => probe(app).day === "2");
    await app.waitFor("text:Rested safely at home — stamina fully restored!");
    expect(probe(app).stage).toBe("stage_01_001_04");
  });
});

test("travelling to another island stage spends stamina and returns to talk", async () => {
  await withSeed(async (app) => {
    await app.press("id:go-world");
    await app.waitFor("id:view-world");
    await app.waitUntil(() => app.shows("id:world-unavailable") || app.shows("id:area-area_01"), { timeout: 8000 });
    if (app.shows("id:world-unavailable")) return; // Asset-free run: no world index to travel through.
    await app.press("id:area-area_01");
    await app.waitFor("id:travel-stage_01_002_01");
    await app.press("id:travel-stage_01_002_01");
    await app.waitUntil(() => probe(app).stage === "stage_01_002_01");
    expect(probe(app).stamina).toBe("39");
    await app.waitFor("id:view-talk");
  });
});

test("claiming a finished main quest celebrates and advances the chain", async () => {
  await withSeed(async (app) => {
    await app.press("id:go-quest");
    await app.waitFor("id:claim-main");
    await app.waitUntil(() => app.enabled("id:claim-main"));
    await app.press("id:claim-main");
    await app.waitFor("text:overlay:questClear");
    await app.waitUntil(() => hasText(app, "Main Quest #2"));
    expect(probe(app).money).toBe(String(500 + 40));
  });
});

test("side quests start and reroll from the quest board", async () => {
  await withSeed(async (app) => {
    await app.press("id:go-quest");
    await app.waitFor("id:start-side");
    await app.press("id:start-side");
    await app.waitFor("id:quest-side");
    await app.press("id:reroll-side");
    await app.waitFor("text:A new side quest has started!");
    expect(app.enabled("id:claim-side")).toBe(false);
  });
});

test("the daily calendar claims today's reward once", async () => {
  await withSeed(async (app) => {
    await app.press("id:go-daily");
    await app.waitFor("id:daily-day-7");
    await app.waitUntil(() => app.enabled("id:claim-daily"));
    await app.press("id:claim-daily");
    await app.waitFor("text:Already Claimed Today");
    await app.waitFor("text:Streak: 1 days");
    expect(app.enabled("id:claim-daily")).toBe(false);
  });
});

test("a finished welcome step pays out and is marked done", async () => {
  await withSeed(async (app) => {
    await app.press("id:go-welcome");
    await app.waitFor("id:welcome-group-1");
    await app.waitUntil(() => app.enabled("id:claim-welcome-1"));
    expect(app.enabled("id:claim-welcome-2")).toBe(false);
    await app.press("id:claim-welcome-1");
    await app.waitFor("text:Claimed +300 Gold, +40 EXP!");
    await app.waitUntil(() => !app.enabled("id:claim-welcome-1"));
    expect(app.shows("id:milestone-go-alarm")).toBe(true);
  });
});

test("history searches, filters favorites, toggles a favorite and clears behind a confirm", async () => {
  await withSeed(async (app) => {
    await app.press("id:go-history");
    await app.waitFor("id:history-list");
    await app.waitUntil(() => app.count("id:history-row") === 3);
    await app.type("id:history-search", "honey");
    await app.waitUntil(() => app.count("id:history-row") === 1);
    expect(hasText(app, "Honey makes everything sweeter!")).toBe(true);
    await app.clear("id:history-search");
    await app.press("id:filter-favorites");
    await app.waitUntil(() => app.count("id:history-row") === 1);
    expect(hasText(app, "Remember the lighthouse")).toBe(true);
    await app.press("id:history-favorite");
    await app.waitFor("text:Removed from favorites");
    await app.waitFor("id:history-empty");
    await app.press("id:filter-all");
    await app.waitUntil(() => app.count("id:history-row") === 3);
    await toastGone(app, "Removed from favorites");
    await app.press("id:clear-history");
    await app.waitFor("id:confirm-accept");
    await app.press("id:confirm-accept");
    await app.waitFor("id:history-empty");
  });
});

test("memory cards and long-term entries can be edited, pinned, added and deleted", async () => {
  await withSeed(async (app) => {
    await app.press("id:go-memory");
    await app.waitFor("text:We went fishing at dawn");
    await app.press("id:memory-card-edit");
    await app.waitFor("id:memory-edit-input");
    await app.clear("id:memory-edit-input");
    await app.type("id:memory-edit-input", "We went fishing at dusk");
    await app.press("id:memory-edit-save");
    await app.waitFor("text:We went fishing at dusk");
    await toastGone(app, "Memory saved");

    await app.press("id:memory-tab-long");
    await app.waitFor("text:Ryza likes honey");
    await app.press("id:longmem-pin");
    await app.waitUntil(() => hasText(app, "Importance 5"));
    await app.press("id:add-longmem");
    await app.waitFor("id:memory-edit-input");
    await app.type("id:memory-edit-input", "Promised a picnic");
    await app.press("id:memory-edit-save");
    await app.waitFor("text:Promised a picnic");
    expect(app.count("id:longmem-delete")).toBe(2);
    await app.press("id:longmem-delete >> nth=0");
    await app.press("id:confirm-accept");
    await app.waitUntil(() => app.count("id:longmem-delete") === 1);
  });
});

test("alarms are added, toggled and deleted, with the welcome milestone", async () => {
  await withSeed(async (app) => {
    await app.press("id:go-alarm");
    await app.waitFor("id:alarm-empty");
    await app.press("id:new-alarm");
    await app.waitFor("id:alarm-time");
    await app.clear("id:alarm-time");
    await app.type("id:alarm-time", "06:30");
    await app.press("id:alarm-day-1");
    await app.press("id:alarm-type-wellDone");
    await app.press("id:alarm-save");
    await app.waitFor("id:alarm-06:30");
    expect(hasText(app, "Well Done · Mon")).toBe(true);
    await app.press("id:alarm-toggle-06:30");
    await app.waitUntil(() => app.accessibility("id:alarm-toggle-06:30")?.checked === "false");
    await app.press("id:alarm-delete-06:30");
    await app.press("id:confirm-accept");
    await app.waitFor("id:alarm-empty");
    await app.press("id:go-welcome");
    await app.waitFor("id:milestone-alarm");
    expect(app.shows("id:milestone-go-alarm")).toBe(false);
  });
});

test("an invalid alarm time is refused with a toast", async () => {
  await withSeed(async (app) => {
    await app.press("id:go-alarm");
    await app.press("id:new-alarm");
    await app.waitFor("id:alarm-time");
    await app.clear("id:alarm-time");
    await app.type("id:alarm-time", "25:99");
    await app.press("id:alarm-save");
    await app.waitFor("text:Enter the time as HH:MM (24h).");
    expect(app.shows("id:alarm-save")).toBe(true);
    await app.press("id:alarm-cancel");
    await app.waitUntil(() => !app.shows("id:alarm-save"));
  });
});

test("the chara view drives posture, rim, expression and camera on the shared stage", async () => {
  await withSeed(async (app) => {
    await app.press("id:go-chara");
    await app.waitFor("id:view-chara");
    await app.press("id:posture-sitting");
    await app.waitUntil(() => probe(app).posture === "posture_sitting");
    await app.press("id:chara-rim");
    await app.waitUntil(() => probe(app).rim === "false");
    await app.press("id:emotion-happy");
    await app.waitUntil(() => probe(app).emotion === "happy");
    await app.press("id:chara-zoom-in");
    await app.press("id:chara-pan-left");
    await app.press("id:motion-1");
    expect(app.enabled("id:chara-nsfw")).toBe(false);
    await app.nativeEvent("id:avatar-stage", "variantMiss", { skin: "crf_skn_002_0001", variant: "nsfw" });
    await app.waitFor("text:This outfit has no alternate texture.");
    expect(app.texts()).toContain("stage-mounts:1");
  });
});

test("the skin view equips a built-in outfit", async () => {
  await withSeed(async (app) => {
    await app.press("id:go-skin");
    await app.waitFor("id:outfit-crf_skn_002_0002");
    await app.press("id:wear-crf_skn_002_0002");
    await app.waitUntil(() => probe(app).skin === "crf_skn_002_0002");
    await app.press("id:go-welcome");
    await app.waitFor("id:milestone-skin");
    expect(app.shows("id:milestone-go-skin")).toBe(false);
  });
});
