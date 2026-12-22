// A model id field: typed by hand until Fetch Models returns a list, then
// picked from it. Type Manually or editing the endpoint brings typing back.
import type { JSX } from 'nsh';
import { linkedSignal, signal, Text, View } from 'nsh';
import { t } from '../../i18n';
import { toast } from '../../state/toast';
import { Button, Select, TextField, type SelectItem } from '../../ui';

export interface ModelFieldProps {
  /** Test-id prefix (`settings-llm`, `settings-translator`, `settings-tts`). */
  prefix: string;
  label: string;
  value: string;
  placeholder: string;
  /** Shown while typing (default: type or fetch). */
  hint?: string;
  /** The base URL the list belongs to. */
  endpoint: string;
  /** Offers an empty choice under this name. */
  blankLabel?: string;
  fetchModels: () => Promise<SelectItem[]>;
  onChange: (value: string) => void;
  /** Extra controls beside the Fetch button. */
  children?: JSX.Element;
}

export function ModelField(props: ModelFieldProps) {
  const models = linkedSignal<SelectItem[]>(() => {
    void props.endpoint;
    return [];
  });
  const fetching = signal(false);

  // The current id stays selectable even when the endpoint does not list it.
  const items = (): SelectItem[] => {
    const listed = models();
    const missing = props.value !== '' && !listed.some((item) => item.value === props.value);
    return [
      ...(props.blankLabel ? [{ value: '', title: props.blankLabel }] : []),
      ...(missing ? [{ value: props.value, title: props.value }] : []),
      ...listed,
    ];
  };

  const load = () => {
    if (fetching()) return;
    const endpoint = props.endpoint;
    fetching.set(true);
    toast.show(t('settings.fetching_models'));
    void props
      .fetchModels()
      .then((list) => {
        if (props.endpoint !== endpoint) return;
        models.set(list);
        toast.show(
          list.length > 0 ? t('settings.found_models', { p0: list.length }) : t('settings.no_models')
        );
      })
      .catch((error: unknown) => {
        toast.error(t('settings.fetch_failed', { p0: String(error) }));
      })
      .finally(() => fetching.set(false));
  };

  return (
    <View class="gap-1">
      <Text class="text-xs font-medium text-foreground">{props.label}</Text>
      <If
        when={models().length > 0}
        else={
          <TextField
            testID={`${props.prefix}-model`}
            value={props.value}
            placeholder={props.placeholder}
            accessibilityLabel={props.label}
            onChange={(value) => props.onChange(value)}
          />
        }>
        <Select
          testID={`${props.prefix}-models`}
          searchTestID={`${props.prefix}-models-search`}
          searchable
          accessibilityLabel={props.label}
          placeholder={t('settings.found_models', { p0: models().length })}
          emptyLabel={t('settings.no_models')}
          items={items()}
          value={props.value}
          onChange={(next) => props.onChange(next ?? '')}
        />
      </If>
      <View class="flex-row flex-wrap items-center gap-2">
        <Button
          testID={`${props.prefix}-fetch-models`}
          size="sm"
          variant="outline"
          disabled={fetching()}
          onPress={load}>
          <Text class="text-xs">{fetching() ? t('settings.fetching') : t('settings.fetch_models')}</Text>
        </Button>
        {props.children}
        <If
          when={models().length > 0}
          else={
            <Text class="text-xs text-muted-foreground">{props.hint ?? t('settings.model_placeholder')}</Text>
          }>
          <Button
            testID={`${props.prefix}-type-model`}
            size="sm"
            variant="ghost"
            onPress={() => models.set([])}>
            <Text class="text-xs">{t('settings.type_model')}</Text>
          </Button>
        </If>
      </View>
    </View>
  );
}
