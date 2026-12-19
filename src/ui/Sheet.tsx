// A titled panel at a screen edge: the bottom sheet of phones and the side
// panel of desktops, wrapping `nsh/base`'s Sheet.
import type { JSX } from "nsh";
import { Text, View } from "nsh";
import { Sheet as BaseSheet } from "nsh/base";

/** The screen edge a `Sheet` is docked to. */
export type SheetSide = "bottom" | "right" | "left";

const POPUP: Record<SheetSide, string> = {
  bottom: "w-full rounded-t-(--radius) border-t border-border bg-popover pb-[env(safe-area-inset-bottom)]",
  right: "h-full w-80 max-w-full border-l border-border bg-popover",
  left: "h-full w-72 max-w-[80%] border-r border-border bg-popover",
};

/**
 * A sheet at a screen edge over `children`. With `title` it draws a header
 * (also its accessibility name); without one the content owns its own header
 * and `accessibilityLabel` names the sheet.
 */
export function Sheet(props: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Header title; absent renders no header. */
  title?: string;
  /** Screen-reader name when there is no header `title` (defaults to `title`). */
  accessibilityLabel?: string;
  side?: SheetSide;
  /** Extra classes appended to the panel's own. */
  popupClass?: string;
  testID?: string;
  children?: JSX.Element;
}) {
  const side = (): SheetSide => props.side ?? "bottom";
  const title = () => props.title ?? "";
  return (
    <BaseSheet
      open={props.open}
      onOpenChange={(event) => props.onOpenChange(event.open)}
      side={side()}
      closeOnSwipe
      accessibilityLabel={props.accessibilityLabel ?? props.title}
      backdropClass="bg-background/60"
      popupClass={`${POPUP[side()]} ${props.popupClass ?? ""}`}
    >
      <View testID={props.testID} class="min-h-0 flex-1 gap-2 p-4">
        <If when={title().length > 0}>
          <Text
            role="header"
            class="text-base font-semibold text-popover-foreground"
          >
            {title()}
          </Text>
        </If>
        {props.children}
      </View>
    </BaseSheet>
  );
}
