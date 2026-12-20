// Reward-tag badges for the dialogue box.
import { t } from "../../i18n";
import type { IconName } from "../../ui";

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
