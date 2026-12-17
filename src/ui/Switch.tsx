// The app's on/off switch: `nsh/base`'s Switch (presses, keyboard, the switch
// role) with this app's track and thumb. Features pass the value and a label.
import { Text } from "nsh";
import { Switch as BaseSwitch } from "nsh/base";

export interface SwitchProps {
  checked: boolean;
  /** The visible label after the track (also what screen readers say). */
  label: string;
  disabled?: boolean;
  testID?: string;
  onChange: (checked: boolean) => void;
}

/** A setting that takes effect at once; the caller owns `checked`. */
export function Switch(props: SwitchProps) {
  return (
    <BaseSwitch
      testID={props.testID}
      checked={props.checked}
      disabled={props.disabled}
      accessibilityLabel={props.label}
      hitSlop={6}
      class="flex-row items-center gap-2 rounded-(--radius) py-1 focus-visible:border-ring disabled:opacity-50"
      trackClass="h-6 w-10 justify-center rounded-full border border-border bg-muted px-0.5 transition-colors checked:bg-primary"
      thumbClass="size-5 rounded-full bg-foreground transition-transform checked:translate-x-4 checked:bg-primary-foreground"
      onChange={(event) => props.onChange(event.checked)}
    >
      <Text class="text-sm text-foreground">{props.label}</Text>
    </BaseSwitch>
  );
}
