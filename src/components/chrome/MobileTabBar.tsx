// Bottom navigation of the narrow layout: the five primary routes plus "More",
// which opens the secondary-route drawer. Phones get the system's `TabBar`
// (`nsh/mobile`); a narrow desktop window and headless runs get the same tabs
// drawn with `nsh/base`.
import { Text, View } from "nsh";
import { Icon as TabIcon, isAvailable, TabBar } from "nsh/mobile";
import { t } from "../../i18n";
import { activeView, drawerOpen, isPrimaryView, PRIMARY_VIEWS, setView } from "../../state/app-state";
import { Button, Icon, iconSvg } from "../../ui";
import { NAV } from "./nav";

const MORE_INDEX = PRIMARY_VIEWS.length;

const selectedIndex = () => {
  const view = activeView();
  return isPrimaryView(view) ? PRIMARY_VIEWS.indexOf(view) : MORE_INDEX;
};

function NativeTabs() {
  const items = () => [
    ...PRIMARY_VIEWS.map((view) => ({
      title: NAV[view].label(),
      icon: <TabIcon svg={iconSvg(NAV[view].icon)} />,
    })),
    { title: t("shell.more"), icon: <TabIcon svg={iconSvg("ellipsis")} /> },
  ];
  return (
    <TabBar
      items={items()}
      selectedIndex={selectedIndex()}
      class="bg-background"
      onChange={({ index }) => {
        const view = PRIMARY_VIEWS[index];
        if (view) setView(view);
        else drawerOpen.set(true);
      }}
    />
  );
}

function Tab(props: { testID: string; label: string; icon: "ellipsis" | (typeof NAV)[keyof typeof NAV]["icon"]; selected: boolean; onPress: () => void }) {
  return (
    <Button
      testID={props.testID}
      selected={props.selected}
      accessibilityLabel={props.label}
      class="h-14 flex-1 flex-col gap-0.5 px-1"
      onPress={props.onPress}
    >
      <Icon name={props.icon} size={22} color={props.selected ? "primary" : "muted-foreground"} />
      <Text class={`line-clamp-1 text-[11px] font-medium ${props.selected ? "text-primary" : "text-muted-foreground"}`}>
        {props.label}
      </Text>
    </Button>
  );
}

function FallbackTabs() {
  return (
    <View
      testID="mobile-tab-bar"
      role="navigation"
      accessibilityLabel={t("shell.main_navigation")}
      class="flex-row border-t border-border bg-card pb-[env(safe-area-inset-bottom)]"
    >
      {PRIMARY_VIEWS.map((view) => (
        <Tab
          testID={`tab-${view}`}
          label={NAV[view].label()}
          icon={NAV[view].icon}
          selected={activeView() === view}
          onPress={() => setView(view)}
        />
      ))}
      <Tab
        testID="tab-more"
        label={t("shell.more")}
        icon="ellipsis"
        selected={selectedIndex() === MORE_INDEX}
        onPress={() => drawerOpen.set(true)}
      />
    </View>
  );
}

export function MobileTabBar() {
  return isAvailable ? <NativeTabs /> : <FallbackTabs />;
}
