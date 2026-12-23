// The voice control of one recorded reply, shared by the dialogue box and the
// chat log so both always show the same state.
import { signal, View } from 'nsh';
import { RyzaTalk, type JsSpeechEvent } from 'core';
import { t } from '../../i18n';
import { toast } from '../../state/toast';
import { Button, Icon, type ButtonSize, type IconColor } from '../../ui';

/** The history id of the reply being spoken, until it plays or fails (`''`: none). */
const speaking = signal('');

/** Toasts when a later part of a replay fails, after its call already resolved. Live turns report through the loop. */
export function reportLateFailure(event: JsSpeechEvent): void {
  if (event.kind === 'speech_error' && event.entryId) toast.error(t('talk.voice_failed'), event.error);
}

let listening = false;

/** Subscribes {@link reportLateFailure} once, on first use. */
function listenForLateFailures(): void {
  if (listening) return;
  listening = true;
  void RyzaTalk.onSpeechEvent(reportLateFailure).catch(() => {
    listening = false;
  });
}

/** Replays the recorded voice, or translates and synthesizes the reply again; toasts when it cannot speak. */
async function speak(entryId: string, hasVoice: boolean): Promise<void> {
  speaking.set(entryId);
  listenForLateFailures();
  try {
    const spoken = await (hasVoice ? RyzaTalk.replayEntry(entryId) : RyzaTalk.regenerateEntry(entryId));
    if (!spoken) toast.show(t('talk.voice_unavailable'));
  } catch (error) {
    toast.error(t('talk.voice_failed'), error);
  }
  // Speaking another reply cancels this one: its busy state is not ours to clear.
  if (speaking() === entryId) speaking.set('');
}

export interface VoiceButtonProps {
  testID: string;
  entryId: string;
  /** The reply's voice is on disk: replay it. Without one (never made, failed, deleted) offer to regenerate. */
  hasVoice: boolean;
  size: ButtonSize;
  class?: string;
  iconSize: number;
  color: IconColor;
}

/** Replays a reply's voice, or regenerates a missing one with a spinner until it plays. */
export function VoiceButton(props: VoiceButtonProps) {
  // A voice on disk plays at once; only making one takes time.
  const busy = () => speaking() === props.entryId && !props.hasVoice;
  return (
    <Button
      testID={props.testID}
      size={props.size}
      variant="ghost"
      class={props.class}
      disabled={busy()}
      accessibilityLabel={t(props.hasVoice ? 'talkview.replay_voice' : 'talk.regenerate_voice')}
      onPress={() => void speak(props.entryId, props.hasVoice)}>
      <View class={busy() ? 'animate-spin motion-reduce:animate-none' : ''}>
        <Icon
          name={props.hasVoice ? 'play' : busy() ? 'rotate-cw' : 'file-music'}
          size={props.iconSize}
          color={props.color}
        />
      </View>
    </Button>
  );
}
