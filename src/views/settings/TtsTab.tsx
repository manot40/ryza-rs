// Settings tab "TTS": unified OpenAI-compatible provider (single base URL, API
// key, model list from `/models` with detected-wire badge and auto-filled
// wireStyle/modelFamily), voice mode, plus Qwen, Fish, VOICEVOX and AivisSpeech
// fields. There is no separate `openai-speech` provider or manual
// `provider_style` toggle (see docs/superpowers/specs/2026-12-18-tts-auto-detect-and-irodori-v5-design.md).
import { linkedSignal, signal, Text, View } from "nsh";
import {
  RyzaSettings,
  type TtsProbedModelSnapshot,
  type TtsSettingsInput,
} from "core";
import { t } from "../../i18n";
import { toast } from "../../state/toast";
import { Button, Segmented, TextField } from "../../ui";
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
  const wireStyle = linkedSignal(() => props.form()?.ttsWireStyle ?? "auto");
  const baseUrl = linkedSignal(() => props.form()?.ttsBaseUrl ?? "");
  const apiKey = linkedSignal<string>(() => {
    props.form();
    return "";
  });
  const clearingKey = linkedSignal(() => {
    props.form();
    return false;
  });
  const mode = linkedSignal<VoiceMode>(() => asMode(props.form()?.ttsMode ?? "clone"));
  const model = linkedSignal(() => props.form()?.ttsModel ?? "");
  const modelFamily = linkedSignal(() => props.form()?.ttsModelFamily ?? "");
  const presetVoice = linkedSignal(() => props.form()?.ttsPresetVoice ?? "");
  const reference = linkedSignal(() => props.form()?.ttsReference ?? "");
  const styleHint = linkedSignal(() => props.form()?.ttsStyleHint ?? "");
  const qwenBaseUrl = linkedSignal(() => props.form()?.ttsQwenBaseUrl ?? "");
  const qwenApiKey = linkedSignal<string>(() => {
    props.form();
    return "";
  });
  const qwenClearingKey = linkedSignal(() => {
    props.form();
    return false;
  });
  const qwenModel = linkedSignal(() => props.form()?.ttsQwenModel ?? "");
  const qwenVoice = linkedSignal(() => props.form()?.ttsQwenVoice ?? "");
  const qwenCloneTarget = linkedSignal(() => props.form()?.ttsQwenCloneTarget ?? "");
  const fishModel = linkedSignal(() => props.form()?.ttsFishModel ?? "");
  const fishVoice = linkedSignal(() => props.form()?.ttsFishVoice ?? "");
  const voicevoxBaseUrl = linkedSignal(() => props.form()?.ttsVoicevoxBaseUrl ?? "");
  const voicevoxVoice = linkedSignal(() => props.form()?.ttsVoicevoxVoice ?? "");
  const aivisBaseUrl = linkedSignal(() => props.form()?.ttsAivisBaseUrl ?? "");
  const aivisVoice = linkedSignal(() => props.form()?.ttsAivisVoice ?? "");
  const models = signal<TtsProbedModelSnapshot[]>([]);
  const detectedWire = signal("auto");
  const probing = signal(false);
  const testing = signal(false);

  const changeApiKey = (value: string) => {
    apiKey.set(value);
    if (value.length > 0) clearingKey.set(false);
  };
  const clearApiKey = () => {
    apiKey.set("");
    clearingKey.set(true);
  };
  const changeQwenKey = (value: string) => {
    qwenApiKey.set(value);
    if (value.length > 0) qwenClearingKey.set(false);
  };
  const clearQwenKey = () => {
    qwenApiKey.set("");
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
    void RyzaSettings.probeTtsModels(baseUrl().trim(), apiKey().trim(), !clearingKey())
      .then((result) => {
        models.set(result.models);
        detectedWire.set(result.detectedWireStyle);
        if (result.detectedWireStyle !== "auto") wireStyle.set(result.detectedWireStyle);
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
    model.set(entry.id);
    modelFamily.set(family);
    wireStyle.set(modelWire(entry.id, family, detectedWire()));
  };

  const wireLabel = () => {
    switch (wireStyle()) {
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

  const testVoice = () => {
    if (testing()) return;
    testing.set(true);
    toast.show(t("settings.testing_voice"));
    void RyzaSettings.testTtsVoice("")
      .then((result) => {
        toast.show(result === "ok" ? t("settings.tts_test_ok") : result);
      })
      .catch((error: unknown) => {
        toast.error(t("settings.tts_test_failed", { p0: String(error) }));
      })
      .finally(() => testing.set(false));
  };

  const save = () => {
    const input: TtsSettingsInput = {
      provider: provider(),
      wireStyle: wireStyle(),
      baseUrl: baseUrl().trim(),
      apiKey: apiKey().trim(),
      clearApiKey: clearingKey(),
      mode: mode(),
      model: model().trim(),
      modelFamily: modelFamily().trim(),
      presetVoice: presetVoice().trim(),
      reference: reference().trim(),
      styleHint: styleHint().trim(),
      qwenBaseUrl: qwenBaseUrl().trim(),
      qwenApiKey: qwenApiKey().trim(),
      qwenClearApiKey: qwenClearingKey(),
      qwenModel: qwenModel().trim(),
      qwenVoice: qwenVoice().trim(),
      qwenCloneTarget: qwenCloneTarget().trim(),
      fishModel: fishModel().trim(),
      fishVoice: fishVoice().trim(),
      voicevoxBaseUrl: voicevoxBaseUrl().trim(),
      voicevoxVoice: voicevoxVoice().trim(),
      aivisBaseUrl: aivisBaseUrl().trim(),
      aivisVoice: aivisVoice().trim(),
    };
    void RyzaSettings.saveTts(input)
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
          value={baseUrl()}
          placeholder="http://127.0.0.1:1234/v1"
          accessibilityLabel={t("settings.base_url")}
          onChange={(value) => baseUrl.set(value)}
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
            value={apiKey()}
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
        <View testID="settings-tts-models" class="gap-2">
          <Text class="text-xs font-medium text-muted-foreground">{t("settings.tts_models_label")}</Text>
          <View class="flex-row flex-wrap gap-1">
            <Each of={models()} key="index">
              {(entry, index) => (
                <Button
                  testID={`settings-tts-model-option-${index()}`}
                  size="sm"
                  variant={model() === entry().id ? "default" : "outline"}
                  selected={model() === entry().id}
                  onPress={() => pickModel(entry())}
                >
                  <Text class="text-xs">
                    {entry().family ? `${entry().id} · ${entry().family}` : entry().id}
                  </Text>
                </Button>
              )}
            </Each>
          </View>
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
          value={model()}
          placeholder="irodori-tts-v5"
          accessibilityLabel={t("settings.tts_model_id")}
          onChange={(value) => model.set(value)}
        />
      </Field>
      <If when={mode() === "preset"}>
        <Field label={t("settings.tts_preset_voice")}>
          <TextField
            testID="settings-tts-preset-voice"
            value={presetVoice()}
            placeholder="Chloe"
            accessibilityLabel={t("settings.tts_preset_voice")}
            onChange={(value) => presetVoice.set(value)}
          />
        </Field>
      </If>
      <If when={mode() === "clone"}>
        <Field label={t("settings.tts_reference_audio")}>
          <TextField
            testID="settings-tts-reference"
            value={reference()}
            placeholder="assets/voice/ryza_wav/prologue_08.wav"
            accessibilityLabel={t("settings.tts_reference_audio")}
            onChange={(value) => reference.set(value)}
          />
        </Field>
      </If>
      <Field label={t("settings.tts_style_hint")}>
        <TextField
          testID="settings-tts-style-hint"
          value={styleHint()}
          placeholder={t("settings.tts_style_hint_placeholder")}
          accessibilityLabel={t("settings.tts_style_hint")}
          onChange={(value) => styleHint.set(value)}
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
              value={qwenBaseUrl()}
              placeholder="https://dashscope.aliyuncs.com"
              accessibilityLabel={t("settings.tts_qwen_base_url")}
              onChange={(value) => qwenBaseUrl.set(value)}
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
                value={qwenApiKey()}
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
              value={qwenModel()}
              placeholder="qwen3-tts-flash"
              accessibilityLabel={t("settings.tts_qwen_model")}
              onChange={(value) => qwenModel.set(value)}
            />
          </Field>
          <Field label={t("settings.tts_qwen_voice")}>
            <TextField
              testID="settings-qwen-voice"
              value={qwenVoice()}
              placeholder="Cherry"
              accessibilityLabel={t("settings.tts_qwen_voice")}
              onChange={(value) => qwenVoice.set(value)}
            />
          </Field>
          <Field label={t("settings.tts_qwen_clone_target")}>
            <TextField
              testID="settings-qwen-clone-target"
              value={qwenCloneTarget()}
              placeholder="qwen3-tts-vc-2026-01-22"
              accessibilityLabel={t("settings.tts_qwen_clone_target")}
              onChange={(value) => qwenCloneTarget.set(value)}
            />
          </Field>
        </View>
      </If>
      <If when={provider() === "fish"}>
        <View testID="settings-tts-fish-fields" class="gap-3">
          <Field label={t("settings.tts_fish_base_url")}>
            <TextField
              testID="settings-tts-fish-base-url"
              value={baseUrl()}
              placeholder="https://api.fish.audio"
              accessibilityLabel={t("settings.tts_fish_base_url")}
              onChange={(value) => baseUrl.set(value)}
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
                value={apiKey()}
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
              value={fishModel()}
              placeholder="s2.1-pro-free"
              accessibilityLabel={t("settings.tts_fish_model")}
              onChange={(value) => fishModel.set(value)}
            />
          </Field>
          <Field label={t("settings.tts_fish_voice")}>
            <TextField
              testID="settings-fish-voice"
              value={fishVoice()}
              placeholder="reference_id"
              accessibilityLabel={t("settings.tts_fish_voice")}
              onChange={(value) => fishVoice.set(value)}
            />
          </Field>
        </View>
      </If>
      <If when={provider() === "voicevox"}>
        <View testID="settings-tts-voicevox-fields" class="gap-3">
          <Field label={t("settings.tts_voicevox_url")} hint={t("settings.tts_local_engine_hint")}>
            <TextField
              testID="settings-voicevox-base-url"
              value={voicevoxBaseUrl()}
              placeholder="http://127.0.0.1:50021/"
              accessibilityLabel={t("settings.tts_voicevox_url")}
              onChange={(value) => voicevoxBaseUrl.set(value)}
            />
          </Field>
          <Field label={t("settings.tts_voicevox_voice")}>
            <TextField
              testID="settings-voicevox-voice"
              value={voicevoxVoice()}
              placeholder="0"
              accessibilityLabel={t("settings.tts_voicevox_voice")}
              onChange={(value) => voicevoxVoice.set(value)}
            />
          </Field>
        </View>
      </If>
      <If when={provider() === "aivis"}>
        <View testID="settings-tts-aivis-fields" class="gap-3">
          <Field label={t("settings.tts_aivis_url")} hint={t("settings.tts_local_engine_hint")}>
            <TextField
              testID="settings-aivis-base-url"
              value={aivisBaseUrl()}
              placeholder="http://127.0.0.1:10101/"
              accessibilityLabel={t("settings.tts_aivis_url")}
              onChange={(value) => aivisBaseUrl.set(value)}
            />
          </Field>
          <Field label={t("settings.tts_aivis_voice")}>
            <TextField
              testID="settings-aivis-voice"
              value={aivisVoice()}
              placeholder="0"
              accessibilityLabel={t("settings.tts_aivis_voice")}
              onChange={(value) => aivisVoice.set(value)}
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
