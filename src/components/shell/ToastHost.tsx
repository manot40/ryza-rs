// Renders `toastQueue()` in a `ToastStack` over the topmost layer (`TopLayerFx`). Its empty area passes
// taps through to the stage. A toast is a small pill as wide as its message, so it hides little of the view.
import { cn } from 'cn';
import { Text, View } from 'nsh';
import { Toast, ToastStack } from 'nsh/base';
import { t } from '../../i18n';
import { toast, toastQueue, toastValue } from '../../state/toast';
import { Button, Icon } from '../../ui';

export function ToastHost() {
  return (
    <View
      testID="toast-host"
      class="absolute inset-x-0 top-16 items-center px-3"
      style={{ pointerEvents: 'box-none' }}>
      <ToastStack
        placement="topCenter"
        class="w-full max-w-xs"
        onExpandedChange={({ expanded }) => toast.setPaused(expanded)}
        onCancel={() => toast.dismissNewest()}>
        <Each of={toastQueue()} key={(entry) => entry.id}>
          {(entry) => (
            <Toast
              transitionStatus={entry().status}
              accessibilityLabel={toastValue(entry()).message}
              startingClass="opacity-0 -translate-y-2.5 scale-95"
              endingClass="opacity-0 scale-95"
              onDismissRequest={() => toast.dismiss(entry().id)}
              class="max-w-full flex-row items-center gap-1 self-center rounded-2xl border border-border bg-popover py-0.5 pl-3 pr-0.5 shadow-lg transition duration-200 ease-out">
              <Text
                class={cn(
                  'min-w-0 shrink py-1 text-xs',
                  toastValue(entry()).isError
                    ? 'line-clamp-3 text-destructive'
                    : 'line-clamp-2 text-popover-foreground'
                )}>
                {toastValue(entry()).message}
              </Text>
              <Button
                testID="toast-dismiss"
                size="icon"
                class="size-7"
                accessibilityLabel={t('shell.dismiss')}
                onPress={() => toast.dismiss(entry().id)}>
                <Icon name="x" size={12} color="muted-foreground" />
              </Button>
            </Toast>
          )}
        </Each>
      </ToastStack>
    </View>
  );
}
