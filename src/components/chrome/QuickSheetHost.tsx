// The quick sheets the top bar opens (status, inventory, mode, npc, language).
// Their real content lands with Tasks 4.3–4.4; this hosts them with a placeholder.
import { Text } from "nsh";
import { t } from "../../i18n";
import { activeSheet, closeSheet, type SheetKind } from "../../state/app-state";
import { Sheet } from "../../ui";

const TITLE: Record<SheetKind, () => string> = {
  mode: () => t("modesheet.mode"),
  inv: () => t("shell.gold"),
  status: () => t("statussheet.adventure_status"),
  npc: () => t("shell.location"),
  lang: () => t("drawer.language"),
};

export function QuickSheetHost() {
  return (
    <Sheet
      testID="quick-sheet"
      open={activeSheet() !== null}
      onOpenChange={(open) => {
        if (!open) closeSheet();
      }}
      title={TITLE[activeSheet() ?? "status"]()}
    >
      <Text class="text-sm text-muted-foreground">{t("shell.coming_soon")}</Text>
    </Sheet>
  );
}
