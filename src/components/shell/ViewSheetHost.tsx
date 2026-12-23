// The modal sheet every view opens in: bottom on narrow windows, right on
// wide. One `Sheet` hosts them all; the content follows the last-shown view
// so it stays put while the sheet animates closed.
import { windowSize } from 'nsh';
import { activeView, closeView, shownView } from '../../state/views';
import { Sheet } from '../../ui';
import { renderView } from '../../views/registry';
import { WIDE_BREAKPOINT } from './layout';
import { NAV } from './nav';
import { TopLayerFx } from './TopLayer';

/** The modal sheet every view opens in: bottom on narrow windows, right on wide. */
export function ViewSheetHost() {
  const wide = () => windowSize().width >= WIDE_BREAKPOINT;
  const sheetView = () => {
    const view = shownView();
    return view && view !== 'world' ? view : null;
  };
  const label = () => {
    const view = sheetView();
    return view ? NAV[view].label() : '';
  };
  return (
    <Sheet
      testID="view-sheet"
      open={activeView() !== null && activeView() !== 'world'}
      onOpenChange={(open) => {
        if (!open) closeView();
      }}
      side={wide() ? 'right' : 'bottom'}
      accessibilityLabel={label()}
      popupClass={
        wide() ? (sheetView() === 'settings' ? 'w-[480px] max-w-full' : 'w-[420px] max-w-full') : 'h-[60%]'
      }>
      {sheetView() ? renderView(sheetView()!) : null}
      <TopLayerFx layer="view" />
    </Sheet>
  );
}
