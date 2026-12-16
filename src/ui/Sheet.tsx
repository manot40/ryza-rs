// A titled panel at a screen edge: the bottom sheet of phones and the side
// panel of desktops, wrapping `nsh/base`'s Sheet.
import type { JSX } from "nsh";
import { Text, View } from "nsh";
import { Sheet as BaseSheet } from "nsh/base";

const POPUP: Record<"bottom" | "right", string> = {
  bottom: "w-full rounded-t-(--radius) border-t border-border bg-popover pb-[env(safe-area-inset-bottom)]",
  right: "h-full w-80 max-w-full border-l border-border bg-popover",
};

/** A sheet with a header `title` (also its accessibility name) over `children`. */
export function Sheet(props: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  side?: "bottom" | "right";
  testID?: string;
  children?: JSX.Element;
}) {
  return (
    <BaseSheet
      open={props.open}
      onOpenChange={(event) => props.onOpenChange(event.open)}
      side={props.side ?? "bottom"}
      closeOnSwipe
      accessibilityLabel={props.title}
      backdropClass="bg-background/60"
      popupClass={POPUP[props.side ?? "bottom"]}
    >
      <View testID={props.testID} class="gap-2 p-4">
        <Text role="header" class="text-base font-semibold text-popover-foreground">
          {props.title}
        </Text>
        {props.children}
      </View>
    </BaseSheet>
  );
}
