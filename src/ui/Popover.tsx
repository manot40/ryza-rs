// An app-styled popup anchored to a trigger, wrapping `nsh/base`'s Popover:
// pressing the trigger toggles it; a press outside, Escape and Android back
// close it.
import type { JSX } from "nsh";
import { View } from "nsh";
import { Popover as BasePopover } from "nsh/base";

const POPUP = "w-52 rounded-2xl border border-white/15 bg-popover p-1.5";

/** A popover with the app's panel look, anchored to `trigger` on `placement` (default top). */
export function Popover(props: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  trigger: JSX.Element;
  placement?: "top" | "bottom" | "left" | "right";
  /** The test id of the popup content (present only while open). */
  testID?: string;
  children?: JSX.Element;
}) {
  return (
    <BasePopover
      open={props.open}
      onOpenChange={(event) => props.onOpenChange(event.open)}
      placement={props.placement ?? "top"}
      popupClass={POPUP}
      trigger={props.trigger}
    >
      <View testID={props.testID} class="gap-0.5">
        {props.children}
      </View>
    </BasePopover>
  );
}
