// Reusable OpenAI-compatible connection fields (base URL, API key with a
// saved-key indicator and Clear button, model field plus Fetch Models and
// selectable model chips) shared by the main and translator LLM sections.
import { signal, Text, View } from "nsh";
import { t } from "../../i18n";
import { toast } from "../../state/toast";
import { Button, Select, TextField } from "../../ui";

export interface LlmConnectionFieldsProps {
  /** Test-id prefix (`settings-llm`, `settings-translator`). */
  prefix: string;
  baseUrl: string;
  apiKey: string;
  model: string;
  /** A stored API key exists (and is not being cleared). */
  hasApiKey: boolean;
  baseUrlPlaceholder?: string;
  modelPlaceholder?: string;
  baseUrlHint?: string;
  modelHint?: string;
  /** Fetches model ids for the current draft endpoint/key. */
  fetchModels?: () => Promise<string[]>;
  /** Sends a lightweight test request to verify endpoint, key and model. */
  testConnection?: () => Promise<string>;
  onBaseUrlChange: (value: string) => void;
  onModelChange: (value: string) => void;
  onApiKeyChange: (value: string) => void;
  onClearApiKey: () => void;
}

export function LlmConnectionFields(props: LlmConnectionFieldsProps) {
  const models = signal<string[]>([]);
  const fetching = signal(false);
  const testing = signal(false);

  const runTest = () => {
    const check = props.testConnection;
    if (!check || testing()) return;
    testing.set(true);
    toast.show(t("settings.testing_llm"));
    void check()
      .then(() => {
        toast.show(t("settings.llm_test_ok"));
      })
      .catch((error: unknown) => {
        toast.error(t("settings.llm_test_failed", { p0: String(error) }));
      })
      .finally(() => testing.set(false));
  };

  const fetch = () => {
    const load = props.fetchModels;
    if (!load || fetching()) return;
    fetching.set(true);
    toast.show(t("settings.fetching_models"));
    void load()
      .then((list) => {
        models.set(list);
        toast.show(
          list.length > 0 ? t("settings.found_models", { p0: list.length }) : t("settings.no_models"),
        );
        if (list.length > 0 && !list.includes(props.model)) {
          const first = list[0];
          if (first) props.onModelChange(first);
        }
      })
      .catch((error: unknown) => {
        toast.error(t("settings.fetch_failed", { p0: String(error) }));
      })
      .finally(() => fetching.set(false));
  };

  return (
    <View class="gap-3">
      <View class="gap-1">
        <Text class="text-xs font-medium text-foreground">{t("settings.base_url")}</Text>
        <TextField
          testID={`${props.prefix}-base-url`}
          value={props.baseUrl}
          placeholder={props.baseUrlPlaceholder ?? "https://api.openai.com/v1"}
          accessibilityLabel={t("settings.base_url")}
          onChange={(value) => props.onBaseUrlChange(value)}
        />
        <If when={props.baseUrlHint}>
          <Text class="text-xs text-muted-foreground">{props.baseUrlHint}</Text>
        </If>
      </View>
      <View class="gap-1">
        <View class="flex-row items-center gap-2">
          <Text class="text-xs font-medium text-foreground">{t("settings.api_key")}</Text>
          <If when={props.hasApiKey}>
            <Text
              testID={`${props.prefix}-api-key-status`}
              class="rounded-full bg-muted px-2 py-0.5 text-xs text-gold"
            >
              {t("settings.api_key_saved")}
            </Text>
          </If>
        </View>
        <View class="flex-row items-center gap-1">
          <TextField
            class="flex-1"
            testID={`${props.prefix}-api-key`}
            value={props.apiKey}
            placeholder={props.hasApiKey ? t("settings.saved_key_placeholder") : "sk-..."}
            accessibilityLabel={t("settings.api_key")}
            onChange={(value) => props.onApiKeyChange(value)}
          />
          <Button
            testID={`${props.prefix}-api-key-clear`}
            size="sm"
            variant="outline"
            disabled={!props.hasApiKey}
            onPress={() => props.onClearApiKey()}
          >
            <Text class="text-xs">{t("settings.api_key_clear")}</Text>
          </Button>
        </View>
        <Text class="text-xs text-muted-foreground">{t("settings.api_key_stored")}</Text>
      </View>
      <View class="gap-1">
        <Text class="text-xs font-medium text-foreground">{t("settings.model")}</Text>
        <TextField
          testID={`${props.prefix}-model`}
          value={props.model}
          placeholder={props.modelPlaceholder ?? "gpt-4o-mini"}
          accessibilityLabel={t("settings.model")}
          onChange={(value) => props.onModelChange(value)}
        />
        <View class="flex-row flex-wrap items-center gap-2">
          <If when={props.fetchModels}>
            <Button
              testID={`${props.prefix}-fetch-models`}
              size="sm"
              variant="outline"
              disabled={fetching()}
              onPress={fetch}
            >
              <Text class="text-xs">
                {fetching() ? t("settings.fetching") : t("settings.fetch_models")}
              </Text>
            </Button>
          </If>
          <If when={props.testConnection}>
            <Button
              testID={`${props.prefix}-test-connection`}
              size="sm"
              variant="outline"
              disabled={testing()}
              onPress={runTest}
            >
              <Text class="text-xs">
                {testing() ? t("settings.testing_llm") : t("settings.test_llm")}
              </Text>
            </Button>
          </If>
          <Text class="text-xs text-muted-foreground">
            {props.modelHint ?? t("settings.model_placeholder")}
          </Text>
        </View>
        <If when={models().length > 0}>
          <Select
            testID={`${props.prefix}-models`}
            searchTestID={`${props.prefix}-models-search`}
            searchable
            accessibilityLabel={t("settings.model")}
            searchAccessibilityLabel={t("settings.model")}
            placeholder={t("settings.found_models", { p0: models().length })}
            searchPlaceholder={t("settings.model_placeholder")}
            emptyLabel={t("settings.no_models")}
            items={models().map((id) => ({ value: id, title: id }))}
            value={models().includes(props.model) ? props.model : null}
            onChange={(next) => {
              if (next) props.onModelChange(next);
            }}
          />
        </If>
      </View>
    </View>
  );
}
