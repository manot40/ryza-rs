// The quick sheets the top bar and world view open (status, inventory, mode,
// guests, language). One `Sheet` hosts them all; the content follows the last
// opened kind so it stays put while the sheet animates closed.
import {
  activeSheet,
  closeSheet,
  shownSheet,
  type SheetKind,
} from "../../state/views";
import { t } from "../../i18n";
import { Sheet } from "../../ui";
import { InventorySheet } from "../sheets/InventorySheet";
import { LanguageSheet } from "../sheets/LanguageSheet";
import { ModeSheet } from "../sheets/ModeSheet";
import { NpcSheet } from "../sheets/NpcSheet";
import { StatusSheet } from "../sheets/StatusSheet";

const TITLE: Record<SheetKind, () => string> = {
  mode: () => t("modesheet.dialogue_mode"),
  inv: () => t("inventorysheet.inventory"),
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
      title={shownSheet() ? TITLE[shownSheet()!]() : ""}
    >
      <If when={shownSheet() === "status"}>
        <StatusSheet onClose={closeSheet} />
      </If>
      <If when={shownSheet() === "inv"}>
        <InventorySheet />
      </If>
      <If when={shownSheet() === "mode"}>
        <ModeSheet onClose={closeSheet} />
      </If>
      <If when={shownSheet() === "npc"}>
        <NpcSheet onClose={closeSheet} />
      </If>
      <If when={shownSheet() === "lang"}>
        <LanguageSheet />
      </If>
    </Sheet>
  );
}
