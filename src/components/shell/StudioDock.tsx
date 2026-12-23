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
} from 'nsh';
import { RyzaRpg } from 'core';
import { t } from '../../i18n';
import { nsfw, shell } from '../../state/game-loop';
import {
  isStandingRig as isStandingRigFor,
  SITTING_GESTURE_IDS,
  stage,
  STANDING_GESTURE_IDS,
} from '../../state/stage-handle';
import { studioOpen, studioTab, type StudioTab } from '../../state/views';
import { toast } from '../../state/toast';
import { toastRejection } from '../../views/rpg-text';
import { Button, DURATION, EASE_SETTLE, Icon, LINE_LEAVE, LINE_REVEAL } from '../../ui';
import { CostumePicker } from './CostumePicker';
import { HUD_GLASS, HUD_VIGNETTE, studioDockStyle } from './hud';
import { isWide } from './layout';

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
/** Base idle animations shipped in the bundled `.skel` rigs (`motion_A_001_idle`..). */
function idlePoses(count: number): readonly string[] {
  return Array.from({ length: count }, (_, i) => `motion_A_${String(i + 1).padStart(3, '0')}_idle`);
}
const SITTING_POSES = idlePoses(34);
/** The rigs allow poses 29-34 (tilted legs) only with the legs down. */
const AGURA_POSES = SITTING_POSES.slice(0, 28);
const STANDING_POSES = idlePoses(7);

interface GesturePreset {
  readonly id: string;
  readonly label: () => string;
}

/** Curated additive arm/sway presets (`MotionGroups`) for the standing rig (`_99`). */
const STANDING_GESTURES: readonly GesturePreset[] = [
  { id: STANDING_GESTURE_IDS.behind_back, label: () => t('rpg.gesture_hands_back') },
  { id: STANDING_GESTURE_IDS.hips, label: () => t('rpg.gesture_hands_hips') },
  { id: STANDING_GESTURE_IDS.crossed, label: () => t('rpg.gesture_arms_crossed') },
  { id: STANDING_GESTURE_IDS.wave, label: () => t('rpg.gesture_wave') },
  { id: STANDING_GESTURE_IDS.cheek, label: () => t('rpg.gesture_hand_cheek') },
  { id: STANDING_GESTURE_IDS.whisper, label: () => t('rpg.gesture_whisper') },
  { id: STANDING_GESTURE_IDS.cat_paw, label: () => t('rpg.gesture_cat_paw') },
  { id: STANDING_GESTURE_IDS.sway, label: () => t('rpg.gesture_sway') },
  { id: STANDING_GESTURE_IDS.bounce, label: () => t('rpg.gesture_bounce') },
];

/** Curated additive arm/sway presets (`MotionGroups`) for the sitting rigs (`_01`). */
const SITTING_GESTURES: readonly GesturePreset[] = [
  { id: SITTING_GESTURE_IDS.crossed, label: () => t('rpg.gesture_arms_crossed') },
  { id: SITTING_GESTURE_IDS.hips, label: () => t('rpg.gesture_hands_hips') },
  { id: SITTING_GESTURE_IDS.chest, label: () => t('rpg.gesture_hands_chest') },
  { id: SITTING_GESTURE_IDS.clasped, label: () => t('rpg.gesture_hands_clasped') },
  { id: SITTING_GESTURE_IDS.stretch, label: () => t('rpg.gesture_stretch') },
  { id: SITTING_GESTURE_IDS.double_peace, label: () => t('rpg.gesture_double_peace') },
  { id: SITTING_GESTURE_IDS.whisper, label: () => t('rpg.gesture_whisper') },
  { id: SITTING_GESTURE_IDS.shush, label: () => t('rpg.gesture_shush') },
  { id: SITTING_GESTURE_IDS.point, label: () => t('rpg.gesture_point') },
  { id: SITTING_GESTURE_IDS.clap, label: () => t('rpg.gesture_clap') },
  { id: SITTING_GESTURE_IDS.sway, label: () => t('rpg.gesture_sway') },
  { id: SITTING_GESTURE_IDS.bounce, label: () => t('rpg.gesture_bounce') },
];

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
  { tab: 'gesture', label: () => t('rpg.gesture') },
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
  /** Manually pinned idle pose (`null` = automatic idle cycling). */
  const pinnedPose = signal<string | null>(null);
  const selectPose = (next: string | null) => {
    const resolved = next !== null && untracked(pinnedPose) === next ? null : next;
    pinnedPose.set(resolved);
    stage.handle()?.setPose(resolved);
  };
  /** Active pinned additive gesture (`null` = automatic gestures; shared with LLM turns). */
  const pinnedGesture = stage.gesture;
  const selectGesture = (next: string | null) => {
    const resolved = next !== null && untracked(pinnedGesture) === next ? null : next;
    stage.setGestureId(resolved);
  };
  /** Clear any pinned pose/gesture when posture or outfit changes (rig sets differ). */
  let pinnedFor = '';
  effect(() => {
    // The whole shell snapshot is one signal: gold, stage or rim changes land here too.
    const rig = `${shell().posture}|${shell().skin}`;
    if (rig === pinnedFor) return;
    pinnedFor = rig;
    if (untracked(pinnedPose) !== null) {
      pinnedPose.set(null);
      stage.handle()?.setPose(null);
    }
    if (untracked(pinnedGesture) !== null) {
      stage.setGestureId(null);
    }
  });
  const isStandingRig = () => isStandingRigFor(shell().skin, shell().stageSkin, shell().posture);
  const poses = () => {
    if (isStandingRig()) return STANDING_POSES;
    return shell().posture === 'posture_sitting_agura' ? AGURA_POSES : SITTING_POSES;
  };
  const gestures = () => (isStandingRig() ? STANDING_GESTURES : SITTING_GESTURES);
  /** Index into `POSTURES`; standing until the shell snapshot arrives. */
  const posture = () =>
    Math.max(
      0,
      POSTURES.findIndex((p) => p.id === shell().posture)
    );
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
            <Button
              testID="pose-auto"
              variant="toggle"
              selected={pinnedPose() === null}
              class={PILL}
              style={HUD_GLASS}
              onPress={() => selectPose(null)}>
              <Text
                class={cn(
                  'text-xs font-medium',
                  pinnedPose() === null ? 'text-primary-foreground' : 'text-slate-200'
                )}>
                {t('settings.lang_auto')}
              </Text>
            </Button>
            <Each of={poses()}>
              {(pose, index) => (
                <Button
                  testID={`motion-${index() + 1}`}
                  variant="toggle"
                  selected={pinnedPose() === pose()}
                  class={PILL}
                  style={HUD_GLASS}
                  onPress={() => selectPose(pose())}>
                  <Text
                    class={cn(
                      'text-xs font-medium',
                      pinnedPose() === pose() ? 'text-primary-foreground' : 'text-slate-200'
                    )}>
                    {`#${index() + 1}`}
                  </Text>
                </Button>
              )}
            </Each>
          </If>
          <If when={shown() === 'gesture'}>
            <Button
              testID="gesture-auto"
              variant="toggle"
              selected={pinnedGesture() === null}
              class={PILL}
              style={HUD_GLASS}
              onPress={() => selectGesture(null)}>
              <Text
                class={cn(
                  'text-xs font-medium',
                  pinnedGesture() === null ? 'text-primary-foreground' : 'text-slate-200'
                )}>
                {t('settings.lang_auto')}
              </Text>
            </Button>
            <Each of={gestures()}>
              {(item) => (
                <Button
                  testID={`gesture-${item().id}`}
                  variant="toggle"
                  selected={pinnedGesture() === item().id}
                  class={PILL}
                  style={HUD_GLASS}
                  onPress={() => selectGesture(item().id)}>
                  <Text
                    class={cn(
                      'text-xs font-medium',
                      pinnedGesture() === item().id ? 'text-primary-foreground' : 'text-slate-200'
                    )}>
                    {item().label()}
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
              size={isWide() ? 'sm' : 'icon'}
              variant="toggle"
              accessibilityLabel={t('talkview.toggle_posture')}
              class={isWide() ? undefined : 'size-7'}
              style={HUD_GLASS}
              onPress={togglePosture}>
              <Icon name={POSTURES[posture()].icon} size={14} color="foreground" />
              <If when={isWide()}>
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
