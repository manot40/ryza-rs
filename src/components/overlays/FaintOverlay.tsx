// Out of stamina (legacy `FaintOverlay.svelte`): Ryza faints; rest at home to
// refill stamina (and start the next day) or dismiss and wait it out.
import { Text, View } from "nsh";
import { RyzaRpg } from "core";
import { t } from "../../i18n";
import { closeOverlay } from "../../state/views";
import { toast } from "../../state/toast";
import { Button, Icon } from "../../ui";
import { toastRejection } from "../../views/rpg-text";
import { OverlayFrame } from "./OverlayFrame";

export function FaintOverlay() {
  const rest = () => {
    void RyzaRpg.sleepHome()
      .then((result) => {
        toast.show(
          t("gamecontent.rested_safely_at_home_stamina_fully_restored"),
        );
        toast.show(t("rpg.day_0_begins", { p0: result.day }));
        closeOverlay();
      })
      .catch(toastRejection);
  };
  return (
    <OverlayFrame
      testID="overlay-faint"
      accessibilityLabel={t("faintoverlay.out_of_stamina")}
    >
      <Icon name="zap" size={36} color="destructive" />
      <View class="items-center gap-2">
        <Text
          role="header"
          class="text-center text-xl font-semibold text-destructive"
        >
          {t("faintoverlay.out_of_stamina_2")}
        </Text>
        <Text class="text-center text-sm text-muted-foreground">
          {t("faintoverlay.when_stamina_hits_zero_ryza_faints_from_exhausti")}
        </Text>
      </View>
      <View class="w-full gap-2">
        <Button
          testID="faint-rest"
          variant="default"
          class="w-full"
          onPress={rest}
        >
          <Icon name="bed" size={16} color="primary-foreground" />
          <Text class="text-sm font-medium">
            {t("faintoverlay.go_home_and_sleep")}
          </Text>
        </Button>
        <Button
          testID="faint-dismiss"
          variant="outline"
          class="w-full"
          onPress={closeOverlay}
        >
          <Text class="text-sm font-medium">{t("shell.dismiss")}</Text>
        </Button>
      </View>
    </OverlayFrame>
  );
}
