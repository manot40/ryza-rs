// A titled panel at a screen edge: the bottom sheet of phones and the side
// panel of desktops, wrapping `nsh/base`'s Sheet.
import type { JSX } from 'nsh';
import { Text, View } from 'nsh';
import { Sheet as BaseSheet } from 'nsh/base';
import { cva, type VariantProps } from '../libs/cva';
import { cn } from 'cn';
import { isExtraWide } from '../components/shell/layout';
import { t } from '../i18n';
import { Button } from './Button';
import { Icon } from './Icon';

const sheetPopupVariants = cva('bg-popover', {
  variants: {
    side: {
      bottom: 'w-full rounded-t-(--radius) border-t border-border pb-[env(safe-area-inset-bottom)]',
      right: 'h-full w-80 max-w-full border-l border-border',
      left: 'h-full w-72 max-w-[80%] border-r border-border',
    },
  },
  defaultVariants: {
    side: 'bottom',
  },
});

/** The screen edge a `Sheet` is docked to. */
export type SheetSide = NonNullable<VariantProps<typeof sheetPopupVariants>['side']>;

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
  /** Shows a close icon button next to the header title. */
  showClose?: boolean;
  /** Screen-reader name when there is no header `title` (defaults to `title`). */
  accessibilityLabel?: string;
  side?: SheetSide;
  /** Extra classes appended to the panel's own. */
  popupClass?: string;
  /** Classes for the inner content wrapper (default `'gap-2 p-4'`). */
  contentClass?: string;
  testID?: string;
  children?: JSX.Element;
}) {
  const side = (): SheetSide => props.side ?? 'bottom';
  const title = () => props.title ?? '';
  return (
    <BaseSheet
      open={props.open}
      onOpenChange={(event) => props.onOpenChange(event.open)}
      side={side()}
      closeOnSwipe
      accessibilityLabel={props.accessibilityLabel ?? props.title}
      backdropClass={isExtraWide() ? 'bg-background/35' : 'bg-background/60'}
      popupClass={sheetPopupVariants({ side: side(), class: props.popupClass })}>
      <View testID={props.testID} class={cn('min-h-0 flex-1', props.contentClass ?? 'gap-2 p-4')}>
        <If when={title().length > 0}>
          <View class="flex-row items-center justify-between gap-2">
            <Text role="header" class="flex-1 text-base font-semibold text-popover-foreground">
              {title()}
            </Text>
            <If when={props.showClose}>
              <Button
                size="icon"
                variant="ghost"
                accessibilityLabel={t('shell.close')}
                class="size-8"
                onPress={() => props.onOpenChange(false)}>
                <Icon name="x" size={16} />
              </Button>
            </If>
          </View>
        </If>
        {props.children}
      </View>
    </BaseSheet>
  );
}
