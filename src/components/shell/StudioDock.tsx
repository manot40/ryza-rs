// The character studio dock: a frameless two-row panel in the dialogue box's
// place (same vignette), so the avatar stays in view while it is adjusted.
// Row 1 scrolls the active tab's items (expression and motion pills, costume
// cards, display toggles); row 2 holds the tabs, the stand/sit chip and the
// camera reset. Panning and zooming happen on the stage itself (drag, wheel),
// so the dock carries no camera buttons. It works in both the normal HUD and
// photo mode.
import { cn } from 'cn';
import {
  createMotion,
  effect,
  LayoutAnimation,
  reduceMotion,
  Scroll,
  safeArea,
  signal,
  Text,
  untracked,
  View,
  windowSize,
} from 'nsh';
import { RyzaRpg } from 'core';
import { t } from '../../i18n';
import { nsfw, shell } from '../../state/game-loop';
import { stage } from '../../state/stage-handle';
import { studioOpen, studioTab, type StudioTab } from '../../state/views';
import { toast } from '../../state/toast';
import { toastRejection } from '../../views/rpg-text';
import { Button, DURATION, EASE_SETTLE, Icon, LINE_LEAVE, LINE_REVEAL } from '../../ui';
import { CostumePicker } from './CostumePicker';
import { HUD_GLASS, HUD_VIGNETTE, studioDockStyle } from './hud';
import { WIDE_BREAKPOINT } from './layout';

/** Expressions every bundled rig ships (`EmotionProfilesV4`). */
const EMOTIONS = [
  'neutral',
  'happy',
  'laughing',
  'shy',
  'tease',
  'sad',
  'crying',
  'angry',
  'cuddle',
] as const;
/** One-shot motions to try (the rigs' tap-reaction overlays). */
const MOTIONS = [
  'motion_touch_A_001_active',
  'motion_touch_A_004_active',
  'motion_touch_A_005_active',
  'motion_touch_A_006_active',
] as const;

const EMOTION_LABEL: Record<(typeof EMOTIONS)[number], () => string> = {
  neutral: () => t('rpg.emotion_neutral'),
  happy: () => t('rpg.emotion_happy'),
  laughing: () => t('rpg.emotion_laughing'),
  shy: () => t('rpg.emotion_shy'),
  tease: () => t('rpg.emotion_tease'),
  sad: () => t('rpg.emotion_sad'),
  crying: () => t('rpg.emotion_crying'),
  angry: () => t('rpg.emotion_angry'),
  cuddle: () => t('rpg.emotion_cuddle'),
};

const TABS: readonly { tab: StudioTab; label: () => string }[] = [
  { tab: 'expression', label: () => t('rpg.expression') },
  { tab: 'motion', label: () => t('rpg.motion') },
  { tab: 'costume', label: () => t('drawer.costumes') },
  { tab: 'display', label: () => t('rpg.display') },
];

/** Postures in the order the chip cycles through them. */
const POSTURES = [
  { id: 'posture_standing', icon: 'person-standing', label: () => t('talkview.stand') },
  { id: 'posture_sitting', icon: 'armchair', label: () => t('talkview.sit') },
  { id: 'posture_sitting_agura', icon: 'armchair', label: () => t('talkview.sit_agura') },
] as const;

/** A row-1 pill: glass when idle, gold when picked. */
const PILL = 'h-auto shrink-0 gap-1.5 px-3 py-1.5';
const TOGGLE_PILL = cn(
  PILL,
  'bg-black/60 hover:bg-black/70 active:bg-black/70 selected:border-gold/60 selected:bg-gold/20'
);

/** One display toggle: a status dot and its label. */
function TogglePill(props: {
  testID: string;
  label: string;
  on: boolean;
  disabled?: boolean;
  onPress: () => void;
}) {
  return (
    <Button
      testID={props.testID}
      variant="toggle"
      selected={props.on}
      disabled={props.disabled}
      class={TOGGLE_PILL}
      style={HUD_GLASS}
      onPress={props.onPress}>
      <View class={cn('size-1.5 rounded-full', props.on ? 'bg-gold' : 'bg-white/30')} />
      <Text class={cn('text-xs font-medium', props.on ? 'text-gold' : 'text-slate-300')}>{props.label}</Text>
    </Button>
  );
}

/** The bottom studio dock (expression, motion, display, posture, camera reset). */
export function StudioDock() {
  /** The pill row's arrival when the tab changes. */
  const row = createMotion();
  /** The reset icon's counter-clockwise turn. */
  const resetSpin = createMotion();
  /** The tab the highlight is on (moves at once). */
  const tab = studioTab;
  /** The tab whose items the row shows: it follows `tab` once the old items have faded out. */
  const shown = signal<StudioTab>(untracked(studioTab));
  let swapping = false;
  /** Fades the old items out, then swaps in the new ones: never both at once. */
  const swapRow = async () => {
    swapping = true;
    if (!reduceMotion()) await row.play(LINE_LEAVE);
    // Only the dock's height (pills to taller costume cards) animates: the old items are
    // already gone, so no removal ghost can overlap the new ones.
    if (!reduceMotion()) {
      LayoutAnimation.configureNext({ duration: DURATION.base, update: { type: 'easeInEaseOut' } });
    }
    shown.set(untracked(tab));
    swapping = false;
    void row.play(LINE_REVEAL);
  };
  effect(() => {
    const next = tab();
    if (untracked(shown) === next) return;
    // Opened already on another tab (the sidebar's Costumes row): nothing to leave.
    if (!untracked(studioOpen)) shown.set(next);
    else if (!swapping) void swapRow();
  });
  /** Index into `POSTURES`; standing until the shell snapshot arrives. */
  const posture = () =>
    Math.max(
      0,
      POSTURES.findIndex((p) => p.id === shell().posture)
    );
  const wide = () => windowSize().width >= WIDE_BREAKPOINT;
  const togglePosture = () =>
    void RyzaRpg.setPosture(POSTURES[(posture() + 1) % POSTURES.length].id).catch(toastRejection);
  const resetCamera = () => {
    stage.handle()?.zoomReset();
    void resetSpin.play({ keyframes: { rotate: [0, -360] }, duration: 420, easing: EASE_SETTLE });
  };

  return (
    <View
      testID="studio-dock"
      class="absolute inset-x-0 bottom-0 px-3 pb-3.5 pt-10"
      style={{ ...studioDockStyle(), backgroundImage: HUD_VIGNETTE }}
      accessibilityElementsHidden={!studioOpen()}
      importantForAccessibility={studioOpen() ? 'auto' : 'no-hide-descendants'}>
      <View class="mx-auto w-full max-w-2xl">
        <Scroll
          horizontal
          testID="studio-pills"
          class="pb-2.5"
          contentClass="flex-row items-center gap-1.5"
          style={row.style}>
          <If when={shown() === 'expression'}>
            <Each of={[...EMOTIONS]}>
              {(emotion) => (
                <Button
                  testID={`emotion-${emotion()}`}
                  variant="toggle"
                  selected={stage.state().emotion === emotion()}
                  class={PILL}
                  style={HUD_GLASS}
                  onPress={() => stage.set({ emotion: emotion() })}>
                  <Text
                    class={cn(
                      'text-xs font-medium',
                      stage.state().emotion === emotion() ? 'text-primary-foreground' : 'text-slate-200'
                    )}>
                    {EMOTION_LABEL[emotion()]()}
                  </Text>
                </Button>
              )}
            </Each>
          </If>
          <If when={shown() === 'motion'}>
            <Each of={[...MOTIONS]}>
              {(motion, index) => (
                <Button
                  testID={`motion-${index() + 1}`}
                  variant="toggle"
                  class={PILL}
                  style={HUD_GLASS}
                  onPress={() => stage.handle()?.triggerMotion(motion())}>
                  <Icon name="hand" size={12} color="gold" />
                  <Text class="text-xs font-medium text-slate-200">
                    {t('rpg.motion_0', { p0: index() + 1 })}
                  </Text>
                </Button>
              )}
            </Each>
          </If>
          <If when={shown() === 'costume'}>
            <CostumePicker />
          </If>
          <If when={shown() === 'display'}>
            <TogglePill
              testID="studio-rim"
              label={t('rpg.rim_light')}
              on={shell().rim}
              onPress={() => void RyzaRpg.setRimEnabled(!shell().rim).catch(toastRejection)}
            />
            <TogglePill
              testID="studio-nsfw"
              label={t('rpg.alternate_texture')}
              on={nsfw().active}
              disabled={!nsfw().enabled}
              onPress={() => void RyzaRpg.setNsfwActive(!nsfw().active).catch(toastRejection)}
            />
          </If>
        </Scroll>

        <View class="flex-row items-center justify-between gap-2 border-t border-white/10 pt-2">
          <Scroll
            horizontal
            testID="studio-tabs"
            role="tablist"
            class="min-w-0 flex-1"
            contentClass="flex-row items-center gap-1">
            {TABS.map((entry) => (
              <Button
                testID={`studio-tab-${entry.tab}`}
                selected={tab() === entry.tab}
                class="h-auto shrink-0 rounded-full px-2.5 py-1.5 selected:bg-white/15"
                onPress={() => tab.set(entry.tab)}>
                <Text
                  class={cn('text-xs font-semibold', tab() === entry.tab ? 'text-gold' : 'text-slate-400')}>
                  {entry.label()}
                </Text>
              </Button>
            ))}
          </Scroll>
          <View class="shrink-0 flex-row items-center gap-1.5">
            <Button
              testID="studio-posture"
              size={wide() ? 'sm' : 'icon'}
              variant="toggle"
              accessibilityLabel={t('talkview.toggle_posture')}
              class={wide() ? undefined : 'size-7'}
              style={HUD_GLASS}
              onPress={togglePosture}>
              <Icon name={POSTURES[posture()].icon} size={14} color="foreground" />
              <If when={wide()}>
                <Text class="text-xs font-medium text-foreground">{POSTURES[posture()].label()}</Text>
              </If>
            </Button>
            <Button
              testID="studio-reset"
              size="icon"
              variant="toggle"
              accessibilityLabel={t('rpg.reset_position')}
              class="size-7"
              style={HUD_GLASS}
              onPress={resetCamera}>
              <View style={resetSpin.style}>
                <Icon name="rotate-ccw" size={14} />
              </View>
            </Button>
          </View>
        </View>
        <View style={{ height: safeArea().bottom }} />
      </View>
    </View>
  );
}

/** Shows the stage's `variantMiss` event: the outfit has no alternate texture. */
export function announceVariantMiss(): void {
  toast.show(t('rpg.variant_missing'));
}
