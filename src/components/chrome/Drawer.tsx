// Slide-up list of the secondary routes (History, Memory, Alarm, Daily, Skin,
// Welcome) for the narrow layout.
import { Text } from "nsh";
import { t } from "../../i18n";
import { activeView, drawerOpen, SECONDARY_VIEWS, setView } from "../../state/app-state";
import { Button, Icon, Sheet } from "../../ui";
import { NAV } from "./nav";

export function Drawer() {
  return (
    <Sheet
      testID="drawer"
      open={drawerOpen()}
      onOpenChange={(open) => drawerOpen.set(open)}
      title={t("shell.more_destinations")}
    >
      {SECONDARY_VIEWS.map((view) => (
        <Button
          testID={`drawer-${view}`}
          selected={activeView() === view}
          accessibilityLabel={NAV[view].label()}
          class="w-full justify-start"
          onPress={() => setView(view)}
        >
          <Icon name={NAV[view].icon} color={activeView() === view ? "primary" : "foreground"} />
          <Text class="text-sm font-medium text-foreground">{NAV[view].label()}</Text>
        </Button>
      ))}
    </Sheet>
  );
}
