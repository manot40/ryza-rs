// Photo mode controls: while the HUD is hidden the avatar stays interactive
// (taps and drags reach the stage), and small icon buttons sit at the top
// right — dialogue toggle, character studio toggle, and Show HUD. They slide in
// from the right a little after the HUD layers leave; they are real buttons, so
// the keyboard and screen readers reach them too.
import { cn } from 'cn';
import { View } from 'nsh';
import { t } from '../../i18n';
import { hudHidden, photoDialogueOpen, studioOpen } from '../../state/views';
import { Button, Icon } from '../../ui';
import {
  HUD_GLASS,
  photoControlsStyle,
  SAFE_OFFSET,
  showHud,
  togglePhotoDialogue,
  toggleStudio,
} from './hud';

/** A quiet 32 pt toggle that brightens on hover and when on. */
const PHOTO_BUTTON = 'size-8 opacity-65 hover:opacity-100 active:opacity-100 selected:opacity-100';

/** The studio toggle and Show HUD buttons shown at the top right while the HUD is hidden. */
export function PhotoControls() {
  return (
    <View
      testID="photo-controls"
      class={cn('absolute top-0 w-full px-3', SAFE_OFFSET.TOP)}
      style={{ pointerEvents: 'box-none' }}
      accessibilityElementsHidden={!hudHidden()}
      importantForAccessibility={hudHidden() ? 'auto' : 'no-hide-descendants'}>
      {/* The row spans the column: only the right-aligned button cluster animates and takes taps. */}
      <View
        class="max-w-2xl w-full mx-auto flex items-center justify-end"
        style={{ pointerEvents: 'box-none' }}>
        <View class="flex items-center gap-2" style={photoControlsStyle()}>
          <Button
            testID="photo-dialogue"
            size="icon"
            variant="toggle"
            selected={photoDialogueOpen()}
            accessibilityLabel={t('shell.toggle_dialogue')}
            class={PHOTO_BUTTON}
            style={HUD_GLASS}
            onPress={togglePhotoDialogue}>
            <Icon
              name="message-circle"
              size={16}
              color={photoDialogueOpen() ? 'primary-foreground' : 'foreground'}
            />
          </Button>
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
    </View>
  );
}
