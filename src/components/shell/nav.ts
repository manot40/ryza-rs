// Route metadata shared by the side menu, tab bar and drawer.
import { t } from "../../i18n";
import type { AppView } from "../../state/app-state";
import type { IconName } from "../../ui";

export interface NavDestination {
  icon: IconName;
  /** Localized label (reactive: reads the active locale). */
  label: () => string;
}

export const NAV: Record<AppView, NavDestination> = {
  talk: { icon: "message-circle", label: () => t("shell.nav_talk") },
  world: { icon: "map", label: () => t("shell.nav_world") },
  quest: { icon: "list-checks", label: () => t("shell.nav_quests") },
  chara: { icon: "user", label: () => t("shell.chara") },
  settings: { icon: "settings", label: () => t("shell.nav_settings") },
  history: { icon: "history", label: () => t("drawer.chat_history") },
  memory: { icon: "book-open", label: () => t("drawer.memories") },
  alarm: { icon: "alarm-clock", label: () => t("drawer.alarm_clock") },
  daily: { icon: "calendar-check", label: () => t("drawer.daily_login") },
  skin: { icon: "shirt", label: () => t("drawer.costumes") },
  welcome: { icon: "gift", label: () => t("drawer.welcome_missions") },
};
