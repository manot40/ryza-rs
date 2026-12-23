// Photo mode controls: while the HUD is hidden the avatar stays interactive
// (taps and drags reach the stage), and two small icon buttons sit at the top
// right — the character studio toggle and Show HUD. They drop in a little after
// the HUD layers leave; they are real buttons, so the keyboard and screen
// readers reach them too.
import { cn } from 'cn';
import { View } from 'nsh';
import { t } from '../../i18n';
import { hudHidden, studioOpen } from '../../state/views';
import { Button, Icon } from '../../ui';
import { HUD_GLASS, photoControlsStyle, SAFE_OFFSET, showHud, toggleStudio } from './hud';

/** A quiet 32 pt toggle that brightens on hover and when on. */
const PHOTO_BUTTON = 'size-8 opacity-65 hover:opacity-100 active:opacity-100 selected:opacity-100';

/** The studio toggle and Show HUD buttons shown at the top right while the HUD is hidden. */
export function PhotoControls() {
  return (
    <View
      testID="photo-controls"
      class={cn('absolute top-0 w-full px-3', SAFE_OFFSET.TOP)}
      style={photoControlsStyle()}
      accessibilityElementsHidden={!hudHidden()}
      importantForAccessibility={hudHidden() ? 'auto' : 'no-hide-descendants'}>
      {/* The row spans the column: only its buttons take taps. */}
      <View
        class="max-w-2xl w-full mx-auto flex items-center justify-end gap-2"
        style={{ pointerEvents: 'box-none' }}>
        <Button
          testID="photo-studio"
          size="icon"
          variant="toggle"
          selected={studioOpen()}
          accessibilityLabel={t('shell.character_adjust')}
          class={PHOTO_BUTTON}
          style={HUD_GLASS}
          onPress={toggleStudio}>
          <Icon name="cat" size={16} color={studioOpen() ? 'primary-foreground' : 'foreground'} />
        </Button>
        <Button
          testID="photo-show-hud"
          size="icon"
          variant="toggle"
          accessibilityLabel={t('shell.show_hud')}
          class={PHOTO_BUTTON}
          style={HUD_GLASS}
          onPress={showHud}>
          <Icon name="minimize" size={16} color="foreground" />
        </Button>
      </View>
    </View>
  );
}
