// Route `"world"`: the 5-area overview (legacy `WorldMapView.svelte`), with the
// current area highlighted and the Quest #8 sailing lock. Choosing an open
// area drills into its fields and stages (`WorldView`).
import { signal, Text, View } from "nsh";
import { RyzaRpg, type WorldMapInfo } from "core";
import { t } from "../i18n";
import { config, game, shell } from "../state/game-loop";
import { liveQuery } from "../state/live-query";
import { toast } from "../state/toast";
import { Button, Icon } from "../ui";
import { ViewPanel, Section } from "./ViewPanel";
import { WorldView } from "./WorldView";

export const EMPTY_MAP: WorldMapInfo = {
  available: false,
  areas: [],
  currentStage: "",
  currentArea: "",
  sailed: false,
  day: 1,
  travelCost: 0,
  homeStage: "",
};

export function WorldMapView() {
  const map = liveQuery(
    () => RyzaRpg.worldMap(),
    EMPTY_MAP,
    () => [
      shell().stage,
      shell().day,
      shell().lang,
      game().sailed,
      game().metCharas.length,
      // Cheat waives the travel cost and the sailing gate (Rust `world_map`).
      config().cheat,
    ],
  );
  const selected = signal<string | null>(null);

  return (
    <If
      when={selected()}
      else={
        <ViewPanel testID="view-world" title={t("drawer.world_map")}>
          <View testID="world-current" class="flex-row items-center gap-2">
            <Icon name="map-pin" size={16} color="gold" />
            <Text class="flex-1 text-sm text-card-foreground">
              {t("worldmapview.current_location")}:{" "}
              {shell().stageName || shell().stage}
            </Text>
          </View>
          <If when={!map.value().sailed && !config().cheat}>
            <View
              testID="world-sail-lock"
              class="flex-row items-center gap-2 rounded-(--radius) bg-muted p-2"
            >
              <Icon name="ship" size={16} color="muted-foreground" />
              <Text class="flex-1 text-xs text-muted-foreground">
                {t(
                  "worldview.no_ship_no_leaving_kurken_island_finish_main_que",
                )}
              </Text>
            </View>
          </If>
          <If when={map.loaded() && !map.value().available}>
            <Text
              testID="world-unavailable"
              class="text-sm text-muted-foreground"
            >
              {t("rpg.world_unavailable")}
            </Text>
          </If>
          <Section title={t("worldmapview.select_area")}>
            <Each of={map.value().areas} key={(area) => area.id}>
              {(area) => (
                <Button
                  testID={`area-${area().id}`}
                  variant="outline"
                  selected={area().current}
                  accessibilityLabel={area().name}
                  class="w-full justify-between"
                  onPress={() => {
                    if (area().locked) {
                      toast.error(
                        t(
                          "worldview.no_ship_no_leaving_kurken_island_finish_main_que",
                        ),
                      );
                      return;
                    }
                    selected.set(area().id);
                  }}
                >
                  <View class="flex-1 flex-row items-center gap-2">
                    <Icon
                      name={area().locked ? "lock" : "map"}
                      size={16}
                      color={area().current ? "gold" : "foreground"}
                    />
                    <Text class="flex-1 text-sm text-card-foreground">
                      {area().name}
                    </Text>
                  </View>
                  <If when={area().current}>
                    <Text class="text-xs font-semibold text-gold">
                      {t("worldmapview.current")}
                    </Text>
                  </If>
                  <If when={area().locked}>
                    <Text class="text-xs text-muted-foreground">
                      {t("worldmapview.area_locked")}
                    </Text>
                  </If>
                  <Text class="text-xs text-muted-foreground">
                    {t("rpg.stages_0", { p0: area().stageCount })}
                  </Text>
                </Button>
              )}
            </Each>
          </Section>
          <SleepButton />
        </ViewPanel>
      }
    >
      {(areaId) => (
        <WorldView
          map={map.value}
          areaId={areaId()}
          onBack={() => selected.set(null)}
        />
      )}
    </If>
  );
}

/** Goes home to sleep: full stamina, the next morning. */
export function SleepButton() {
  return (
    <Button
      testID="sleep-home"
      variant="secondary"
      class="w-full"
      onPress={() => {
        void RyzaRpg.sleepHome()
          .then((result) => {
            toast.show(
              t("gamecontent.rested_safely_at_home_stamina_fully_restored"),
            );
            toast.show(t("rpg.day_0_begins", { p0: result.day }));
          })
          .catch((error: unknown) => toast.error(String(error)));
      }}
    >
      <Icon name="bed" size={16} color="secondary-foreground" />
      <Text class="text-sm font-medium">
        {t("faintoverlay.go_home_and_sleep")}
      </Text>
    </Button>
  );
}
