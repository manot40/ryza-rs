// One overlay navigation sidebar for every width, styled after legacy
// `Drawer.svelte` while keeping the existing menu list and Lucide icons.
import { cn } from 'cn';
import { Scroll, Text, View } from 'nsh';
import { t } from '../../i18n';
import { daily, shell } from '../../state/game-loop';
import { activeView, setView, sidebarOpen, studioOpen, studioTab, VIEWS } from '../../state/views';
import { Button, Icon, Sheet } from '../../ui';
import { CharaAvatar } from '../CharaAvatar';
import { openCostumes } from './hud';
import { COSTUMES_NAV, NAV } from './nav';
import { TopLayerFx } from './TopLayer';

/** A sidebar row: clean pill highlight when selected, transparent wash when idle. */
const ROW =
  'h-10 w-full justify-start gap-3 rounded-full border-0 bg-transparent px-3 hover:bg-white/10 active:bg-white/10 active:scale-[0.98]';

/** Whether the studio dock is open on its costume tab (the sidebar's Costumes row is on). */
const costumesOpen = () => studioOpen() && studioTab() === 'costume';

/** Local calendar date as `YYYY-MM-DD`, matching `daily().lastDate`. */
function todayLocalYmd(): string {
  const now = new Date();
  const y = now.getFullYear();
  const m = String(now.getMonth() + 1).padStart(2, '0');
  const d = String(now.getDate()).padStart(2, '0');
  return `${y}-${m}-${d}`;
}

const dailyAvailable = () => daily().lastDate !== todayLocalYmd();

/** The slide-in navigation sidebar with legacy profile header and current menu items. */
export function Sidebar() {
  return (
    <Sheet
      side="left"
      accessibilityLabel={t('shell.menu')}
      popupClass="w-72 max-w-[80%] pt-[env(safe-area-inset-top)]"
      contentClass="gap-0 p-0"
      open={sidebarOpen()}
      onOpenChange={(open) => sidebarOpen.set(open)}>
      <View class="flex-row items-center gap-3 border-b border-border/40 px-4 py-4">
        <CharaAvatar id="ryza" size={48} testID="sidebar-avatar" />
        <View class="min-w-0 flex-1">
          <Text role="header" class="text-base font-bold leading-tight text-gold">
            {t('talk.ryza_name')}
          </Text>
          <Text testID="sidebar-days" class="mt-0.5 text-xs text-muted-foreground">
            {t('drawer.days_together', { count: shell().day })}
          </Text>
        </View>
      </View>

      {/* Scrolls on short windows and large text so the last rows stay reachable. */}
      <Scroll testID="sidebar" class="min-h-0 flex-1" contentClass="gap-1 p-2">
        {VIEWS.map((view) => {
          const selected = () => activeView() === view;
          return (
            <Button
              testID={`sidebar-${view}`}
              selected={selected()}
              accessibilityLabel={NAV[view].label()}
              class={cn(ROW, selected() && 'bg-gold/15 hover:bg-gold/20 active:bg-gold/20')}
              onPress={() => setView(view)}>
              <Icon name={NAV[view].icon} size={18} color={selected() ? 'gold' : 'muted-foreground'} />
              <Text
                class={cn(
                  'line-clamp-1 flex-1 text-left text-sm',
                  selected() ? 'font-semibold text-gold' : 'font-medium text-foreground/85'
                )}>
                {NAV[view].label()}
              </Text>
              <If when={view === 'daily' && dailyAvailable()}>
                <View testID="sidebar-daily-badge" class="size-2 shrink-0 rounded-full bg-ember" />
              </If>
            </Button>
          );
        })}
        <Button
          testID="sidebar-skin"
          selected={costumesOpen()}
          accessibilityLabel={COSTUMES_NAV.label()}
          class={cn(ROW, costumesOpen() && 'bg-gold/15 hover:bg-gold/20 active:bg-gold/20')}
          onPress={openCostumes}>
          <Icon name={COSTUMES_NAV.icon} size={18} color={costumesOpen() ? 'gold' : 'muted-foreground'} />
          <Text
            class={cn(
              'line-clamp-1 flex-1 text-left text-sm',
              costumesOpen() ? 'font-semibold text-gold' : 'font-medium text-foreground/85'
            )}>
            {COSTUMES_NAV.label()}
          </Text>
        </Button>
      </Scroll>
      <TopLayerFx layer="sidebar" />
    </Sheet>
  );
}
