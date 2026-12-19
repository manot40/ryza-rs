// The route table `AppShell` renders. Tasks 4.2–4.4 replace placeholders with
// the real views by calling `registerView` (or editing this table); `AppShell`
// itself never changes, so the avatar stage stays mounted across switches.
import type { JSX } from "nsh";
import { Text, View } from "nsh";
import { t } from "../i18n";
import { NAV } from "../components/shell/nav";
import type { AppView } from "../state/views";
import { Icon } from "../ui";
import { AlarmView } from "./AlarmView";
import { CharaView } from "./CharaView";
import { DailyView } from "./DailyView";
import { HistoryView } from "./HistoryView";
import { MemoryView } from "./MemoryView";
import { QuestView } from "./QuestView";
import { SettingsView } from "./SettingsView";
import { SkinView } from "./SkinView";
import { WelcomeView } from "./WelcomeView";
import { WorldMapView } from "./WorldMapView";

const registered: Partial<Record<AppView, () => JSX.Element>> = {
  world: () => <WorldMapView />,
  quest: () => <QuestView />,
  chara: () => <CharaView />,
  settings: () => <SettingsView />,
  skin: () => <SkinView />,
  daily: () => <DailyView />,
  welcome: () => <WelcomeView />,
  history: () => <HistoryView />,
  memory: () => <MemoryView />,
  alarm: () => <AlarmView />,
};

/** Plugs the real component of `view` in place of its placeholder. */
export function registerView(
  view: AppView,
  component: () => JSX.Element,
): void {
  registered[view] = component;
}

/** Shown for routes not ported yet. */
export function PlaceholderView(props: { view: AppView }) {
  return (
    <View
      testID={`view-${props.view}`}
      class="flex-1 items-center justify-center p-6"
      style={{ pointerEvents: "box-none" }}
    >
      <View class="items-center gap-3 rounded-(--radius) border border-border bg-card p-6">
        <Icon name={NAV[props.view].icon} size={28} color="gold" />
        <Text
          role="header"
          class="text-base font-semibold text-card-foreground"
        >
          {NAV[props.view].label()}
        </Text>
        <Text class="text-sm text-muted-foreground">
          {t("shell.coming_soon")}
        </Text>
      </View>
    </View>
  );
}

/** The element for `view`: its registered component, else a placeholder. */
export function renderView(view: AppView): JSX.Element {
  const component = registered[view];
  return component ? component() : <PlaceholderView view={view} />;
}
