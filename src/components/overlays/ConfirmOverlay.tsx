// Renders `confirmDialog.ask(...)` requests as a modal (legacy
// `ConfirmDialog.svelte`).
import { Text } from "nsh";
import { t } from "../../i18n";
import { confirmDialog } from "../../state/confirm";
import { Button, Dialog } from "../../ui";

export function ConfirmOverlay() {
  const shown = confirmDialog.display;
  return (
    <Dialog
      testID="overlay-confirm"
      open={confirmDialog.request() !== null}
      onOpenChange={(open) => {
        if (!open) confirmDialog.cancel();
      }}
      title={shown().title}
      description={shown().description}
      role="alertdialog"
      footer={
        <>
          <Button variant="outline" testID="confirm-cancel" onPress={() => confirmDialog.cancel()}>
            <Text class="text-sm font-medium">{shown().cancelText ?? t("shell.cancel")}</Text>
          </Button>
          <Button
            variant={shown().destructive ? "destructive" : "default"}
            testID="confirm-accept"
            onPress={() => confirmDialog.confirm()}
          >
            <Text class="text-sm font-medium">{shown().confirmText ?? t("shell.confirm")}</Text>
          </Button>
        </>
      }
    />
  );
}
