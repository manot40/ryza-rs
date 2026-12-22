// An API key input with its saved-key badge and Clear button, plus the draft
// state behind it. Stored keys never reach TSX: only whether one exists.
import { linkedSignal, Text, View, type Accessor } from 'nsh';
import type { SettingsFormSnapshot } from 'core';
import { t } from '../../i18n';
import { Button, TextField } from '../../ui';
import type { SettingsTabProps } from './types';

type HasKey = Extract<keyof SettingsFormSnapshot, `has${string}ApiKey`>;

export interface KeyDraft {
  /** The newly typed key, trimmed (empty keeps the stored one). */
  value: Accessor<string>;
  /** The stored key is to be removed on save. */
  clearing: Accessor<boolean>;
  /** A stored key exists and is not being cleared. */
  saved: Accessor<boolean>;
  change: (value: string) => void;
  clear: () => void;
}

/** Draft state for one key; every form refresh resets it. */
export function keyDraft(form: SettingsTabProps['form'], hasKey: HasKey): KeyDraft {
  const typed = linkedSignal<string>(() => {
    form();
    return '';
  });
  const clearing = linkedSignal(() => {
    form();
    return false;
  });
  return {
    value: () => typed().trim(),
    clearing,
    saved: () => !clearing() && (form()?.[hasKey] ?? false),
    change: (value) => {
      typed.set(value);
      if (value.length > 0) clearing.set(false);
    },
    clear: () => {
      typed.set('');
      clearing.set(true);
    },
  };
}

export interface ApiKeyFieldProps {
  /** The input's test id; the badge and button add `-status` and `-clear`. */
  testID: string;
  label: string;
  hint?: string;
  draft: KeyDraft;
}

export function ApiKeyField(props: ApiKeyFieldProps) {
  return (
    <View class="gap-1">
      <View class="flex-row items-center gap-2">
        <Text class="text-xs font-medium text-foreground">{props.label}</Text>
        <If when={props.draft.saved()}>
          <Text testID={`${props.testID}-status`} class="rounded-full bg-muted px-2 py-0.5 text-xs text-gold">
            {t('settings.api_key_saved')}
          </Text>
        </If>
      </View>
      <View class="flex-row items-center gap-1">
        <TextField
          class="flex-1"
          testID={props.testID}
          value={props.draft.value()}
          placeholder={props.draft.saved() ? t('settings.saved_key_placeholder') : 'sk-...'}
          accessibilityLabel={props.label}
          onChange={props.draft.change}
        />
        <Button
          testID={`${props.testID}-clear`}
          size="sm"
          variant="outline"
          disabled={!props.draft.saved()}
          onPress={props.draft.clear}>
          <Text class="text-xs">{t('settings.api_key_clear')}</Text>
        </Button>
      </View>
      <If when={props.hint}>
        <Text class="text-xs text-muted-foreground">{props.hint}</Text>
      </If>
    </View>
  );
}
