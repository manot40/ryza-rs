// The voice seam of recorded replies: exact replay (the chat log) and
// regeneration (the dialogue box).
import { signal } from 'nsh';
import { RyzaTalk } from 'core';
import { t } from '../../i18n';
import { toast } from '../../state/toast';

/** The history id of the reply whose voice is being regenerated, until it plays or fails (`''`: none). */
export const regenerating = signal('');

async function speak(run: () => Promise<boolean>): Promise<void> {
  try {
    if (!(await run())) toast.show(t('talk.voice_unavailable'));
  } catch (error) {
    toast.error(t('talk.voice_failed'), error);
  }
}

/** Replays the recorded clips of one reply (or re-speaks it when they are gone); toasts when it cannot speak. */
export function replayReply(entryId: string): Promise<void> {
  return speak(() => RyzaTalk.replayEntry(entryId));
}

/** Translates and synthesizes one reply again, then plays and records it; toasts when it cannot speak. */
export async function regenerateReply(entryId: string): Promise<void> {
  regenerating.set(entryId);
  await speak(() => RyzaTalk.regenerateEntry(entryId));
  // Regenerating another reply cancels this one: its busy state is not ours to clear.
  if (regenerating() === entryId) regenerating.set('');
}
