// The adaptive app shell. `<AvatarStage/>` is mounted ONCE here, as an unclipped
// full-screen background, so switching routes never reloads Spine skeletons (and
// Android's `SurfaceView` stays layered behind all UI). Everything over it uses
// `pointerEvents: "box-none"`: children take presses, empty space passes taps and
// drags through to the stage's own hit-testing.
import { platform, View, windowSize } from "nsh";
import { BackHandler } from "nsh/mobile";
import { RyzaRpg } from "core";
import { announceVariantMiss } from "../../views/CharaView";
import { AvatarStage } from "../AvatarStage";
import {
  activeOverlay,
  activeSheet,
  activeView,
  closeOverlay,
  closeSheet,
  config,
  drawerOpen,
  setView,
  shell,
  timeOfDayCode,
} from "../../state/app-state";
import { stage } from "../../state/stage-handle";
import { renderView } from "../../views/registry";
import { ConfirmOverlay } from "../overlays/ConfirmOverlay";
import { OverlayHost } from "../overlays/OverlayHost";
import { ConfettiCanvas } from "../fx/ConfettiCanvas";
import { FireCanvas } from "../fx/FireCanvas";
import { Drawer } from "./Drawer";
import { MobileTabBar } from "./MobileTabBar";
import { QuickSheetHost } from "./QuickSheetHost";
import { SideMenu } from "./SideMenu";
import { ToastHost } from "./ToastHost";
import { TopBar } from "./TopBar";

/** Window width (points) from which the persistent side menu replaces the tab bar. */
export const WIDE_BREAKPOINT = 768;

const PASS_THROUGH = { pointerEvents: "box-none" } as const;

/** Resolves the persisted `maxFps` preference to the stage prop (`auto` picks the platform default). */
function stageMaxFps(raw: string): "60" | "120" | "native" {
  if (raw === "60" || raw === "120" || raw === "native") return raw;
  return platform.os === "android" ? "60" : "native";
}

export function AppShell() {
  const wide = () => windowSize().width >= WIDE_BREAKPOINT;

  // Android hardware/gesture back: unwind transient UI before leaving the app.
  BackHandler.on("press", () => {
    if (activeOverlay()) {
      closeOverlay();
      return true;
    }
    if (activeSheet()) {
      closeSheet();
      return true;
    }
    if (drawerOpen()) {
      drawerOpen.set(false);
      return true;
    }
    if (activeView() !== "talk") {
      setView("talk");
      return true;
    }
    return false;
  });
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
        onTapZone={() => void RyzaRpg.recordTouch().catch(() => undefined)}
      />
      <View class="absolute inset-0 flex-row" style={PASS_THROUGH}>
        <If when={wide()}>
          <SideMenu />
        </If>
        <View class="flex-1" style={PASS_THROUGH}>
          <TopBar compact={!wide()} />
          <View testID="view-slot" class="flex-1" style={PASS_THROUGH}>
            {renderView(activeView())}
          </View>
          <If when={!wide()}>
            <MobileTabBar />
          </If>
        </View>
      </View>
      <If when={!wide()}>
        <Drawer />
      </If>
      <QuickSheetHost />
      <OverlayHost />
      <ToastHost />
      <ConfirmOverlay />
      <FireCanvas />
      <ConfettiCanvas />
    </View>
  );
}
