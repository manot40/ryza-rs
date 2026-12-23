// Top-left HUD: hamburger, location and time of day in a row, then stamina and
// gold below it. Its empty space passes taps straight through to the avatar stage.
import { cn } from 'cn';
import { Text, View } from 'nsh';
import { t } from '../../i18n';
import { config, shell } from '../../state/game-loop';
import { openSheet, setView, sidebarOpen } from '../../state/views';
import { Button, Icon } from '../../ui';
import { StaminaAppleRow } from '../StaminaAppleRow';
import { hideHud, HUD_GLASS, hudTopStyle, SAFE_OFFSET } from './hud';
import { TodToggle } from './TodToggle';

const ICON_SIZE = 12;

/** Dark translucent pill shared by the top-bar chips. */
const CHIP = 'h-7 gap-1.5 px-2.5 text-xs font-medium';

/** Backdrop blur mapped from the mockup's `backdrop-blur-md`. */
const GLASS = HUD_GLASS;

/** The HUD status strip: hamburger, location, time of day, then stamina and gold. */
export function TopBar() {
  return (
    <View
      testID="top-bar"
      class={cn('flex flex-col max-w-2xl mx-auto w-full gap-2.5 px-3 pb-1', SAFE_OFFSET.TOP)}
      style={hudTopStyle()}>
      <View class="flex items-center gap-2.5">
        <Button
          size="icon"
          variant="toggle"
          testID="open-sidebar"
          accessibilityLabel={t('topbar.open_navigation')}
          class="size-10"
          style={GLASS}
          onPress={() => sidebarOpen.set(true)}>
          <Icon name="menu" size={18} />
        </Button>
        <View class="flex flex-1 gap-1.5 items-center">
          <Button
            size="sm"
            variant="toggle"
            testID="location-chip"
            accessibilityLabel={t('shell.location')}
            class={cn(CHIP, 'max-w-28')}
            style={GLASS}
            onPress={() => setView('world')}>
            <Icon name="map-pin" size={ICON_SIZE} color="gold" />
            <Text class="line-clamp-1 text-xs font-medium text-foreground">
              {shell().stageName || t('topbar.hideout')}
            </Text>
          </Button>
          <TodToggle class={CHIP} style={GLASS} iconSize={ICON_SIZE} />
        </View>
        <Button
          size="icon"
          variant="toggle"
          testID="rail-hide-hud"
          accessibilityLabel={t('shell.hide_hud')}
          class="size-10 self-end"
          style={GLASS}
          onPress={hideHud}>
          <Icon name="eye-off" size={18} />
        </Button>
      </View>
      <View class="self-start">
        <Button
          size="sm"
          variant="toggle"
          testID="stamina-chip"
          accessibilityLabel={`${t('shell.stamina')}: ${config().cheat ? '∞' : `${shell().stamina}/${shell().maxStamina}`}`}
          class={CHIP}
          style={GLASS}
          onPress={() => openSheet('status')}>
          <StaminaAppleRow fills={shell().appleFills} size={14} testID="top-stamina-apples" />
        </Button>
      </View>
      <View class="self-start">
        <Button
          size="sm"
          variant="toggle"
          testID="gold-chip"
          accessibilityLabel={t('shell.gold')}
          class={CHIP}
          style={GLASS}
          onPress={() => openSheet('inv')}>
          <Icon name="coins" size={ICON_SIZE} color="gold" />
          <Text class="text-xs font-medium text-foreground">{shell().money}</Text>
        </Button>
      </View>
    </View>
  );
}
