// Localized text for `RyzaRpg`/`RyzaJournal` results shared by several views:
// rejection codes, daily rewards, quest celebrations.
import type { DailyDayInfo, QuestClaim } from "core";
import { RyzaRpg } from "core";
import { t } from "../i18n";
import { showOverlay } from "../state/views";
import { triggerConfetti } from "../state/fx";
import { errorCode } from "../state/live-query";
import { toast } from "../state/toast";

/** The toast text for a rejected op. */
export function rejectionText(error: unknown): string {
  const code = errorCode(error);
  switch (code) {
    case "locked":
      return t("worldview.no_ship_no_leaving_kurken_island_finish_main_que");
    case "no-stamina":
      return t("gamecontent.not_enough_stamina");
    case "no-money":
      return t("gamecontent.sailing_costs_money_let_s_earn_some_at_the_shop");
    case "same-stage":
      return t("rpg.already_here");
    case "not-ready":
      return t("rpg.not_ready");
    case "no-quest":
      return t("gamecontent.no_active_quest_right_now_let_s_ask_for_a_new_ob");
    case "already-claimed":
      return t("rpg.already_claimed");
    case "group-locked":
      return t("welcomeview.step_locked");
    case "nsfw-disabled":
      return t("rpg.nsfw_disabled");
    default:
      return t("rpg.action_failed", { p0: code });
  }
}

/** Shows a rejected op as an error toast. */
export function toastRejection(error: unknown): void {
  toast.error(rejectionText(error));
}

/** One login-calendar reward as text. */
export function dailyRewardText(day: DailyDayInfo): string {
  const amount = day.amount ?? 0;
  switch (day.kind) {
    case "stamina":
      return t("gamecontent.full_stamina_recovery");
    case "money":
      return t("gamecontent.0_gold", { p0: amount });
    case "exp":
      return t("rpg.exp_0", { p0: amount });
    case "big":
      return t("gamecontent.0_gold_exp_1_full_heal", {
        p0: amount,
        p1: day.exp ?? 0,
      });
    case "chest":
      return t("gamecontent.treasure_chest_0_gold_1", {
        p0: amount,
        p1: day.itemName,
      });
    default:
      return t("rpg.item_0_1", { p0: day.itemName, p1: day.itemCount });
  }
}

/** Celebrates a quest claim: sound, Ryza's "well done", the clear overlay, and a toast. */
export function celebrateQuest(claim: QuestClaim): void {
  void RyzaRpg.playSfx("quest_clear");
  void RyzaRpg.playWellDone();
  triggerConfetti();
  showOverlay({
    kind: "questClear",
    title: claim.title,
    praise: t("questclearoverlay.incredible_job_another_adventure_well_spent"),
    rewardSummary: `${t("questview.0_exp", { p0: claim.exp })} · ${t("questview.0_g", { p0: claim.money })}`,
  });
  toast.show(
    t("gamecontent.cleared_0_1_exp_2_g", {
      p0: claim.title,
      p1: claim.exp,
      p2: claim.money,
    }),
  );
  if (claim.sailed)
    toast.show(t("gamecontent.you_sailed_the_world_map_is_open"));
}
