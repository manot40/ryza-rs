// Voice-input toggle with a live speaking ring. Replaces the legacy canvas
// `legacy/src/lib/fx/voice-toggle.svelte` (a requestAnimationFrame loop): here
// the ring's scale and opacity follow an `AnimatedValue` that Rust drives at
// 60 Hz from the mic RMS (`RyzaAudio.bindMicLevel`), on the UI thread, with no
// JS turn per frame.
import { cleanup, createAnimatedValue, signal, View, type AnimatedValue } from "nsh";
import { RyzaAudio } from "core";
import { t } from "../../i18n";
import { Button, Icon } from "../../ui";

/** The microphone operations the toggle uses (Rust in the app, a fake in tests). */
export interface VoiceListener {
  /** Binds `target` to the mic level; resolves with the unbind function. */
  bindLevel(target: AnimatedValue): Promise<() => void>;
  /** Opens the mic; rejects with `no-stt`, `mic-denied` or `mic-unavailable: ...`. */
  start(): Promise<void>;
  stop(): void;
  /** Subscribes to transcripts; resolves with the unsubscribe function. */
  onTranscript(cb: (text: string) => void): Promise<() => void>;
}

export const rustVoiceListener: VoiceListener = {
  bindLevel: (target) => RyzaAudio.bindMicLevel(target),
  start: () => RyzaAudio.startListening(),
  stop: () => RyzaAudio.stopListening(),
  onTranscript: (cb) => RyzaAudio.onTranscript(cb),
};

/** Why listening failed, from Rust's rejection. */
export type VoiceFailure = "no-stt" | "mic-denied" | "mic-unavailable";

function voiceFailure(message: string): VoiceFailure {
  if (message.includes("no-stt")) return "no-stt";
  if (message.includes("mic-denied")) return "mic-denied";
  return "mic-unavailable";
}

/** Holds a promised disposer for the calling component's lifetime. */
function holdUntilUnmount(pending: Promise<() => void>): void {
  let dispose: (() => void) | undefined;
  let gone = false;
  void pending
    .then((stop) => {
      if (gone) stop();
      else dispose = stop;
    })
    .catch(() => undefined);
  cleanup(() => {
    gone = true;
    dispose?.();
  });
}

export interface VoiceToggleProps {
  listener?: VoiceListener;
  /** A finished utterance's transcript. */
  onTranscript?: (text: string) => void;
  /** Listening could not start. */
  onError?: (failure: VoiceFailure) => void;
  disabled?: boolean;
  testID?: string;
}

/** A mic button whose ring breathes with the live input level while listening. */
export function VoiceToggle(props: VoiceToggleProps) {
  const listener = props.listener ?? rustVoiceListener;
  const level = createAnimatedValue(0);
  const ringOpacity = level.interpolate({ inputRange: [0, 1], outputRange: [0.2, 0.7] });
  const ringScale = level.interpolate({ inputRange: [0, 1], outputRange: [1, 1.5] });
  const listening = signal(false);
  holdUntilUnmount(listener.bindLevel(level));
  holdUntilUnmount(listener.onTranscript((text) => props.onTranscript?.(text)));
  let disposed = false;
  cleanup(() => {
    disposed = true;
    listener.stop();
  });

  const toggle = () => {
    if (listening()) {
      listener.stop();
      listening.set(false);
      return;
    }
    listening.set(true);
    listener
      .start()
      .then(() => {
        if (disposed) listener.stop();
      })
      .catch((error: unknown) => {
        if (disposed) return;
        listening.set(false);
        props.onError?.(voiceFailure(String(error)));
      });
  };

  return (
    <View class="size-11 items-center justify-center">
      <View class="absolute inset-0 items-center justify-center" style={{ pointerEvents: "none" }}>
        <View
          class="size-9 rounded-full bg-primary"
          style={{ opacity: listening() ? ringOpacity : 0, scale: ringScale }}
        />
      </View>
      <Button
        testID={props.testID}
        size="icon"
        variant={listening() ? "outline" : "ghost"}
        selected={listening()}
        disabled={props.disabled}
        accessibilityLabel={listening() ? t("talk.stop_listening") : t("talk.start_listening")}
        onPress={toggle}
      >
        <Icon name={listening() ? "mic" : "mic-off"} size={20} color={listening() ? "secondary" : "foreground"} />
      </Button>
    </View>
  );
}
