// The adaptive app shell. `<AvatarStage/>` is mounted ONCE here, as an unclipped
// full-screen `nsh-gpu` background, so switching routes never reloads Spine
// skeletons. Everything over it uses `pointerEvents: "box-none"`: children take
// presses, empty space passes taps and drags through to the stage's own hit-testing.
import { effect, platform, View } from 'nsh';
import { BackHandler } from 'nsh/mobile';
import { RyzaAudio, RyzaRpg } from 'core';
import { AvatarStage } from '../AvatarStage';
import { config, shell, timeOfDayCode, useGameClock } from '../../state/game-loop';
import {
  activeOverlay,
  activeSheet,
  activeView,
  chatLogOpen,
  closeOverlay,
  closeSheet,
  closeView,
  hudHidden,
  modePopoverOpen,
  photoDialogueOpen,
  sidebarOpen,
  studioOpen,
  worldBackHandler,
  worldCovers,
} from '../../state/views';
import { stage } from '../../state/stage-handle';
import { toast } from '../../state/toast';
import { t } from '../../i18n';
import { ChatLog } from '../talk/ChatLog';
import { DialogueBox } from '../talk/DialogueBox';
import { ConfirmOverlay } from '../overlays/ConfirmOverlay';
import { OverlayHost } from '../overlays/OverlayHost';
import { closePhotoDialogue, closeStudio, dialogueVisible, HUD_GLASS, hudBottomStyle, showHud } from './hud';
import { PhotoControls } from './PhotoControls';
import { QuickSheetHost } from './QuickSheetHost';
import { Sidebar } from './Sidebar';
import { announceVariantMiss, StudioDock } from './StudioDock';
import { TopLayerFx } from './TopLayer';
import { TopBar } from './TopBar';
import { RailMenu } from './RailMenu';
import { ViewSheetHost } from './ViewSheetHost';
import { WorldMapScreen } from '../../views/world/WorldMapScreen';

/** Window width (points) from which the shell switches to its wide layout. */
export { WIDE_BREAKPOINT } from './layout';

const PASS_THROUGH = { pointerEvents: 'box-none' } as const;

/** Resolves the persisted `maxFps` preference to the stage prop (`auto` picks the platform default). */
function stageMaxFps(raw: string): '60' | '120' | 'native' {
  if (raw === '60' || raw === '120' || raw === 'native') return raw;
  return platform.os === 'android' ? '60' : 'native';
}

/** What Android back unwinds, topmost first: the first open entry closes. */
const BACK_STACK: readonly { open: () => boolean; close: () => void }[] = [
  { open: () => activeOverlay() !== null, close: closeOverlay },
  { open: chatLogOpen, close: () => chatLogOpen.set(false) },
  { open: modePopoverOpen, close: () => modePopoverOpen.set(false) },
  { open: () => activeSheet() !== null, close: closeSheet },
  {
    open: () => activeView() === 'world' && (worldBackHandler()?.() ?? false),
    close: () => {
      /* handled inside `worldBackHandler` above */
    },
  },
  { open: () => activeView() !== null, close: closeView },
  { open: sidebarOpen, close: () => sidebarOpen.set(false) },
  { open: studioOpen, close: closeStudio },
  { open: photoDialogueOpen, close: closePhotoDialogue },
  { open: hudHidden, close: showHud },
];

export function AppShell() {
  useGameClock();

  // Keep looping BGM and stage ambient audio in sync with the active route,
  // stage and time of day (Rust deduplicates unchanged tracks and decodes off
  // the UI thread).
  effect(() => {
    const overlay = activeOverlay();
    const route =
      overlay?.kind === 'title' || overlay?.kind === 'prologue'
        ? overlay.kind
        : activeView() === 'world'
          ? 'world'
          : 'talk';
    const s = shell();
    void RyzaAudio.syncSceneAudio(route, s.stage, timeOfDayCode(s.tod));
  });

  // Tell the player when the main quest becomes claimable, wherever it happened.
  // The first bound value only sets the baseline (no toast on launch).
  let questWasReady: boolean | undefined;
  effect(() => {
    if (!shell().stage) return;
    const ready = shell().mainQuestReady;
    if (ready && questWasReady === false) {
      // After the effect: showing a toast writes a signal.
      queueMicrotask(() => toast.show(t('rpg.quest_goal_reached')));
    }
    questWasReady = ready;
  });

  // Android hardware/gesture back: close the topmost transient UI, or let the
  // app leave when nothing is open.
  BackHandler.on('press', () => {
    const layer = BACK_STACK.find((entry) => entry.open());
    layer?.close();
    return layer !== undefined;
  });
  return (
    <View testID="app-shell" class="flex-1 bg-background">
      <AvatarStage
        testID="avatar-stage"
        // `invisible` keeps the surface and its size, but NSH stops asking for frames.
        class={worldCovers() ? 'invisible absolute inset-0' : 'absolute inset-0'}
        ref={stage.attach}
        skinId={shell().stageSkin || shell().skin || undefined}
        sceneKey={shell().stage || undefined}
        atlasVariant={shell().nsfwActive ? 'nsfw' : 'default'}
        timeOfDay={timeOfDayCode(shell().tod)}
        rimEnabled={shell().rim}
        emotion={stage.state().emotion}
        attitude={stage.state().attitude}
        poseType={stage.state().poseType}
        posture={shell().posture}
        hidden={stage.state().hidden}
        asmr={shell().mode === 'asmr'}
        interactive={stage.state().interactive}
        maxFps={stageMaxFps(config().maxFps)}
        lowRamTextureCap={config().lowRamTextureCap}
        onVariantMiss={announceVariantMiss}
        onError={(event) => {
          console.error('[AvatarStage]', event.message);
        }}
        onTapZone={(event) => {
          void RyzaRpg.playSfx('touch_start');
          void RyzaRpg.playTapVoice(event.overlay ?? '');
          void RyzaRpg.recordTouch().catch(() => undefined);
        }}
      />
      {/* Hidden HUD: taps reach the stage and screen readers skip the hidden layers. */}
      <View class="absolute inset-0 flex-col" style={PASS_THROUGH}>
        <View
          style={{ pointerEvents: hudHidden() ? 'none' : 'box-none' }}
          accessibilityElementsHidden={hudHidden()}
          importantForAccessibility={hudHidden() ? 'no-hide-descendants' : 'auto'}>
          <TopBar />
          <RailMenu />
        </View>
        {/* Empty stage surface above the dialogue box: taps pass through. */}
        <View class="flex-1" style={PASS_THROUGH} />
        {/* The studio dock or hidden-HUD mode slides it out; screen readers skip it then. */}
        <View
          style={hudBottomStyle()}
          accessibilityElementsHidden={!dialogueVisible()}
          importantForAccessibility={dialogueVisible() ? 'auto' : 'no-hide-descendants'}>
          <DialogueBox />
        </View>
      </View>
      <StudioDock />
      <PhotoControls />
      <If when={activeView() === 'world'}>
        <WorldMapScreen />
      </If>
      <ViewSheetHost />
      <QuickSheetHost />
      <Sidebar />
      <If when={chatLogOpen()}>
        <ChatLog style={HUD_GLASS} />
      </If>
      <OverlayHost />
      <ConfirmOverlay />
      <TopLayerFx layer="root" />
    </View>
  );
}
