import { View } from "nsh";
import { Button, Icon, iconSvg } from "../../ui";

import { t } from "../../i18n";
import { NAV } from "./nav";
import { RAIL_MENUS } from "../../state/views";

export const RailMenu = () => {
  return (
    <View
      testID="right-rail-menus"
      role="navigation"
      accessibilityLabel={t("shell.main_navigation")}
      class="flex flex-col self-end px-2.5 gap-2"
    >
      {RAIL_MENUS.map((view) => (
        <Button
          size="icon"
          variant="outline"
          testID={`rail-${view}`}
          accessibilityLabel={t("topbar.open_navigation")}
          onPress={() => void 0}
        >
          <Icon name={NAV[view].icon} />
        </Button>
      ))}
    </View>
  );
};
// <Tab
//   testID={`tab-${view}`}
//   label={NAV[view].label()}
//   icon={NAV[view].icon}
//   selected={activeView() === view}
//   onPress={() => setView(view)}
// />
