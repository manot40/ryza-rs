// The title screen (legacy `TitleOverlay.svelte`). A first run continues into
// the prologue and onboarding; a returning player drops straight into the shell.
// `FireCanvas` derives ember activity from `activeOverlay()?.kind === "title"`.
import { Text, View } from "nsh";
import { t } from "../../i18n";
import { config } from "../../state/game-loop";
import { closeOverlay, showOverlay } from "../../state/views";
import { Button, Icon } from "../../ui";
import { OverlayFrame } from "./OverlayFrame";

export function TitleOverlay() {
  const firstRun = () => !config().onboardingDone;
  const start = () => {
    if (firstRun()) showOverlay({ kind: "prologue" });
    else closeOverlay();
  };
  return (
    <OverlayFrame
      testID="overlay-title"
      accessibilityLabel={t("titleoverlay.atelier_ryza")}
    >
      <View class="items-center gap-2">
        <Icon name="sparkles" size={40} color="gold" />
        <Text role="header" class="text-center text-3xl font-bold text-gold">
          {t("titleoverlay.atelier_ryza")}
        </Text>
        <Text class="text-center text-sm text-muted-foreground">
          {t("titleoverlay.text")}
        </Text>
      </View>
      <Button
        testID="title-start"
        variant="default"
        class="w-full"
        onPress={start}
      >
        <Text class="text-sm font-medium">
          {firstRun() ? t("titleoverlay.start") : t("overlay.continue")}
        </Text>
      </Button>
    </OverlayFrame>
  );
}
