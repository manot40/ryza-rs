// The quick sheets the top bar and world view open (status, inventory, guests).
// One `Sheet` hosts them all; the content follows the last opened kind so it
// stays put while the sheet animates closed.
import { Scroll } from 'nsh';
import { activeSheet, closeSheet, shownSheet, type SheetKind } from '../../state/views';
import { t } from '../../i18n';
import { Sheet } from '../../ui';
import { InventorySheet } from '../sheets/InventorySheet';
import { NpcSheet } from '../sheets/NpcSheet';
import { StatusSheet } from '../sheets/StatusSheet';
import { isWide } from './layout';
import { TopLayerFx } from './TopLayer';

const TITLE: Record<SheetKind, () => string> = {
  inv: () => t('inventorysheet.inventory'),
  status: () => t('statussheet.adventure_status'),
  npc: () => t('shell.location'),
};

export function QuickSheetHost() {
  const title = () => {
    const sheet = shownSheet();
    return sheet ? TITLE[sheet]() : '';
  };
  return (
    <Sheet
      testID="quick-sheet"
      open={activeSheet() !== null}
      onOpenChange={(open) => !open && closeSheet()}
      title={title()}
      showClose
      popupClass={isWide() ? 'mx-auto w-full max-w-lg max-h-[75%] border-x' : 'max-h-[75%]'}>
      <Scroll class="min-h-0 shrink" contentClass="pb-2">
        <If when={shownSheet() === 'status'}>
          <StatusSheet onClose={closeSheet} />
        </If>
        <If when={shownSheet() === 'inv'}>
          <InventorySheet />
        </If>
        <If when={shownSheet() === 'npc'}>
          <NpcSheet onClose={closeSheet} />
        </If>
      </Scroll>
      <TopLayerFx layer="quick" />
    </Sheet>
  );
}
