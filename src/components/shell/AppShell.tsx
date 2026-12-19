// The adaptive app shell. `<AvatarStage/>` is mounted ONCE here, as an unclipped
// full-screen background, so switching routes never reloads Spine skeletons (and
// Android's `SurfaceView` stays layered behind all UI). Everything over it uses
// `pointerEvents: "box-none"`: children take presses, empty space passes taps and
// drags through to the stage's own hit-testing.
import { effect, platform, View } from "nsh";
import { BackHandler } from "nsh/mobile";
import { RyzaAudio, RyzaRpg } from "core";
import { announceVariantMiss } from "../../views/CharaView";
import { AvatarStage } from "../AvatarStage";
import { config, shell, timeOfDayCode } from "../../state/game-loop";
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
  sidebarOpen,
} from "../../state/views";
import { stage } from "../../state/stage-handle";
import { ChatLog } from "../talk/ChatLog";
import { DialogueBox } from "../talk/DialogueBox";
import { ConfirmOverlay } from "../overlays/ConfirmOverlay";
import { OverlayHost } from "../overlays/OverlayHost";
import { ConfettiCanvas } from "../fx/ConfettiCanvas";
import { FireCanvas } from "../fx/FireCanvas";
import { hudBottomStyle, showHud } from "./hud";
import { PhotoModeCatcher } from "./PhotoModeCatcher";
import { QuickSheetHost } from "./QuickSheetHost";
import { Sidebar } from "./Sidebar";
import { ToastHost } from "./ToastHost";
import { TopBar } from "./TopBar";
import { RailMenu } from "./RailMenu";
import { ViewSheetHost } from "./ViewSheetHost";

/** Window width (points) from which the shell switches to its wide layout. */
export { WIDE_BREAKPOINT } from "./layout";

const PASS_THROUGH = { pointerEvents: "box-none" } as const;

/** Resolves the persisted `maxFps` preference to the stage prop (`auto` picks the platform default). */
function stageMaxFps(raw: string): "60" | "120" | "native" {
  if (raw === "60" || raw === "120" || raw === "native") return raw;
  return platform.os === "android" ? "60" : "native";
}

export function AppShell() {
  // Keep looping BGM and stage ambient audio in sync with the active route,
  // stage and time of day (Rust deduplicates unchanged tracks and decodes off
  // the UI thread).
  effect(() => {
    const overlay = activeOverlay();
    const route =
      overlay?.kind === "title" || overlay?.kind === "prologue"
        ? overlay.kind
        : activeView() === "world"
          ? "world"
          : "talk";
    const s = shell();
    void RyzaAudio.syncSceneAudio(route, s.stage, timeOfDayCode(s.tod));
  });

  // Android hardware/gesture back: unwind transient UI before leaving the app.
  BackHandler.on("press", () => {
    if (activeOverlay()) {
      closeOverlay();
      return true;
    }
    if (chatLogOpen()) {
      chatLogOpen.set(false);
      return true;
    }
    if (modePopoverOpen()) {
      modePopoverOpen.set(false);
      return true;
    }
    if (activeSheet()) {
      closeSheet();
      return true;
    }
    if (activeView() !== null) {
      closeView();
      return true;
    }
    if (sidebarOpen()) {
      sidebarOpen.set(false);
      return true;
    }
    if (hudHidden()) {
      showHud();
      return true;
    }
    return false;
  });
  const bottomStyle = {
    pointerEvents: "box-none",
    ...hudBottomStyle(),
  } as const;
  return (
    <View testID="app-shell" class="flex-1 bg-background">
      <AvatarStage
        testID="avatar-stage"
        class="absolute inset-0"
        ref={stage.attach}
        skinId={shell().stageSkin || shell().skin || undefined}
        sceneKey={shell().stage || undefined}
        atlasVariant={shell().nsfwActive ? "nsfw" : "default"}
        timeOfDay={timeOfDayCode(shell().tod)}
        rimEnabled={shell().rim}
        emotion={stage.state().emotion}
        attitude={stage.state().attitude}
        poseType={stage.state().poseType}
        hidden={stage.state().hidden}
        interactive={stage.state().interactive}
        maxFps={stageMaxFps(config().maxFps)}
        onVariantMiss={announceVariantMiss}
        onTapZone={(event) => {
          void RyzaRpg.playSfx("touch_start");
          void RyzaRpg.playTapVoice(event.overlay ?? "");
          void RyzaRpg.recordTouch().catch(() => undefined);
        }}
      />
      <View class="absolute inset-0 flex-col" style={PASS_THROUGH}>
        <TopBar />
        <RailMenu />
        {/* Empty stage surface above the dialogue box: taps pass through. */}
        <View class="flex-1" style={PASS_THROUGH} />
        <View style={bottomStyle}>
          <DialogueBox />
        </View>
      </View>
      <If when={hudHidden()}>
        <PhotoModeCatcher />
      </If>
      <ViewSheetHost />
      <QuickSheetHost />
      <Sidebar />
      <If when={chatLogOpen()}>
        <ChatLog />
      </If>
      <OverlayHost />
      <ToastHost />
      <ConfirmOverlay />
      <FireCanvas />
      <ConfettiCanvas />
    </View>
  );
}
