// The fields and stages of one area (legacy `WorldView.svelte` list mode):
// today's guests per stage (deterministic `(npc, day)` placement from Rust),
// the stamina a trip costs, travel, and sleeping at home.
import { Text, View, type Accessor } from "nsh";
import {
  RyzaRpg,
  type GuestInfo,
  type StageInfo,
  type WorldMapInfo,
} from "core";
import { t } from "../i18n";
import { closeView, openNpcSheet, showOverlay } from "../state/views";
import { errorCode } from "../state/live-query";
import { toast } from "../state/toast";
import { Button, Icon } from "../ui";
import { toastRejection } from "./rpg-text";
import { Section, ViewPanel } from "./ViewPanel";
import { SleepButton } from "./WorldMapView";

export interface WorldViewProps {
  map: Accessor<WorldMapInfo>;
  areaId: string;
  onBack: () => void;
}

function travel(stage: StageInfo): void {
  void RyzaRpg.travelToStage(stage.id)
    .then((result) => {
      toast.show(t("gamecontent.travel_0", { p0: result.stageName }));
      if (result.met.length > 0)
        toast.show(t("rpg.met_0", { p0: result.met.join(", ") }));
      if (result.questReady) toast.show(t("rpg.quest_goal_reached"));
      closeView();
    })
    .catch((error: unknown) => {
      toastRejection(error);
      if (errorCode(error) === "no-stamina") showOverlay({ kind: "faint" });
    });
}

function GuestBadge(props: { guest: GuestInfo; stageId: string }) {
  return (
    <Button
      testID={`guest-${props.guest.id}`}
      size="sm"
      variant="outline"
      accessibilityLabel={props.guest.name}
      onPress={() => openNpcSheet(props.stageId, props.guest.id)}
    >
      <Icon
        name="users"
        size={12}
        color={props.guest.met ? "leaf" : "muted-foreground"}
      />
      <Text class="text-xs text-card-foreground">{props.guest.name}</Text>
    </Button>
  );
}

export function WorldView(props: WorldViewProps) {
  const area = () =>
    props.map().areas.find((candidate) => candidate.id === props.areaId);
  const cost = () => props.map().travelCost;

  return (
    <ViewPanel
      testID="view-world"
      title={area()?.name ?? t("drawer.world_map")}
      actions={
        <Button
          testID="world-back"
          size="icon"
          variant="ghost"
          accessibilityLabel={t("shell.back")}
          onPress={props.onBack}
        >
          <Icon name="arrow-left" size={18} />
        </Button>
      }
    >
      <View testID="world-area" class="flex-row items-center gap-2">
        <Icon name="zap" size={14} color="gold" />
        <Text class="flex-1 text-xs text-muted-foreground">
          {t("rpg.travel_cost_0", { p0: cost() })}
        </Text>
      </View>
      <Each of={area()?.fields ?? []} key={(field) => field.id}>
        {(field) => (
          <Section title={field().name}>
            <Each of={field().stages} key={(stage) => stage.id}>
              {(stage) => (
                <View
                  testID={`stage-${stage().id}`}
                  class={`gap-1.5 rounded-(--radius) border p-2 ${stage().current ? "border-ring bg-muted" : "border-border"}`}
                >
                  <View class="flex-row items-center gap-2">
                    <Icon
                      name={stage().current ? "map-pin" : "map"}
                      size={14}
                      color={stage().current ? "gold" : "muted-foreground"}
                    />
                    <Text class="flex-1 text-sm text-card-foreground">
                      {stage().name}
                    </Text>
                    <If
                      when={!stage().current}
                      else={
                        <Text class="text-xs font-semibold text-gold">
                          {t("worldview.here")}
                        </Text>
                      }
                    >
                      <Button
                        testID={`travel-${stage().id}`}
                        size="sm"
                        variant="default"
                        onPress={() => travel(stage())}
                      >
                        <Text class="text-xs">{t("worldview.travel")}</Text>
                      </Button>
                    </If>
                  </View>
                  <If when={stage().guests.length > 0}>
                    <View class="flex-row flex-wrap gap-1">
                      <Each of={stage().guests} key={(guest) => guest.id}>
                        {(guest) => (
                          <GuestBadge guest={guest()} stageId={stage().id} />
                        )}
                      </Each>
                    </View>
                  </If>
                </View>
              )}
            </Each>
          </Section>
        )}
      </Each>
      <SleepButton />
    </ViewPanel>
  );
}
