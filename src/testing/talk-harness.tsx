// Test-only entry for `talk-loop.test.tsx`: the real `AppShell` (so the talk
// view renders inside the shell with the avatar stage mounted once), with the
// shared `TalkLoop` switched to a scripted backend. Stream events are fed by
// probe buttons instead of a live LLM; `applyState`/`finishTurn` stay real so
// the Rust signals (session history, game) update as in the app.
import { mount, signal, Text, View, type AnimatedValue } from "nsh";
import { Window } from "nsh/desktop";
import { RyzaCore, RyzaTalk, type JsStreamEvent } from "core";
import { AppShell } from "../components/shell/AppShell";
import { VoiceToggle, type VoiceListener } from "../components/fx/VoiceToggle";
import { talkLoop, type TalkBackend } from "../loop/talk-loop";
import { bindCoreState, game, session } from "../state/game-loop";
import { stage, stageMounts } from "../state/stage-handle";
import { toast } from "../state/toast";
import { Button } from "../ui";

const listeners = new Set<(event: JsStreamEvent) => void>();
const subscribers = signal(0);
const spoken = signal(0);
const aborts = signal(0);
let activeTurn = "";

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
    queueMicrotask(() =>
      emit({ kind: "cancelled", turnId, error: "cancelled" }),
    );
    return Promise.resolve(true);
  },
  applyState: (stateJson) => RyzaTalk.applyState(stateJson),
  finishTurn: (record) => RyzaTalk.finishTurn(record),
  speakSentence: () => {
    spoken.update((n) => n + 1);
    return Promise.resolve(true);
  },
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
  start: () => Promise.reject(new Error("no-stt")),
  stop: () => undefined,
  onTranscript: () => Promise.resolve(() => undefined),
};

function streamReply() {
  emit({ kind: "thinking", text: "Considering apples" });
  emit({ kind: "tags", emotion: "happy", attitude: "agree" });
  emit({ kind: "text", text: "Hello " });
  emit({ kind: "text", text: "**there**, traveler!" });
  emit({
    kind: "sentence",
    text: "Hello there, traveler!",
    sentenceIndex: 0,
    emotion: "happy",
  });
  emit({ kind: "state", stateJson: '{"exp_delta":1}' });
  emit({ kind: "done" });
}

function Harness() {
  const micMounted = signal(false);
  const bound = signal(false);
  const bundle = signal("");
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
      <View
        class="absolute left-2 top-24 gap-1"
        style={{ pointerEvents: "box-none" }}
      >
        <Text testID="probe-state" class="text-xs text-foreground">
          {`emotion:${stage.state().emotion}|attitude:${stage.state().attitude}|spoken:${spoken()}|aborts:${aborts()}|subs:${subscribers()}`}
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
          {`snapshot:${bundle().length > 0 && bound() ? "ready" : "pending"}`}
        </Text>
        <Text testID="probe-restored" class="text-xs text-foreground">
          {`restored:${restored() ? "true" : "false"}`}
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
          }}
        >
          <Text class="text-xs">Restore</Text>
        </Button>
        <Button
          variant="outline"
          size="sm"
          testID="probe-stream-reply"
          onPress={streamReply}
        >
          <Text class="text-xs">Stream reply</Text>
        </Button>
        <Button
          variant="outline"
          size="sm"
          testID="probe-stream-error"
          onPress={() =>
            emit({ kind: "error", error: "HTTP 500: upstream down" })
          }
        >
          <Text class="text-xs">Stream error</Text>
        </Button>
        <Button
          variant="outline"
          size="sm"
          testID="probe-mic-mount"
          onPress={() => micMounted.update((v) => !v)}
        >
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
