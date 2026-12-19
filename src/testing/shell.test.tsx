import { expect, open, test } from "nsh/test";

test("the hamburger opens the sidebar on narrow and wide", async () => {
  for (const width of [390, 1280]) {
    const app = await open("./harness.tsx", { width, height: 844, platform: "windows" });
    await app.waitFor("id:open-sidebar");
    await app.press("id:open-sidebar");
    await app.waitFor("id:sidebar");
    expect(app.count("id:sidebar >> id:sidebar-memory")).toBe(1);
    expect(app.shows("id:mobile-tab-bar")).toBe(false);
    expect(app.shows("id:side-menu")).toBe(false);
  }
});

test("choosing a sidebar entry opens its view and closes the sidebar", async () => {
  const app = await open("./harness.tsx", { width: 390, height: 844, platform: "windows" });
  await app.waitFor("id:open-sidebar");
  await app.press("id:open-sidebar");
  await app.waitFor("id:sidebar");
  await app.press("id:sidebar-memory");
  await app.waitFor("id:view-memory");
  await app.waitUntil(() => !app.shows("id:sidebar"));
});

test("the sidebar opens inventory and language quick sheets", async () => {
  const app = await open("./harness.tsx", { width: 390, height: 844, platform: "windows" });
  await app.waitFor("id:open-sidebar");
  await app.press("id:open-sidebar");
  await app.waitFor("id:sidebar");
  await app.press("id:sidebar-inv");
  await app.waitFor("id:sheet-inventory");
  await app.drag("id:quick-sheet", { y: 500 });
  await app.waitUntil(() => !app.shows("id:sheet-inventory"));

  await app.press("id:open-sidebar");
  await app.waitFor("id:sidebar");
  await app.press("id:sidebar-lang");
  await app.waitFor("id:sheet-language");
});

test("the rail opens missions and character", async () => {
  const app = await open("./harness.tsx", { width: 390, height: 844, platform: "windows" });
  await app.waitFor("id:rail-quest");
  await app.waitFor("id:rail-hide-hud");
  expect(app.shows("id:rail-settings")).toBe(false);
  await app.press("id:rail-quest");
  await app.waitFor("id:view-quest");
  await app.back();
  await app.waitUntil(() => !app.shows("id:view-sheet"));
  await app.press("id:rail-chara");
  await app.waitFor("id:view-chara");
});

test("the gold chip shows only on wide and the mode chip is gone", async () => {
  const narrow = await open("./harness.tsx", { width: 390, height: 844, platform: "windows" });
  await narrow.waitFor("id:top-bar");
  expect(narrow.shows("id:location-chip")).toBe(true);
  expect(narrow.shows("id:tod-toggle")).toBe(true);
  expect(narrow.shows("id:stamina-chip")).toBe(true);
  expect(narrow.shows("id:gold-chip")).toBe(false);
  expect(narrow.shows("id:mode-chip")).toBe(false);

  const wide = await open("./harness.tsx", { width: 1280, height: 800, platform: "windows" });
  await wide.waitFor("id:gold-chip");
  expect(wide.shows("id:mode-chip")).toBe(false);
});

test("the top bar shows the Rust-owned state once it binds", async () => {
  const app = await open("./harness.tsx", { width: 1280, height: 800, platform: "windows" });
  await app.waitFor("id:stamina-chip");
  await app.waitUntil(() => !app.shows("text:0/0"), { timeout: 8000 });
});

test("the avatar stage is created once across route switches and resizes", async () => {
  const app = await open("./harness.tsx", { width: 390, height: 844, platform: "windows" });
  await app.waitFor("text:stage-mounts:1");
  await app.press("id:rail-quest");
  await app.waitFor("id:view-quest");
  await app.back();
  await app.waitUntil(() => !app.shows("id:view-sheet"));

  await app.press("id:open-sidebar");
  await app.waitFor("id:sidebar");
  await app.press("id:sidebar-world");
  await app.waitFor("id:view-world");
  await app.back();
  await app.waitUntil(() => !app.shows("id:view-sheet"));

  await app.setViewport(1280, 800);
  await app.press("id:open-sidebar");
  await app.waitFor("id:sidebar");
  await app.press("id:sidebar-skin");
  await app.waitFor("id:view-skin");
  expect(app.texts()).toContain("stage-mounts:1");
});

test("the time-of-day toggle cycles to the next bucket", async () => {
  const app = await open("./harness.tsx", { width: 1280, height: 800, platform: "windows" });
  await app.waitFor("id:tod-toggle");
  const order = ["Morning", "Noon", "Evening", "Night"];
  const current = order.find((label) => app.shows(`text:${label}`));
  expect(current).toBeDefined();
  const next = order[(order.indexOf(current ?? "Morning") + 1) % order.length] ?? "Morning";
  await app.press("id:tod-toggle");
  await app.waitFor(`text:${next}`);
});

test("toasts appear and can be dismissed", async () => {
  const app = await open("./harness.tsx", { width: 1280, height: 800, platform: "windows" });
  await app.press("id:probe-toast");
  await app.waitFor("Probe toast");
  await app.press("label:Dismiss");
  await app.waitUntil(() => !app.shows("Probe toast"));
});

test("confirmDialog.ask resolves true on confirm and false on cancel", async () => {
  const app = await open("./harness.tsx", { width: 1280, height: 800, platform: "windows" });
  await app.press("id:probe-confirm");
  await app.waitFor("Delete save?");
  await app.press("id:confirm-accept");
  await app.waitFor("text:answer:yes");
  await app.press("id:probe-confirm");
  await app.waitFor("Delete save?");
  await app.press("id:confirm-cancel");
  await app.waitFor("text:answer:no");
});

test("the persisted UI language is applied when the app starts", async () => {
  // Saves of its own (`harness.tsx` `dataDir`): other test files rewrite the
  // shared `.ryza-data/` config while they run, which would race this check.
  const options = {
    width: 1280,
    height: 800,
    platform: "windows" as const,
    host: { params: { dataDir: ".ryza-data/shell-lang-test" } },
  };
  const previous = await open("./harness.tsx", options);
  await previous.waitFor("id:open-sidebar");
  await previous.press("id:probe-lang-en");
  await previous.waitFor("text:saved-lang:en");
  await previous.press("id:open-sidebar");
  await previous.waitFor("text:Character");
  await previous.back();
  await previous.waitUntil(() => !previous.shows("id:sidebar"));
  await previous.press("id:probe-lang-id");
  await previous.waitFor("text:saved-lang:id");

  const restarted = await open("./harness.tsx", options);
  try {
    await restarted.waitFor("id:open-sidebar");
    await restarted.press("id:open-sidebar");
    await restarted.waitFor("text:Karakter", { timeout: 8000 });
    expect(restarted.shows("text:Character")).toBe(false);
  } finally {
    // Leave the isolated save in English for the next run.
    await restarted.back();
    await restarted.waitUntil(() => !restarted.shows("id:sidebar"));
    await restarted.press("id:probe-lang-en");
    await restarted.waitFor("text:saved-lang:en");
  }
});
