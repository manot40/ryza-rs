// Photo mode: while the HUD is hidden the avatar stays interactive (taps reach
// the stage), and only the "Tap to show HUD" pill restores the HUD. The pill
// fades/slides in a little after the HUD layers leave; it is a real button, so
// the keyboard (Tab, Enter/Space) and screen readers reach it too.
import { Text, View } from 'nsh';
import { t } from '../../i18n';
import { cn } from 'cn';
import { Button } from '../../ui';
import { HUD_GLASS, pillMotion, SAFE_OFFSET, showHud } from './hud';

/** The "Tap to show HUD" pill shown while the HUD is hidden; the rest passes taps to the stage. */
export function PhotoModePill() {
  return (
    <View
      class={cn('absolute inset-x-0 top-0 items-center', SAFE_OFFSET.TOP)}
      style={{ pointerEvents: 'box-none' }}>
      <Button
        testID="photo-pill"
        variant="ghost"
        accessibilityLabel={t('shell.tap_to_show_hud')}
        class="h-auto border border-white/15 bg-black/55 px-4 py-2 hover:bg-black/70 active:bg-black/70"
        style={{
          ...HUD_GLASS,
          opacity: pillMotion,
          translate: [
            0,
            pillMotion.interpolate({
              inputRange: [0, 1],
              outputRange: [-8, 0],
            }),
          ],
        }}
        onPress={showHud}>
        <Text class="text-xs font-medium text-slate-200">{t('shell.tap_to_show_hud')}</Text>
      </Button>
    </View>
  );
}
