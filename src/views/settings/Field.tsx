// A labelled settings field with an optional helper hint below it, and the
// common case of one holding a text draft.
import type { JSX } from 'nsh';
import { Text, View, type Signal } from 'nsh';
import { TextField } from '../../ui';

export function Field(props: { label: string; hint?: string; children?: JSX.Element }) {
  return (
    <View class="gap-1">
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
  /** Extra layout classes for the input (width). */
  class?: string;
  draft: Signal<string>;
}

export function TextSetting(props: TextSettingProps) {
  return (
    <Field label={props.label} hint={props.hint}>
      <TextField
        class={props.class}
        testID={props.testID}
        value={props.draft()}
        placeholder={props.placeholder}
        accessibilityLabel={props.label}
        onChange={(value) => props.draft.set(value)}
      />
    </Field>
  );
}
