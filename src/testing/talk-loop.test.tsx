import { expect, open, test, type App, type LayoutTreeNode } from 'nsh/test';
import type { JsStreamEvent, JsTurnIds, JsTurnRecord } from 'core';
import { TalkLoop, type TalkBackend } from '../loop/talk-loop';
import { TypewriterBuffer, type TypewriterClock } from '../loop/typewriter';
import { resolveGestureId, stage } from '../state/stage-handle';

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
      return Promise.resolve(json.includes('"quest"') ? ['exp+1', 'quest'] : ['exp+1']);
    },
    finishTurn: (record) => {
      records.push(record);
      const ids: JsTurnIds = { userId: 'u1', replyId: record.completed ? 'r1' : '' };
      return Promise.resolve(ids);
    },
    speakReply: (_turnId, _userText, text) => {
      calls.push(`speak:${text}`);
      return Promise.resolve(0);
    },
    stopSpeech: () => {
      calls.push('stop-speech');
    },
  };
  return {
    backend,
    calls,
    records,
    beginArgs,
    listeners: () => live,
    emit: (event: JsStreamEvent) => listener?.(event),
  };
}

const settle = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

function persistedSnapshot(app: App): string {
  return app.texts().find((text) => text.startsWith('persisted:')) ?? '';
}

/**
 * Opens the real shell harness, snapshots the persisted Rust stores, and
 * restores them (live signals + `.ryza-data/`) after the test, asserting the
 * persisted state matches the baseline so repeated `nsh test` runs never
 * drain stamina or accumulate history.
 */
async function withHarness(
  run: (app: App) => Promise<void>,
  core: Record<string, (...args: never[]) => unknown> = {}
): Promise<void> {
  const app = await open('./talk-harness.tsx', {
    width: 390,
    height: 844,
    platform: 'windows',
    modules: { core },
  });
  await app.waitFor('text:snapshot:ready');
  const before = persistedSnapshot(app);
  expect(before).not.toBe('');
  try {
    await run(app);
  } finally {
    await app.press('id:probe-restore');
    await app.waitFor('text:restored:true');
  }
  expect(persistedSnapshot(app)).toBe(before);
}

test('the typewriter reveals pushed chunks one code point per tick and flushes the rest', () => {
  const clock = manualClock();
  const buffer = new TypewriterBuffer({ clock: clock.clock });
  buffer.push('Hi');
  buffer.push(' 🍎!');
  clock.tick(2);
  expect(buffer.shown()).toBe('Hi');
  clock.tick(2);
  expect(buffer.shown()).toBe('Hi 🍎');
  buffer.flush();
  expect(buffer.shown()).toBe('Hi 🍎!');
  expect(buffer.typing).toBe(false);
  expect(clock.running()).toBe(false);
});

test('a scripted turn drives the stage, typewriter, speech and history record', async () => {
  const fake = fakeBackend();
  const clock = manualClock();
  const stagePatches: string[] = [];
  const loop = new TalkLoop({
    backend: fake.backend,
    stage: { set: (patch) => stagePatches.push(`${patch.emotion}/${patch.attitude}`) },
    typewriter: { clock: clock.clock },
    nextTurnId: () => 'turn-a',
  });
  await loop.send('  hello  ');
  expect(fake.calls).toContain('begin:turn-a:hello');
  expect(loop.busy()).toBe(true);

  loop.handle({ kind: 'thinking', turnId: 'turn-a', text: 'hmm' });
  loop.handle({ kind: 'tags', turnId: 'turn-a', emotion: 'happy', attitude: 'agree' });
  loop.handle({ kind: 'text', turnId: 'turn-x', text: 'ignored: another turn' });
  loop.handle({ kind: 'text', turnId: 'turn-a', text: 'Hi! ' });
  loop.handle({ kind: 'text', turnId: 'turn-a', text: 'Ready?' });
  loop.handle({ kind: 'state', turnId: 'turn-a', stateJson: '{"quest":{"step_add":1}}' });
  await settle();
  // Tags are held until done + speakReply resolves.
  expect(stagePatches).toEqual([]);
  expect(fake.calls.filter((call) => call.startsWith('speak:'))).toEqual([]);
  expect(loop.live()?.thinking).toBe('hmm');

  clock.tick(1);
  expect(loop.typewriter.shown()).toBe('');
  loop.handle({ kind: 'done', turnId: 'turn-a' });
  await settle();
  await settle();
  expect(stagePatches).toEqual(['happy/agree']);
  expect(fake.calls.filter((call) => call.startsWith('speak:'))).toEqual(['speak:Hi! Ready?']);
  expect(fake.records).toEqual([
    {
      turnId: 'turn-a',
      userText: 'hello',
      replyText: 'Hi! Ready?',
      emotion: 'happy',
      attitude: 'agree',
      completed: true,
      questReported: true,
    },
  ]);
  expect(loop.busy()).toBe(false);
  expect(loop.live()?.status).toBe('done');
  // The typewriter starts once TTS is ready and hands over to history once caught up.
  clock.tick(1);
  expect(loop.typewriter.shown()).toBe('H');
  clock.tick(9);
  expect(loop.live()).toBe(null);
  expect(loop.thinkingFor('r1')).toBe('hmm');
  expect(loop.rewardsFor('r1')).toEqual(['exp+1', 'quest']);
});

test('send passes the live stage emotion and attitude into beginTurn', async () => {
  const fake = fakeBackend();
  const loop = new TalkLoop({
    backend: fake.backend,
    stage: { set: () => undefined, state: () => ({ emotion: 'shy', attitude: 'question' }) },
    typewriter: { clock: manualClock().clock },
    nextTurnId: () => 'turn-tags',
  });
  await loop.send('hi');
  expect(fake.beginArgs).toEqual([{ turnId: 'turn-tags', text: 'hi', emotion: 'shy', attitude: 'question' }]);
});

test('a reply changes only the avatar tags it names and keeps the picked ones', async () => {
  const fake = fakeBackend();
  let screen = { emotion: 'shy', attitude: 'question' };
  let turns = 0;
  const loop = new TalkLoop({
    backend: fake.backend,
    stage: { set: (patch) => (screen = { ...screen, ...patch }), state: () => screen },
    typewriter: { clock: manualClock().clock },
    nextTurnId: () => `turn-${++turns}`,
  });
  const reply = async (tags: Partial<JsStreamEvent>) => {
    await loop.send('hi');
    const turnId = `turn-${turns}`;
    if (Object.keys(tags).length) loop.handle({ kind: 'tags', turnId, ...tags });
    loop.handle({ kind: 'text', turnId, text: 'Hello' });
    loop.handle({ kind: 'done', turnId });
    await settle();
    await settle();
    return `${screen.emotion}/${screen.attitude} ${fake.records.at(-1)?.emotion}`;
  };
  expect(await reply({})).toBe('shy/question shy');
  expect(await reply({ attitude: 'deny' })).toBe('shy/deny shy');
  expect(await reply({ emotion: 'angry', attitude: 'deny' })).toBe('angry/deny angry');
});

test('typewriter and avatar tags stay deferred until speakReply resolves and fire once audio starts', async () => {
  const fake = fakeBackend();
  const speechGate = deferred<number>();
  const intervals: number[] = [];
  const stagePatches: string[] = [];
  const gestures: (string | null)[] = [];
  const clock = manualClock();
  const loop = new TalkLoop({
    backend: {
      ...fake.backend,
      speakReply: () => speechGate.promise,
    },
    stage: {
      set: (patch) => stagePatches.push(`${patch.emotion}/${patch.attitude}`),
      setGesture: (gesture) => gestures.push(gesture),
    },
    typewriter: {
      clock: {
        setInterval: (handler, ms) => {
          intervals.push(ms);
          return clock.clock.setInterval(handler, ms);
        },
        clearInterval: (id) => clock.clock.clearInterval(id),
      },
    },
    nextTurnId: () => 'turn-sync',
  });
  await loop.send('hi');
  loop.handle({ kind: 'tags', turnId: 'turn-sync', emotion: 'happy', attitude: 'agree', gesture: 'wave' });
  loop.handle({ kind: 'text', turnId: 'turn-sync', text: 'Hello!' });
  loop.handle({ kind: 'done', turnId: 'turn-sync' });
  await settle();
  // Still awaiting translator/TTS: thinking indicator stays up and nothing has typed or animated.
  expect(loop.busy()).toBe(true);
  expect(loop.typewriter.shown()).toBe('');
  expect(stagePatches).toEqual([]);
  expect(gestures).toEqual([]);

  speechGate.resolve(300);
  await settle();
  await settle();
  expect(loop.busy()).toBe(false);
  expect(stagePatches).toEqual(['happy/agree']);
  expect(gestures).toEqual(['wave']);
  expect(intervals).toEqual([45]);
  clock.tick(6);
  expect(loop.live()).toBe(null);
});

test('a delayed finalize keeps the finished turn intact and blocks the next send', async () => {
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
      calls.push('state');
      return stateGate.promise;
    },
    finishTurn: (record) => {
      records.push(record);
      calls.push(`finish:${record.userText}`);
      return finishGate.promise;
    },
    speakReply: () => Promise.resolve(0),
    stopSpeech: () => {
      calls.push('stop-speech');
    },
  };
  let turn = 0;
  const loop = new TalkLoop({
    backend,
    stage: { set: () => undefined },
    typewriter: { clock: manualClock().clock },
    nextTurnId: () => `turn-${(turn += 1)}`,
  });
  await loop.send('first');
  loop.handle({ kind: 'tags', turnId: 'turn-1', emotion: 'happy', attitude: 'agree' });
  loop.handle({ kind: 'text', turnId: 'turn-1', text: 'Hello' });
  loop.handle({ kind: 'state', turnId: 'turn-1', stateJson: '{"quest":{"step_add":1}}' });
  loop.handle({ kind: 'done', turnId: 'turn-1' });

  const next = loop.send('second');
  await settle();
  expect(calls).toEqual(['stop-speech', 'begin:turn-1:first', 'state']);
  expect(records).toEqual([]);

  stateGate.resolve(['exp+1', 'quest']);
  await settle();
  expect(records).toEqual([
    {
      turnId: 'turn-1',
      userText: 'first',
      replyText: 'Hello',
      emotion: 'happy',
      attitude: 'agree',
      completed: true,
      questReported: true,
    },
  ]);
  expect(calls).toEqual(['stop-speech', 'begin:turn-1:first', 'state', 'finish:first']);

  finishGate.resolve({ userId: 'u1', replyId: 'r1' });
  await next;
  expect(calls).toEqual([
    'stop-speech',
    'begin:turn-1:first',
    'state',
    'finish:first',
    'stop-speech',
    'begin:turn-2:second',
  ]);
  expect(loop.live()?.id).toBe('turn-2');
  expect(loop.live()?.userText).toBe('second');
  expect(loop.live()?.rewards).toEqual([]);
  expect(loop.rewardsFor('r1')).toEqual(['exp+1', 'quest']);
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
  await loop.send('first');
  loop.handle({ kind: 'text', turnId: 'turn-1', text: 'partial' });
  loop.handle({ kind: 'error', turnId: 'turn-1', error: 'HTTP 500' });
  await settle();
  expect(loop.typewriter.shown()).toBe('partial');
  expect(loop.live()?.failure).toBe('network');
  expect(fake.records[0]?.completed).toBe(false);

  await loop.send('second');
  expect(loop.live()?.userText).toBe('second');
  loop.handle({ kind: 'cancelled', turnId: 'turn-2', error: 'cancelled' });
  await settle();
  expect(loop.live()?.status).toBe('cancelled');
  expect(fake.records.length).toBe(2);
  expect(fake.calls).toContain('stop-speech');
});

test('a failed voice is reported and the turn still completes', async () => {
  const fake = fakeBackend();
  const failures: string[] = [];
  const loop = new TalkLoop({
    backend: { ...fake.backend, speakReply: () => Promise.reject(new Error('voice-failed')) },
    stage: { set: () => undefined },
    typewriter: { clock: manualClock().clock },
    nextTurnId: () => 'turn-1',
    onFailure: (failure) => failures.push(failure),
  });
  await loop.send('hi');
  fake.emit({ kind: 'text', turnId: 'turn-1', text: 'Hello' });
  fake.emit({ kind: 'done', turnId: 'turn-1' });
  await settle();
  expect(failures).toEqual(['voice']);
  expect(loop.live()?.status).toBe('done');
  expect(fake.records[0]?.completed).toBe(true);
});

test('a rejected start reports no-key without recording history', async () => {
  const fake = fakeBackend();
  const failures: string[] = [];
  const loop = new TalkLoop({
    backend: { ...fake.backend, beginTurn: () => Promise.reject(new Error('no-key')) },
    stage: { set: () => undefined },
    onFailure: (failure) => failures.push(failure),
  });
  await loop.send('hi');
  expect(failures).toEqual(['no-key']);
  expect(loop.live()?.status).toBe('error');
  expect(fake.records.length).toBe(0);
});

test('every ended turn releases its stream subscription', async () => {
  const fake = fakeBackend();
  let turn = 0;
  const loop = new TalkLoop({
    backend: fake.backend,
    stage: { set: () => undefined },
    typewriter: { clock: manualClock().clock },
    nextTurnId: () => `turn-${(turn += 1)}`,
  });
  await loop.send('one');
  expect(fake.listeners()).toBe(1);
  fake.emit({ kind: 'done', turnId: 'turn-1' });
  await settle();
  expect(fake.listeners()).toBe(0);

  await loop.send('two');
  fake.emit({ kind: 'error', turnId: 'turn-2', error: 'HTTP 500' });
  await settle();
  expect(fake.listeners()).toBe(0);

  const rejecting = new TalkLoop({
    backend: { ...fake.backend, beginTurn: () => Promise.reject(new Error('no-stamina')) },
    stage: { set: () => undefined },
  });
  await rejecting.send('three');
  expect(fake.listeners()).toBe(0);
});

test('aborting before the start resolves cancels the turn and re-aborts a late start', async () => {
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
    nextTurnId: () => 'turn-p',
  });
  const sending = loop.send('hi');
  await settle();
  expect(loop.live()?.status).toBe('pending');
  await loop.abort();
  begin.resolve(true);
  await sending;
  await settle();
  expect(loop.live()?.status).toBe('cancelled');
  expect(aborts).toEqual(['turn-p', 'turn-p']);
  expect(fake.records.map((record) => record.completed)).toEqual([false]);
  expect(loop.busy()).toBe(false);
});

test('a failing state delta still finishes and records the turn', async () => {
  const fake = fakeBackend();
  const loop = new TalkLoop({
    backend: { ...fake.backend, applyState: () => Promise.reject(new Error('bad delta')) },
    stage: { set: () => undefined },
    typewriter: { clock: manualClock().clock },
    nextTurnId: () => 'turn-s',
  });
  await loop.send('hi');
  loop.handle({ kind: 'text', turnId: 'turn-s', text: 'Hello' });
  loop.handle({ kind: 'state', turnId: 'turn-s', stateJson: '{"exp_delta":1}' });
  loop.handle({ kind: 'done', turnId: 'turn-s' });
  await settle();
  await settle();
  expect(fake.records).toEqual([
    {
      turnId: 'turn-s',
      userText: 'hi',
      replyText: 'Hello',
      emotion: 'neutral',
      attitude: '',
      completed: true,
      questReported: false,
    },
  ]);
  expect(loop.live()?.rewards).toEqual([]);
});

test('a throwing event handler ends the turn as an error instead of hanging', async () => {
  const fake = fakeBackend();
  let calls = 0;
  const loop = new TalkLoop({
    backend: fake.backend,
    stage: {
      set: () => undefined,
      state: () => {
        calls += 1;
        if (calls > 1) throw new Error('stage gone');
        return { emotion: 'neutral', attitude: '' };
      },
    },
    typewriter: { clock: manualClock().clock },
    nextTurnId: () => 'turn-t',
  });
  await loop.send('hi');
  loop.handle({ kind: 'tags', turnId: 'turn-t', emotion: 'happy', attitude: '' });
  await settle();
  await settle();
  expect(loop.busy()).toBe(false);
  expect(loop.live()?.status).toBe('error');
  expect(fake.listeners()).toBe(0);
  expect(fake.records.map((record) => record.completed)).toEqual([false]);
});

/** `probe-state` fields as a map (`emotion`, `attitude`, `spoken`, `subs`, `turns`, `live`, ...). */
function stateOf(app: App): Record<string, string> {
  const line = app.texts().find((text) => text.startsWith('emotion:')) ?? '';
  return Object.fromEntries(
    line.split('|').map((pair) => {
      const at = pair.indexOf(':');
      return [pair.slice(0, at), pair.slice(at + 1)];
    })
  );
}

/** How many turns the dialogue box currently holds (history + live, capped at 5). */
function turnsOf(app: App): number {
  return Number(stateOf(app).turns ?? '0');
}

function replyTextHas(app: App, needle: string): boolean {
  return app.texts().some((text) => text.includes(needle));
}

/** Typed a message and pressed send; resolves once the turn is busy. */
async function send(app: App, text: string): Promise<void> {
  await app.type('id:talk-input', text);
  await app.press('id:send-message');
  await app.waitFor('id:abort-turn');
}

/** Waits until the live turn has handed over to history (no live turn left). */
async function waitSettled(app: App): Promise<void> {
  await app.waitUntil(() => stateOf(app).live === 'none', { timeout: 8000 });
}

/** Every `testID` currently on screen (from the layout tree). */
function testIds(app: App): string[] {
  const out: string[] = [];
  const walk = (nodes: LayoutTreeNode[]) => {
    for (const node of nodes) {
      if (node.testID) out.push(node.testID);
      walk(node.children);
    }
  };
  walk(app.layoutTree());
  return out;
}

/** Sends a message, streams the scripted reply and waits for it to settle into history. */
async function exchange(app: App, prompt: string, probe: string): Promise<void> {
  await send(app, prompt);
  await app.press(probe);
  await waitSettled(app);
}

test('the dialogue box renders once over a single avatar stage', async () => {
  await withHarness(async (app) => {
    await app.waitFor('id:dialogue-box');
    expect(app.count('id:dialogue-box')).toBe(1);
    await app.waitFor('id:talk-input');
    await app.waitFor('id:speaker-name');
    await app.waitFor('text:stage-mounts:1');
    expect(stateOf(app).subs).toBe('0');
  });
});

test('sending a message streams the whole reply with reasoning and rewards', async () => {
  await withHarness(async (app) => {
    await app.waitFor('id:talk-input');
    const message = `hello ${Date.now()}`;
    await app.type('id:talk-input', message);
    await app.press('id:send-message');
    await app.waitFor('id:abort-turn');
    await app.waitFor('id:pending-prompt');
    expect(app.texts()).toContain(message);
    await app.press('id:probe-stream-reply');
    await app.waitUntil(() => {
      const state = stateOf(app);
      return state.emotion === 'happy' && state.attitude === 'agree';
    });
    await app.waitUntil(() => replyTextHas(app, 'traveler'), { timeout: 8000 });
    expect(stateOf(app).spoken).toBe('1');
    await app.waitFor('id:reward-badges');
    await waitSettled(app);
    await app.waitFor('id:send-message');
    expect(replyTextHas(app, 'Hello **there**, traveler!')).toBe(true);
    // The reply area hugs a one-line reply: it is at most three lines tall, not fixed.
    const area = app.layout('id:reply-scroll');
    expect(area?.height ?? 0).toBeGreaterThan(0);
    expect(area?.height ?? 99).toBeLessThan(40);
    await app.press('id:favorite-toggle');
    await app.waitFor('text:Added to favorites ★');
    expect(app.texts()).toContain('stage-mounts:1');
  });
});

test('an in-flight turn can be aborted', async () => {
  await withHarness(async (app) => {
    await app.waitFor('id:talk-input');
    await send(app, `stop me ${Date.now()}`);
    await app.press('id:abort-turn');
    await app.waitFor('id:turn-failure');
    await app.waitFor('text:Reply stopped.');
    expect(stateOf(app).aborts).toBe('1');
    await app.waitFor('id:send-message');
  });
});

test('a stream error shows the failure with a retry', async () => {
  await withHarness(async (app) => {
    await app.waitFor('id:talk-input');
    await send(app, `fail me ${Date.now()}`);
    await app.press('id:probe-stream-error');
    await app.waitFor('id:retry-turn');
    await app.waitFor('text:Reply could not be retrieved.');
  });
});

test('back pages through the whole session while at most five dots show', async () => {
  await withHarness(async (app) => {
    await app.waitFor('id:talk-input');
    // At least seven turns (earlier tests may have left history behind).
    for (let i = 1; i <= 7; i += 1) {
      await exchange(app, `prompt ${i}`, 'id:probe-stream-reply-2');
    }
    await app.waitUntil(() => turnsOf(app) >= 7);
    const total = turnsOf(app);
    expect(app.count('id:turn-dot-4')).toBe(1);
    expect(app.count('id:turn-dot-5')).toBe(0);
    expect(app.accessibility('id:turn-dot-4')?.selected).toBe(true);

    // Back reaches the first turn of the session, past the five-dot window.
    for (let i = 1; i < total; i += 1) await app.press('id:turn-back');
    await app.waitUntil(() => !app.enabled('id:turn-back'));
    expect(app.accessibility('id:turn-dot-0')?.selected).toBe(true);
    expect(app.count('id:turn-dot-5')).toBe(0);

    // Next walks back to the newest, which is the last dot again.
    for (let i = 1; i < total; i += 1) await app.press('id:turn-next');
    expect(app.enabled('id:turn-next')).toBe(false);
    expect(app.accessibility('id:turn-dot-4')?.selected).toBe(true);
  });
});

test('browsing back holds while streaming and send jumps to newest', async () => {
  await withHarness(async (app) => {
    await app.waitFor('id:talk-input');
    // Two completed turns with distinct replies: newest is "Second answer here."
    await exchange(app, 'first prompt', 'id:probe-stream-reply');
    await exchange(app, 'second prompt', 'id:probe-stream-reply-2');
    await app.waitUntil(() => replyTextHas(app, 'Second answer here.'));

    // Back shows the older reply; Next returns to the newest.
    await app.waitFor('id:turn-back');
    await app.press('id:turn-back');
    await app.waitUntil(() => replyTextHas(app, 'Hello **there**, traveler!'));
    expect(replyTextHas(app, 'Second answer here.')).toBe(false);
    await app.press('id:turn-next');
    await app.waitUntil(() => replyTextHas(app, 'Second answer here.'));

    // A slow live turn becomes the newest dot and stays on the thinking indicator until done + TTS.
    await send(app, 'slow prompt');
    await app.press('id:probe-stream-partial');
    await app.waitUntil(() => stateOf(app).live === 'streaming');
    expect(app.shows('id:thinking-indicator')).toBe(true);
    const newest = Math.min(turnsOf(app), 5) - 1;
    expect(app.accessibility(`id:turn-dot-${newest}`)?.selected).toBe(true);
    expect(replyTextHas(app, 'Second answer here.')).toBe(false);

    // Back mid-stream: the older reply stays while the stream continues.
    await app.press('id:turn-back');
    await app.waitUntil(() => replyTextHas(app, 'Second answer here.'));
    expect(app.accessibility(`id:turn-dot-${newest}`)?.selected).toBe(false);
    expect(stateOf(app).live).toBe('streaming');
    expect(stateOf(app).subs).toBe('1');
    expect(replyTextHas(app, 'Partial reply')).toBe(false);
    await app.press('id:probe-stream-done');
    await waitSettled(app);
    expect(replyTextHas(app, 'Second answer here.')).toBe(true);

    // Sending again jumps to the newest (live) turn.
    await send(app, 'follow-up prompt');
    const newestAfter = Math.min(turnsOf(app), 5) - 1;
    expect(app.accessibility(`id:turn-dot-${newestAfter}`)?.selected).toBe(true);
    expect(app.shows('id:pending-prompt')).toBe(true);
    expect(replyTextHas(app, 'Second answer here.')).toBe(false);
    await app.press('id:probe-stream-done');
    await waitSettled(app);
  });
});

test('turn-next is disabled on the newest turn', async () => {
  await withHarness(async (app) => {
    await app.waitFor('id:talk-input');
    await exchange(app, 'next one', 'id:probe-stream-reply');
    await exchange(app, 'next two', 'id:probe-stream-reply-2');
    expect(app.enabled('id:turn-next')).toBe(false);
    await app.press('id:turn-back');
    expect(app.enabled('id:turn-next')).toBe(true);
    await app.press('id:turn-next');
    expect(app.enabled('id:turn-next')).toBe(false);
  });
});

test('regenerate is busy in the dialogue box and the chat log until the voice plays, and toasts when it fails', async () => {
  const attempts: { id: string; resolve: (spoken: boolean) => void; reject: (error: Error) => void }[] = [];
  const regenerateEntry = (id: string) =>
    new Promise<boolean>((resolve, reject) => attempts.push({ id, resolve, reject }));
  await withHarness(
    async (app) => {
      await app.waitFor('id:talk-input');
      // A live turn has nothing recorded to speak again.
      await send(app, 'regenerate prompt');
      expect(app.shows('id:regenerate-voice')).toBe(false);
      await app.press('id:probe-stream-reply');
      await waitSettled(app);
      await app.waitFor('id:regenerate-voice');

      // A step resolves once the app is quiet, which a pending call prevents: await it after the answer.
      const press1 = app.press('id:regenerate-voice');
      await app.waitUntil(() => attempts.length === 1, { timeout: 5000 });
      expect(attempts[0]!.id).not.toBe('');
      expect(app.enabled('id:regenerate-voice')).toBe(false);
      attempts[0]!.resolve(true);
      await press1;
      await app.waitUntil(() => app.enabled('id:regenerate-voice'), { timeout: 5000 });

      // The chat log offers the same regenerate, and both show it working.
      const inLog = `id:chat-log-replay-${attempts[0]!.id}`;
      await app.press('id:open-chat-log');
      await app.waitFor(inLog);
      expect(app.accessibility(inLog)?.label).toBe('Regenerate voice');
      const press2 = app.press(inLog);
      await app.waitUntil(() => attempts.length === 2, { timeout: 5000 });
      expect(app.enabled(inLog)).toBe(false);
      expect(app.enabled('id:regenerate-voice')).toBe(false);
      attempts[1]!.reject(new Error('voice-failed'));
      await press2;
      await app.waitFor('text:Voice failed. Tap regenerate to try again.');
      expect(app.enabled('id:regenerate-voice')).toBe(true);
      expect(replyTextHas(app, 'Hello **there**, traveler!')).toBe(true);
    },
    { 'RyzaTalk.regenerateEntry': regenerateEntry }
  );
});

test('a turn keeps streaming after switching away and is in history on return', async () => {
  await withHarness(async (app) => {
    await app.waitFor('id:talk-input');
    const before = Number(
      persistedSnapshot(app)
        .split('|')
        .find((part) => part.startsWith('history='))
        ?.slice('history='.length) ?? '-1'
    );
    await send(app, `leave mid-turn ${Date.now()}`);
    await app.host.send('probe-open-quest');
    await app.waitFor('id:view-quest');
    // The view sheet is modal over the probe column, so the stream arrives as a
    // `host` event while the dialogue box stays mounted underneath.
    await app.host.send('probe-stream-reply');
    await app.waitUntil(() => stateOf(app).subs === '0', { timeout: 8000 });
    expect(stateOf(app).aborts).toBe('0');
    await app.host.send('probe-close-view');
    await app.waitUntil(() => !app.shows('id:view-sheet'), { timeout: 8000 });
    await app.waitFor('id:dialogue-box');
    await app.waitUntil(() => replyTextHas(app, 'traveler'), { timeout: 8000 });
    await waitSettled(app);
    await app.waitFor('id:send-message');
    expect(app.texts()).not.toContain('Reply stopped.');
    const after = Number(
      persistedSnapshot(app)
        .split('|')
        .find((part) => part.startsWith('history='))
        ?.slice('history='.length) ?? '-1'
    );
    expect(after).toBe(before + 2);
  });
});

test('the chat log shows user lines right-aligned and replies as cards with a thought toggle', async () => {
  await withHarness(async (app) => {
    await app.waitFor('id:talk-input');
    await exchange(app, 'thought prompt', 'id:probe-stream-reply');
    await app.press('id:open-chat-log');
    await app.waitFor('id:chat-log');
    await app.waitFor('id:chat-log-list');
    const ids = testIds(app);
    // Only the streamed reply has session reasoning; history replies have none.
    const thoughtIds = ids.filter((id) => id.startsWith('chat-log-thought-'));
    expect(thoughtIds.length).toBe(1);
    const entryId = (thoughtIds[0] ?? '').slice('chat-log-thought-'.length);
    await app.press(`id:chat-log-thought-${entryId}`);
    await app.waitFor(`id:chat-log-thought-text-${entryId}`);
    expect(app.texts()).toContain('Considering apples');

    // The newest user line is a right-aligned gold bubble.
    const bubbleId = ids.find((id) => id.startsWith('chat-log-bubble-'));
    expect(bubbleId).toBeDefined();
    if (bubbleId) {
      const rowId = bubbleId.slice('chat-log-bubble-'.length);
      const bubble = app.layout(`id:${bubbleId}`);
      const row = app.layout(`id:chat-log-row-${rowId}`);
      expect(bubble).not.toBeNull();
      expect(row).not.toBeNull();
      if (bubble && row) {
        expect(bubble.x + bubble.width).toBeGreaterThan(row.x + row.width - 40);
      }
    }
  });
});

test('clearing history while browsing an older turn resets the dialogue box', async () => {
  await withHarness(async (app) => {
    await app.waitFor('id:talk-input');
    await exchange(app, 'older prompt', 'id:probe-stream-reply');
    await exchange(app, 'newer prompt', 'id:probe-stream-reply-2');
    await app.waitUntil(() => replyTextHas(app, 'Second answer here.'));
    await app.press('id:turn-back');
    await app.waitUntil(() => replyTextHas(app, 'Hello **there**, traveler!'));

    await app.press('id:open-chat-log');
    await app.waitFor('id:chat-log');
    await app.press('id:chat-log-clear');
    await app.waitFor('id:confirm-accept');
    await app.press('id:confirm-accept');
    await app.waitFor('id:chat-log-empty');
    await app.press('id:close-chat-log');
    await app.waitUntil(() => !app.shows('id:chat-log'));

    // The picked turn vanished: the dialogue box falls back to the empty state.
    expect(app.count('id:turn-dot-0')).toBe(0);
    expect(replyTextHas(app, 'traveler')).toBe(false);
    expect(replyTextHas(app, 'Second answer here.')).toBe(false);
    expect(app.texts().some((text) => text.includes('Something went wrong'))).toBe(false);
  });
});

test('the voice toggle binds the mic level only while listening', async () => {
  await withHarness(async (app) => {
    await app.waitFor('text:mic-bindings:0|mic-total:0');
    await app.press('id:probe-mic-mount');
    // Mounted but idle: nothing bound, so the engine can go quiet.
    await app.waitFor('text:mic-bindings:0|mic-total:0');
    // Listening binds the meter; the fake rejects (`no-stt`), which releases it.
    await app.press('id:probe-voice');
    await app.waitFor('text:voice:no-stt');
    await app.waitFor('text:mic-bindings:0|mic-total:1');
    await app.press('id:probe-voice');
    await app.waitFor('text:mic-bindings:0|mic-total:2');
    await app.press('id:probe-mic-mount');
    await app.waitFor('text:mic-bindings:0|mic-total:2');
  });
});

/** A loop driving the real shared stage, whose turns are scripted by `reply`. */
function gestureLoop(gestureHoldMs = 15) {
  const fake = fakeBackend();
  const backend = { ...fake.backend };
  const loop = new TalkLoop({ backend, stage, gestureHoldMs, nextTurnId: () => 't-gesture' });
  const reply = async (tags: Partial<JsStreamEvent>) => {
    await loop.send('hey!');
    fake.emit({ kind: 'tags', turnId: 't-gesture', emotion: 'happy', ...tags });
    fake.emit({ kind: 'text', turnId: 't-gesture', text: 'Hi!' });
    fake.emit({ kind: 'done', turnId: 't-gesture' });
    await settle();
  };
  return { backend, loop, reply };
}

test('an LLM gesture releases itself after the hold, or when the next reply omits one', async () => {
  stage.reset();
  const { reply } = gestureLoop(50);
  await reply({ gesture: 'crossed' });
  expect(stage.gesture()).not.toBeNull();
  await reply({});
  expect(stage.gesture()).toBeNull();

  await reply({ gesture: 'crossed' });
  expect(stage.gesture()).not.toBeNull();
  await new Promise((resolve) => setTimeout(resolve, 120));
  expect(stage.gesture()).toBeNull();
});

test('a reply without a gesture resets one picked in the studio', async () => {
  stage.reset();
  const { reply } = gestureLoop();
  stage.setGestureId('grp_studio');
  await reply({});
  expect(stage.gesture()).toBeNull();
});

test('a gesture picked in the studio during a hold outlives the release', async () => {
  stage.reset();
  const { reply } = gestureLoop(15);
  await reply({ gesture: 'crossed' });
  stage.setGestureId('grp_studio');
  await new Promise((resolve) => setTimeout(resolve, 60));
  expect(stage.gesture()).toBe('grp_studio');
});

test('a send that fails to start still releases the previous reply gesture', async () => {
  stage.reset();
  const { backend, loop, reply } = gestureLoop(50);
  await reply({ gesture: 'crossed' });
  backend.beginTurn = () => Promise.reject(new Error('no-stamina'));
  await loop.send('again');
  expect(stage.gesture()).toBeNull();
});

test('semantic gesture names resolve per rig', () => {
  expect(resolveGestureId('wave', true)).toBe('grp_fg_003');
  expect(resolveGestureId('wave', false)).toBeNull();
  expect(resolveGestureId('double_peace', false)).toBe('grp_fg_016');
  expect(resolveGestureId('auto', true)).toBeNull();
});
