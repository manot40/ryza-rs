import { expect, open, test, type App } from "nsh/test";
import type { JsStreamEvent, JsTurnIds, JsTurnRecord } from "core";
import { TalkLoop, type TalkBackend } from "../loop/talk-loop";
import { TypewriterBuffer, type TypewriterClock } from "../loop/typewriter";

/** A clock the test steps by hand. */
function manualClock() {
  let handler: (() => void) | undefined;
  const clock: TypewriterClock = {
    setInterval: (fn) => {
      handler = fn;
      return 1;
    },
    clearInterval: () => {
      handler = undefined;
    },
  };
  return {
    clock,
    tick: (times = 1) => {
      for (let i = 0; i < times; i += 1) handler?.();
    },
    running: () => handler !== undefined,
  };
}

/** A promise the test resolves by hand. */
function deferred<T>() {
  let resolve: (value: T) => void = () => undefined;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

/** A backend that records calls and lets the test emit events. */
function fakeBackend() {
  const calls: string[] = [];
  const records: JsTurnRecord[] = [];
  const beginArgs: { turnId: string; text: string; emotion: string; attitude: string }[] = [];
  let listener: ((event: JsStreamEvent) => void) | undefined;
  let live = 0;
  const backend: TalkBackend = {
    onStream: (cb) => {
      listener = cb;
      live += 1;
      return Promise.resolve(() => {
        listener = undefined;
        live -= 1;
      });
    },
    beginTurn: (turnId, text, emotion, attitude) => {
      calls.push(`begin:${turnId}:${text}`);
      beginArgs.push({ turnId, text, emotion, attitude });
      return Promise.resolve(true);
    },
    abortTurn: (turnId) => {
      calls.push(`abort:${turnId}`);
      return Promise.resolve(true);
    },
    applyState: (json) => {
      calls.push(`state:${json}`);
      return Promise.resolve(json.includes('"quest"') ? ["exp+1", "quest"] : ["exp+1"]);
    },
    finishTurn: (record) => {
      records.push(record);
      const ids: JsTurnIds = { userId: "u1", replyId: record.completed ? "r1" : "" };
      return Promise.resolve(ids);
    },
    speakSentence: (_turnId, index, text) => {
      calls.push(`speak:${index}:${text}`);
      return Promise.resolve(true);
    },
    stopSpeech: () => {
      calls.push("stop-speech");
    },
  };
  return { backend, calls, records, beginArgs, listeners: () => live, emit: (event: JsStreamEvent) => listener?.(event) };
}

const settle = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

function persistedSnapshot(app: App): string {
  return app.texts().find((text) => text.startsWith("persisted:")) ?? "";
}

/**
 * Opens the real shell harness, snapshots the persisted Rust stores, and
 * restores them (live signals + `.ryza-data/`) after the test, asserting the
 * persisted state matches the baseline so repeated `nsh test` runs never
 * drain stamina or accumulate history.
 */
async function withHarness(run: (app: App) => Promise<void>): Promise<void> {
  const app = await open("./talk-harness.tsx", { width: 390, height: 844, platform: "windows" });
  await app.waitFor("text:snapshot:ready");
  const before = persistedSnapshot(app);
  expect(before).not.toBe("");
  try {
    await run(app);
  } finally {
    await app.press("id:probe-restore");
    await app.waitFor("text:restored:true");
  }
  expect(persistedSnapshot(app)).toBe(before);
}

test("the typewriter reveals pushed chunks one code point per tick and flushes the rest", () => {
  const clock = manualClock();
  const buffer = new TypewriterBuffer({ clock: clock.clock });
  buffer.push("Hi");
  buffer.push(" 🍎!");
  clock.tick(2);
  expect(buffer.shown()).toBe("Hi");
  clock.tick(2);
  expect(buffer.shown()).toBe("Hi 🍎");
  buffer.flush();
  expect(buffer.shown()).toBe("Hi 🍎!");
  expect(buffer.typing).toBe(false);
  expect(clock.running()).toBe(false);
});

test("a scripted turn drives the stage, typewriter, speech and history record", async () => {
  const fake = fakeBackend();
  const clock = manualClock();
  const stagePatches: string[] = [];
  const loop = new TalkLoop({
    backend: fake.backend,
    stage: { set: (patch) => stagePatches.push(`${patch.emotion}/${patch.attitude}`) },
    typewriter: { clock: clock.clock },
    nextTurnId: () => "turn-a",
  });
  await loop.send("  hello  ");
  expect(fake.calls).toContain("begin:turn-a:hello");
  expect(loop.busy()).toBe(true);

  loop.handle({ kind: "thinking", turnId: "turn-a", text: "hmm" });
  loop.handle({ kind: "tags", turnId: "turn-a", emotion: "happy", attitude: "agree" });
  loop.handle({ kind: "text", turnId: "turn-x", text: "ignored: another turn" });
  loop.handle({ kind: "text", turnId: "turn-a", text: "Hi!" });
  loop.handle({ kind: "sentence", turnId: "turn-a", text: "Hi!", sentenceIndex: 0, emotion: "happy" });
  loop.handle({ kind: "state", turnId: "turn-a", stateJson: '{"quest":{"step_add":1}}' });
  await settle();
  expect(stagePatches).toEqual(["happy/agree"]);
  expect(fake.calls).toContain("speak:0:Hi!");
  expect(loop.live()?.thinking).toBe("hmm");

  clock.tick(1);
  expect(loop.typewriter.shown()).toBe("H");
  loop.handle({ kind: "done", turnId: "turn-a" });
  await settle();
  await settle();
  expect(fake.records).toEqual([
    { userText: "hello", replyText: "Hi!", emotion: "happy", attitude: "agree", completed: true, questReported: true },
  ]);
  expect(loop.busy()).toBe(false);
  expect(loop.live()?.status).toBe("done");
  // The live bubble hands over to history once the reveal catches up.
  clock.tick(2);
  expect(loop.live()).toBe(null);
  expect(loop.thinkingFor("r1")).toBe("hmm");
  expect(loop.rewardsFor("r1")).toEqual(["exp+1", "quest"]);
});

test("send passes the live stage emotion and attitude into beginTurn", async () => {
  const fake = fakeBackend();
  const loop = new TalkLoop({
    backend: fake.backend,
    stage: { set: () => undefined, state: () => ({ emotion: "shy", attitude: "question" }) },
    typewriter: { clock: manualClock().clock },
    nextTurnId: () => "turn-tags",
  });
  await loop.send("hi");
  expect(fake.beginArgs).toEqual([
    { turnId: "turn-tags", text: "hi", emotion: "shy", attitude: "question" },
  ]);
});

test("a delayed finalize keeps the finished turn intact and blocks the next send", async () => {
  const calls: string[] = [];
  const records: JsTurnRecord[] = [];
  const stateGate = deferred<string[]>();
  const finishGate = deferred<JsTurnIds>();
  const backend: TalkBackend = {
    onStream: () => Promise.resolve(() => undefined),
    beginTurn: (turnId, text) => {
      calls.push(`begin:${turnId}:${text}`);
      return Promise.resolve(true);
    },
    abortTurn: () => Promise.resolve(true),
    applyState: () => {
      calls.push("state");
      return stateGate.promise;
    },
    finishTurn: (record) => {
      records.push(record);
      calls.push(`finish:${record.userText}`);
      return finishGate.promise;
    },
    speakSentence: () => Promise.resolve(true),
    stopSpeech: () => {
      calls.push("stop-speech");
    },
  };
  let turn = 0;
  const loop = new TalkLoop({
    backend,
    stage: { set: () => undefined },
    typewriter: { clock: manualClock().clock },
    nextTurnId: () => `turn-${(turn += 1)}`,
  });
  await loop.send("first");
  loop.handle({ kind: "tags", turnId: "turn-1", emotion: "happy", attitude: "agree" });
  loop.handle({ kind: "text", turnId: "turn-1", text: "Hello" });
  loop.handle({ kind: "state", turnId: "turn-1", stateJson: '{"quest":{"step_add":1}}' });
  loop.handle({ kind: "done", turnId: "turn-1" });

  const next = loop.send("second");
  await settle();
  expect(calls).toEqual(["stop-speech", "begin:turn-1:first", "state"]);
  expect(records).toEqual([]);

  stateGate.resolve(["exp+1", "quest"]);
  await settle();
  expect(records).toEqual([
    { userText: "first", replyText: "Hello", emotion: "happy", attitude: "agree", completed: true, questReported: true },
  ]);
  expect(calls).toEqual(["stop-speech", "begin:turn-1:first", "state", "finish:first"]);

  finishGate.resolve({ userId: "u1", replyId: "r1" });
  await next;
  expect(calls).toEqual([
    "stop-speech",
    "begin:turn-1:first",
    "state",
    "finish:first",
    "stop-speech",
    "begin:turn-2:second",
  ]);
  expect(loop.live()?.id).toBe("turn-2");
  expect(loop.live()?.userText).toBe("second");
  expect(loop.live()?.rewards).toEqual([]);
  expect(loop.rewardsFor("r1")).toEqual(["exp+1", "quest"]);
});

test("error and cancelled turns flush the typewriter and record only the player's line", async () => {
  const fake = fakeBackend();
  const clock = manualClock();
  let turn = 0;
  const loop = new TalkLoop({
    backend: fake.backend,
    stage: { set: () => undefined },
    typewriter: { clock: clock.clock },
    nextTurnId: () => `turn-${(turn += 1)}`,
  });
  await loop.send("first");
  loop.handle({ kind: "text", turnId: "turn-1", text: "partial" });
  loop.handle({ kind: "error", turnId: "turn-1", error: "HTTP 500" });
  await settle();
  expect(loop.typewriter.shown()).toBe("partial");
  expect(loop.live()?.failure).toBe("network");
  expect(fake.records[0]?.completed).toBe(false);

  await loop.send("second");
  expect(loop.live()?.userText).toBe("second");
  loop.handle({ kind: "cancelled", turnId: "turn-2", error: "cancelled" });
  await settle();
  expect(loop.live()?.status).toBe("cancelled");
  expect(fake.records.length).toBe(2);
  expect(fake.calls).toContain("stop-speech");
});

test("a rejected start reports no-key without recording history", async () => {
  const fake = fakeBackend();
  const failures: string[] = [];
  const loop = new TalkLoop({
    backend: { ...fake.backend, beginTurn: () => Promise.reject(new Error("no-key")) },
    stage: { set: () => undefined },
    onFailure: (failure) => failures.push(failure),
  });
  await loop.send("hi");
  expect(failures).toEqual(["no-key"]);
  expect(loop.live()?.status).toBe("error");
  expect(fake.records.length).toBe(0);
});

test("every ended turn releases its stream subscription", async () => {
  const fake = fakeBackend();
  let turn = 0;
  const loop = new TalkLoop({
    backend: fake.backend,
    stage: { set: () => undefined },
    typewriter: { clock: manualClock().clock },
    nextTurnId: () => `turn-${(turn += 1)}`,
  });
  await loop.send("one");
  expect(fake.listeners()).toBe(1);
  fake.emit({ kind: "done", turnId: "turn-1" });
  await settle();
  expect(fake.listeners()).toBe(0);

  await loop.send("two");
  fake.emit({ kind: "error", turnId: "turn-2", error: "HTTP 500" });
  await settle();
  expect(fake.listeners()).toBe(0);

  const rejecting = new TalkLoop({
    backend: { ...fake.backend, beginTurn: () => Promise.reject(new Error("no-stamina")) },
    stage: { set: () => undefined },
  });
  await rejecting.send("three");
  expect(fake.listeners()).toBe(0);
});

test("aborting before the start resolves cancels the turn and re-aborts a late start", async () => {
  const fake = fakeBackend();
  const begin = deferred<boolean>();
  const aborts: string[] = [];
  const loop = new TalkLoop({
    backend: {
      ...fake.backend,
      beginTurn: () => begin.promise,
      abortTurn: (turnId) => {
        aborts.push(turnId);
        return Promise.resolve(false);
      },
    },
    stage: { set: () => undefined },
    typewriter: { clock: manualClock().clock },
    nextTurnId: () => "turn-p",
  });
  const sending = loop.send("hi");
  await settle();
  expect(loop.live()?.status).toBe("pending");
  await loop.abort();
  begin.resolve(true);
  await sending;
  await settle();
  expect(loop.live()?.status).toBe("cancelled");
  expect(aborts).toEqual(["turn-p", "turn-p"]);
  expect(fake.records.map((record) => record.completed)).toEqual([false]);
  expect(loop.busy()).toBe(false);
});

test("a failing state delta still finishes and records the turn", async () => {
  const fake = fakeBackend();
  const loop = new TalkLoop({
    backend: { ...fake.backend, applyState: () => Promise.reject(new Error("bad delta")) },
    stage: { set: () => undefined },
    typewriter: { clock: manualClock().clock },
    nextTurnId: () => "turn-s",
  });
  await loop.send("hi");
  loop.handle({ kind: "text", turnId: "turn-s", text: "Hello" });
  loop.handle({ kind: "state", turnId: "turn-s", stateJson: '{"exp_delta":1}' });
  loop.handle({ kind: "done", turnId: "turn-s" });
  await settle();
  await settle();
  expect(fake.records).toEqual([
    { userText: "hi", replyText: "Hello", emotion: "", attitude: "", completed: true, questReported: false },
  ]);
  expect(loop.live()?.rewards).toEqual([]);
});

test("a throwing event handler ends the turn as an error instead of hanging", async () => {
  const fake = fakeBackend();
  const loop = new TalkLoop({
    backend: fake.backend,
    stage: {
      set: () => {
        throw new Error("stage gone");
      },
    },
    typewriter: { clock: manualClock().clock },
    nextTurnId: () => "turn-t",
  });
  await loop.send("hi");
  loop.handle({ kind: "tags", turnId: "turn-t", emotion: "happy", attitude: "" });
  await settle();
  await settle();
  expect(loop.busy()).toBe(false);
  expect(loop.live()?.status).toBe("error");
  expect(fake.listeners()).toBe(0);
  expect(fake.records.map((record) => record.completed)).toEqual([false]);
});

test("the talk view renders in the shell over a single avatar stage", async () => {
  await withHarness(async (app) => {
    await app.waitFor("id:view-talk");
    await app.press("id:toggle-log");
    await app.waitFor("id:chat-list");
    await app.waitFor("id:talk-input");
    await app.waitFor("text:stage-mounts:1");
    await app.waitUntil(() => app.texts().some((text) => text.includes("subs:0")));
  });
});

test("sending a message streams a reply with reasoning, rewards and Markdown", async () => {
  await withHarness(async (app) => {
    await app.waitFor("id:talk-input");
    await app.press("id:toggle-log");
    const message = `hello ${Date.now()}`;
    await app.type("id:talk-input", message);
    await app.press("id:send-message");
    await app.waitFor("id:abort-turn");
    await app.waitUntil(() => app.texts().some((text) => text.includes("subs:1")));
    await app.waitFor(`text:${message}`);
    await app.press("id:probe-stream-reply");
    await app.waitUntil(() => app.texts().some((text) => text.includes("emotion:happy|attitude:agree")));
    await app.waitUntil(() => app.texts().some((text) => text.includes("traveler")), { timeout: 8000 });
    expect(app.texts().some((text) => text.includes("spoken:1"))).toBe(true);
    await app.waitFor("id:send-message");
    await app.waitUntil(() => app.texts().some((text) => text.includes("subs:0")));
    await app.waitFor("id:reward-badges");
    await app.press("id:reasoning-toggle");
    await app.waitFor("id:reasoning-text");
    expect(app.texts()).toContain("Considering apples");
    expect(app.texts()).toContain("stage-mounts:1");
  });
});

test("an in-flight turn can be aborted", async () => {
  await withHarness(async (app) => {
    await app.waitFor("id:talk-input");
    await app.press("id:toggle-log");
    await app.type("id:talk-input", `stop me ${Date.now()}`);
    await app.press("id:send-message");
    await app.press("id:abort-turn");
    await app.waitFor("id:turn-failure");
    await app.waitFor("text:Reply stopped.");
    expect(app.texts().some((text) => text.includes("aborts:1"))).toBe(true);
    await app.waitFor("id:send-message");
  });
});

test("a stream error shows the failure with a retry", async () => {
  await withHarness(async (app) => {
    await app.waitFor("id:talk-input");
    await app.press("id:toggle-log");
    await app.type("id:talk-input", `fail me ${Date.now()}`);
    await app.press("id:send-message");
    await app.waitFor("id:abort-turn");
    await app.press("id:probe-stream-error");
    await app.waitFor("id:retry-turn");
    await app.waitFor("text:Reply could not be retrieved.");
  });
});

test("a turn keeps streaming after switching away and is in history on return", async () => {
  await withHarness(async (app) => {
    await app.waitFor("id:talk-input");
    await app.type("id:talk-input", `leave mid-turn ${Date.now()}`);
    await app.press("id:send-message");
    await app.waitFor("id:abort-turn");
    await app.press("id:tab-world");
    await app.waitFor("id:view-world");
    await app.press("id:probe-stream-reply");
    await app.waitUntil(() => app.texts().some((text) => text.includes("subs:0")));
    expect(app.texts().some((text) => text.includes("aborts:0"))).toBe(true);
    await app.press("id:tab-talk");
    await app.waitFor("id:send-message");
    await app.waitFor("id:toggle-log");
    await app.press("id:toggle-log");
    await app.waitUntil(() => app.texts().some((text) => text.includes("traveler")), { timeout: 8000 });
    expect(app.texts()).not.toContain("Reply stopped.");
  });
});

test("the voice toggle binds the mic level only while listening", async () => {
  await withHarness(async (app) => {
    await app.waitFor("text:mic-bindings:0|mic-total:0");
    await app.press("id:probe-mic-mount");
    // Mounted but idle: nothing bound, so the engine can go quiet.
    await app.waitFor("text:mic-bindings:0|mic-total:0");
    // Listening binds the meter; the fake rejects (`no-stt`), which releases it.
    await app.press("id:probe-voice");
    await app.waitFor("text:voice:no-stt");
    await app.waitFor("text:mic-bindings:0|mic-total:1");
    await app.press("id:probe-voice");
    await app.waitFor("text:mic-bindings:0|mic-total:2");
    await app.press("id:probe-mic-mount");
    await app.waitFor("text:mic-bindings:0|mic-total:2");
  });
});
