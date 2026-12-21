// One overlay navigation sidebar for every width: every view, then the
// Inventory and Language quick sheets. `setView`/`openSheet` close it.
import { cn } from 'cn';
import { Scroll, Text } from 'nsh';
import { t } from '../../i18n';
import { activeView, setView, sidebarOpen, studioOpen, studioTab, VIEWS } from '../../state/views';
import { Button, Icon, Sheet } from '../../ui';
import { openCostumes } from './hud';
import { COSTUMES_NAV, NAV } from './nav';
import { TopLayerFx } from './TopLayer';

/** A sidebar row: translucent rounded-xl, left-aligned icon + label. */
const ROW =
  'h-auto w-full justify-start rounded-xl border-0 bg-white/[0.03] px-3 py-2.5 hover:bg-white/10 active:bg-white/10 active:scale-[0.98]';

/** Whether the studio dock is open on its costume tab (the sidebar's Costumes row is on). */
const costumesOpen = () => studioOpen() && studioTab() === 'costume';

/** The slide-in navigation sidebar (every view, Inventory and Language). */
export function Sidebar() {
  return (
    <Sheet
      side="left"
      popupClass="w-[68%] max-w-72 pt-[env(safe-area-inset-top)]"
      open={sidebarOpen()}
      onOpenChange={(open) => sidebarOpen.set(open)}
      title={t('shell.menu')}>
      {/* Scrolls on short windows and large text so the last rows stay reachable. */}
      <Scroll testID="sidebar" class="min-h-0 flex-1" contentClass="gap-1.5 mt-2">
        {VIEWS.map((view) => (
          <Button
            testID={`sidebar-${view}`}
            selected={activeView() === view}
            accessibilityLabel={NAV[view].label()}
            class={cn(ROW, activeView() === view && 'bg-white/10')}
            onPress={() => setView(view)}>
            <Icon
              name={NAV[view].icon}
              size={16}
              color={activeView() === view ? 'gold' : 'muted-foreground'}
            />
            <Text class="line-clamp-1 text-xs font-medium text-foreground">{NAV[view].label()}</Text>
          </Button>
        ))}
        <Button
          testID="sidebar-skin"
          selected={costumesOpen()}
          accessibilityLabel={COSTUMES_NAV.label()}
          class={cn(ROW, costumesOpen() && 'bg-white/10')}
          onPress={openCostumes}>
          <Icon name={COSTUMES_NAV.icon} size={16} color={costumesOpen() ? 'gold' : 'muted-foreground'} />
          <Text class="line-clamp-1 text-xs font-medium text-foreground">{COSTUMES_NAV.label()}</Text>
        </Button>
      </Scroll>
      <TopLayerFx layer="sidebar" />
    </Sheet>
  );
}
