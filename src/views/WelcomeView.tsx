// Route `"welcome"` (legacy `WelcomeView.svelte`): the Day 0/3/5 mission
// groups with their activity progress and claims, and the milestone checklist
// with shortcuts to the screen that completes each step.
import { Text, View } from "nsh";
import { RyzaRpg, type WelcomeBoard } from "core";
import { t } from "../i18n";
import { game, welcome } from "../state/game-loop";
import {
  closeView,
  setView,
  showOverlay,
  type AppView,
} from "../state/views";
import { triggerConfetti } from "../state/fx";
import { liveQuery } from "../state/live-query";
import { toast } from "../state/toast";
import { Button, Icon } from "../ui";
import { toastRejection } from "./rpg-text";
import { Section, ViewPanel } from "./ViewPanel";

const EMPTY_BOARD: WelcomeBoard = {
  day: 0,
  groups: [],
  milestones: [],
  rewardMoney: 300,
  rewardExp: 40,
};

function activityLabel(activity: string): string {
  switch (activity) {
    case "mission_clear":
      return t("welcomeview.clear_quests");
    case "touch":
      return t("welcomeview.interact_with_ryza");
    case "talk":
      return t("welcomeview.chat_conversations");
    default:
      return t("welcomeview.claim_login_bonus");
  }
}

const MILESTONES: Record<
  string,
  { label: () => string; view: AppView | null }
> = {
  talk: { label: () => t("welcomeview.first_conversation"), view: null },
  map: { label: () => t("gamecontent.explore_the_island"), view: "world" },
  alarm: { label: () => t("welcomeview.set_an_alarm"), view: "alarm" },
  skin: { label: () => t("welcomeview.wardrobe_costumes"), view: "skin" },
  quest: { label: () => t("welcomeview.first_quest"), view: "quest" },
};

export function WelcomeView() {
  const board = liveQuery(
    () => RyzaRpg.welcomeBoard(),
    EMPTY_BOARD,
    () => [welcome(), game().welcomeActivity],
  );
  const claim = (groupId: string) => {
    void RyzaRpg.claimWelcome(groupId)
      .then((result) => {
        void RyzaRpg.playSfx("quest_clear");
        const reward = t("welcomeview.claimed_0_gold_1_exp", {
          p0: result.money,
          p1: result.exp,
        });
        toast.show(reward);
        triggerConfetti();
        showOverlay({
          kind: "questClear",
          heading: t("dailyview.claimed"),
          title: t("drawer.welcome_missions"),
          rewardSummary: reward,
        });
      })
      .catch(toastRejection);
  };

  return (
    <ViewPanel testID="view-welcome" title={t("drawer.welcome_missions")}>
      <Section title={t("welcomeview.steps")}>
        <Each of={board.value().groups} key={(group) => group.id}>
          {(group) => (
            <View
              testID={`welcome-group-${group().step}`}
              class={`gap-2 rounded-(--radius) border border-border p-3 ${group().open ? "" : "opacity-60"}`}
            >
              <View class="flex-row items-center gap-2">
                <Icon
                  name={group().open ? "gift" : "lock"}
                  size={16}
                  color={group().open ? "gold" : "muted-foreground"}
                />
                <Text
                  role="header"
                  class="flex-1 text-sm font-semibold text-card-foreground"
                >
                  {t("gamecontent.mission_step_0", { p0: group().step })}
                </Text>
                <Text class="text-xs text-gold">
                  {t("welcomeview.0_reward", {
                    p0: t("welcomeview.300_gold_40_exp"),
                  })}
                </Text>
              </View>
              <If
                when={group().open}
                else={
                  <Text class="text-xs text-muted-foreground">
                    {t(
                      "welcomeview.unlocks_on_day_0_of_your_journey_keep_visiting_r",
                      { p0: group().day },
                    )}
                  </Text>
                }
              >
                <Each of={group().missions} key={(mission) => mission.id}>
                  {(mission) => (
                    <View class="flex-row items-center gap-2">
                      <Icon
                        name={
                          mission().progress >= mission().need
                            ? "circle-check"
                            : "clock"
                        }
                        size={14}
                        color={
                          mission().progress >= mission().need
                            ? "leaf"
                            : "muted-foreground"
                        }
                      />
                      <Text class="flex-1 text-xs text-card-foreground">
                        {activityLabel(mission().activity)}
                      </Text>
                      <Text class="text-xs text-muted-foreground">{`${mission().progress}/${mission().need}`}</Text>
                    </View>
                  )}
                </Each>
              </If>
              <Button
                testID={`claim-welcome-${group().step}`}
                size="sm"
                variant={group().claimed ? "ghost" : "default"}
                disabled={!group().open || !group().done || group().claimed}
                onPress={() => claim(group().id)}
              >
                <Text class="text-xs">
                  {group().claimed
                    ? t("welcomeview.done")
                    : group().done
                      ? t("welcomeview.claim_reward")
                      : t("welcomeview.in_progress")}
                </Text>
              </Button>
            </View>
          )}
        </Each>
      </Section>
      <Section title={t("welcomeview.milestones")}>
        <Each of={board.value().milestones} key={(milestone) => milestone.id}>
          {(milestone) => (
            <View
              testID={`milestone-${milestone().id}`}
              class="flex-row items-center gap-2"
            >
              <Icon
                name={milestone().done ? "circle-check" : "clock"}
                size={16}
                color={milestone().done ? "leaf" : "muted-foreground"}
              />
              <Text class="flex-1 text-sm text-card-foreground">
                {MILESTONES[milestone().id]?.label() ?? milestone().id}
              </Text>
              <If when={!milestone().done}>
                <Button
                  testID={`milestone-go-${milestone().id}`}
                  size="sm"
                  variant="outline"
                  onPress={() => {
                    const target = MILESTONES[milestone().id]?.view ?? null;
                    if (target) setView(target);
                    else closeView();
                  }}
                >
                  <Text class="text-xs">{t("welcomeview.go")}</Text>
                </Button>
              </If>
            </View>
          )}
        </Each>
      </Section>
    </ViewPanel>
  );
}
