// An app-styled popup anchored to a trigger, wrapping `nsh/base`'s Popover:
// pressing the trigger toggles it; a press outside, Escape and Android back
// close it. It grows out toward its trigger (fade, 0.95 scale, a 6 pt slide
// from the trigger's side) and leaves the same way.
import { View } from 'nsh';
import { Popover as BasePopover, type PopoverProps as BasePopoverProps } from 'nsh/base';
import { cva } from '../libs/cva';

const POPUP =
  'w-52 rounded-2xl border border-white/15 bg-popover p-1.5 transition duration-200 ease-out motion-reduce:transition-none';

type Side = NonNullable<BasePopoverProps['placement']>;

/** Where the popup starts and ends: slid back toward its trigger. */
const popoverHiddenVariants = cva('opacity-0 scale-95', {
  variants: {
    placement: {
      top: 'translate-y-1.5',
      bottom: '-translate-y-1.5',
      left: 'translate-x-1.5',
      right: '-translate-x-1.5',
    },
  },
  defaultVariants: {
    placement: 'top',
  },
});

interface PopoverProps extends BasePopoverProps {
  /** The test id of the popup content (present only while open). */
  testID?: string;
}

/** A popover with the app's panel look, anchored to `trigger` on `placement` (default top). */
export function Popover(props: PopoverProps) {
  const placement = (): Side => props.placement ?? 'top';
  return (
    <BasePopover
      popupClass={POPUP}
      popupStartingClass={popoverHiddenVariants({ placement: placement() })}
      popupEndingClass={popoverHiddenVariants({ placement: placement() })}
      {...props}
      // The test id belongs to the popup content only (present while open).
      testID={undefined}
      placement={placement()}>
      <View testID={props.testID} class="gap-0.5">
        {props.children}
      </View>
    </BasePopover>
  );
}
