// Settings tab "Language": four independent language selectors — UI strings,
// shipped recorded-voice packs, Ryza replies and TTS speech. Each change
// persists all four through `RyzaSettings.saveLang`; UI language also switches
// the active catalog through `setLocale`.
import { linkedSignal, Text } from 'nsh';
import { RyzaSettings, type LangSettingsInput } from 'core';
import { setLocale, t } from '../../i18n';
import {
  asOption,
  ChoiceGroup,
  langOptions,
  LLM_LANGS,
  TTS_LANGS,
  UI_LANGS,
  VOICE_LANGS,
  type LlmLang,
  type TtsLang,
  type UiLang,
  type VoiceLang,
} from '../../components/lang-choices';
import { toast } from '../../state/toast';
import { Section } from '../ViewPanel';
import { SettingsTabLayout } from './Field';
import type { SettingsTabProps } from './types';

export function LangTab(props: SettingsTabProps) {
  const uiLang = linkedSignal<UiLang>(() => asOption(props.form()?.uiLang ?? 'en', UI_LANGS, 'en'));
  const voiceLang = linkedSignal<VoiceLang>(() =>
    asOption(props.form()?.voiceLang ?? 'auto', VOICE_LANGS, 'auto')
  );
  const llmLang = linkedSignal<LlmLang>(() => asOption(props.form()?.llmLang ?? 'auto', LLM_LANGS, 'auto'));
  const ttsLang = linkedSignal<TtsLang>(() => asOption(props.form()?.ttsLang ?? 'auto', TTS_LANGS, 'auto'));

  // Saves are serialized so rapid selector changes never clobber the drafts
  // with an older form refresh.
  let queue: Promise<void> = Promise.resolve();
  const persist = () => {
    const input: LangSettingsInput = {
      uiLang: uiLang(),
      voiceLang: voiceLang(),
      llmLang: llmLang(),
      ttsLang: ttsLang(),
    };
    queue = queue
      .catch(() => undefined)
      .then(() => RyzaSettings.saveLang(input))
      .then(() => props.refresh())
      .then(() => {
        toast.show(t('settings.lang_saved'));
      })
      .catch((error: unknown) => {
        toast.error(String(error));
      });
  };

  const changeUi = (value: UiLang) => {
    uiLang.set(value);
    setLocale(value);
    persist();
  };

  const options = () => langOptions('settings-lang');

  return (
    <SettingsTabLayout testID="settings-tab-panel-lang">
      <Section title={t('settings.lang_section')}>
        <Text class="text-xs text-muted-foreground">{t('settings.lang_hint')}</Text>
        <ChoiceGroup<UiLang>
          label={t('settings.lang_ui')}
          value={uiLang()}
          options={options().ui}
          onChange={changeUi}
        />
        <ChoiceGroup<VoiceLang>
          label={t('settings.lang_voice')}
          value={voiceLang()}
          options={options().voice}
          onChange={(value) => {
            voiceLang.set(value);
            persist();
          }}
        />
        <ChoiceGroup<LlmLang>
          label={t('settings.lang_llm')}
          value={llmLang()}
          options={options().llm}
          onChange={(value) => {
            llmLang.set(value);
            persist();
          }}
        />
        <ChoiceGroup<TtsLang>
          label={t('settings.lang_tts')}
          value={ttsLang()}
          options={options().tts}
          onChange={(value) => {
            ttsLang.set(value);
            persist();
          }}
        />
      </Section>
    </SettingsTabLayout>
  );
}
