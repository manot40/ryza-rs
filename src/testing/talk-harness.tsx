// Test-only entry for `talk-loop.test.tsx`: the real `AppShell` (so the talk
// view renders inside the shell with the avatar stage mounted once), with the
// shared `TalkLoop` switched to a scripted backend. Stream events are fed by
// probe buttons instead of a live LLM; `applyState`/`finishTurn` stay real so
// the Rust signals (session history, game) update as in the app.
import { host, mount, signal, Text, View, type AnimatedValue } from 'nsh';
import { Window } from 'nsh/desktop';
import { RyzaCore, RyzaTalk, type JsStreamEvent } from 'core';
import { AppShell } from '../components/shell/AppShell';
import { VoiceToggle, type VoiceListener } from '../components/fx/VoiceToggle';
import { reportLateFailure } from '../components/talk/VoiceButton';
import { dialogueTurns } from '../components/talk/dialogue-turns';
import { talkLoop, type TalkBackend } from '../loop/talk-loop';
import { bindCoreState, game, session } from '../state/game-loop';
import { stage, stageMounts } from '../state/stage-handle';
import { closeView, setView } from '../state/views';
import { toast } from '../state/toast';
import { Button } from '../ui';

const listeners = new Set<(event: JsStreamEvent) => void>();
const subscribers = signal(0);
const spoken = signal(0);
const aborts = signal(0);
let activeTurn = '';

const emit = (event: Partial<JsStreamEvent> & { kind: string }) => {
  const full: JsStreamEvent = { turnId: activeTurn, ...event };
  for (const listener of listeners) listener(full);
};

const scripted: TalkBackend = {
  onStream: (cb) => {
    listeners.add(cb);
    subscribers.update((n) => n + 1);
    return Promise.resolve(() => {
      listeners.delete(cb);
      subscribers.update((n) => n - 1);
    });
  },
  beginTurn: (turnId) => {
    activeTurn = turnId;
    return Promise.resolve(true);
  },
  abortTurn: (turnId) => {
    aborts.update((n) => n + 1);
    // Rust answers an abort with the turn's `cancelled` event.
    queueMicrotask(() => emit({ kind: 'cancelled', turnId, error: 'cancelled' }));
    return Promise.resolve(true);
  },
  applyState: (stateJson) => RyzaTalk.applyState(stateJson),
  finishTurn: (record) => RyzaTalk.finishTurn(record),
  // Voice off: the loop asks once per reply, then reveals the text by itself.
  onSpeechEvent: () => Promise.resolve(() => undefined),
  beginSpeech: () => {
    spoken.update((n) => n + 1);
    return Promise.resolve(false);
  },
  pushSpeechText: () => undefined,
  finishSpeechText: () => undefined,
  stopSpeech: () => undefined,
};
talkLoop().setBackend(scripted);

/** Counts live mic-level bindings so the test can prove they last only while listening. */
const micBindings = signal(0);
const micBindTotal = signal(0);
const fakeVoice: VoiceListener = {
  bindLevel: (_target: AnimatedValue) => {
    micBindings.update((n) => n + 1);
    micBindTotal.update((n) => n + 1);
    return Promise.resolve(() => micBindings.update((n) => n - 1));
  },
  start: () => Promise.reject(new Error('no-stt')),
  stop: () => undefined,
  onTranscript: () => Promise.resolve(() => undefined),
};

function streamReply() {
  emit({ kind: 'thinking', text: 'Considering apples' });
  emit({ kind: 'tags', emotion: 'happy', attitude: 'agree' });
  emit({ kind: 'text', text: 'Hello ' });
  emit({ kind: 'text', text: '**there**, traveler!' });
  emit({ kind: 'state', stateJson: '{"exp_delta":1}' });
  emit({ kind: 'done' });
}

function streamReply2() {
  emit({ kind: 'thinking', text: 'Second thought' });
  emit({ kind: 'tags', emotion: 'shy', attitude: 'nod' });
  emit({ kind: 'text', text: 'Second answer here.' });
  emit({ kind: 'done' });
}

/** A slow reply that streams part of its text and stays open until `probe-stream-done`. */
function streamPartial() {
  emit({ kind: 'thinking', text: 'Partial thinking' });
  emit({ kind: 'text', text: 'Partial reply' });
}

function streamDone() {
  emit({ kind: 'done' });
}

// The view sheet modal covers the probe column, so the "switch away" test
// drives the stream and closes the sheet through `host` events. The column
// also sits over the right rail, so the sheet opens through one as well.
host.on('probe-open-quest', () => setView('quest'));
host.on('probe-stream-reply', streamReply);
host.on('probe-stream-reply-2', streamReply2);
host.on('probe-close-view', closeView);
// NSH's module fakes cannot emit through a callback, so late speech failures come from here.
const speechError = { kind: 'speech_error', turnId: '', beatIndex: 0, durationMs: 0, error: 'boom' };
host.on('probe-turn-speech-error', () => reportLateFailure({ ...speechError, turnId: 'some-turn' }));
host.on('probe-entry-speech-error', () => reportLateFailure({ ...speechError, entryId: 'some-entry' }));

function Harness() {
  const micMounted = signal(false);
  const bound = signal(false);
  const bundle = signal('');
  const restored = signal(false);
  void bindCoreState()
    .then(() => bound.set(true))
    .catch((error: unknown) => toast.error(String(error)));
  void RyzaCore.saveBundleJson()
    .then((json) => bundle.set(json))
    .catch((error: unknown) => toast.error(String(error)));
  return (
    <View class="flex-1">
      <AppShell />
      <View class="absolute left-2 top-24 gap-1" style={{ pointerEvents: 'box-none' }}>
        <Text testID="probe-state" class="text-xs text-foreground">
          {`emotion:${stage.state().emotion}|attitude:${stage.state().attitude}|spoken:${spoken()}|aborts:${aborts()}|subs:${subscribers()}|turns:${dialogueTurns(session().history, talkLoop().live()).length}|live:${talkLoop().live()?.status ?? 'none'}`}
        </Text>
        <Text testID="probe-stage-mounts" class="text-xs text-foreground">
          stage-mounts:{stageMounts()}
        </Text>
        <Text testID="probe-mic" class="text-xs text-foreground">
          {`mic-bindings:${micBindings()}|mic-total:${micBindTotal()}`}
        </Text>
        <Text testID="probe-persisted" class="text-xs text-foreground">
          {`persisted:stamina=${game().stamina}|exp=${game().expTotal}|money=${game().money}|history=${session().history.length}`}
        </Text>
        <Text testID="probe-snapshot" class="text-xs text-foreground">
          {`snapshot:${bundle().length > 0 && bound() ? 'ready' : 'pending'}`}
        </Text>
        <Text testID="probe-restored" class="text-xs text-foreground">
          {`restored:${restored() ? 'true' : 'false'}`}
        </Text>
        <Button
          variant="outline"
          size="sm"
          testID="probe-restore"
          disabled={bundle().length === 0}
          onPress={() => {
            void RyzaCore.loadBundleJson(bundle())
              .then(() => restored.set(true))
              .catch((error: unknown) => toast.error(String(error)));
          }}>
          <Text class="text-xs">Restore</Text>
        </Button>
        <Button variant="outline" size="sm" testID="probe-stream-reply" onPress={streamReply}>
          <Text class="text-xs">Stream reply</Text>
        </Button>
        <Button variant="outline" size="sm" testID="probe-stream-reply-2" onPress={streamReply2}>
          <Text class="text-xs">Stream reply 2</Text>
        </Button>
        <Button variant="outline" size="sm" testID="probe-stream-partial" onPress={streamPartial}>
          <Text class="text-xs">Stream partial</Text>
        </Button>
        <Button variant="outline" size="sm" testID="probe-stream-done" onPress={streamDone}>
          <Text class="text-xs">Stream done</Text>
        </Button>
        <Button variant="outline" size="sm" testID="probe-close-view" onPress={closeView}>
          <Text class="text-xs">Close view</Text>
        </Button>
        <Button
          variant="outline"
          size="sm"
          testID="probe-stream-error"
          onPress={() => emit({ kind: 'error', error: 'HTTP 500: upstream down' })}>
          <Text class="text-xs">Stream error</Text>
        </Button>
        <Button
          variant="outline"
          size="sm"
          testID="probe-mic-mount"
          onPress={() => micMounted.update((v) => !v)}>
          <Text class="text-xs">Toggle mic</Text>
        </Button>
        <If when={micMounted()}>
          <VoiceToggle
            testID="probe-voice"
            listener={fakeVoice}
            onError={(failure) => toast.error(`voice:${failure}`)}
          />
        </If>
      </View>
    </View>
  );
}

mount(() => <Window id="main">{Harness}</Window>);
