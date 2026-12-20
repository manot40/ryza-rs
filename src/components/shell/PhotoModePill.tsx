// Photo mode: while the HUD is hidden the avatar stays interactive (taps reach
// the stage), and only the "Tap to show HUD" pill restores the HUD. The pill
// fades/slides in a little after the HUD layers leave; it is a real button, so
// the keyboard (Tab, Enter/Space) and screen readers reach it too.
import { Text, View } from "nsh";
import { t } from "../../i18n";
import { Button } from "../../ui";
import { pillMotion, showHud } from "./hud";

/** The "Tap to show HUD" pill shown while the HUD is hidden; the rest passes taps to the stage. */
export function PhotoModePill() {
  return (
    <View
      class="absolute inset-x-0 bottom-0 items-center pb-[calc(env(safe-area-inset-bottom)+24px)]"
      style={{ pointerEvents: "box-none" }}
    >
      <Button
        testID="photo-pill"
        size="sm"
        variant="ghost"
        accessibilityLabel={t("shell.tap_to_show_hud")}
        class="h-auto border border-white/15 bg-black/55 px-3.5 py-1.5 hover:bg-black/70 active:bg-black/70"
        style={{
          backdropFilter: "blur(12px)",
          opacity: pillMotion,
          translate: [
            0,
            pillMotion.interpolate({
              inputRange: [0, 1],
              outputRange: [16, 0],
            }),
          ],
        }}
        onPress={showHud}
      >
        <Text class="text-[11px] text-slate-200">
          {t("shell.tap_to_show_hud")}
        </Text>
      </Button>
    </View>
  );
}
