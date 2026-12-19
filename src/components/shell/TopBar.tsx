// Status strip over the stage: location, time of day, stamina, gold, mode.
// Its empty space passes taps straight through to the avatar stage.
import { Text, View } from "nsh";
import { t } from "../../i18n";
import { shell } from "../../state/game-loop";
import { openSheet, setView, sidebarOpen } from "../../state/views";
import { Button, Icon } from "../../ui";
import { TodToggle } from "./TodToggle";

const ICON_SIZE = 14;

const MODE_LABEL: Record<string, () => string> = {
  chat: () => t("topbar.free_talk"),
  story: () => t("topbar.story"),
  asmr: () => "ASMR",
  immersive: () => t("topbar.immersive"),
};

export function TopBar(props: { compact: boolean }) {
  return (
    <View
      testID="top-bar"
      class="min-h-14 flex-row items-center gap-2 px-2.5 pt-[env(safe-area-inset-top)]"
      style={{ pointerEvents: "box-none" }}
    >
      <If when={props.compact}>
        <Button
          variant="outline"
          size="icon"
          testID="open-drawer"
          accessibilityLabel={t("topbar.open_navigation")}
          onPress={() => sidebarOpen.set(true)}
        >
          <Icon name="menu" />
        </Button>
      </If>
      <Button
        variant="outline"
        size="sm"
        testID="location-chip"
        accessibilityLabel={t("shell.location")}
        onPress={() => setView("world")}
      >
        <Icon name="map-pin" size={ICON_SIZE} color="accent" />
        <Text class="line-clamp-1 max-w-28 text-xs font-medium text-foreground">
          {shell().stageName || t("topbar.hideout")}
        </Text>
      </Button>
      <TodToggle iconSize={ICON_SIZE} />
      <Button
        variant="outline"
        size="sm"
        testID="stamina-chip"
        accessibilityLabel={t("shell.stamina")}
        onPress={() => openSheet("status")}
      >
        <Icon name="zap" size={ICON_SIZE} color="leaf" />
        <Text class="text-xs font-medium text-foreground">
          {shell().stamina}/{shell().maxStamina}
        </Text>
      </Button>
      <If when={!props.compact}>
        <Button
          variant="outline"
          size="sm"
          testID="gold-chip"
          accessibilityLabel={t("shell.gold")}
          onPress={() => openSheet("inv")}
        >
          <Icon name="coins" size={ICON_SIZE} color="gold" />
          <Text class="text-xs font-medium text-foreground">
            {shell().money}
          </Text>
        </Button>
        <View class="flex-1" style={{ pointerEvents: "none" }} />
        <Button
          variant="outline"
          size="sm"
          testID="mode-chip"
          onPress={() => openSheet("mode")}
        >
          <Text class="text-xs font-medium text-gold">
            {(MODE_LABEL[shell().mode] ?? MODE_LABEL.chat)()}
          </Text>
        </Button>
      </If>
    </View>
  );
}
