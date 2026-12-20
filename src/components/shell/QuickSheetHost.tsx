// The quick sheets the top bar and world view open (status, inventory,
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
import { NpcSheet } from "../sheets/NpcSheet";
import { StatusSheet } from "../sheets/StatusSheet";
import { TopLayerFx } from "./TopLayer";

const TITLE: Record<SheetKind, () => string> = {
  inv: () => t("inventorysheet.inventory"),
  status: () => t("statussheet.adventure_status"),
  npc: () => t("shell.location"),
  lang: () => t("drawer.language"),
};

export function QuickSheetHost() {
  const title = () => {
    const sheet = shownSheet();
    return sheet ? TITLE[sheet]() : "";
  };
  return (
    <Sheet
      testID="quick-sheet"
      open={activeSheet() !== null}
      onOpenChange={(open) => !open && closeSheet()}
      title={title()}
    >
      <If when={shownSheet() === "status"}>
        <StatusSheet onClose={closeSheet} />
      </If>
      <If when={shownSheet() === "inv"}>
        <InventorySheet />
      </If>
      <If when={shownSheet() === "npc"}>
        <NpcSheet onClose={closeSheet} />
      </If>
      <If when={shownSheet() === "lang"}>
        <LanguageSheet />
      </If>
      <TopLayerFx layer="quick" />
    </Sheet>
  );
}
