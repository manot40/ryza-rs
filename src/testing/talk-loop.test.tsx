import { expect, open, test } from "nsh/test";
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

/** A backend that records calls and lets the test emit events. */
function fakeBackend() {
  const calls: string[] = [];
  const records: JsTurnRecord[] = [];
  let listener: ((event: JsStreamEvent) => void) | undefined;
  const backend: TalkBackend = {
    onStream: (cb) => {
      listener = cb;
      return Promise.resolve(() => (listener = undefined));
    },
    beginTurn: (turnId, text) => {
      calls.push(`begin:${turnId}:${text}`);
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
  return { backend, calls, records, emit: (event: JsStreamEvent) => listener?.(event) };
}

const settle = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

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

test("the talk view renders in the shell over a single avatar stage", async () => {
  const app = await open("./talk-harness.tsx", { width: 390, height: 844, platform: "windows" });
  await app.waitFor("id:view-talk");
  await app.waitFor("id:chat-list");
  await app.waitFor("id:talk-input");
  await app.waitFor("text:stage-mounts:1");
  await app.waitUntil(() => app.texts().some((text) => text.includes("subs:1")));
});

test("sending a message streams a reply with reasoning, rewards and Markdown", async () => {
  const app = await open("./talk-harness.tsx", { width: 390, height: 844, platform: "windows" });
  await app.waitFor("id:talk-input");
  const message = `hello ${Date.now()}`;
  await app.type("id:talk-input", message);
  await app.press("id:send-message");
  await app.waitFor("id:abort-turn");
  await app.waitFor(`text:${message}`);
  await app.press("id:probe-stream-reply");
  await app.waitUntil(() => app.texts().some((text) => text.includes("emotion:happy|attitude:agree")));
  await app.waitUntil(() => app.texts().some((text) => text.includes("traveler")), { timeout: 8000 });
  expect(app.texts().some((text) => text.includes("spoken:1"))).toBe(true);
  await app.waitFor("id:send-message");
  await app.waitFor("id:reward-badges");
  await app.press("id:reasoning-toggle");
  await app.waitFor("id:reasoning-text");
  expect(app.texts()).toContain("Considering apples");
  expect(app.texts()).toContain("stage-mounts:1");
});

test("an in-flight turn can be aborted", async () => {
  const app = await open("./talk-harness.tsx", { width: 390, height: 844, platform: "windows" });
  await app.waitFor("id:talk-input");
  await app.type("id:talk-input", `stop me ${Date.now()}`);
  await app.press("id:send-message");
  await app.press("id:abort-turn");
  await app.waitFor("id:turn-failure");
  await app.waitFor("text:Reply stopped.");
  expect(app.texts().some((text) => text.includes("aborts:1"))).toBe(true);
  await app.waitFor("id:send-message");
});

test("a stream error shows the failure with a retry", async () => {
  const app = await open("./talk-harness.tsx", { width: 390, height: 844, platform: "windows" });
  await app.waitFor("id:talk-input");
  await app.type("id:talk-input", `fail me ${Date.now()}`);
  await app.press("id:send-message");
  await app.waitFor("id:abort-turn");
  await app.press("id:probe-stream-error");
  await app.waitFor("id:retry-turn");
  await app.waitFor("text:Reply could not be retrieved.");
});

test("switching away from an in-flight turn aborts and settles it on return", async () => {
  const app = await open("./talk-harness.tsx", { width: 390, height: 844, platform: "windows" });
  await app.waitFor("id:talk-input");
  await app.type("id:talk-input", `leave mid-turn ${Date.now()}`);
  await app.press("id:send-message");
  await app.waitFor("id:abort-turn");
  await app.press("id:tab-world");
  await app.waitFor("id:view-world");
  await app.press("id:tab-talk");
  await app.waitFor("id:talk-input");
  await app.waitFor("id:send-message");
  await app.waitFor("text:Reply stopped.");
  await app.waitUntil(() => app.texts().some((text) => text.includes("subs:1")));
});

test("the voice toggle binds the mic level once and releases it on unmount", async () => {
  const app = await open("./talk-harness.tsx", { width: 390, height: 844, platform: "windows" });
  await app.waitFor("text:mic-bindings:0|mic-total:0");
  await app.press("id:probe-mic-mount");
  await app.waitFor("text:mic-bindings:1|mic-total:1");
  await app.press("id:probe-voice");
  await app.waitFor("text:voice:no-stt");
  await app.press("id:probe-mic-mount");
  await app.waitFor("text:mic-bindings:0|mic-total:1");
  await app.press("id:probe-mic-mount");
  await app.waitFor("text:mic-bindings:1|mic-total:2");
});
