// A labelled settings field with an optional helper hint below it.
import type { JSX } from "nsh";
import { Text, View } from "nsh";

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
