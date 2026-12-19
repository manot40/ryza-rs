// Slide-up list of the secondary routes (History, Memory, Alarm, Daily, Skin,
// Welcome) for the narrow layout.
import { Text } from "nsh";
import { t } from "../../i18n";
import {
  activeView,
  openSheet,
  setView,
  sidebarOpen,
  VIEWS,
} from "../../state/views";
import { Button, Icon, Sheet } from "../../ui";
import { NAV } from "./nav";

export function Drawer() {
  return (
    <Sheet
      testID="drawer"
      open={sidebarOpen()}
      onOpenChange={(open) => sidebarOpen.set(open)}
      title={t("shell.more_destinations")}
    >
      {VIEWS.map((view) => (
        <Button
          testID={`drawer-${view}`}
          selected={activeView() === view}
          accessibilityLabel={NAV[view].label()}
          class="w-full justify-start"
          onPress={() => setView(view)}
        >
          <Icon
            name={NAV[view].icon}
            color={activeView() === view ? "primary" : "foreground"}
          />
          <Text class="text-sm font-medium text-foreground">
            {NAV[view].label()}
          </Text>
        </Button>
      ))}
      <Button
        testID="drawer-language"
        accessibilityLabel={t("drawer.language")}
        class="w-full justify-start"
        onPress={() => openSheet("lang")}
      >
        <Icon name="languages" color="foreground" />
        <Text class="text-sm font-medium text-foreground">
          {t("drawer.language")}
        </Text>
      </Button>
    </Sheet>
  );
}
