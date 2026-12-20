// The app's Button: `nsh/base`'s behavior (presses, focus, roles) plus this
// app's looks and press motion (a wash, then a dip on the soft-settle token).
// Features pick a `variant` and `size`; they never restyle it.
import type { JSX, StyleProp, ViewStyle } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { PRESS, PRESS_ICON } from "./motion";

export type ButtonVariant = "default" | "secondary" | "outline" | "ghost" | "destructive";
export type ButtonSize = "sm" | "md" | "icon";

const VARIANT: Record<ButtonVariant, string> = {
  default: "bg-primary text-primary-foreground active:opacity-90",
  secondary: "bg-secondary text-secondary-foreground active:opacity-90",
  outline: "border border-border bg-card text-card-foreground hover:bg-muted active:bg-muted",
  ghost: "text-foreground hover:bg-muted active:bg-muted selected:bg-sidebar-accent",
  destructive: "bg-destructive text-destructive-foreground active:opacity-90",
};

const SIZE: Record<ButtonSize, string> = {
  sm: "h-7 gap-1.5 px-2.5",
  md: "h-11 gap-2 px-4",
  icon: "size-10 shrink-0",
};

export interface ButtonProps {
  variant?: ButtonVariant;
  size?: ButtonSize;
  /** The current route or a toggled-on trigger. */
  selected?: boolean;
  disabled?: boolean;
  /** Required for icon-only buttons: what screen readers say. */
  accessibilityLabel?: string;
  testID?: string;
  /** Extra layout classes (width, margins); never colors or radii. */
  class?: string;
  /** Inline surface effects over the classes (e.g. `backdropFilter` for glass chips). */
  style?: StyleProp<ViewStyle>;
  children?: JSX.Element;
  onPress?: () => void;
}

/** A pressable control; pair icon-only use with `size="icon"` and an `accessibilityLabel`. */
export function Button(props: ButtonProps) {
  return (
    <BaseButton
      testID={props.testID}
      style={props.style}
      selected={props.selected}
      disabled={props.disabled}
      accessibilityLabel={props.accessibilityLabel}
      onPress={() => props.onPress?.()}
      class={`flex-row items-center justify-center rounded-full focus-visible:border-ring disabled:opacity-50 ${
        props.size === "icon" ? PRESS_ICON : PRESS
      } ${VARIANT[props.variant ?? "ghost"]} ${SIZE[props.size ?? "md"]} ${props.class ?? ""}`}
    >
      {props.children}
    </BaseButton>
  );
}
