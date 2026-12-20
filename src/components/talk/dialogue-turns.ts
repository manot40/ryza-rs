// Pure pairing of the active session's history (plus the in-flight live turn)
// into the dialogue box's turns, and the window of turn dots shown for them.
// Each turn is one assistant reply and the user prompt it answered; prompts
// without a reply are skipped.
import type { LiveTurn } from "../../loop/talk-loop";

/** One reply turn shown in the dialogue box (oldest → newest in `dialogueTurns`). */
export interface DialogueTurn {
  /** Stable key: the assistant entry id, or the live turn id while in flight. */
  key: string;
  /** The player's prompt this reply answered ("" if none). */
  prompt: string;
  /** The reply text ("" for a live turn, whose text comes from the typewriter). */
  replyText: string;
  /** The assistant history id once recorded, else "" while the live turn is unrecorded. */
  replyEntryId: string;
  /** This turn is the live in-flight turn (its text reads the typewriter). */
  live: boolean;
}

/** At most this many turn dots show; Back/Next still page through every turn. */
export const MAX_TURN_DOTS = 5;

/**
 * Pairs history replies with their prompts and appends the live turn, every
 * turn of the session (oldest → newest). Entries the live turn has already
 * recorded are hidden so the live turn and history never duplicate.
 */
export function dialogueTurns(
  history: readonly { id: string; role: string; text: string }[],
  live: LiveTurn | null,
): DialogueTurn[] {
  const hidden = new Set<string>();
  if (live?.recorded) {
    if (live.recorded.userId) hidden.add(live.recorded.userId);
    if (live.recorded.replyId) hidden.add(live.recorded.replyId);
  }
  const turns: DialogueTurn[] = [];
  let pendingPrompt: string | null = null;
  for (const entry of history) {
    if (hidden.has(entry.id)) continue;
    if (entry.role === "user") {
      pendingPrompt = entry.text;
    } else {
      turns.push({
        key: entry.id,
        prompt: pendingPrompt ?? "",
        replyText: entry.text,
        replyEntryId: entry.id,
        live: false,
      });
      pendingPrompt = null;
    }
  }
  if (live) {
    turns.push({
      key: live.id,
      prompt: live.userText,
      replyText: "",
      replyEntryId: live.recorded?.replyId ?? "",
      live: true,
    });
  }
  return turns;
}

/**
 * The first turn index of the dot window (`[start, start + MAX_TURN_DOTS)`
 * clipped to `total`): the shown turn sits as far right as it can while the
 * window stays full, so the newest turn is the last dot and paging back
 * slides the window once the shown turn passes its middle.
 */
export function dotWindowStart(index: number, total: number): number {
  const half = Math.floor(MAX_TURN_DOTS / 2);
  return Math.max(0, Math.min(index - half, total - MAX_TURN_DOTS));
}
