// The single voice-replay seam for the dialogue box and the chat log.
// Interim behaviour until the speech-line plan's per-reply clips land: re-speak
// the reply text and toast when voice output is unavailable.
import { signal } from "nsh";
import { RyzaTalk } from "core";
import { t } from "../../i18n";
import { toast } from "../../state/toast";

/** Times `replayReply` ran (tests read it). */
export const replayCalls = signal(0);

/** Replays the TTS of one reply; toasts `talk.voice_unavailable` when it cannot speak. */
export async function replayReply(entry: {
  entryId: string;
  text: string;
}): Promise<void> {
  // `entryId` is unused for now — the speech-line plan will switch this call to
  // `RyzaTalk.replayEntry(entryId)` so the stored clip replays exactly.
  replayCalls.update((n) => n + 1);
  try {
    const spoken = await RyzaTalk.replayLine(entry.text, "");
    if (!spoken) toast.show(t("talk.voice_unavailable"));
  } catch (error) {
    toast.error(String(error));
  }
}
