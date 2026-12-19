// Test-only entry: the real `AppShell` plus probes for what a headless test
// cannot read from the app (how often the stage was created, a dialog's answer).
// Opened by `shell.test.tsx`; never imported by the app.
import { host, signal, Text, View, mount } from "nsh";
import { Window } from "nsh/desktop";
import { AppShell } from "../components/shell/AppShell";
import { bindCoreState } from "../state/game-loop";
import { confirmDialog } from "../state/confirm";
import { setView, type AppView } from "../state/views";
import { stageMounts } from "../state/stage-handle";
import { toast } from "../state/toast";
import { Button } from "../ui";
import { RyzaCore } from "core";

// A view opens in a modal sheet that covers the probe column, so the stage-once
// test switches views through a `host` event until the sidebar tests replace it.
host.on("probe-view", (data) => setView(String(data) as AppView));

function Harness() {
  const answer = signal("none");
  const savedLang = signal("none");
  // Persists a language in Rust only (no `setLocale`), as a previous run would have.
  const saveLang = (lang: string) => {
    savedLang.set("pending");
    void RyzaCore.setUiLanguage(lang).then(() => savedLang.set(lang));
  };
  // `host.params.dataDir` gives this engine saves of its own: test files run
  // in parallel over one `.ryza-data/`, and other harnesses rewrite its
  // `config.json` every few seconds, which would race a persisted-language test.
  const dataDir =
    typeof host.params.dataDir === "string" ? host.params.dataDir : null;
  const isolated = signal(dataDir === null);
  const isolate =
    dataDir === null ? Promise.resolve() : RyzaCore.useTestDataDir(dataDir);
  void isolate
    .then(() => {
      isolated.set(true);
      return bindCoreState();
    })
    .catch((error: unknown) => toast.error(String(error)));
  return (
    <View class="flex-1">
      <If when={isolated()}>
        <AppShell />
      </If>
      <View
        class="absolute bottom-24 right-2 gap-1"
        style={{ pointerEvents: "box-none" }}
      >
        <Text testID="stage-mounts" class="text-xs text-foreground">
          stage-mounts:{stageMounts()}
        </Text>
        <Text testID="saved-lang" class="text-xs text-foreground">
          saved-lang:{savedLang()}
        </Text>
        <Button
          variant="outline"
          size="sm"
          testID="probe-lang-id"
          onPress={() => saveLang("id")}
        >
          <Text class="text-xs">Save id</Text>
        </Button>
        <Button
          variant="outline"
          size="sm"
          testID="probe-lang-en"
          onPress={() => saveLang("en")}
        >
          <Text class="text-xs">Save en</Text>
        </Button>
        <Text testID="confirm-answer" class="text-xs text-foreground">
          answer:{answer()}
        </Text>
        <Button
          variant="outline"
          size="sm"
          testID="probe-toast"
          onPress={() => toast.show("Probe toast")}
        >
          <Text class="text-xs">Fire toast</Text>
        </Button>
        <Button
          variant="outline"
          size="sm"
          testID="probe-confirm"
          onPress={() => {
            void confirmDialog
              .ask({
                title: "Delete save?",
                description: "This cannot be undone.",
                destructive: true,
              })
              .then((confirmed) => answer.set(confirmed ? "yes" : "no"));
          }}
        >
          <Text class="text-xs">Ask confirm</Text>
        </Button>
      </View>
    </View>
  );
}

mount(() => <Window id="main">{Harness}</Window>);
