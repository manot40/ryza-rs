// Right-edge vertical rail: icon-only shortcuts to the most used views and
// the hide-HUD (photo mode) toggle. Its empty space passes taps to the stage.
import { View } from "nsh";
import { t } from "../../i18n";
import { RAIL_MENUS, setView } from "../../state/views";
import { Button, Icon } from "../../ui";
import { hideHud, hudRailStyle } from "./hud";
import { NAV } from "./nav";

/** Dark translucent round button shared by the rail (36 pt). */
const RAIL_BUTTON =
  "size-9 border border-white/15 bg-black/55 hover:bg-black/70 active:bg-black/70";

/** Backdrop blur mapped from the mockup's `backdrop-blur-md`. */
const GLASS = { backdropFilter: "blur(12px)" } as const;

/** The right-edge rail: rail views plus the hide-HUD toggle. */
export function RailMenu() {
  const style = { pointerEvents: "box-none", ...hudRailStyle() } as const;
  return (
    <View
      testID="right-rail-menus"
      role="navigation"
      accessibilityLabel={t("shell.main_navigation")}
      class="mr-3 flex-col items-end self-end gap-2"
      style={style}
    >
      {RAIL_MENUS.map((view) => (
        <Button
          size="icon"
          variant="ghost"
          testID={`rail-${view}`}
          accessibilityLabel={NAV[view].label()}
          class={RAIL_BUTTON}
          style={GLASS}
          onPress={() => setView(view)}
        >
          <Icon name={NAV[view].icon} size={16} />
        </Button>
      ))}
      <Button
        size="icon"
        variant="ghost"
        testID="rail-hide-hud"
        accessibilityLabel={t("shell.hide_hud")}
        class={RAIL_BUTTON}
        style={GLASS}
        onPress={hideHud}
      >
        <Icon name="eye-off" size={16} />
      </Button>
    </View>
  );
}
