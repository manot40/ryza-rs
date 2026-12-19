// Route `"settings"` (legacy `SettingsView.svelte`): seven tabs over the
// `RyzaSettings` form snapshot — LLM, TTS, STT, Audio, Game, Language and Data.
import { cleanup, signal, Text, View } from "nsh";
import { RyzaSettings, type SettingsFormSnapshot } from "core";
import { t } from "../i18n";
import { closeView } from "../state/views";
import { toast } from "../state/toast";
import { Segmented } from "../ui";
import { ViewPanel } from "./ViewPanel";
import { AudioTab } from "./settings/AudioTab";
import { DataTab } from "./settings/DataTab";
import { GameTab } from "./settings/GameTab";
import { LangTab } from "./settings/LangTab";
import { LlmTab } from "./settings/LlmTab";
import { SttTab } from "./settings/SttTab";
import { TtsTab } from "./settings/TtsTab";

type SettingsTab = "llm" | "tts" | "stt" | "audio" | "game" | "lang" | "data";

export function SettingsView() {
  const tab = signal<SettingsTab>("llm");
  const form = signal<SettingsFormSnapshot | null>(null);

  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const refresh = async (): Promise<void> => {
    const next = await RyzaSettings.getForm();
    if (alive) form.set(next);
  };
  void refresh().catch((error: unknown) => {
    if (alive) toast.error(String(error));
  });

  return (
    <ViewPanel
      testID="view-settings"
      layout="full"
      title={t("settings.title")}
      onClose={closeView}
    >
      <View testID="settings-tab-strip" class="gap-2">
        <Segmented<SettingsTab>
          testID="settings-tabs"
          scrollable
          accessibilityLabel={t("settings.tabs_label")}
          value={tab()}
          onChange={(value) => tab.set(value)}
          options={[
            {
              value: "llm",
              label: t("settings.tab_llm"),
              testID: "settings-tab-llm",
            },
            {
              value: "tts",
              label: t("settings.tab_tts"),
              testID: "settings-tab-tts",
            },
            {
              value: "stt",
              label: t("settings.tab_stt"),
              testID: "settings-tab-stt",
            },
            {
              value: "audio",
              label: t("settings.tab_audio"),
              testID: "settings-tab-audio",
            },
            {
              value: "game",
              label: t("settings.tab_game"),
              testID: "settings-tab-game",
            },
            {
              value: "lang",
              label: t("settings.tab_lang"),
              testID: "settings-tab-lang",
            },
            {
              value: "data",
              label: t("settings.tab_data"),
              testID: "settings-tab-data",
            },
          ]}
        />
        <If when={form() === null}>
          <Text
            testID="settings-loading"
            class="p-4 text-center text-sm text-muted-foreground"
          >
            {t("settings.loading")}
          </Text>
        </If>
        <If when={form() !== null}>
          <If when={tab() === "llm"}>
            <LlmTab form={form} refresh={refresh} />
          </If>
          <If when={tab() === "tts"}>
            <TtsTab form={form} refresh={refresh} />
          </If>
          <If when={tab() === "stt"}>
            <SttTab form={form} refresh={refresh} />
          </If>
          <If when={tab() === "audio"}>
            <AudioTab form={form} refresh={refresh} />
          </If>
          <If when={tab() === "game"}>
            <GameTab form={form} refresh={refresh} />
          </If>
          <If when={tab() === "lang"}>
            <LangTab form={form} refresh={refresh} />
          </If>
          <If when={tab() === "data"}>
            <DataTab form={form} refresh={refresh} />
          </If>
        </If>
      </View>
    </ViewPanel>
  );
}
