// The single voice-replay seam for the dialogue box and the chat log.
import { signal } from 'nsh';
import { RyzaTalk } from 'core';
import { t } from '../../i18n';
import { toast } from '../../state/toast';

/** Times `replayReply` ran (tests read it). */
export const replayCalls = signal(0);

/** Replays the recorded clips of one reply (or re-speaks it); toasts `talk.voice_unavailable` when it cannot speak. */
export async function replayReply(entryId: string): Promise<void> {
  replayCalls.update((n) => n + 1);
  try {
    const spoken = await RyzaTalk.replayEntry(entryId);
    if (!spoken) toast.show(t('talk.voice_unavailable'));
  } catch (error) {
    toast.error(String(error));
  }
}
