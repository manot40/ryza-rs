// The four independent language selectors shared by the Settings "Language"
// tab and the quick language sheet: UI strings, recorded voices, Ryza's reply
// text and TTS speech. Callers own the values and persistence.
import { Text, View } from 'nsh';
import { t } from '../i18n';
import { Button } from '../ui';

export type UiLang = 'en' | 'id' | 'ja' | 'zh';
export type VoiceLang = 'auto' | 'ja' | 'en' | 'zh-tw' | 'id' | 'hi' | 'pt-br';
export type LlmLang = 'auto' | 'en' | 'id' | 'ja' | 'zh';
export type TtsLang = 'auto' | 'ja' | 'en' | 'zh' | 'id';

export const UI_LANGS: readonly UiLang[] = ['en', 'id', 'ja', 'zh'];
export const VOICE_LANGS: readonly VoiceLang[] = ['auto', 'ja', 'en', 'zh-tw', 'id', 'hi', 'pt-br'];
export const LLM_LANGS: readonly LlmLang[] = ['auto', 'en', 'id', 'ja', 'zh'];
export const TTS_LANGS: readonly TtsLang[] = ['auto', 'ja', 'en', 'zh', 'id'];

/** Narrows a persisted language tag to the options of its selector. */
export function asOption<T extends string>(raw: string, values: readonly T[], fallback: T): T {
  return values.find((value) => value === raw) ?? fallback;
}

export interface Choice<T extends string> {
  value: T;
  label: string;
  testID: string;
}

/** A labelled row of mutually exclusive language buttons. */
export function ChoiceGroup<T extends string>(props: {
  label: string;
  value: T;
  options: readonly Choice<T>[];
  onChange: (value: T) => void;
}) {
  return (
    <View class="gap-1">
      <Text class="text-xs font-medium text-foreground">{props.label}</Text>
      <View class="flex-row flex-wrap gap-1">
        <Each of={[...props.options]} key={(option) => option.value}>
          {(option) => (
            <Button
              testID={option().testID}
              size="sm"
              variant={props.value === option().value ? 'default' : 'outline'}
              selected={props.value === option().value}
              onPress={() => props.onChange(option().value)}>
              <Text class="text-xs">{option().label}</Text>
            </Button>
          )}
        </Each>
      </View>
    </View>
  );
}

export function uiLabel(value: UiLang): string {
  switch (value) {
    case 'id':
      return t('settings.lang_id');
    case 'ja':
      return t('settings.lang_ja');
    case 'zh':
      return t('settings.lang_zh');
    default:
      return t('settings.lang_en');
  }
}

export function voiceLabel(value: VoiceLang): string {
  switch (value) {
    case 'auto':
      return t('settings.lang_auto');
    case 'ja':
      return t('settings.lang_ja');
    case 'en':
      return t('settings.lang_en');
    case 'zh-tw':
      return t('settings.lang_zh_tw');
    case 'id':
      return t('settings.lang_id');
    case 'hi':
      return t('settings.lang_hi');
    default:
      return t('settings.lang_pt_br');
  }
}

export function llmLabel(value: LlmLang): string {
  switch (value) {
    case 'auto':
      return t('settings.lang_auto');
    case 'en':
      return t('settings.lang_en');
    case 'id':
      return t('settings.lang_id');
    case 'ja':
      return t('settings.lang_ja');
    default:
      return t('settings.lang_zh');
  }
}

export function ttsLabel(value: TtsLang): string {
  switch (value) {
    case 'auto':
      return t('settings.lang_auto');
    case 'ja':
      return t('settings.lang_ja');
    case 'en':
      return t('settings.lang_en');
    case 'zh':
      return t('settings.lang_zh');
    default:
      return t('settings.lang_id');
  }
}

/** The option lists of all four selectors, test ids `<prefix>-<axis>-<value>`. */
export function langOptions(prefix: string) {
  return {
    ui: UI_LANGS.map((value) => ({ value, label: uiLabel(value), testID: `${prefix}-ui-${value}` })),
    voice: VOICE_LANGS.map((value) => ({
      value,
      label: voiceLabel(value),
      testID: `${prefix}-voice-${value}`,
    })),
    llm: LLM_LANGS.map((value) => ({ value, label: llmLabel(value), testID: `${prefix}-llm-${value}` })),
    tts: TTS_LANGS.map((value) => ({ value, label: ttsLabel(value), testID: `${prefix}-tts-${value}` })),
  };
}
