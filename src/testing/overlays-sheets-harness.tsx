// Test-only entry for `overlays-sheets.test.tsx`: the real `AppShell` over an
// isolated data dir (`host.params.dataDir`, reset to factory state), plus
// probes for what a headless test cannot read (state signals, which sheet or
// overlay is up) and buttons that open sheets and overlays the way the app's
// triggers do. Never imported by the app.
import { host, mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { RyzaCore, RyzaSettings } from "core";
import { AppShell } from "../components/shell/AppShell";
import {
  bindCoreState,
  config,
  game,
  onboarding,
  shell,
} from "../state/game-loop";
import {
  activeOverlay,
  activeSheet,
  openNpcSheet,
  openSheet,
  showOverlay,
  type SheetKind,
} from "../state/views";
import { confirmDialog } from "../state/confirm";
import { setFireActive, triggerConfetti } from "../state/fx";
import { toast } from "../state/toast";
import { Button } from "../ui";

function Probe(props: { id: string; children: string }) {
  return (
    <Text testID={props.id} class="text-xs text-foreground">
      {props.children}
    </Text>
  );
}

function Harness() {
  const dataDir =
    typeof host.params.dataDir === "string" ? host.params.dataDir : null;
  const ready = signal(dataDir === null);
  const answer = signal("none");
  const isolate =
    dataDir === null
      ? Promise.resolve()
      : RyzaCore.useTestDataDir(dataDir).then(() =>
          RyzaSettings.resetAllState(),
        );
  void isolate
    .then(() => bindCoreState())
    .then(() => ready.set(true))
    .catch((error: unknown) => toast.error(String(error)));

  const open = (testID: string, kind: SheetKind) => (
    <Button
      variant="outline"
      size="sm"
      testID={testID}
      onPress={() => openSheet(kind)}
    >
      <Text class="text-xs">{kind}</Text>
    </Button>
  );

  return (
    <View class="flex-1 flex-row">
      <View class="flex-1">
        <If when={ready()}>
          <AppShell />
        </If>
      </View>
      <View class="w-72 gap-1 bg-background p-1">
        <Probe id="probe-ready">{`ready:${ready() ? "yes" : "no"}`}</Probe>
        <Probe id="probe-ui">{`overlay:${activeOverlay()?.kind ?? "none"}|sheet:${activeSheet() ?? "none"}`}</Probe>
        <Probe id="probe-shell">
          {`shell:${JSON.stringify({ mode: shell().mode, lang: shell().lang, day: shell().day, stage: shell().stage })}`}
        </Probe>
        <Probe id="probe-game">
          {`game:${JSON.stringify({ stamina: game().stamina, max: game().maxStamina, items: game().inventory.length })}`}
        </Probe>
        <Probe id="probe-config">
          {`config:${JSON.stringify({
            style: config().style,
            playerName: config().playerName,
            callMe: config().callMe,
            onboardingDone: config().onboardingDone,
            voiceLang: config().voiceLang,
          })}`}
        </Probe>
        <Probe id="probe-onboarding">{`onboarding:${onboarding().done ? "done" : "open"}`}</Probe>
        <Probe id="probe-confirm-answer">{`answer:${answer()}`}</Probe>
        <View class="flex-row flex-wrap gap-1">
          {open("probe-open-status", "status")}
          {open("probe-open-inv", "inv")}
          {open("probe-open-mode", "mode")}
          {open("probe-open-npc", "npc")}
          {open("probe-open-lang", "lang")}
          <Button
            size="sm"
            variant="outline"
            testID="probe-open-npc-stage"
            onPress={() => openNpcSheet("stage_01_001_04")}
          >
            <Text class="text-xs">npc-stage</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="probe-title"
            onPress={() => showOverlay({ kind: "title" })}
          >
            <Text class="text-xs">title</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="probe-alarm"
            onPress={() =>
              showOverlay({
                kind: "alarm",
                id: "a1",
                time: "07:30",
                alarmType: "goodMorning",
                snoozeMin: 5,
              })
            }
          >
            <Text class="text-xs">alarm</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="probe-faint"
            onPress={() => showOverlay({ kind: "faint" })}
          >
            <Text class="text-xs">faint</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="probe-clear"
            onPress={() =>
              showOverlay({
                kind: "questClear",
                title: "Gather Herbs",
                praise: "Well done!",
                rewardSummary: "+40 EXP · +100 G",
              })
            }
          >
            <Text class="text-xs">clear</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="probe-drain"
            onPress={() => void RyzaCore.spendStamina(game().stamina, false)}
          >
            <Text class="text-xs">drain</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="probe-confetti"
            onPress={triggerConfetti}
          >
            <Text class="text-xs">confetti</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="probe-fire-on"
            onPress={() => setFireActive(true)}
          >
            <Text class="text-xs">fire on</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="probe-fire-off"
            onPress={() => setFireActive(false)}
          >
            <Text class="text-xs">fire off</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="probe-confirm"
            onPress={() => {
              void confirmDialog
                .ask({
                  title: "Overwrite save?",
                  description: "This cannot be undone.",
                })
                .then((confirmed) => answer.set(confirmed ? "yes" : "no"));
            }}
          >
            <Text class="text-xs">ask</Text>
          </Button>
        </View>
      </View>
    </View>
  );
}

mount(() => <Window id="main">{Harness}</Window>);
