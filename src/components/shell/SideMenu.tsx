// Persistent, collapsible navigation of the wide (desktop) layout: every route.
import { Text, View } from "nsh";
import { t } from "../../i18n";
import { activeView, openSheet, setView, sideMenuCollapsed, VIEWS, type AppView } from "../../state/app-state";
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
      <Icon name={NAV[props.view].icon} color={selected() ? "sidebar-primary" : "sidebar-foreground"} />
      <If when={!sideMenuCollapsed()}>
        <Text
          class={`line-clamp-1 text-sm font-medium ${selected() ? "text-sidebar-primary" : "text-sidebar-foreground"}`}
        >
          {NAV[props.view].label()}
        </Text>
      </If>
    </Button>
  );
}

export function SideMenu() {
  return (
    <View
      testID="side-menu"
      role="navigation"
      accessibilityLabel={t("shell.main_navigation")}
      class={`h-full gap-1 border-r border-sidebar-border bg-sidebar px-2 py-3 ${sideMenuCollapsed() ? "w-16" : "w-56"}`}
    >
      <View class="h-11 flex-row items-center gap-2 px-3">
        <Icon name="sparkles" color="gold" />
        <If when={!sideMenuCollapsed()}>
          <Text class="text-sm font-semibold text-sidebar-foreground">{t("drawer.ryza")}</Text>
        </If>
      </View>
      <View class="flex-1 gap-1">{VIEWS.map((view) => <Row view={view} />)}</View>
      <Button
        testID="nav-language"
        accessibilityLabel={t("drawer.language")}
        class="w-full justify-start"
        onPress={() => openSheet("lang")}
      >
        <Icon name="languages" color="sidebar-foreground" />
        <If when={!sideMenuCollapsed()}>
          <Text class="line-clamp-1 text-sm font-medium text-sidebar-foreground">{t("drawer.language")}</Text>
        </If>
      </Button>
      <Button
        testID="side-menu-toggle"
        accessibilityLabel={sideMenuCollapsed() ? t("shell.expand_menu") : t("shell.collapse_menu")}
        class="w-full justify-start"
        onPress={() => sideMenuCollapsed.update((collapsed) => !collapsed)}
      >
        <Icon name={sideMenuCollapsed() ? "chevrons-right" : "chevrons-left"} color="muted-foreground" />
        <If when={!sideMenuCollapsed()}>
          <Text class="text-sm text-muted-foreground">{t("shell.collapse_menu")}</Text>
        </If>
      </Button>
    </View>
  );
}
