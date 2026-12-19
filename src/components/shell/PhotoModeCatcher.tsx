// Photo mode: while the HUD is hidden, this full-screen catcher takes every
// tap (they do not reach the stage) and restores the HUD. The "tap anywhere"
// pill fades/slides in a little after the HUD layers leave.
import { Text, View } from "nsh";
import { t } from "../../i18n";
import { pillMotion, showHud } from "./hud";

/** While the HUD is hidden, takes every tap (they do not reach the stage) and restores the HUD. */
export function PhotoModeCatcher() {
  return (
    <View
      testID="photo-catcher"
      accessibilityLabel={t("shell.tap_to_show_hud")}
      class="absolute inset-0 items-center justify-end pb-6"
      onPress={showHud}
    >
      <View
        testID="photo-pill"
        class="rounded-full border border-white/15 bg-black/55 px-3.5 py-1.5"
        style={{
          pointerEvents: "none",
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
      >
        <Text class="text-[11px] text-slate-200">
          {t("shell.tap_to_show_hud")}
        </Text>
      </View>
    </View>
  );
}
