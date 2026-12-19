// Chat rows and reward-tag badges shared by the dialogue box and the chat log.
import { t } from "../../i18n";
import type { LiveTurn } from "../../loop/talk-loop";
import type { IconName } from "../../ui";

/** One chat bubble. Rows are recycled by `List`: everything a row shows comes from here or from data keyed by `id`. */
export interface ChatRow {
  id: string;
  kind: "user" | "reply" | "live-user" | "live-reply";
  text: string;
  /** History entry id (persisted rows). */
  entryId: string;
  favorite: boolean;
}

/** History rows (minus those the live turn still renders) then the live turn, newest first for the inverted list. */
export function chatRows(
  history: readonly {
    id: string;
    role: string;
    text: string;
    favorite: boolean;
  }[],
  live: LiveTurn | null,
): ChatRow[] {
  const hidden = new Set<string>();
  if (live?.recorded) {
    if (live.recorded.userId) hidden.add(live.recorded.userId);
    if (live.recorded.replyId) hidden.add(live.recorded.replyId);
  }
  const rows: ChatRow[] = [];
  for (const entry of history) {
    if (hidden.has(entry.id)) continue;
    rows.push({
      id: entry.id,
      kind: entry.role === "user" ? "user" : "reply",
      text: entry.text,
      entryId: entry.id,
      favorite: entry.favorite,
    });
  }
  if (live) {
    rows.push({
      id: `${live.id}:user`,
      kind: "live-user",
      text: live.userText,
      entryId: "",
      favorite: false,
    });
    rows.push({
      id: `${live.id}:reply`,
      kind: "live-reply",
      text: "",
      entryId: live.recorded?.replyId ?? "",
      favorite: false,
    });
  }
  return rows.reverse();
}

/** Short label + icon of an applied `<state>` tag (`exp+5`, `money-10`, `inventory_added:uni`, `quest`, ...). */
export function rewardBadge(
  tag: string,
): { icon: IconName; label: string } | null {
  const amount = /^(exp|money|stamina)([+-]\d+|=\d+)$/.exec(tag);
  if (amount) {
    const [, kind, raw = ""] = amount;
    const n = raw.startsWith("=") ? `= ${raw.slice(1)}` : raw;
    if (kind === "exp")
      return { icon: "sparkles", label: t("talk.reward_exp", { n }) };
    if (kind === "money")
      return { icon: "coins", label: t("talk.reward_gold", { n }) };
    return { icon: "zap", label: t("talk.reward_stamina", { n }) };
  }
  const item = /^(?:ryza_)?inventory_add(?:ed)?:(.+)$/.exec(tag);
  if (item)
    return {
      icon: "package",
      label: t("talk.reward_item", { item: item[1] ?? "" }),
    };
  if (tag === "quest") return { icon: "trophy", label: t("talk.reward_quest") };
  return null;
}
