// Pure pairing of persisted history (plus the in-flight live turn) into the
// dialogue box's last-N turns. Each turn is one assistant reply and the user
// prompt it answered; prompts without a reply are skipped.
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

/**
 * Pairs history replies with their prompts and appends the live turn, keeping
 * the last `limit` turns (oldest → newest). Entries the live turn has already
 * recorded are hidden so the live turn and history never duplicate.
 */
export function dialogueTurns(
  history: readonly { id: string; role: string; text: string }[],
  live: LiveTurn | null,
  limit = 5,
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
  return turns.slice(-limit);
}
