// A label/value line inside a quick sheet.
import type { JSX } from 'nsh';
import { Text, View } from 'nsh';

/** `label` on the left, `value` (text or a custom element) on the right. */
export function SheetRow(props: { label: string; value?: string; testID?: string; children?: JSX.Element }) {
  return (
    <View class="flex-row items-center justify-between gap-3">
      <Text class="text-sm text-muted-foreground">{props.label}</Text>
      <If when={props.value !== undefined} else={props.children}>
        <Text
          testID={props.testID}
          class="line-clamp-1 flex-1 text-right text-sm font-medium text-card-foreground">
          {props.value ?? ''}
        </Text>
      </If>
    </View>
  );
}
