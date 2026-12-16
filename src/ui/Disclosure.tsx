// A show/hide section: `nsh/base`'s Collapsible with the app's reveal motion
// and a labeled trigger row. The caller owns `open` (keep it in data keyed by
// id inside virtualized lists).
import type { JSX } from "nsh";
import { Text, View } from "nsh";
import { Collapsible } from "nsh/base";
import { Icon, type IconName } from "./Icon";

export interface DisclosureProps {
  open: boolean;
  onToggle: () => void;
  label: string;
  /** What screen readers say for the trigger (defaults to `label`). */
  accessibilityLabel?: string;
  icon?: IconName;
  testID?: string;
  triggerTestID?: string;
  children?: JSX.Element;
}

export function Disclosure(props: DisclosureProps) {
  return (
    <Collapsible testID={props.testID} open={props.open} reveal class="gap-1" content={props.children}>
      <View
        role="button"
        accessibilityState={{ expanded: props.open }}
        accessibilityLabel={props.accessibilityLabel ?? props.label}
        testID={props.triggerTestID}
        class="flex-row items-center gap-1 self-start rounded-(--radius) px-1 py-0.5 active:bg-muted focus-visible:border-ring"
        onPress={() => props.onToggle()}
      >
        <If when={props.icon}>{(icon) => <Icon name={icon()} size={14} color="muted-foreground" />}</If>
        <Text class="text-xs text-muted-foreground">{props.label}</Text>
        <Icon name={props.open ? "chevron-up" : "chevron-down"} size={14} color="muted-foreground" />
      </View>
    </Collapsible>
  );
}
