// Settings tab "LLM": chat endpoint + generation controls, collapsible
// translator LLM override, and memory summary knobs.
import { linkedSignal, signal, Text, View } from 'nsh';
import { RyzaSettings, type LlmSettingsInput } from 'core';
import { t } from '../../i18n';
import { toast } from '../../state/toast';
import { Button, Disclosure, Select, Slider } from '../../ui';
import { Section } from '../ViewPanel';
import { Field, SettingsTabLayout, TextSetting, ToggleSetting } from './Field';
import { LlmConnectionFields, llmDraft } from './LlmConnectionFields';
import { parseInteger, type SettingsTabProps } from './types';

const REASONING = [
  { value: 'provider-default', key: 'settings.reasoning_provider_default' },
  { value: 'none', key: 'settings.reasoning_none' },
  { value: 'minimal', key: 'settings.reasoning_minimal' },
  { value: 'low', key: 'settings.reasoning_low' },
  { value: 'medium', key: 'settings.reasoning_medium' },
  { value: 'high', key: 'settings.reasoning_high' },
] as const;

export function LlmTab(props: SettingsTabProps) {
  const main = llmDraft(props.form, 'llm');
  const translator = llmDraft(props.form, 'translator');
  const temperature = linkedSignal(() => props.form()?.temperature ?? 0.9);
  const maxTokens = linkedSignal(() => String(props.form()?.maxTokens ?? 600));
  const historyTurns = linkedSignal(() => String(props.form()?.historyTurns ?? 12));
  const contextWindow = linkedSignal(() => String(props.form()?.contextWindow ?? 0));
  const reasoning = linkedSignal(() => props.form()?.reasoning ?? 'provider-default');
  const translatorReasoning = linkedSignal(() => props.form()?.translatorReasoning ?? 'low');
  const translatorOpen = signal(false);
  const memoryEnabled = linkedSignal(() => props.form()?.memoryEnabled ?? true);
  const memoryTurns = linkedSignal(() => String(props.form()?.memoryTurnsPerSession ?? 10));
  const memorySessionCap = linkedSignal(() => String(props.form()?.memorySessionCap ?? 8));
  const memorySummaryCap = linkedSignal(() => String(props.form()?.memorySummaryCap ?? 8));

  const save = () => {
    const input: LlmSettingsInput = {
      baseUrl: main.baseUrl().trim(),
      apiKey: main.key.value(),
      clearApiKey: main.key.clearing(),
      model: main.model().trim(),
      temperature: temperature(),
      maxTokens: parseInteger(maxTokens(), 600),
      historyTurns: parseInteger(historyTurns(), 12),
      contextWindow: parseInteger(contextWindow(), 0),
      reasoning: reasoning(),
      translatorBaseUrl: translator.baseUrl().trim(),
      translatorApiKey: translator.key.value(),
      translatorClearApiKey: translator.key.clearing(),
      translatorModel: translator.model().trim(),
      translatorReasoning: translatorReasoning(),
      memoryEnabled: memoryEnabled(),
      memoryTurnsPerSession: parseInteger(memoryTurns(), 10),
      memorySessionCap: parseInteger(memorySessionCap(), 8),
      memorySummaryCap: parseInteger(memorySummaryCap(), 8),
    };
    void RyzaSettings.saveLlm(input)
      .then(() => {
        toast.show(t('settings.saved'));
        return props.refresh();
      })
      .catch((error: unknown) => toast.error(String(error)));
  };

  return (
    <SettingsTabLayout
      testID="settings-tab-panel-llm"
      footer={
        <Button testID="settings-llm-save" variant="default" onPress={save}>
          <Text class="text-sm font-medium">{t('settings.save')}</Text>
        </Button>
      }>
      <Section title={t('settings.llm_section')}>
        <LlmConnectionFields prefix="settings-llm" draft={main} />
        <Slider
          testID="settings-llm-temperature"
          label={t('settings.temperature')}
          value={temperature()}
          min={0}
          max={2}
          step={0.05}
          format={(value) => value.toFixed(2)}
          onChange={(value) => temperature.set(value)}
        />
        <View class="flex-row gap-2">
          <TextSetting
            testID="settings-llm-max-tokens"
            label={t('settings.max_tokens')}
            class="flex-1"
            draft={maxTokens}
          />
          <TextSetting
            testID="settings-llm-history-turns"
            label={t('settings.history_turns')}
            class="flex-1"
            draft={historyTurns}
          />
        </View>
        <TextSetting
          testID="settings-llm-context-window"
          label={t('settings.context_window')}
          hint={t('settings.context_window_auto')}
          placeholder="0"
          draft={contextWindow}
        />
        <Field label={t('settings.reasoning_effort')} hint={t('settings.llm_reasoning_hint')}>
          <Select
            testID="settings-llm-reasoning"
            accessibilityLabel={t('settings.reasoning_effort')}
            value={reasoning()}
            onChange={(v) => v && reasoning.set(v)}
            items={REASONING.map((option) => ({
              value: option.value,
              title: t(option.key),
            }))}
          />
        </Field>
      </Section>

      <View class="rounded-(--radius) border border-border/60 bg-card/60 p-3">
        <Disclosure
          open={translatorOpen()}
          onToggle={() => translatorOpen.set(!translatorOpen())}
          label={t('settings.translator_section')}
          triggerTestID="settings-translator-toggle"
          testID="settings-translator-section">
          <View class="gap-3 pt-2">
            <LlmConnectionFields prefix="settings-translator" draft={translator} inherit={main} />
            <Field label={t('settings.reasoning_effort')} hint={t('settings.reasoning_hint')}>
              <Select
                testID="settings-translator-reasoning"
                accessibilityLabel={t('settings.reasoning_effort')}
                value={translatorReasoning()}
                onChange={(value) => {
                  if (value) translatorReasoning.set(value);
                }}
                items={REASONING.map((option) => ({
                  value: option.value,
                  title: t(option.key),
                }))}
              />
            </Field>
          </View>
        </Disclosure>
      </View>

      <Section title={t('settings.memory_section')}>
        <ToggleSetting
          testID="settings-memory-enabled"
          label={t('settings.memory_enabled')}
          hint={t('settings.memory_enabled_hint')}
          checked={memoryEnabled()}
          onChange={(checked) => memoryEnabled.set(checked)}
        />
        <If when={memoryEnabled()}>
          <View class="flex-row gap-2">
            <TextSetting
              testID="settings-memory-turns"
              label={t('settings.memory_turns')}
              class="flex-1"
              draft={memoryTurns}
            />
            <TextSetting
              testID="settings-memory-session-cap"
              label={t('settings.memory_session_cap')}
              class="flex-1"
              draft={memorySessionCap}
            />
            <TextSetting
              testID="settings-memory-summary-cap"
              label={t('settings.memory_summary_cap')}
              class="flex-1"
              draft={memorySummaryCap}
            />
          </View>
        </If>
      </Section>
    </SettingsTabLayout>
  );
}
