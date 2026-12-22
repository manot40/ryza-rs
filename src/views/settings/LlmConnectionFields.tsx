// One chat LLM connection (base URL, API key, model, Fetch Models and Test),
// used for the main LLM and for the translator, whose blank fields inherit
// from the main one exactly as they do at runtime.
import { linkedSignal, signal, Text, View, type Signal } from 'nsh';
import { RyzaSettings } from 'core';
import { t } from '../../i18n';
import { toast } from '../../state/toast';
import { Button } from '../../ui';
import { ApiKeyField, keyDraft, type KeyDraft } from './ApiKeyField';
import { TextSetting } from './Field';
import { ModelField } from './ModelField';
import type { SettingsTabProps } from './types';

export interface LlmDraft {
  /** Which stored key `RyzaSettings` falls back to. */
  owner: 'llm' | 'translator';
  baseUrl: Signal<string>;
  key: KeyDraft;
  model: Signal<string>;
}

export function llmDraft(form: SettingsTabProps['form'], owner: LlmDraft['owner']): LlmDraft {
  const main = owner === 'llm';
  return {
    owner,
    baseUrl: linkedSignal(() => form()?.[main ? 'baseUrl' : 'translatorBaseUrl'] ?? ''),
    key: keyDraft(form, main ? 'hasApiKey' : 'hasTranslatorApiKey'),
    model: linkedSignal(() => form()?.[main ? 'model' : 'translatorModel'] ?? ''),
  };
}

export interface LlmConnectionFieldsProps {
  /** Test-id prefix (`settings-llm`, `settings-translator`). */
  prefix: string;
  draft: LlmDraft;
  /** The connection that fills in this one's blank fields. */
  inherit?: LlmDraft;
}

export function LlmConnectionFields(props: LlmConnectionFieldsProps) {
  const testing = signal(false);

  const baseUrl = () => props.draft.baseUrl().trim() || (props.inherit?.baseUrl().trim() ?? '');
  const model = () => props.draft.model().trim() || (props.inherit?.model().trim() ?? '');
  /** The typed key and the stored key to fall back to (`''` for none). */
  const credentials = (): [string, string] => {
    const own = props.draft.key.value() !== '' || props.draft.key.saved();
    const source = own ? props.draft : (props.inherit ?? props.draft);
    return [source.key.value(), source.key.saved() ? source.owner : ''];
  };

  const fetchModels = async () => {
    const ids = await RyzaSettings.fetchLlmModels(baseUrl(), ...credentials());
    return ids.map((id) => ({ value: id, title: id }));
  };

  const runTest = () => {
    if (testing()) return;
    testing.set(true);
    toast.show(t('settings.testing_llm'));
    void RyzaSettings.testLlmConnection(baseUrl(), ...credentials(), model())
      .then(() => toast.show(t('settings.llm_test_ok')))
      .catch((error: unknown) => {
        toast.error(t('settings.llm_test_failed', { p0: String(error) }));
      })
      .finally(() => testing.set(false));
  };

  return (
    <View class="gap-3">
      <TextSetting
        testID={`${props.prefix}-base-url`}
        label={t('settings.base_url')}
        hint={props.inherit && t('settings.inherit_hint')}
        placeholder={props.inherit?.baseUrl() || 'https://api.openai.com/v1'}
        draft={props.draft.baseUrl}
      />
      <ApiKeyField
        testID={`${props.prefix}-api-key`}
        label={t('settings.api_key')}
        hint={t('settings.api_key_stored')}
        draft={props.draft.key}
      />
      <ModelField
        prefix={props.prefix}
        label={t('settings.model')}
        value={props.draft.model()}
        placeholder={props.inherit?.model() || 'gpt-4o-mini'}
        hint={props.inherit && t('settings.inherit_hint')}
        endpoint={baseUrl()}
        blankLabel={props.inherit && t('settings.inherit_model')}
        fetchModels={fetchModels}
        onChange={(value) => props.draft.model.set(value)}>
        <Button
          testID={`${props.prefix}-test-connection`}
          size="sm"
          variant="outline"
          disabled={testing()}
          onPress={runTest}>
          <Text class="text-xs">{testing() ? t('settings.testing_llm') : t('settings.test_llm')}</Text>
        </Button>
      </ModelField>
    </View>
  );
}
