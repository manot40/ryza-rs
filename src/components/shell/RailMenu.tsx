// The two vertical rails under the top bar: stamina and gold on the left; on the
// right, icon-only shortcuts to the most used views and the character studio
// toggle. Their empty space passes taps to the stage.
import { Text, View } from 'nsh';
import { t } from '../../i18n';
import { config, shell } from '../../state/game-loop';
import { openSheet, setView, studioOpen } from '../../state/views';
import { Button, Icon } from '../../ui';
import { StaminaAppleRow } from '../StaminaAppleRow';
import { HUD_GLASS, hudLeftRailStyle, hudRightRailStyle, pointerEventsWhenHidden, toggleStudio } from './hud';
import { NAV } from './nav';

const ICON_SIZE = 18;
const BTN_CLASS = 'size-10';
const LFT_CLASS = 'h-6 gap-1.5 px-2.5 text-xs font-medium self-start';

/** Backdrop blur mapped from the mockup's `backdrop-blur-md`. */
const GLASS = HUD_GLASS;

/** The status rail (left) and the shortcut rail (right). */
export function RailMenu() {
  return (
    <View
      class="max-w-2xl mx-auto w-full flex justify-between mt-2 px-3"
      style={{ pointerEvents: pointerEventsWhenHidden() }}>
      <View
        testID="left-rail-menus"
        role="navigation"
        class="flex flex-col gap-1.5"
        style={hudLeftRailStyle()}>
        <Button
          size="sm"
          variant="toggle"
          testID="stamina-chip"
          accessibilityLabel={`${t('shell.stamina')}: ${config().cheat ? '∞' : `${shell().stamina}/${shell().maxStamina}`}`}
          class={LFT_CLASS}
          style={GLASS}
          onPress={() => openSheet('status')}>
          <StaminaAppleRow fills={shell().appleFills} size={14} testID="top-stamina-apples" />
        </Button>
        <Button
          size="sm"
          variant="toggle"
          testID="gold-chip"
          accessibilityLabel={t('shell.gold')}
          class={LFT_CLASS}
          style={GLASS}
          onPress={() => openSheet('inv')}>
          <Icon name="coins" size={12} color="gold" />
          <Text class="text-xs font-medium text-foreground">{shell().money}</Text>
        </Button>
      </View>
      <View
        testID="right-rail-menus"
        role="navigation"
        accessibilityLabel={t('shell.main_navigation')}
        class="flex-col items-end self-end gap-2.5"
        style={hudRightRailStyle()}>
        <Button
          size="icon"
          variant="toggle"
          testID="rail-quest"
          accessibilityLabel={NAV.quest.label()}
          class={BTN_CLASS}
          style={GLASS}
          onPress={() => setView('quest')}>
          <Icon name={NAV.quest.icon} size={ICON_SIZE} />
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
          <Icon name="cat" size={ICON_SIZE} color={studioOpen() ? 'primary-foreground' : 'foreground'} />
        </Button>
        <Button
          size="icon"
          variant="toggle"
          testID="rail-settings"
          accessibilityLabel={NAV.settings.label()}
          class={BTN_CLASS}
          style={GLASS}
          onPress={() => setView('settings')}>
          <Icon name={NAV.settings.icon} size={ICON_SIZE} />
        </Button>
      </View>
    </View>
  );
}
