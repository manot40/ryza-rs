// The app's Button: `nsh/base`'s behavior (presses, focus, roles) plus this
// app's looks and press motion (a wash, then a dip on the soft-settle token).
// Features pick a `variant` and `size`; they never restyle it.
import type { JSX, StyleProp, ViewStyle } from 'nsh';
import { Button as BaseButton } from 'nsh/base';
import { cva, type VariantProps } from '../libs/cva';
import { PRESS, PRESS_ICON } from './motion';

const buttonVariants = cva(
  'flex-row items-center justify-center rounded-full focus-visible:border-ring disabled:opacity-50',
  {
    variants: {
      variant: {
        default: 'bg-primary text-primary-foreground active:opacity-90',
        secondary: 'bg-secondary text-secondary-foreground active:opacity-90',
        outline: 'border border-border bg-card text-card-foreground hover:bg-muted active:bg-muted',
        ghost: 'text-foreground hover:bg-muted active:bg-muted selected:bg-sidebar-accent',
        destructive: 'bg-destructive text-destructive-foreground active:opacity-90',
        // A HUD on/off trigger over the stage: dark glass when off, solid gold when
        // on. Its hover/press washes come from `selected` below, so a hovered
        // toggle never loses its on state to the off state's wash.
        toggle: 'border',
      },
      selected: {
        true: '',
        false: '',
      },
      size: {
        sm: ['h-7 gap-1.5 px-2.5', PRESS],
        md: ['h-11 gap-2 px-4', PRESS],
        icon: ['size-10 shrink-0', PRESS_ICON],
      },
    },
    compoundVariants: [
      {
        variant: 'toggle',
        selected: false,
        class: 'border-white/15 bg-black/55 text-foreground hover:bg-black/70 active:bg-black/70',
      },
      {
        variant: 'toggle',
        selected: true,
        class: 'border-primary bg-primary text-primary-foreground hover:opacity-90 active:opacity-90',
      },
    ],
    defaultVariants: {
      variant: 'ghost',
      size: 'md',
      selected: false,
    },
  }
);

export type ButtonVariant = NonNullable<VariantProps<typeof buttonVariants>['variant']>;
export type ButtonSize = NonNullable<VariantProps<typeof buttonVariants>['size']>;

export interface ButtonProps {
  variant?: ButtonVariant;
  size?: ButtonSize;
  /** The current route or a toggled-on trigger (`toggle` turns gold). */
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
      class={buttonVariants({
        variant: props.variant,
        size: props.size,
        selected: props.selected === true,
        class: props.class,
      })}>
      {props.children}
    </BaseButton>
  );
}
