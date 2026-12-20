// Test-only entry for `views.test.tsx`: the real `AppShell` (one avatar stage,
// every route through the registry) plus probes. `probe-seed` loads a known
// save (quest ready to claim, stamina, history, memories) on top of the
// persisted baseline; `probe-restore` puts the baseline back, so the test
// file never leaves `.ryza-data/` dirty.
import { host, mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { RyzaCore } from "core";
import { RyzaAvatar } from "avatar";
import { AppShell } from "../components/shell/AppShell";
import {
  activeOverlay,
  chatLogOpen,
  closeOverlay,
  closeSheet,
  closeView,
  openNpcSheet,
  setView,
  VIEWS,
  type AppView,
} from "../state/views";
import { alarms, bindCoreState, game, shell } from "../state/game-loop";
import { stage, stageMounts } from "../state/stage-handle";
import { toast } from "../state/toast";
import { announceVariantMiss } from "../views/CharaView";
import { Button } from "../ui";

type Json = Record<string, unknown>;

function record(value: unknown): Json {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? (value as Json)
    : {};
}

/**
 * The language every headless test leaves persisted (`shell.test.tsx`'s
 * persisted-language test switches to `id` and back to it). Test files run in
 * parallel over one `.ryza-data/`, so a baseline captured inside that window
 * would otherwise restore a transient `id` for every later run.
 */
const TEST_LANG = "en";

/** `baseline` with the canonical test language, so restoring never persists a transient one. */
function canonicalBaseline(baseline: string): string {
  const bundle = record(JSON.parse(baseline));
  const current = record(bundle.current);
  const settings = record(current.settings);
  current.settings = {
    ...settings,
    app: { ...record(settings.app), lang: TEST_LANG },
  };
  bundle.current = current;
  return JSON.stringify(bundle);
}

/** The baseline save with the deterministic test fixture laid over it. */
function seeded(baseline: string): string {
  const bundle = record(JSON.parse(baseline));
  const current = record(bundle.current);
  const settings = record(current.settings);
  const state = record(settings.state);
  const app = record(settings.app);
  current.settings = {
    ...settings,
    // Pinned so the tests never depend on the dev save in `.ryza-data/`.
    state: {
      ...state,
      stage: "stage_01_001_04",
      day: 1,
      skin: "crf_skn_002_0001",
      posture: "posture_standing",
      postureMigrated: true,
    },
    app: { ...app, lang: TEST_LANG, cheat: false, rim: true },
    memory: { ...record(settings.memory), enabled: true },
  };
  current.game = {
    ...record(current.game),
    stamina: 40,
    money: 500,
    sailed: false,
    met_charas: [],
    welcome_activity: { mission_clear: 3, touch: 1, talk: 5, login_bonus: 1 },
  };
  current.quests = { schema_version: 1, chain_no: 1, step: 4, side: null };
  current.daily = {
    schema_version: 1,
    last_date: "",
    streak: 0,
    claimed_days: [],
  };
  current.welcome = { schema_version: 1, day: 0, claimed: {}, milestones: {} };
  current.alarms = { schema_version: 1, items: [] };
  current.nsfw = { schema_version: 1, enabled: false, active: false };
  current.session = {
    ...record(current.session),
    history: [
      {
        id: "hv-1",
        role: "user",
        content: "Shall we bake an apple pie?",
        at: 1_700_000_000_000,
        favorite: false,
      },
      {
        id: "hv-2",
        role: "assistant",
        content: "Honey makes everything sweeter!",
        at: 1_700_000_001_000,
        favorite: false,
      },
      {
        id: "hv-3",
        role: "assistant",
        content: "Remember the lighthouse",
        at: 1_700_000_002_000,
        favorite: true,
      },
    ],
  };
  current.memory = {
    schema_version: 1,
    pending: [],
    sessions: [
      {
        id: "mv-1",
        layer: "session",
        text: "We went fishing at dawn",
        at_ms: 1,
        n: 2,
      },
    ],
    summaries: [],
  };
  current.longmem = {
    schema_version: 1,
    updated_at: "",
    digest: "",
    entries: [
      {
        id: "lv-1",
        date: "2026-12-01",
        category: "general",
        importance: 3,
        summary: "Ryza likes honey",
        status: "active",
        keywords: [],
      },
    ],
    pending: [],
  };
  bundle.current = current;
  return JSON.stringify(bundle);
}

/** The `.crf` id `views.test.tsx` imports (its atlas is `crf_custom_01.atlas`). */
// A modal `Sheet` covers the whole window and takes its presses, so probes a
// test must fire while a view sheet is open arrive as `host` events instead of
// presses on this column.
host.on("probe-close-view", () => closeView());
host.on("probe-go", (data) => {
  const view = String(data) as AppView;
  if (VIEWS.includes(view)) setView(view);
});
host.on("probe-open-npc", () => openNpcSheet(shell().stage));
host.on("probe-variant-miss", () => announceVariantMiss());
host.on("probe-reset-ui", () => {
  closeSheet();
  closeOverlay();
  closeView();
  chatLogOpen.set(false);
});

const TEST_CRF_ID = "crf_custom_01";

function Harness() {
  const baseline = signal("");
  const bound = signal(false);
  const seededOk = signal(false);
  const restored = signal(false);
  const crfRemoved = signal(false);
  void bindCoreState()
    .then(() => bound.set(true))
    .catch((error: unknown) => toast.error(String(error)));
  void RyzaCore.saveBundleJson()
    .then((json) => baseline.set(canonicalBaseline(json)))
    .catch((error: unknown) => toast.error(String(error)));
  const go = (view: AppView) => setView(view);

  return (
    // An absolute overlay column keeps the shell full-window (the view sheet's
    // size is measured against the window); the sheet's modal covers the
    // probes while it is open, so probes needed then come in as `host` events.
    <View class="flex-1">
      <AppShell />
      {/* The full-screen chat log would sit under this probe column; hide the
          probes while it is open so its controls stay pressable. */}
      <If when={!chatLogOpen()}>
        <View
          class="absolute bottom-0 right-0 top-0 w-44 gap-1 bg-background p-1"
          style={{ pointerEvents: "box-none" }}
        >
        <Text testID="probe-stage-mounts" class="text-xs text-foreground">
          stage-mounts:{stageMounts()}
        </Text>
        <Text testID="probe-ready" class="text-xs text-foreground">
          {`ready:${baseline().length > 0 && bound() ? "yes" : "no"}`}
        </Text>
        <Text
          testID="probe-seeded"
          class="text-xs text-foreground"
        >{`seeded:${seededOk() ? "yes" : "no"}`}</Text>
        <Text
          testID="probe-restored"
          class="text-xs text-foreground"
        >{`restored:${restored() ? "yes" : "no"}`}</Text>
        <Text testID="probe-state" class="text-xs text-foreground">
          {`stage=${shell().stage}|day=${shell().day}|stamina=${game().stamina}|money=${game().money}|posture=${shell().posture}|rim=${shell().rim}|skin=${shell().skin}|emotion=${stage.state().emotion}`}
        </Text>
        <Text testID="probe-alarms" class="text-xs text-foreground">
          {`alarm-ids:${alarms()
            .items.map((item) => item.id)
            .join(",")}`}
        </Text>
        <Text
          testID="probe-crf-removed"
          class="text-xs text-foreground"
        >{`crf-removed:${crfRemoved() ? "yes" : "no"}`}</Text>
        <Text testID="probe-overlay" class="text-xs text-foreground">
          {`overlay:${activeOverlay()?.kind ?? "none"}`}
        </Text>
        <Button
          variant="outline"
          size="sm"
          testID="probe-seed"
          disabled={baseline().length === 0}
          onPress={() => {
            void RyzaCore.loadBundleJson(seeded(baseline()))
              .then(() => seededOk.set(true))
              .catch((error: unknown) => toast.error(String(error)));
          }}
        >
          <Text class="text-xs">Seed</Text>
        </Button>
        <Button
          variant="outline"
          size="sm"
          testID="probe-restore"
          disabled={baseline().length === 0}
          onPress={() => {
            void RyzaCore.loadBundleJson(baseline())
              .then(() => restored.set(true))
              .catch((error: unknown) => toast.error(String(error)));
          }}
        >
          <Text class="text-xs">Restore</Text>
        </Button>
        <Button
          variant="outline"
          size="sm"
          testID="probe-remove-crf"
          onPress={() => {
            crfRemoved.set(false);
            void RyzaAvatar.deleteCrf(TEST_CRF_ID)
              .catch(() => false)
              .then(() => crfRemoved.set(true));
          }}
        >
          <Text class="text-xs">Remove test crf</Text>
        </Button>
        <Button
          variant="outline"
          size="sm"
          testID="probe-variant-miss"
          onPress={announceVariantMiss}
        >
          <Text class="text-xs">Variant miss</Text>
        </Button>
        <View class="flex-row flex-wrap gap-1">
          <Button
            variant="outline"
            size="sm"
            testID="go-world"
            onPress={() => go("world")}
          >
            <Text class="text-xs">world</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="go-quest"
            onPress={() => go("quest")}
          >
            <Text class="text-xs">quest</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="go-chara"
            onPress={() => go("chara")}
          >
            <Text class="text-xs">chara</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="go-skin"
            onPress={() => go("skin")}
          >
            <Text class="text-xs">skin</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="go-daily"
            onPress={() => go("daily")}
          >
            <Text class="text-xs">daily</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="go-welcome"
            onPress={() => go("welcome")}
          >
            <Text class="text-xs">welcome</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="go-memory"
            onPress={() => go("memory")}
          >
            <Text class="text-xs">memory</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="go-alarm"
            onPress={() => go("alarm")}
          >
            <Text class="text-xs">alarm</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="go-settings"
            onPress={() => go("settings")}
          >
            <Text class="text-xs">settings</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="probe-close-view"
            onPress={closeView}
          >
            <Text class="text-xs">close view</Text>
          </Button>
          <Button
            variant="outline"
            size="sm"
            testID="probe-open-npc"
            onPress={() => openNpcSheet(shell().stage)}
          >
            <Text class="text-xs">open npc</Text>
          </Button>
        </View>
        </View>
      </If>
    </View>
  );
}

mount(() => <Window id="main">{Harness}</Window>);
