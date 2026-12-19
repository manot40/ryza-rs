// Route `"daily"` (legacy `DailyView.svelte`): the 7-day login calendar with
// the streak, claimed / today / upcoming cells, and today's claim.
import { Text, View } from "nsh";
import { RyzaRpg, type DailyBoard } from "core";
import { t } from "../i18n";
import { daily } from "../state/game-loop";
import { showOverlay } from "../state/views";
import { triggerConfetti } from "../state/fx";
import { liveQuery } from "../state/live-query";
import { toast } from "../state/toast";
import { Button, Icon } from "../ui";
import { dailyRewardText, toastRejection } from "./rpg-text";
import { ViewPanel } from "./ViewPanel";

const EMPTY_BOARD: DailyBoard = { days: [], streak: 0, available: false };

/** Minutes the device's local time is behind UTC (JS `getTimezoneOffset`). */
const tzOffset = () => new Date().getTimezoneOffset();

export function DailyView() {
  const board = liveQuery(
    () => RyzaRpg.dailyBoard(tzOffset()),
    EMPTY_BOARD,
    () => daily(),
  );
  const claim = () => {
    void RyzaRpg.claimDaily(tzOffset())
      .then((result) => {
        void RyzaRpg.playSfx("quest_clear");
        const cell = board.value().days[result.day - 1];
        const reward = cell ? dailyRewardText(cell) : "";
        toast.show(t("rpg.daily_claimed_0_1", { p0: result.day, p1: reward }));
        triggerConfetti();
        showOverlay({
          kind: "questClear",
          heading: t("dailyview.claimed"),
          title: t("dailyview.day_0", { p0: result.day }),
          rewardSummary: reward,
        });
      })
      .catch(toastRejection);
  };

  return (
    <ViewPanel testID="view-daily" title={t("drawer.daily_login")}>
      <View class="flex-row items-center gap-2">
        <Icon name="calendar-check" size={16} color="gold" />
        <Text testID="daily-streak" class="flex-1 text-sm text-card-foreground">
          {t("rpg.streak_0", { p0: board.value().streak })}
        </Text>
      </View>
      <View testID="daily-grid" class="flex-row flex-wrap gap-2">
        <Each of={board.value().days} key={(day) => `${day.day}`}>
          {(day) => (
            <View
              testID={`daily-day-${day().day}`}
              class={`w-[30%] grow gap-1 rounded-(--radius) border p-2 ${
                day().today ? "border-ring bg-muted" : "border-border"
              } ${day().claimed && !day().today ? "opacity-60" : ""}`}
            >
              <Text class="text-xs font-semibold text-gold">
                {t("dailyview.day_0", { p0: day().day })}
              </Text>
              <Text class="text-xs text-card-foreground">
                {dailyRewardText(day())}
              </Text>
              <If when={day().claimed}>
                <View class="flex-row items-center gap-1">
                  <Icon name="check" size={12} color="leaf" />
                  <Text class="text-xs text-leaf">
                    {t("dailyview.claimed")}
                  </Text>
                </View>
              </If>
              <If when={day().today && board.value().available}>
                <Text class="text-xs font-semibold text-primary">
                  {t("dailyview.ready")}
                </Text>
              </If>
            </View>
          )}
        </Each>
      </View>
      <Button
        testID="claim-daily"
        variant="default"
        class="w-full"
        disabled={!board.value().available}
        onPress={claim}
      >
        <Icon name="gift" size={16} color="primary-foreground" />
        <Text class="text-sm font-medium">
          {board.value().available
            ? t("dailyview.claim_today_s_reward")
            : t("dailyview.already_claimed_today")}
        </Text>
      </Button>
    </ViewPanel>
  );
}
