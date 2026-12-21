// Right-edge vertical rail: icon-only shortcuts to the most used views, the
// character studio toggle and the hide-HUD (photo mode) toggle. Its empty space passes taps to the stage.
import { View } from 'nsh';
import { t } from '../../i18n';
import { setView, studioOpen } from '../../state/views';
import { Button, Icon } from '../../ui';
import { HUD_GLASS, hudRailStyle, toggleStudio } from './hud';
import { NAV } from './nav';

const BTN_SIZE = 18;
const BTN_CLASS = 'size-10';

/** Backdrop blur mapped from the mockup's `backdrop-blur-md`. */
const GLASS = HUD_GLASS;

/** The right-edge rail: rail views, the studio toggle and the hide-HUD toggle. */
export function RailMenu() {
  return (
    <View
      testID="right-rail-menus"
      role="navigation"
      accessibilityLabel={t('shell.main_navigation')}
      class="mr-3 flex-col items-end self-end gap-2.5"
      style={hudRailStyle()}>
      <Button
        size="icon"
        variant="toggle"
        testID="rail-quest"
        accessibilityLabel={NAV.quest.label()}
        class={BTN_CLASS}
        style={GLASS}
        onPress={() => setView('quest')}>
        <Icon name={NAV.quest.icon} size={BTN_SIZE} />
      </Button>
      <Button
        size="icon"
        variant="toggle"
        testID="rail-studio"
        selected={studioOpen()}
        accessibilityLabel={t('shell.character_adjust')}
        class={BTN_CLASS}
        style={GLASS}
        onPress={toggleStudio}>
        <Icon name="cat" size={BTN_SIZE} color={studioOpen() ? 'primary-foreground' : 'foreground'} />
      </Button>
      <Button
        size="icon"
        variant="toggle"
        testID="rail-settings"
        accessibilityLabel={NAV.settings.label()}
        class={BTN_CLASS}
        style={GLASS}
        onPress={() => setView('settings')}>
        <Icon name={NAV.settings.icon} size={BTN_SIZE} />
      </Button>
    </View>
  );
}
