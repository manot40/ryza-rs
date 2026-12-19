// Top-left HUD row: hamburger, location, time of day, stamina and (on wide)
// gold. Its empty space passes taps straight through to the avatar stage.
import { Text, View, windowSize } from "nsh";
import { t } from "../../i18n";
import { shell } from "../../state/game-loop";
import { openSheet, setView, sidebarOpen } from "../../state/views";
import { Button, Icon } from "../../ui";
import { hudTopStyle } from "./hud";
import { WIDE_BREAKPOINT } from "./layout";
import { TodToggle } from "./TodToggle";

const ICON_SIZE = 12;

/** Dark translucent pill shared by the top-bar chips. */
const CHIP =
  "h-7 gap-1 rounded-full border border-white/15 bg-black/60 px-2.5 text-[11px] font-medium text-foreground hover:bg-black/70 active:bg-black/70";

/** Backdrop blur mapped from the mockup's `backdrop-blur-md`. */
const GLASS = { backdropFilter: "blur(12px)" } as const;

/** The HUD status strip: hamburger, location, time of day, stamina and (wide) gold. */
export function TopBar() {
  const wide = () => windowSize().width >= WIDE_BREAKPOINT;
  const style = { pointerEvents: "box-none", ...hudTopStyle() } as const;
  return (
    <View
      testID="top-bar"
      class="flex-row items-center gap-1.5 px-3 pb-1 pt-[calc(env(safe-area-inset-top)+14px)]"
      style={style}
    >
      <Button
        variant="ghost"
        size="icon"
        testID="open-sidebar"
        accessibilityLabel={t("topbar.open_navigation")}
        class="size-8 border border-white/15 bg-black/60 hover:bg-black/70 active:bg-black/70"
        style={GLASS}
        onPress={() => sidebarOpen.set(true)}
      >
        <Icon name="menu" size={16} />
      </Button>
      <Button
        variant="outline"
        size="sm"
        testID="location-chip"
        accessibilityLabel={t("shell.location")}
        class={`${CHIP} max-w-28`}
        style={GLASS}
        onPress={() => setView("world")}
      >
        <Icon name="map-pin" size={ICON_SIZE} color="gold" />
        <Text class="line-clamp-1 text-[11px] font-medium text-foreground">
          {shell().stageName || t("topbar.hideout")}
        </Text>
      </Button>
      <TodToggle class={CHIP} style={GLASS} iconSize={ICON_SIZE} />
      <Button
        variant="outline"
        size="sm"
        testID="stamina-chip"
        accessibilityLabel={t("shell.stamina")}
        class={CHIP}
        style={GLASS}
        onPress={() => openSheet("status")}
      >
        <Icon name="zap" size={ICON_SIZE} color="leaf" />
        <Text class="text-[11px] font-medium text-foreground">
          {shell().stamina}/{shell().maxStamina}
        </Text>
      </Button>
      <If when={wide()}>
        <Button
          variant="outline"
          size="sm"
          testID="gold-chip"
          accessibilityLabel={t("shell.gold")}
          class={CHIP}
          style={GLASS}
          onPress={() => openSheet("inv")}
        >
          <Icon name="coins" size={ICON_SIZE} color="gold" />
          <Text class="text-[11px] font-medium text-foreground">
            {shell().money}
          </Text>
        </Button>
      </If>
    </View>
  );
}
