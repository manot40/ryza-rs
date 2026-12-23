// A titled dialog with a footer of actions, wrapping `nsh/base`'s Dialog.
import type { JSX } from 'nsh';
import { Text, View } from 'nsh';
import { Dialog as BaseDialog } from 'nsh/base';

/** A modal over the window; the footer holds `Button`s, Cancel first. */
export function Dialog(props: {
  testID?: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  description?: string;
  role?: 'dialog' | 'alertdialog';
  children?: JSX.Element;
  footer: JSX.Element;
}) {
  return (
    <BaseDialog
      testID={props.testID}
      open={props.open}
      onOpenChange={(event) => props.onOpenChange(event.open)}
      accessibilityLabel={props.title}
      accessibilityDescription={props.description}
      role={props.role}
      animation="fade"
      backdropClass="bg-background/80"
      class="m-auto w-[420px] max-w-[92%] gap-4 rounded-(--radius) border border-border bg-background p-5 shadow-xl">
      <View class="gap-1.5">
        <Text role="header" class="text-base font-semibold text-popover-foreground">
          {props.title}
        </Text>
        <If when={props.description}>
          <Text class="text-sm text-muted-foreground">{props.description}</Text>
        </If>
      </View>
      {props.children}
      <View class="flex-row justify-end gap-2">{props.footer}</View>
    </BaseDialog>
  );
}
