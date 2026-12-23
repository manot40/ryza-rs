// Settings tab "TTS": unified OpenAI-compatible provider (single base URL, API
// key, model list from `/models` with detected-wire badge and auto-filled
// wireStyle/modelFamily), voice mode, plus Qwen, Fish, VOICEVOX and AivisSpeech
// fields. There is no separate `openai-speech` provider or manual
// `provider_style` toggle (see docs/superpowers/specs/2026-12-18-tts-auto-detect-and-irodori-v5-design.md).
import { linkedSignal, signal, Text, View, type Signal } from 'nsh';
import {
  RyzaSettings,
  type SettingsFormSnapshot,
  type TtsProbedModelSnapshot,
  type TtsSettingsInput,
} from 'core';
import { t } from '../../i18n';
import { toast } from '../../state/toast';
import { Button, Segmented, Select } from '../../ui';
import { Section } from '../ViewPanel';
import { ApiKeyField, keyDraft } from './ApiKeyField';
import { SettingsTabLayout, TextSetting } from './Field';
import { ModelField } from './ModelField';
import type { SettingsTabProps } from './types';

const PROVIDERS = ['openai', 'qwen', 'fish', 'voicevox', 'aivis'] as const;
const MODES = ['clone', 'preset', 'off'] as const;

type Provider = (typeof PROVIDERS)[number];
type VoiceMode = (typeof MODES)[number];

const PROVIDER_LABEL_KEYS = {
  openai: 'settings.tts_provider_openai',
  qwen: 'settings.tts_provider_qwen',
  fish: 'settings.tts_provider_fish',
  voicevox: 'settings.tts_provider_voicevox',
  aivis: 'settings.tts_provider_aivis',
} as const;

const MODE_LABEL_KEYS = {
  clone: 'settings.tts_mode_clone',
  preset: 'settings.tts_mode_preset',
  off: 'settings.tts_mode_off',
} as const;

/** Draft text fields: input key -> settings snapshot key. */
const DRAFT_TEXT_FIELDS = {
  wireStyle: 'ttsWireStyle',
  baseUrl: 'ttsBaseUrl',
  model: 'ttsModel',
  modelFamily: 'ttsModelFamily',
  presetVoice: 'ttsPresetVoice',
  reference: 'ttsReference',
  styleHint: 'ttsStyleHint',
  qwenBaseUrl: 'ttsQwenBaseUrl',
  qwenModel: 'ttsQwenModel',
  qwenVoice: 'ttsQwenVoice',
  qwenCloneTarget: 'ttsQwenCloneTarget',
  fishModel: 'ttsFishModel',
  fishVoice: 'ttsFishVoice',
  voicevoxBaseUrl: 'ttsVoicevoxBaseUrl',
  voicevoxVoice: 'ttsVoicevoxVoice',
  aivisBaseUrl: 'ttsAivisBaseUrl',
  aivisVoice: 'ttsAivisVoice',
} as const satisfies Record<string, keyof SettingsFormSnapshot>;

function asProvider(raw: string): Provider {
  return PROVIDERS.find((provider) => provider === raw) ?? 'openai';
}

function asMode(raw: string): VoiceMode {
  return MODES.find((mode) => mode === raw) ?? 'clone';
}

/** Heuristic wire style for a picked model when `/models` did not detect one. */
function modelWire(modelId: string, family: string | null | undefined, detected: string): string {
  if (detected !== 'auto') return detected;
  const lower = modelId.toLowerCase();
  const fam = (family ?? '').trim().toLowerCase();
  if (fam.startsWith('irodori') || lower.includes('irodori-tts') || lower.includes('irodori_tts')) {
    return 'audio-cpp';
  }
  if (lower.includes('gpt-audio') || (lower.includes('gpt-4o') && lower.includes('audio'))) {
    return 'chat-audio';
  }
  return 'speech';
}

export function TtsTab(props: SettingsTabProps) {
  const provider = linkedSignal<Provider>(() => asProvider(props.form()?.ttsProvider ?? 'openai'));
  const mode = linkedSignal<VoiceMode>(() => asMode(props.form()?.ttsMode ?? 'clone'));
  const key = keyDraft(props.form, 'hasTtsApiKey');
  const qwenKey = keyDraft(props.form, 'hasQwenApiKey');
  const fields = Object.fromEntries(
    Object.entries(DRAFT_TEXT_FIELDS).map(([name, formKey]) => [
      name,
      linkedSignal(() => String(props.form()?.[formKey] ?? '')),
    ])
  ) as { [K in keyof typeof DRAFT_TEXT_FIELDS]: Signal<string> };
  const models = signal<TtsProbedModelSnapshot[]>([]);
  const detectedWire = signal('auto');
  const testing = signal(false);

  const fetchModels = async () => {
    const result = await RyzaSettings.probeTtsModels(fields.baseUrl().trim(), key.value(), key.saved());
    models.set(result.models);
    detectedWire.set(result.detectedWireStyle);
    if (result.detectedWireStyle !== 'auto') fields.wireStyle.set(result.detectedWireStyle);
    return result.models.map(({ id, family }) => ({ value: id, title: family ? `${id} · ${family}` : id }));
  };

  /** A listed model also sets its family and wire style; a typed one keeps them. */
  const changeModel = (id: string) => {
    fields.model.set(id);
    const entry = models().find((item) => item.id === id);
    if (!entry) return;
    fields.modelFamily.set(entry.family ?? '');
    fields.wireStyle.set(modelWire(id, entry.family, detectedWire()));
  };

  const wireLabel = () => {
    switch (fields.wireStyle()) {
      case 'audio-cpp':
        return t('settings.tts_wire_audio_cpp');
      case 'speech':
        return t('settings.tts_wire_speech');
      case 'chat-audio':
        return t('settings.tts_wire_chat_audio');
      default:
        return t('settings.tts_wire_auto');
    }
  };

  const buildInput = (): TtsSettingsInput => ({
    provider: provider(),
    mode: mode(),
    apiKey: key.value(),
    clearApiKey: key.clearing(),
    qwenApiKey: qwenKey.value(),
    qwenClearApiKey: qwenKey.clearing(),
    ...(Object.fromEntries(Object.entries(fields).map(([name, field]) => [name, field().trim()])) as Record<
      keyof typeof DRAFT_TEXT_FIELDS,
      string
    >),
  });

  const testVoice = () => {
    if (testing()) return;
    testing.set(true);
    toast.show(t('settings.testing_voice'));
    void RyzaSettings.testTtsVoice(buildInput())
      .then((result) => {
        toast.show(result === 'ok' ? t('settings.tts_test_ok') : result);
      })
      .catch((error: unknown) => {
        toast.error(t('settings.tts_test_failed', { p0: String(error) }));
      })
      .finally(() => testing.set(false));
  };

  const save = () => {
    void RyzaSettings.saveTts(buildInput())
      .then(() => {
        toast.show(t('settings.saved'));
        return props.refresh();
      })
      .catch((error: unknown) => toast.error(String(error)));
  };

  const openaiFields = () => (
    <View testID="settings-tts-openai-fields" class="gap-3">
      <TextSetting
        testID="settings-tts-base-url"
        label={t('settings.base_url')}
        hint={t('settings.tts_local_key_hint')}
        placeholder="http://127.0.0.1:1234/v1"
        draft={fields.baseUrl}
      />
      <ApiKeyField testID="settings-tts-api-key" label={t('settings.api_key')} draft={key} />
      <ModelField
        prefix="settings-tts"
        label={t('settings.tts_model_id')}
        value={fields.model()}
        placeholder="irodori-tts-v5"
        endpoint={fields.baseUrl().trim()}
        fetchModels={fetchModels}
        onChange={changeModel}>
        <Text
          testID="settings-tts-wire-badge"
          class="rounded-full bg-muted px-2 py-0.5 text-xs text-muted-foreground">
          {t('settings.tts_wire_detected', { p0: wireLabel() })}
        </Text>
      </ModelField>
      <Segmented<VoiceMode>
        testID="settings-tts-mode"
        accessibilityLabel={t('settings.tts_voice_mode')}
        value={mode()}
        onChange={(value) => mode.set(value)}
        options={MODES.map((value) => ({
          value,
          label: t(MODE_LABEL_KEYS[value]),
          testID: `settings-tts-mode-${value}`,
        }))}
      />
      <If when={mode() === 'preset'}>
        <TextSetting
          testID="settings-tts-preset-voice"
          label={t('settings.tts_preset_voice')}
          placeholder="Chloe"
          draft={fields.presetVoice}
        />
      </If>
      <If when={mode() === 'clone'}>
        <TextSetting
          testID="settings-tts-reference"
          label={t('settings.tts_reference_audio')}
          placeholder="assets/voice/ryza_wav/prologue_08.wav"
          draft={fields.reference}
        />
      </If>
      <TextSetting
        testID="settings-tts-style-hint"
        label={t('settings.tts_style_hint')}
        placeholder={t('settings.tts_style_hint_placeholder')}
        draft={fields.styleHint}
      />
    </View>
  );

  return (
    <SettingsTabLayout
      testID="settings-tab-panel-tts"
      footer={
        <>
          <Button testID="settings-tts-test-voice" variant="outline" disabled={testing()} onPress={testVoice}>
            <Text class="text-sm">{testing() ? t('settings.testing_voice') : t('settings.test_voice')}</Text>
          </Button>
          <Button testID="settings-tts-save" variant="default" onPress={save}>
            <Text class="text-sm font-medium">{t('settings.save')}</Text>
          </Button>
        </>
      }>
      <Section title={t('settings.tts_section')}>
        <Text class="text-xs text-muted-foreground">{t('settings.tts_provider')}</Text>
        <Select
          testID="settings-tts-provider"
          accessibilityLabel={t('settings.tts_provider')}
          value={provider()}
          onChange={(value) => {
            if (value) provider.set(asProvider(value));
          }}
          items={PROVIDERS.map((value) => ({
            value,
            title: t(PROVIDER_LABEL_KEYS[value]),
          }))}
        />

        <If when={provider() === 'openai'}>{openaiFields()}</If>
        <If when={provider() === 'qwen'}>
          <View testID="settings-tts-qwen-fields" class="gap-3">
            <TextSetting
              testID="settings-qwen-base-url"
              label={t('settings.tts_qwen_base_url')}
              placeholder="https://dashscope.aliyuncs.com"
              draft={fields.qwenBaseUrl}
            />
            <ApiKeyField
              testID="settings-qwen-api-key"
              label={t('settings.tts_qwen_api_key')}
              draft={qwenKey}
            />
            <TextSetting
              testID="settings-qwen-model"
              label={t('settings.tts_qwen_model')}
              placeholder="qwen3-tts-flash"
              draft={fields.qwenModel}
            />
            <TextSetting
              testID="settings-qwen-voice"
              label={t('settings.tts_qwen_voice')}
              placeholder="Cherry"
              draft={fields.qwenVoice}
            />
            <TextSetting
              testID="settings-qwen-clone-target"
              label={t('settings.tts_qwen_clone_target')}
              placeholder="qwen3-tts-vc-2026-01-22"
              draft={fields.qwenCloneTarget}
            />
          </View>
        </If>
        <If when={provider() === 'fish'}>
          <View testID="settings-tts-fish-fields" class="gap-3">
            <TextSetting
              testID="settings-tts-fish-base-url"
              label={t('settings.tts_fish_base_url')}
              placeholder="https://api.fish.audio"
              draft={fields.baseUrl}
            />
            <ApiKeyField
              testID="settings-tts-fish-api-key"
              label={t('settings.tts_fish_api_key')}
              draft={key}
            />
            <TextSetting
              testID="settings-fish-model"
              label={t('settings.tts_fish_model')}
              placeholder="s2.1-pro-free"
              draft={fields.fishModel}
            />
            <TextSetting
              testID="settings-fish-voice"
              label={t('settings.tts_fish_voice')}
              placeholder="reference_id"
              draft={fields.fishVoice}
            />
          </View>
        </If>
        <If when={provider() === 'voicevox'}>
          <View testID="settings-tts-voicevox-fields" class="gap-3">
            <TextSetting
              testID="settings-voicevox-base-url"
              label={t('settings.tts_voicevox_url')}
              hint={t('settings.tts_local_engine_hint')}
              placeholder="http://127.0.0.1:50021/"
              draft={fields.voicevoxBaseUrl}
            />
            <TextSetting
              testID="settings-voicevox-voice"
              label={t('settings.tts_voicevox_voice')}
              placeholder="0"
              draft={fields.voicevoxVoice}
            />
          </View>
        </If>
        <If when={provider() === 'aivis'}>
          <View testID="settings-tts-aivis-fields" class="gap-3">
            <TextSetting
              testID="settings-aivis-base-url"
              label={t('settings.tts_aivis_url')}
              hint={t('settings.tts_local_engine_hint')}
              placeholder="http://127.0.0.1:10101/"
              draft={fields.aivisBaseUrl}
            />
            <TextSetting
              testID="settings-aivis-voice"
              label={t('settings.tts_aivis_voice')}
              placeholder="0"
              draft={fields.aivisVoice}
            />
          </View>
        </If>
      </Section>
    </SettingsTabLayout>
  );
}
