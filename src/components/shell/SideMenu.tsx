// Persistent, collapsible navigation of the wide (desktop) layout: every route.
import { Text, View } from "nsh";
import { t } from "../../i18n";
import {
  activeView,
  openSheet,
  setView,
  VIEWS,
  type AppView,
} from "../../state/views";
import { Button, Icon } from "../../ui";
import { NAV } from "./nav";

function Row(props: { view: AppView }) {
  const selected = () => activeView() === props.view;
  return (
    <Button
      testID={`nav-${props.view}`}
      selected={selected()}
      accessibilityLabel={NAV[props.view].label()}
      class="w-full justify-start"
      onPress={() => setView(props.view)}
    >
      <Icon
        name={NAV[props.view].icon}
        color={selected() ? "sidebar-primary" : "sidebar-foreground"}
      />
      <Text
        class={`line-clamp-1 text-sm font-medium ${selected() ? "text-sidebar-primary" : "text-sidebar-foreground"}`}
      >
        {NAV[props.view].label()}
      </Text>
    </Button>
  );
}

export function SideMenu() {
  return (
    <View
      testID="side-menu"
      role="navigation"
      accessibilityLabel={t("shell.main_navigation")}
      class="h-full w-56 gap-1 border-r border-sidebar-border bg-sidebar px-2 py-3"
    >
      <View class="h-11 flex-row items-center gap-2 px-3">
        <Icon name="sparkles" color="gold" />
        <Text class="text-sm font-semibold text-sidebar-foreground">
          {t("drawer.ryza")}
        </Text>
      </View>
      <View class="flex-1 gap-1">
        {VIEWS.map((view) => (
          <Row view={view} />
        ))}
      </View>
      <Button
        testID="nav-language"
        accessibilityLabel={t("drawer.language")}
        class="w-full justify-start"
        onPress={() => openSheet("lang")}
      >
        <Icon name="languages" color="sidebar-foreground" />
        <Text class="line-clamp-1 text-sm font-medium text-sidebar-foreground">
          {t("drawer.language")}
        </Text>
      </Button>
    </View>
  );
}
