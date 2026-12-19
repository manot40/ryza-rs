// Test-only entry for `settings.test.tsx`: the real `AppShell` opened on the
// `settings` route, with `host.params.dataDir` isolating this engine's saves,
// plus probes for config/shell signals, `RyzaSettings.getForm()` and session
// counts. Never imported by the app.
import { host, mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { RyzaCore, RyzaSettings } from "core";
import { AppShell } from "../components/shell/AppShell";
import { setView } from "../state/views";
import { bindCoreState, config, session, shell } from "../state/game-loop";
import { toast } from "../state/toast";
import { Button } from "../ui";

const formProbe = signal("form:none");

/** Reads the settings form into `formProbe` (called from the probe button and the `host` hook). */
function readFormProbe(): void {
  formProbe.set("form:reading");
  void RyzaSettings.getForm()
    .then((snapshot) => formProbe.set(`form:${JSON.stringify(snapshot)}`))
    .catch((error: unknown) =>
      formProbe.set(`form-error:${String(error)}`),
    );
}

// The open settings view is a modal sheet that covers the probe column, so
// `settings.test.tsx` reads the form through this `host` hook while it is open.
host.on("probe-form-read", readFormProbe);

function Harness() {
  const dataDir =
    typeof host.params.dataDir === "string" ? host.params.dataDir : null;
  const isolated = signal(dataDir === null);
  const isolate =
    dataDir === null
      ? Promise.resolve()
      : RyzaCore.useTestDataDir(dataDir).then(() =>
          RyzaSettings.resetAllState(),
        );
  void isolate
    .then(() => {
      setView("settings");
      return bindCoreState();
    })
    .then(() => isolated.set(true))
    .catch((error: unknown) => toast.error(String(error)));

  const configProbe = () => {
    const value = config();
    return {
      lang: value.lang,
      voice: value.voice,
      volume: value.volume,
      bgmVolume: value.bgmVolume,
      ambientVolume: value.ambientVolume,
      voiceVolume: value.voiceVolume,
      seVolume: value.seVolume,
      rim: value.rim,
      nsfwEnabled: value.nsfwEnabled,
      maxFps: value.maxFps,
      lowRamTextureCap: value.lowRamTextureCap,
      cheat: value.cheat,
      playerName: value.playerName,
      callMe: value.callMe,
      timeMode: value.timeMode,
      flowSpeed: value.flowSpeed,
      npcFrequency: value.npcFrequency,
      textSpeed: value.textSpeed,
      showBubble: value.showBubble,
      showOriginal: value.showOriginal,
      vibration: value.vibration,
      voiceLang: value.voiceLang,
      llmLang: value.llmLang,
      ttsLang: value.ttsLang,
      memoryEnabled: value.memoryEnabled,
    };
  };
  const shellProbe = () => {
    const value = shell();
    return {
      lang: value.lang,
      rim: value.rim,
      nsfwActive: value.nsfwActive,
      skin: value.skin,
      stage: value.stage,
      money: value.money,
      day: value.day,
    };
  };
  const sessionProbe = () => {
    const value = session();
    return {
      history: value.history.length,
      slots: value.slots.filter((slot) => slot.filled).length,
    };
  };

  return (
    <View class="flex-1 flex-row">
      <View class="flex-1">
        <If when={isolated()}>
          <AppShell />
        </If>
      </View>
      <View class="w-72 gap-1 bg-background p-1">
        <Text testID="probe-ready" class="text-xs text-foreground">
          {`ready:${isolated() ? "yes" : "no"}`}
        </Text>
        <Text testID="probe-config" class="text-xs text-foreground">
          {`config:${JSON.stringify(configProbe())}`}
        </Text>
        <Text testID="probe-shell" class="text-xs text-foreground">
          {`shell:${JSON.stringify(shellProbe())}`}
        </Text>
        <Text testID="probe-session" class="text-xs text-foreground">
          {`session:${JSON.stringify(sessionProbe())}`}
        </Text>
        <Text testID="probe-form" class="text-xs text-foreground">
          {formProbe()}
        </Text>
        <Button
          variant="outline"
          size="sm"
          testID="probe-form-read"
          onPress={readFormProbe}
        >
          <Text class="text-xs">Read form</Text>
        </Button>
      </View>
    </View>
  );
}

mount(() => <Window id="main">{Harness}</Window>);
