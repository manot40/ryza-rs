// One overlay navigation sidebar for every width: every view, then the
// Inventory and Language quick sheets. `setView`/`openSheet` close it.
import { Scroll, Text, View } from "nsh";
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
import { TopLayerFx } from "./TopLayer";

/** A sidebar row: translucent rounded-xl, left-aligned icon + label. */
const ROW =
  "h-auto w-full justify-start rounded-xl border-0 bg-white/[0.03] px-3 py-2.5 hover:bg-white/10 active:bg-white/10 active:scale-[0.98]";

/** The slide-in navigation sidebar (every view, Inventory and Language). */
export function Sidebar() {
  return (
    <Sheet
      side="left"
      popupClass="w-[68%] max-w-72"
      open={sidebarOpen()}
      onOpenChange={(open) => sidebarOpen.set(open)}
      title={t("shell.menu")}
    >
      {/* Scrolls on short windows and large text so the last rows stay reachable. */}
      <Scroll testID="sidebar" class="min-h-0 flex-1" contentClass="gap-1.5">
        {VIEWS.map((view) => (
          <Button
            testID={`sidebar-${view}`}
            selected={activeView() === view}
            accessibilityLabel={NAV[view].label()}
            class={`${ROW}${activeView() === view ? " bg-white/10" : ""}`}
            onPress={() => setView(view)}
          >
            <Icon
              name={NAV[view].icon}
              size={16}
              color={activeView() === view ? "gold" : "muted-foreground"}
            />
            <Text class="line-clamp-1 text-xs font-medium text-foreground">
              {NAV[view].label()}
            </Text>
          </Button>
        ))}
        <View class="my-1 h-px bg-border" />
        <Button
          testID="sidebar-inv"
          accessibilityLabel={t("inventorysheet.inventory")}
          class={ROW}
          onPress={() => openSheet("inv")}
        >
          <Icon name="coins" size={16} color="muted-foreground" />
          <Text class="line-clamp-1 text-xs font-medium text-foreground">
            {t("inventorysheet.inventory")}
          </Text>
        </Button>
        <Button
          testID="sidebar-lang"
          accessibilityLabel={t("drawer.language")}
          class={ROW}
          onPress={() => openSheet("lang")}
        >
          <Icon name="languages" size={16} color="muted-foreground" />
          <Text class="line-clamp-1 text-xs font-medium text-foreground">
            {t("drawer.language")}
          </Text>
        </Button>
      </Scroll>
      <TopLayerFx layer="sidebar" />
    </Sheet>
  );
}
