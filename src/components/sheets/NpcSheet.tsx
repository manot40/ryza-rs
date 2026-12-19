// Guests (legacy `NpcSheet.svelte`): who is at a stage today. Opened from the
// world view's guest badges for that stage (with the tapped guest highlighted),
// or from elsewhere for the current stage. Guest placement is Rust's
// deterministic `(npc, day)` roll, so this is a live query of the world map.
import { Text, View } from "nsh";
import { RyzaRpg, type StageInfo } from "core";
import { t } from "../../i18n";
import { activeNpc, closeView } from "../../state/views";
import { game, shell } from "../../state/game-loop";
import { liveQuery } from "../../state/live-query";
import { toast } from "../../state/toast";
import { Button, Icon } from "../../ui";
import { EMPTY_MAP } from "../../views/WorldMapView";

function findStage(
  areas: readonly { fields: readonly { stages: readonly StageInfo[] }[] }[],
  id: string,
): StageInfo | undefined {
  for (const area of areas) {
    for (const field of area.fields) {
      const stage = field.stages.find((candidate) => candidate.id === id);
      if (stage) return stage;
    }
  }
  return undefined;
}

export function NpcSheet(props: { onClose: () => void }) {
  const map = liveQuery(
    () => RyzaRpg.worldMap(),
    EMPTY_MAP,
    () => [game().stage, game().metCharas, shell().lang, shell().day],
  );
  const stageId = () => activeNpc()?.stageId ?? game().stage;
  const stage = () => findStage(map.value().areas, stageId());
  const guests = () => stage()?.guests ?? [];
  const here = () => stageId() === game().stage;

  return (
    <View testID="sheet-npc" class="gap-3">
      <View class="flex-row items-center gap-2">
        <Icon name="map-pin" size={14} color="gold" />
        <Text
          testID="npc-stage"
          class="flex-1 text-sm font-medium text-card-foreground"
        >
          {t("npcsheet.guests_in_0", {
            p0: stage()?.name ?? shell().stageName ?? "",
          })}
        </Text>
      </View>
      <If
        when={guests().length > 0}
        else={
          <Text
            testID="npc-empty"
            class="py-6 text-center text-sm text-muted-foreground"
          >
            {t("npcsheet.no_guests_around_here_right_now")}
          </Text>
        }
      >
        <View class="gap-1.5">
          <Each of={guests()} key={(guest) => guest.id}>
            {(guest) => (
              <View
                testID={`npc-${guest().id}`}
                class={`gap-1 rounded-(--radius) border p-2.5 ${
                  activeNpc()?.npcId === guest().id
                    ? "border-ring bg-muted"
                    : "border-border"
                }`}
              >
                <View class="flex-row items-center gap-2">
                  <Icon
                    name="users"
                    size={16}
                    color={guest().met ? "leaf" : "muted-foreground"}
                  />
                  <Text class="flex-1 text-sm font-semibold text-card-foreground">
                    {guest().name}
                  </Text>
                  <Text
                    class={`text-xs ${guest().met ? "text-leaf" : "text-muted-foreground"}`}
                  >
                    {guest().met ? t("sheet.met") : t("npcsheet.unmet")}
                  </Text>
                </View>
                <If when={guest().note}>
                  <Text class="text-xs text-muted-foreground">
                    {guest().note}
                  </Text>
                </If>
                <If when={here()}>
                  <Button
                    testID={`npc-talk-${guest().id}`}
                    size="sm"
                    variant="outline"
                    class="self-start"
                    onPress={() => {
                      toast.show(
                        guest().note
                          ? `${guest().name}: ${guest().note}`
                          : guest().name,
                      );
                      props.onClose();
                      closeView();
                    }}
                  >
                    <Text class="text-xs">{t("drawer.talk")}</Text>
                  </Button>
                </If>
              </View>
            )}
          </Each>
        </View>
      </If>
    </View>
  );
}
