// Shared layout helpers for Settings tabs: labelled fields, tight switch+hint
// toggles, and a scrollable body paired with a sticky footer action bar.
import { cn } from 'cn';
import type { JSX } from 'nsh';
import { Scroll, Text, View, type Signal } from 'nsh';
import { Switch, TextField } from '../../ui';

export function Field(props: { label: string; hint?: string; class?: string; children?: JSX.Element }) {
  return (
    <View class={cn('gap-1', props.class)}>
      <Text class="text-xs font-medium text-foreground">{props.label}</Text>
      {props.children}
      <If when={props.hint}>
        <Text class="text-xs text-muted-foreground">{props.hint}</Text>
      </If>
    </View>
  );
}

export interface TextSettingProps {
  testID: string;
  label: string;
  hint?: string;
  placeholder?: string;
  /** Extra layout classes for the field container (e.g. `flex-1`). */
  class?: string;
  draft: Signal<string>;
}

export function TextSetting(props: TextSettingProps) {
  return (
    <Field label={props.label} hint={props.hint} class={props.class}>
      <TextField
        testID={props.testID}
        value={props.draft()}
        placeholder={props.placeholder}
        accessibilityLabel={props.label}
        onChange={(value) => props.draft.set(value)}
      />
    </Field>
  );
}

export function ToggleSetting(props: {
  testID: string;
  label: string;
  hint?: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <View class="gap-1">
      <Switch testID={props.testID} label={props.label} checked={props.checked} onChange={props.onChange} />
      <If when={props.hint}>
        <Text class="text-xs text-muted-foreground">{props.hint}</Text>
      </If>
    </View>
  );
}

/** A settings tab body that scrolls independently above a sticky footer bar. */
export function SettingsTabLayout(props: { testID: string; footer?: JSX.Element; children?: JSX.Element }) {
  return (
    <View testID={props.testID} class="min-h-0 flex-1">
      <Scroll class="min-h-0 flex-1" contentClass="gap-3 pb-3">
        {props.children}
      </Scroll>
      <If when={props.footer}>
        <View class="shrink-0 flex-row items-center justify-end gap-2 border-t border-border/50 pt-2.5">
          {props.footer}
        </View>
      </If>
    </View>
  );
}
