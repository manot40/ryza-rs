// Test-only entry: the real `AppShell` plus probes for what a headless test
// cannot read from the app (how often the stage was created, a dialog's answer).
// Opened by `shell.test.tsx`; never imported by the app.
import { signal, Text, View, mount } from "nsh";
import { Window } from "nsh/desktop";
import { AppShell } from "../components/shell/AppShell";
import { bindCoreState } from "../state/app-state";
import { confirmDialog } from "../state/confirm";
import { stageMounts } from "../state/stage-handle";
import { toast } from "../state/toast";
import { Button } from "../ui";
import { RyzaCore } from "core";

function Harness() {
  const answer = signal("none");
  const savedLang = signal("none");
  // Persists a language in Rust only (no `setLocale`), as a previous run would have.
  const saveLang = (lang: string) => {
    void RyzaCore.setUiLanguage(lang).then(() => savedLang.set(lang));
  };
  bindCoreState().catch((error: unknown) => toast.error(String(error)));
  return (
    <View class="flex-1">
      <AppShell />
      <View class="absolute bottom-24 right-2 gap-1" style={{ pointerEvents: "box-none" }}>
        <Text testID="stage-mounts" class="text-xs text-foreground">
          stage-mounts:{stageMounts()}
        </Text>
        <Text testID="saved-lang" class="text-xs text-foreground">
          saved-lang:{savedLang()}
        </Text>
        <Button variant="outline" size="sm" testID="probe-lang-id" onPress={() => saveLang("id")}>
          <Text class="text-xs">Save id</Text>
        </Button>
        <Button variant="outline" size="sm" testID="probe-lang-en" onPress={() => saveLang("en")}>
          <Text class="text-xs">Save en</Text>
        </Button>
        <Text testID="confirm-answer" class="text-xs text-foreground">
          answer:{answer()}
        </Text>
        <Button variant="outline" size="sm" testID="probe-toast" onPress={() => toast.show("Probe toast")}>
          <Text class="text-xs">Fire toast</Text>
        </Button>
        <Button
          variant="outline"
          size="sm"
          testID="probe-confirm"
          onPress={() => {
            void confirmDialog
              .ask({ title: "Delete save?", description: "This cannot be undone.", destructive: true })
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
