// Settings tab "LLM": chat endpoint + generation controls, collapsible
// translator LLM override, and memory summary knobs.
import { linkedSignal, signal, Text, View } from "nsh";
import { RyzaSettings, type LlmSettingsInput } from "core";
import { t } from "../../i18n";
import { toast } from "../../state/toast";
import { Button, Disclosure, Segmented, Slider, Switch, TextField } from "../../ui";
import { Section } from "../ViewPanel";
import { Field } from "./Field";
import { LlmConnectionFields } from "./LlmConnectionFields";
import { parseInteger, type SettingsTabProps } from "./types";

const REASONING = [
  { value: "provider-default", key: "settings.reasoning_provider_default" },
  { value: "none", key: "settings.reasoning_none" },
  { value: "minimal", key: "settings.reasoning_minimal" },
  { value: "low", key: "settings.reasoning_low" },
  { value: "medium", key: "settings.reasoning_medium" },
  { value: "high", key: "settings.reasoning_high" },
] as const;

export function LlmTab(props: SettingsTabProps) {
  const baseUrl = linkedSignal(() => props.form()?.baseUrl ?? "");
  const apiKey = linkedSignal<string>(() => {
    props.form();
    return "";
  });
  const clearingKey = linkedSignal(() => {
    props.form();
    return false;
  });
  const model = linkedSignal(() => props.form()?.model ?? "");
  const temperature = linkedSignal(() => props.form()?.temperature ?? 0.9);
  const maxTokens = linkedSignal(() => String(props.form()?.maxTokens ?? 600));
  const historyTurns = linkedSignal(() => String(props.form()?.historyTurns ?? 12));
  const contextWindow = linkedSignal(() => String(props.form()?.contextWindow ?? 0));
  const reasoning = linkedSignal(() => props.form()?.reasoning ?? "provider-default");
  const translatorBaseUrl = linkedSignal(() => props.form()?.translatorBaseUrl ?? "");
  const translatorApiKey = linkedSignal<string>(() => {
    props.form();
    return "";
  });
  const translatorClearingKey = linkedSignal(() => {
    props.form();
    return false;
  });
  const translatorModel = linkedSignal(() => props.form()?.translatorModel ?? "");
  const translatorOpen = signal(false);
  const memoryEnabled = linkedSignal(() => props.form()?.memoryEnabled ?? true);
  const memoryTurns = linkedSignal(() => String(props.form()?.memoryTurnsPerSession ?? 10));
  const memorySessionCap = linkedSignal(() => String(props.form()?.memorySessionCap ?? 8));
  const memorySummaryCap = linkedSignal(() => String(props.form()?.memorySummaryCap ?? 8));

  const changeApiKey = (value: string) => {
    apiKey.set(value);
    if (value.length > 0) clearingKey.set(false);
  };
  const clearApiKey = () => {
    apiKey.set("");
    clearingKey.set(true);
  };
  const changeTranslatorKey = (value: string) => {
    translatorApiKey.set(value);
    if (value.length > 0) translatorClearingKey.set(false);
  };
  const clearTranslatorKey = () => {
    translatorApiKey.set("");
    translatorClearingKey.set(true);
  };

  const save = () => {
    const input: LlmSettingsInput = {
      baseUrl: baseUrl().trim(),
      apiKey: apiKey().trim(),
      clearApiKey: clearingKey(),
      model: model().trim(),
      temperature: temperature(),
      maxTokens: parseInteger(maxTokens(), 600),
      historyTurns: parseInteger(historyTurns(), 12),
      contextWindow: parseInteger(contextWindow(), 0),
      reasoning: reasoning(),
      translatorBaseUrl: translatorBaseUrl().trim(),
      translatorApiKey: translatorApiKey().trim(),
      translatorClearApiKey: translatorClearingKey(),
      translatorModel: translatorModel().trim(),
      memoryEnabled: memoryEnabled(),
      memoryTurnsPerSession: parseInteger(memoryTurns(), 10),
      memorySessionCap: parseInteger(memorySessionCap(), 8),
      memorySummaryCap: parseInteger(memorySummaryCap(), 8),
    };
    void RyzaSettings.saveLlm(input)
      .then(() => {
        toast.show(t("settings.saved"));
        return props.refresh();
      })
      .catch((error: unknown) => toast.error(String(error)));
  };

  const savedKey = () => {
    const snapshot = props.form();
    return (!clearingKey() && snapshot?.hasApiKey) ?? false;
  };
  const savedTranslatorKey = () => {
    const snapshot = props.form();
    return (!translatorClearingKey() && snapshot?.hasTranslatorApiKey) ?? false;
  };

  return (
    <View testID="settings-tab-panel-llm" class="gap-3">
      <Section title={t("settings.llm_section")}>
        <LlmConnectionFields
          prefix="settings-llm"
          baseUrl={baseUrl()}
          apiKey={apiKey()}
          model={model()}
          hasApiKey={savedKey()}
          fetchModels={() =>
            RyzaSettings.fetchLlmModels(baseUrl().trim(), apiKey().trim(), !clearingKey())
          }
          testConnection={() =>
            RyzaSettings.testLlmConnection(
              baseUrl().trim(),
              apiKey().trim(),
              !clearingKey(),
              model().trim(),
            )
          }
          onBaseUrlChange={(value) => baseUrl.set(value)}
          onModelChange={(value) => model.set(value)}
          onApiKeyChange={changeApiKey}
          onClearApiKey={clearApiKey}
        />
        <Slider
          testID="settings-llm-temperature"
          label={t("settings.temperature")}
          value={temperature()}
          min={0}
          max={2}
          step={0.05}
          format={(value) => value.toFixed(2)}
          onChange={(value) => temperature.set(value)}
        />
        <View class="flex-row gap-2">
          <Field label={t("settings.max_tokens")}>
            <TextField
              class="w-36"
              testID="settings-llm-max-tokens"
              value={maxTokens()}
              accessibilityLabel={t("settings.max_tokens")}
              onChange={(value) => maxTokens.set(value)}
            />
          </Field>
          <Field label={t("settings.history_turns")}>
            <TextField
              class="w-36"
              testID="settings-llm-history-turns"
              value={historyTurns()}
              accessibilityLabel={t("settings.history_turns")}
              onChange={(value) => historyTurns.set(value)}
            />
          </Field>
        </View>
        <Field label={t("settings.context_window")} hint={t("settings.context_window_auto")}>
          <TextField
            testID="settings-llm-context-window"
            value={contextWindow()}
            placeholder="0"
            accessibilityLabel={t("settings.context_window")}
            onChange={(value) => contextWindow.set(value)}
          />
        </Field>
        <Segmented<string>
          testID="settings-llm-reasoning"
          scrollable
          accessibilityLabel={t("settings.reasoning_effort")}
          value={reasoning()}
          onChange={(value) => reasoning.set(value)}
          options={REASONING.map((option) => ({
            value: option.value,
            label: t(option.key),
            testID: `settings-llm-reasoning-${option.value}`,
          }))}
        />
        <Text class="text-xs text-muted-foreground">{t("settings.reasoning_hint")}</Text>
      </Section>

      <Disclosure
        open={translatorOpen()}
        onToggle={() => translatorOpen.set(!translatorOpen())}
        label={t("settings.translator_section")}
        triggerTestID="settings-translator-toggle"
        testID="settings-translator-section"
      >
        <LlmConnectionFields
          prefix="settings-translator"
          baseUrl={translatorBaseUrl()}
          apiKey={translatorApiKey()}
          model={translatorModel()}
          hasApiKey={savedTranslatorKey()}
          baseUrlHint={t("settings.inherit_hint")}
          modelHint={t("settings.inherit_hint")}
          fetchModels={() =>
            RyzaSettings.fetchLlmModels(
              translatorBaseUrl().trim(),
              translatorApiKey().trim(),
              !translatorClearingKey(),
            )
          }
          testConnection={() =>
            RyzaSettings.testLlmConnection(
              translatorBaseUrl().trim() || baseUrl().trim(),
              translatorApiKey().trim(),
              !translatorClearingKey(),
              translatorModel().trim() || model().trim(),
            )
          }
          onBaseUrlChange={(value) => translatorBaseUrl.set(value)}
          onModelChange={(value) => translatorModel.set(value)}
          onApiKeyChange={changeTranslatorKey}
          onClearApiKey={clearTranslatorKey}
        />
      </Disclosure>

      <Section title={t("settings.memory_section")}>
        <Switch
          testID="settings-memory-enabled"
          label={t("settings.memory_enabled")}
          checked={memoryEnabled()}
          onChange={(checked) => memoryEnabled.set(checked)}
        />
        <Text class="text-xs text-muted-foreground">{t("settings.memory_enabled_hint")}</Text>
        <View class="flex-row flex-wrap gap-2">
          <Field label={t("settings.memory_turns")}>
            <TextField
              class="w-28"
              testID="settings-memory-turns"
              value={memoryTurns()}
              accessibilityLabel={t("settings.memory_turns")}
              onChange={(value) => memoryTurns.set(value)}
            />
          </Field>
          <Field label={t("settings.memory_session_cap")}>
            <TextField
              class="w-28"
              testID="settings-memory-session-cap"
              value={memorySessionCap()}
              accessibilityLabel={t("settings.memory_session_cap")}
              onChange={(value) => memorySessionCap.set(value)}
            />
          </Field>
          <Field label={t("settings.memory_summary_cap")}>
            <TextField
              class="w-28"
              testID="settings-memory-summary-cap"
              value={memorySummaryCap()}
              accessibilityLabel={t("settings.memory_summary_cap")}
              onChange={(value) => memorySummaryCap.set(value)}
            />
          </Field>
        </View>
      </Section>

      <Button testID="settings-llm-save" variant="default" onPress={save}>
        <Text class="text-sm font-medium">{t("settings.save")}</Text>
      </Button>
    </View>
  );
}
