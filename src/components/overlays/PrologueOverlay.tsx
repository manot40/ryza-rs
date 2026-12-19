// The prologue (legacy `PrologueOverlay.svelte`, modernized): a few narrated
// lines stepped with Next, skippable. It hands over to onboarding on a first
// run and simply closes for a returning player.
import { signal, Text, View } from "nsh";
import { t } from "../../i18n";
import { config } from "../../state/game-loop";
import { closeOverlay, showOverlay } from "../../state/views";
import { Button, Icon } from "../../ui";
import { OverlayFrame } from "./OverlayFrame";

const LINES = [
  () => t("overlay.prologue_1"),
  () => t("overlay.prologue_2"),
  () => t("overlay.prologue_3"),
  () => t("overlay.prologue_4"),
] as const;

export function PrologueOverlay() {
  const index = signal(0);
  const last = () => index() >= LINES.length - 1;
  const finish = () => {
    if (config().onboardingDone) closeOverlay();
    else showOverlay({ kind: "onboarding" });
  };
  return (
    <OverlayFrame
      testID="overlay-prologue"
      accessibilityLabel={t(
        "prologueoverlay.a_summer_journey_begins_on_the_peaceful_island_o",
      )}
    >
      <Icon name="book-open" size={28} color="gold" />
      <Text
        testID="prologue-line"
        class="min-h-24 text-center text-base text-card-foreground"
      >
        {LINES[index()]?.() ?? ""}
      </Text>
      <Text testID="prologue-progress" class="text-xs text-muted-foreground">
        {t("overlay.prologue_progress", { p0: index() + 1, p1: LINES.length })}
      </Text>
      <View class="w-full flex-row gap-2">
        <Button
          testID="prologue-skip"
          variant="outline"
          class="flex-1"
          onPress={finish}
        >
          <Text class="text-sm font-medium">{t("onboardingoverlay.skip")}</Text>
        </Button>
        <Button
          testID="prologue-next"
          variant="default"
          class="flex-1"
          onPress={() => {
            if (last()) finish();
            else index.update((value) => value + 1);
          }}
        >
          <Text class="text-sm font-medium">
            {last()
              ? t("onboardingoverlay.finish")
              : t("onboardingoverlay.next")}
          </Text>
        </Button>
      </View>
    </OverlayFrame>
  );
}
