// Settings tab "TTS": unified OpenAI-compatible provider (single base URL, API
// key, model list from `/models` with detected-wire badge and auto-filled
// wireStyle/modelFamily), voice mode, plus Qwen, Fish, VOICEVOX and AivisSpeech
// fields. There is no separate `openai-speech` provider or manual
// `provider_style` toggle (see docs/superpowers/specs/2026-12-18-tts-auto-detect-and-irodori-v5-design.md).
import { linkedSignal, signal, Text, View, type Signal } from "nsh";
import {
  RyzaSettings,
  type SettingsFormSnapshot,
  type TtsProbedModelSnapshot,
  type TtsSettingsInput,
} from "core";
import { t } from "../../i18n";
import { toast } from "../../state/toast";
import { Button, Segmented, Select, TextField } from "../../ui";
import { Section } from "../ViewPanel";
import { Field } from "./Field";
import type { SettingsTabProps } from "./types";

const PROVIDERS = ["openai", "qwen", "fish", "voicevox", "aivis"] as const;
const MODES = ["clone", "preset", "off"] as const;

type Provider = (typeof PROVIDERS)[number];
type VoiceMode = (typeof MODES)[number];

const PROVIDER_LABEL_KEYS = {
  openai: "settings.tts_provider_openai",
  qwen: "settings.tts_provider_qwen",
  fish: "settings.tts_provider_fish",
  voicevox: "settings.tts_provider_voicevox",
  aivis: "settings.tts_provider_aivis",
} as const;

const MODE_LABEL_KEYS = {
  clone: "settings.tts_mode_clone",
  preset: "settings.tts_mode_preset",
  off: "settings.tts_mode_off",
} as const;

/** Draft text fields: input key -> settings snapshot key (`null` for secrets). */
const DRAFT_TEXT_FIELDS = {
  wireStyle: "ttsWireStyle",
  baseUrl: "ttsBaseUrl",
  apiKey: null,
  model: "ttsModel",
  modelFamily: "ttsModelFamily",
  presetVoice: "ttsPresetVoice",
  reference: "ttsReference",
  styleHint: "ttsStyleHint",
  qwenBaseUrl: "ttsQwenBaseUrl",
  qwenApiKey: null,
  qwenModel: "ttsQwenModel",
  qwenVoice: "ttsQwenVoice",
  qwenCloneTarget: "ttsQwenCloneTarget",
  fishModel: "ttsFishModel",
  fishVoice: "ttsFishVoice",
  voicevoxBaseUrl: "ttsVoicevoxBaseUrl",
  voicevoxVoice: "ttsVoicevoxVoice",
  aivisBaseUrl: "ttsAivisBaseUrl",
  aivisVoice: "ttsAivisVoice",
} as const satisfies Record<string, keyof SettingsFormSnapshot | null>;

function asProvider(raw: string): Provider {
  return PROVIDERS.find((provider) => provider === raw) ?? "openai";
}

function asMode(raw: string): VoiceMode {
  return MODES.find((mode) => mode === raw) ?? "clone";
}

/** Heuristic wire style for a picked model when `/models` did not detect one. */
function modelWire(modelId: string, family: string | null | undefined, detected: string): string {
  if (detected !== "auto") return detected;
  const lower = modelId.toLowerCase();
  const fam = (family ?? "").trim().toLowerCase();
  if (fam.startsWith("irodori") || lower.includes("irodori-tts") || lower.includes("irodori_tts")) {
    return "audio-cpp";
  }
  if (lower.includes("gpt-audio") || (lower.includes("gpt-4o") && lower.includes("audio"))) {
    return "chat-audio";
  }
  return "speech";
}

export function TtsTab(props: SettingsTabProps) {
  const provider = linkedSignal<Provider>(() => asProvider(props.form()?.ttsProvider ?? "openai"));
  const mode = linkedSignal<VoiceMode>(() => asMode(props.form()?.ttsMode ?? "clone"));
  const clearingKey = linkedSignal(() => {
    props.form();
    return false;
  });
  const qwenClearingKey = linkedSignal(() => {
    props.form();
    return false;
  });
  const fields = Object.fromEntries(
    Object.entries(DRAFT_TEXT_FIELDS).map(([name, formKey]) => [
      name,
      linkedSignal(() => {
        const form = props.form();
        if (formKey === null || !form) return "";
        return String(form[formKey] ?? "");
      }),
    ]),
  ) as { [K in keyof typeof DRAFT_TEXT_FIELDS]: Signal<string> };
  const models = signal<TtsProbedModelSnapshot[]>([]);
  const detectedWire = signal("auto");
  const probing = signal(false);
  const testing = signal(false);

  const changeApiKey = (value: string) => {
    fields.apiKey.set(value);
    if (value.length > 0) clearingKey.set(false);
  };
  const clearApiKey = () => {
    fields.apiKey.set("");
    clearingKey.set(true);
  };
  const changeQwenKey = (value: string) => {
    fields.qwenApiKey.set(value);
    if (value.length > 0) qwenClearingKey.set(false);
  };
  const clearQwenKey = () => {
    fields.qwenApiKey.set("");
    qwenClearingKey.set(true);
  };

  const savedKey = () => {
    const snapshot = props.form();
    return (!clearingKey() && snapshot?.hasTtsApiKey) ?? false;
  };
  const savedQwenKey = () => {
    const snapshot = props.form();
    return (!qwenClearingKey() && snapshot?.hasQwenApiKey) ?? false;
  };

  const probe = () => {
    if (probing()) return;
    probing.set(true);
    toast.show(t("settings.fetching_models"));
    void RyzaSettings.probeTtsModels(
      fields.baseUrl().trim(),
      fields.apiKey().trim(),
      !clearingKey(),
    )
      .then((result) => {
        models.set(result.models);
        detectedWire.set(result.detectedWireStyle);
        if (result.detectedWireStyle !== "auto") fields.wireStyle.set(result.detectedWireStyle);
        toast.show(
          result.models.length > 0
            ? t("settings.found_models", { p0: result.models.length })
            : t("settings.no_models"),
        );
      })
      .catch((error: unknown) => {
        toast.error(t("settings.fetch_failed", { p0: String(error) }));
      })
      .finally(() => probing.set(false));
  };

  const pickModel = (entry: TtsProbedModelSnapshot) => {
    const family = entry.family ?? "";
    fields.model.set(entry.id);
    fields.modelFamily.set(family);
    fields.wireStyle.set(modelWire(entry.id, family, detectedWire()));
  };

  const wireLabel = () => {
    switch (fields.wireStyle()) {
      case "audio-cpp":
        return t("settings.tts_wire_audio_cpp");
      case "speech":
        return t("settings.tts_wire_speech");
      case "chat-audio":
        return t("settings.tts_wire_chat_audio");
      default:
        return t("settings.tts_wire_auto");
    }
  };

  const buildInput = (): TtsSettingsInput => ({
    provider: provider(),
    mode: mode(),
    clearApiKey: clearingKey(),
    qwenClearApiKey: qwenClearingKey(),
    ...Object.fromEntries(
      Object.entries(fields).map(([name, field]) => [name, field().trim()]),
    ) as Record<keyof typeof DRAFT_TEXT_FIELDS, string>,
  });

  const testVoice = () => {
    if (testing()) return;
    testing.set(true);
    toast.show(t("settings.testing_voice"));
    void RyzaSettings.testTtsVoice(buildInput())
      .then((result) => {
        toast.show(result === "ok" ? t("settings.tts_test_ok") : result);
      })
      .catch((error: unknown) => {
        toast.error(t("settings.tts_test_failed", { p0: String(error) }));
      })
      .finally(() => testing.set(false));
  };

  const save = () => {
    void RyzaSettings.saveTts(buildInput())
      .then(() => {
        toast.show(t("settings.saved"));
        return props.refresh();
      })
      .catch((error: unknown) => toast.error(String(error)));
  };

  const openaiFields = () => (
    <View testID="settings-tts-openai-fields" class="gap-3">
      <Field label={t("settings.base_url")} hint={t("settings.tts_local_key_hint")}>
        <TextField
          testID="settings-tts-base-url"
          value={fields.baseUrl()}
          placeholder="http://127.0.0.1:1234/v1"
          accessibilityLabel={t("settings.base_url")}
          onChange={(value) => fields.baseUrl.set(value)}
        />
      </Field>
      <View class="gap-1">
        <View class="flex-row items-center gap-2">
          <Text class="text-xs font-medium text-foreground">{t("settings.api_key")}</Text>
          <If when={savedKey()}>
            <Text
              testID="settings-tts-api-key-status"
              class="rounded-full bg-muted px-2 py-0.5 text-xs text-gold"
            >
              {t("settings.api_key_saved")}
            </Text>
          </If>
        </View>
        <View class="flex-row items-center gap-1">
          <TextField
            class="flex-1"
            testID="settings-tts-api-key"
            value={fields.apiKey()}
            placeholder={savedKey() ? t("settings.saved_key_placeholder") : "sk-..."}
            accessibilityLabel={t("settings.api_key")}
            onChange={changeApiKey}
          />
          <Button
            testID="settings-tts-api-key-clear"
            size="sm"
            variant="outline"
            disabled={!savedKey()}
            onPress={clearApiKey}
          >
            <Text class="text-xs">{t("settings.api_key_clear")}</Text>
          </Button>
        </View>
      </View>
      <View class="flex-row flex-wrap items-center gap-2">
        <Button
          testID="settings-tts-fetch-models"
          size="sm"
          variant="outline"
          disabled={probing()}
          onPress={probe}
        >
          <Text class="text-xs">
            {probing() ? t("settings.fetching") : t("settings.fetch_models")}
          </Text>
        </Button>
        <Text testID="settings-tts-wire-badge" class="rounded-full bg-muted px-2 py-0.5 text-xs text-muted-foreground">
          {t("settings.tts_wire_detected", { p0: wireLabel() })}
        </Text>
      </View>
      <If when={models().length > 0}>
        <View class="gap-1">
          <Text class="text-xs font-medium text-muted-foreground">{t("settings.tts_models_label")}</Text>
          <Select
            testID="settings-tts-models"
            searchTestID="settings-tts-models-search"
            searchable
            accessibilityLabel={t("settings.tts_models_label")}
            searchAccessibilityLabel={t("settings.tts_models_label")}
            placeholder={t("settings.found_models", { p0: models().length })}
            searchPlaceholder={t("settings.tts_model_id")}
            emptyLabel={t("settings.no_models")}
            items={models().map((entry) => ({
              value: entry.id,
              title: entry.family ? `${entry.id} · ${entry.family}` : entry.id,
            }))}
            value={
              models().some((entry) => entry.id === fields.model()) ? fields.model() : null
            }
            onChange={(next) => {
              if (!next) return;
              const entry = models().find((item) => item.id === next);
              if (entry) pickModel(entry);
            }}
          />
        </View>
      </If>
      <Segmented<VoiceMode>
        testID="settings-tts-mode"
        accessibilityLabel={t("settings.tts_voice_mode")}
        value={mode()}
        onChange={(value) => mode.set(value)}
        options={MODES.map((value) => ({
          value,
          label: t(MODE_LABEL_KEYS[value]),
          testID: `settings-tts-mode-${value}`,
        }))}
      />
      <Field label={t("settings.tts_model_id")}>
        <TextField
          testID="settings-tts-model"
          value={fields.model()}
          placeholder="irodori-tts-v5"
          accessibilityLabel={t("settings.tts_model_id")}
          onChange={(value) => fields.model.set(value)}
        />
      </Field>
      <If when={mode() === "preset"}>
        <Field label={t("settings.tts_preset_voice")}>
          <TextField
            testID="settings-tts-preset-voice"
            value={fields.presetVoice()}
            placeholder="Chloe"
            accessibilityLabel={t("settings.tts_preset_voice")}
            onChange={(value) => fields.presetVoice.set(value)}
          />
        </Field>
      </If>
      <If when={mode() === "clone"}>
        <Field label={t("settings.tts_reference_audio")}>
          <TextField
            testID="settings-tts-reference"
            value={fields.reference()}
            placeholder="assets/voice/ryza_wav/prologue_08.wav"
            accessibilityLabel={t("settings.tts_reference_audio")}
            onChange={(value) => fields.reference.set(value)}
          />
        </Field>
      </If>
      <Field label={t("settings.tts_style_hint")}>
        <TextField
          testID="settings-tts-style-hint"
          value={fields.styleHint()}
          placeholder={t("settings.tts_style_hint_placeholder")}
          accessibilityLabel={t("settings.tts_style_hint")}
          onChange={(value) => fields.styleHint.set(value)}
        />
      </Field>
    </View>
  );

  return (
    <View testID="settings-tab-panel-tts" class="gap-3">
      <Section title={t("settings.tts_section")}>
        <Text class="text-xs text-muted-foreground">{t("settings.tts_provider")}</Text>
        <Segmented<Provider>
          testID="settings-tts-provider"
          scrollable
          accessibilityLabel={t("settings.tts_provider")}
          value={provider()}
          onChange={(value) => provider.set(value)}
          options={PROVIDERS.map((value) => ({
            value,
            label: t(PROVIDER_LABEL_KEYS[value]),
            testID: `settings-tts-provider-${value}`,
          }))}
        />
      </Section>

      <If when={provider() === "openai"}>
        {openaiFields()}
      </If>
      <If when={provider() === "qwen"}>
        <View testID="settings-tts-qwen-fields" class="gap-3">
          <Field label={t("settings.tts_qwen_base_url")}>
            <TextField
              testID="settings-qwen-base-url"
              value={fields.qwenBaseUrl()}
              placeholder="https://dashscope.aliyuncs.com"
              accessibilityLabel={t("settings.tts_qwen_base_url")}
              onChange={(value) => fields.qwenBaseUrl.set(value)}
            />
          </Field>
          <View class="gap-1">
            <View class="flex-row items-center gap-2">
              <Text class="text-xs font-medium text-foreground">{t("settings.tts_qwen_api_key")}</Text>
              <If when={savedQwenKey()}>
                <Text
                  testID="settings-qwen-api-key-status"
                  class="rounded-full bg-muted px-2 py-0.5 text-xs text-gold"
                >
                  {t("settings.api_key_saved")}
                </Text>
              </If>
            </View>
            <View class="flex-row items-center gap-1">
              <TextField
                class="flex-1"
                testID="settings-qwen-api-key"
                value={fields.qwenApiKey()}
                placeholder={savedQwenKey() ? t("settings.saved_key_placeholder") : "sk-..."}
                accessibilityLabel={t("settings.tts_qwen_api_key")}
                onChange={changeQwenKey}
              />
              <Button
                testID="settings-qwen-api-key-clear"
                size="sm"
                variant="outline"
                disabled={!savedQwenKey()}
                onPress={clearQwenKey}
              >
                <Text class="text-xs">{t("settings.api_key_clear")}</Text>
              </Button>
            </View>
          </View>
          <Field label={t("settings.tts_qwen_model")}>
            <TextField
              testID="settings-qwen-model"
              value={fields.qwenModel()}
              placeholder="qwen3-tts-flash"
              accessibilityLabel={t("settings.tts_qwen_model")}
              onChange={(value) => fields.qwenModel.set(value)}
            />
          </Field>
          <Field label={t("settings.tts_qwen_voice")}>
            <TextField
              testID="settings-qwen-voice"
              value={fields.qwenVoice()}
              placeholder="Cherry"
              accessibilityLabel={t("settings.tts_qwen_voice")}
              onChange={(value) => fields.qwenVoice.set(value)}
            />
          </Field>
          <Field label={t("settings.tts_qwen_clone_target")}>
            <TextField
              testID="settings-qwen-clone-target"
              value={fields.qwenCloneTarget()}
              placeholder="qwen3-tts-vc-2026-01-22"
              accessibilityLabel={t("settings.tts_qwen_clone_target")}
              onChange={(value) => fields.qwenCloneTarget.set(value)}
            />
          </Field>
        </View>
      </If>
      <If when={provider() === "fish"}>
        <View testID="settings-tts-fish-fields" class="gap-3">
          <Field label={t("settings.tts_fish_base_url")}>
            <TextField
              testID="settings-tts-fish-base-url"
              value={fields.baseUrl()}
              placeholder="https://api.fish.audio"
              accessibilityLabel={t("settings.tts_fish_base_url")}
              onChange={(value) => fields.baseUrl.set(value)}
            />
          </Field>
          <View class="gap-1">
            <View class="flex-row items-center gap-2">
              <Text class="text-xs font-medium text-foreground">{t("settings.tts_fish_api_key")}</Text>
              <If when={savedKey()}>
                <Text
                  testID="settings-tts-fish-api-key-status"
                  class="rounded-full bg-muted px-2 py-0.5 text-xs text-gold"
                >
                  {t("settings.api_key_saved")}
                </Text>
              </If>
            </View>
            <View class="flex-row items-center gap-1">
              <TextField
                class="flex-1"
                testID="settings-tts-fish-api-key"
                value={fields.apiKey()}
                placeholder={savedKey() ? t("settings.saved_key_placeholder") : "sk-..."}
                accessibilityLabel={t("settings.tts_fish_api_key")}
                onChange={changeApiKey}
              />
              <Button
                testID="settings-tts-fish-api-key-clear"
                size="sm"
                variant="outline"
                disabled={!savedKey()}
                onPress={clearApiKey}
              >
                <Text class="text-xs">{t("settings.api_key_clear")}</Text>
              </Button>
            </View>
          </View>
          <Field label={t("settings.tts_fish_model")}>
            <TextField
              testID="settings-fish-model"
              value={fields.fishModel()}
              placeholder="s2.1-pro-free"
              accessibilityLabel={t("settings.tts_fish_model")}
              onChange={(value) => fields.fishModel.set(value)}
            />
          </Field>
          <Field label={t("settings.tts_fish_voice")}>
            <TextField
              testID="settings-fish-voice"
              value={fields.fishVoice()}
              placeholder="reference_id"
              accessibilityLabel={t("settings.tts_fish_voice")}
              onChange={(value) => fields.fishVoice.set(value)}
            />
          </Field>
        </View>
      </If>
      <If when={provider() === "voicevox"}>
        <View testID="settings-tts-voicevox-fields" class="gap-3">
          <Field label={t("settings.tts_voicevox_url")} hint={t("settings.tts_local_engine_hint")}>
            <TextField
              testID="settings-voicevox-base-url"
              value={fields.voicevoxBaseUrl()}
              placeholder="http://127.0.0.1:50021/"
              accessibilityLabel={t("settings.tts_voicevox_url")}
              onChange={(value) => fields.voicevoxBaseUrl.set(value)}
            />
          </Field>
          <Field label={t("settings.tts_voicevox_voice")}>
            <TextField
              testID="settings-voicevox-voice"
              value={fields.voicevoxVoice()}
              placeholder="0"
              accessibilityLabel={t("settings.tts_voicevox_voice")}
              onChange={(value) => fields.voicevoxVoice.set(value)}
            />
          </Field>
        </View>
      </If>
      <If when={provider() === "aivis"}>
        <View testID="settings-tts-aivis-fields" class="gap-3">
          <Field label={t("settings.tts_aivis_url")} hint={t("settings.tts_local_engine_hint")}>
            <TextField
              testID="settings-aivis-base-url"
              value={fields.aivisBaseUrl()}
              placeholder="http://127.0.0.1:10101/"
              accessibilityLabel={t("settings.tts_aivis_url")}
              onChange={(value) => fields.aivisBaseUrl.set(value)}
            />
          </Field>
          <Field label={t("settings.tts_aivis_voice")}>
            <TextField
              testID="settings-aivis-voice"
              value={fields.aivisVoice()}
              placeholder="0"
              accessibilityLabel={t("settings.tts_aivis_voice")}
              onChange={(value) => fields.aivisVoice.set(value)}
            />
          </Field>
        </View>
      </If>

      <View class="flex-row gap-2">
        <Button testID="settings-tts-test-voice" variant="outline" disabled={testing()} onPress={testVoice}>
          <Text class="text-sm">{testing() ? t("settings.testing_voice") : t("settings.test_voice")}</Text>
        </Button>
        <Button testID="settings-tts-save" variant="default" onPress={save}>
          <Text class="text-sm font-medium">{t("settings.save")}</Text>
        </Button>
      </View>
    </View>
  );
}
