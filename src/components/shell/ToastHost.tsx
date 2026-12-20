// Renders `toastQueue()` in a `ToastStack` over the topmost layer (`TopLayerFx`). Its empty area passes
// taps through to the stage.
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
        class="w-full max-w-sm"
        onExpandedChange={({ expanded }) => toast.setPaused(expanded)}
        onCancel={() => toast.dismissNewest()}>
        <Each of={toastQueue()} key={(entry) => entry.id}>
          {(entry) => (
            <Toast
              transitionStatus={entry().status}
              startingClass="opacity-0 -translate-y-2.5 scale-95"
              endingClass="opacity-0 scale-95"
              accessibilityLabel={toastValue(entry()).message}
              onDismissRequest={() => toast.dismiss(entry().id)}
              class="w-full flex-row items-center gap-2 rounded-(--radius) border border-border bg-popover py-2 pl-4 pr-1 shadow-lg transition duration-200 ease-out">
              <Text
                class={cn(
                  'flex-1 text-sm',
                  toastValue(entry()).isError ? 'text-destructive' : 'text-popover-foreground'
                )}>
                {toastValue(entry()).message}
              </Text>
              <Button
                testID="toast-dismiss"
                size="icon"
                accessibilityLabel={t('shell.dismiss')}
                onPress={() => toast.dismiss(entry().id)}>
                <Icon name="x" size={16} color="muted-foreground" />
              </Button>
            </Toast>
          )}
        </Each>
      </ToastStack>
    </View>
  );
}
