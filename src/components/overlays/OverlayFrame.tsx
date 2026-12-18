// The scrim and centered card every full-screen overlay shares. It covers the
// shell and takes every press, so nothing underneath is reachable until the
// overlay closes.
import type { JSX } from "nsh";
import { View } from "nsh";

export function OverlayFrame(props: { testID: string; accessibilityLabel: string; children?: JSX.Element }) {
  return (
    <View
      testID={props.testID}
      role="dialog"
      accessibilityLabel={props.accessibilityLabel}
      class="absolute inset-0 items-center justify-center bg-background/90 p-4"
    >
      <View class="w-full max-w-sm items-center gap-5 rounded-(--radius) border border-border bg-card p-6">
        {props.children}
      </View>
    </View>
  );
}
