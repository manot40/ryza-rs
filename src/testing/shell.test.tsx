import { expect, open, test } from "nsh/test";

test("wide windows show the persistent side menu and no tab bar", async () => {
  const app = await open("./harness.tsx", { width: 1280, height: 800, platform: "windows" });
  await app.waitFor("id:side-menu");
  expect(app.shows("id:mobile-tab-bar")).toBe(false);
  expect(app.shows("id:nav-talk")).toBe(true);
  expect(app.shows("id:nav-history")).toBe(true);
  expect(app.shows("id:top-bar")).toBe(true);
});

test("the side menu collapses to icons and expands again", async () => {
  const app = await open("./harness.tsx", { width: 1280, height: 800, platform: "windows" });
  await app.waitFor("id:side-menu");
  expect(app.shows("text:Chat History")).toBe(true);
  await app.press("id:side-menu-toggle");
  await app.waitUntil(() => !app.shows("text:Chat History"));
  expect(app.shows("id:nav-history")).toBe(true);
  await app.press("id:side-menu-toggle");
  await app.waitFor("text:Chat History");
});

test("narrow windows show the bottom tab bar and no side menu", async () => {
  const app = await open("./harness.tsx", { width: 390, height: 844, platform: "windows" });
  await app.waitFor("id:mobile-tab-bar");
  expect(app.shows("id:side-menu")).toBe(false);
  expect(app.count("id:mobile-tab-bar >> id:tab-world")).toBe(1);
});

test("the top bar shows the Rust-owned state once it binds", async () => {
  const app = await open("./harness.tsx", { width: 1280, height: 800, platform: "windows" });
  await app.waitFor("id:stamina-chip");
  await app.waitUntil(() => !app.shows("text:0/0"), { timeout: 8000 });
});

test("the avatar stage is created once across route switches and resizes", async () => {
  const app = await open("./harness.tsx", { width: 390, height: 844, platform: "windows" });
  await app.waitFor("text:stage-mounts:1");
  await app.press("id:tab-world");
  await app.waitFor("id:view-world");
  await app.press("id:tab-quest");
  await app.waitFor("id:view-quest");
  await app.press("id:open-drawer");
  await app.press("id:drawer-memory");
  await app.waitFor("id:view-memory");
  await app.setViewport(1280, 800);
  await app.waitFor("id:side-menu");
  await app.press("id:nav-skin");
  await app.waitFor("id:view-skin");
  expect(app.texts()).toContain("stage-mounts:1");
});

test("primary tabs and drawer routes update the active view", async () => {
  const app = await open("./harness.tsx", { width: 390, height: 844, platform: "windows" });
  await app.waitFor("id:view-talk");
  await app.press("id:tab-chara");
  await app.waitFor("id:view-chara");
  expect(app.shows("id:view-talk")).toBe(false);
  await app.press("id:open-drawer");
  await app.waitFor("id:drawer-welcome");
  await app.press("id:drawer-welcome");
  await app.waitFor("id:view-welcome");
  expect(app.shows("id:view-chara")).toBe(false);
});

test("the drawer lists the secondary routes and closes after a choice", async () => {
  const app = await open("./harness.tsx", { width: 390, height: 844, platform: "windows" });
  await app.waitFor("id:open-drawer");
  await app.press("id:open-drawer");
  for (const view of ["history", "memory", "alarm", "daily", "skin", "welcome"]) {
    await app.waitFor(`id:drawer-${view}`);
  }
  await app.press("id:drawer-daily");
  await app.waitFor("id:view-daily");
  await app.waitUntil(() => !app.shows("id:drawer-daily"));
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
  await previous.waitFor("id:side-menu");
  await previous.press("id:probe-lang-en");
  await previous.waitFor("text:saved-lang:en");
  await previous.waitFor("text:Character");
  await previous.press("id:probe-lang-id");
  await previous.waitFor("text:saved-lang:id");

  const restarted = await open("./harness.tsx", options);
  try {
    await restarted.waitFor("text:Karakter", { timeout: 8000 });
    expect(restarted.shows("text:Character")).toBe(false);
  } finally {
    // Leave the isolated save in English for the next run.
    await restarted.press("id:probe-lang-en");
    await restarted.waitFor("text:saved-lang:en");
  }
});
