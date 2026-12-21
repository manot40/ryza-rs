// Route metadata shared by the sidebar and the rail.
import { t } from '../../i18n';
import type { AppView } from '../../state/views';
import type { IconName } from '../../ui';

export interface NavDestination {
  icon: IconName;
  /** Localized label (reactive: reads the active locale). */
  label: () => string;
}

/** The costume picker: a studio dock tab rather than a view sheet, so it sits beside `NAV`. */
export const COSTUMES_NAV: NavDestination = { icon: 'shirt', label: () => t('drawer.costumes') };

export const NAV: Record<AppView, NavDestination> = {
  world: { icon: 'map', label: () => t('shell.nav_world') },
  quest: { icon: 'list-checks', label: () => t('shell.nav_quests') },
  settings: { icon: 'settings', label: () => t('shell.nav_settings') },
  memory: { icon: 'book-open', label: () => t('drawer.memories') },
  alarm: { icon: 'alarm-clock', label: () => t('drawer.alarm_clock') },
  daily: { icon: 'calendar-check', label: () => t('drawer.daily_login') },
  welcome: { icon: 'gift', label: () => t('drawer.welcome_missions') },
};
