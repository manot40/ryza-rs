// Route `"chara"`: a pointer-transparent overlay over the one shared avatar
// stage (mounted by `AppShell`), with camera zoom/pan, posture, an expression
// and motion tester, the rim light, and the live alternate-texture toggle.
// The stage is driven through `stage` (ephemeral inputs + command handle) and
// the Rust settings signals; nothing here mounts a stage of its own.
import { Text, View } from "nsh";
import { RyzaRpg } from "core";
import { t } from "../i18n";
import { nsfw, shell } from "../state/game-loop";
import { stage } from "../state/stage-handle";
import { toast } from "../state/toast";
import { Button, Icon, Segmented, Switch, type IconName } from "../ui";
import { toastRejection } from "./rpg-text";
import { Section, ViewPanel } from "./ViewPanel";

/** Expressions every bundled rig ships (`EmotionProfilesV4`). */
export const EMOTIONS = [
  "neutral",
  "happy",
  "laughing",
  "shy",
  "tease",
  "sad",
  "crying",
  "angry",
  "cuddle",
] as const;
/** One-shot motions to try (the rigs' tap-reaction overlays). */
export const MOTIONS = [
  "motion_touch_A_001_active",
  "motion_touch_A_004_active",
  "motion_touch_A_005_active",
  "motion_touch_A_006_active",
] as const;

const ZOOM_STEP = 0.15;
const PAN_STEP = 40;

type Posture = "posture_standing" | "posture_sitting";

const PAN: readonly {
  icon: IconName;
  dx: number;
  dy: number;
  key: string;
  label: () => string;
}[] = [
  {
    icon: "arrow-left",
    dx: -PAN_STEP,
    dy: 0,
    key: "left",
    label: () => t("rpg.pan_left"),
  },
  {
    icon: "arrow-up",
    dx: 0,
    dy: -PAN_STEP,
    key: "up",
    label: () => t("rpg.pan_up"),
  },
  {
    icon: "arrow-down",
    dx: 0,
    dy: PAN_STEP,
    key: "down",
    label: () => t("rpg.pan_down"),
  },
  {
    icon: "arrow-right",
    dx: PAN_STEP,
    dy: 0,
    key: "right",
    label: () => t("rpg.pan_right"),
  },
];

const EMOTION_LABEL: Record<(typeof EMOTIONS)[number], () => string> = {
  neutral: () => t("rpg.emotion_neutral"),
  happy: () => t("rpg.emotion_happy"),
  laughing: () => t("rpg.emotion_laughing"),
  shy: () => t("rpg.emotion_shy"),
  tease: () => t("rpg.emotion_tease"),
  sad: () => t("rpg.emotion_sad"),
  crying: () => t("rpg.emotion_crying"),
  angry: () => t("rpg.emotion_angry"),
  cuddle: () => t("rpg.emotion_cuddle"),
};

export function CharaView() {
  const posture = (): Posture =>
    shell().posture === "posture_sitting"
      ? "posture_sitting"
      : "posture_standing";

  return (
    <ViewPanel testID="view-chara" title={t("shell.chara")} layout="sheet">
      <Section title={t("rpg.camera")}>
        <View class="flex-row flex-wrap items-center gap-1">
          <Button
            testID="chara-zoom-in"
            size="icon"
            variant="outline"
            accessibilityLabel={t("talkview.zoom_in")}
            onPress={() => stage.handle()?.zoomBy(ZOOM_STEP)}
          >
            <Icon name="zoom-in" size={18} />
          </Button>
          <Button
            testID="chara-zoom-out"
            size="icon"
            variant="outline"
            accessibilityLabel={t("talkview.zoom_out")}
            onPress={() => stage.handle()?.zoomBy(-ZOOM_STEP)}
          >
            <Icon name="zoom-out" size={18} />
          </Button>
          <Button
            testID="chara-zoom-reset"
            size="icon"
            variant="outline"
            accessibilityLabel={t("talkview.reset_zoom")}
            onPress={() => stage.handle()?.zoomReset()}
          >
            <Icon name="rotate-cw" size={18} />
          </Button>
          <Each of={[...PAN]} key={(entry) => entry.key}>
            {(entry) => (
              <Button
                testID={`chara-pan-${entry().key}`}
                size="icon"
                variant="ghost"
                accessibilityLabel={entry().label()}
                onPress={() => stage.handle()?.panBy(entry().dx, entry().dy)}
              >
                <Icon name={entry().icon} size={18} />
              </Button>
            )}
          </Each>
        </View>
      </Section>
      <Section title={t("talkview.toggle_posture")}>
        <Segmented<Posture>
          testID="chara-posture"
          accessibilityLabel={t("talkview.toggle_posture")}
          value={posture()}
          onChange={(next) =>
            void RyzaRpg.setPosture(next).catch(toastRejection)
          }
          options={[
            {
              value: "posture_standing",
              label: t("talkview.stand"),
              testID: "posture-standing",
            },
            {
              value: "posture_sitting",
              label: t("talkview.sit"),
              testID: "posture-sitting",
            },
          ]}
        />
      </Section>
      <Section title={t("rpg.expression")}>
        <View class="flex-row flex-wrap gap-1">
          <Each of={[...EMOTIONS]}>
            {(emotion) => (
              <Button
                testID={`emotion-${emotion()}`}
                size="sm"
                variant={
                  stage.state().emotion === emotion() ? "default" : "outline"
                }
                selected={stage.state().emotion === emotion()}
                onPress={() => stage.set({ emotion: emotion() })}
              >
                <Text class="text-xs">{EMOTION_LABEL[emotion()]()}</Text>
              </Button>
            )}
          </Each>
        </View>
      </Section>
      <Section title={t("rpg.motion")}>
        <View class="flex-row flex-wrap gap-1">
          <Each of={[...MOTIONS]}>
            {(motion, index) => (
              <Button
                testID={`motion-${index() + 1}`}
                size="sm"
                variant="outline"
                onPress={() => stage.handle()?.triggerMotion(motion())}
              >
                <Icon name="hand" size={12} />
                <Text class="text-xs">
                  {t("rpg.motion_0", { p0: index() + 1 })}
                </Text>
              </Button>
            )}
          </Each>
        </View>
      </Section>
      <Section title={t("rpg.display")}>
        <Switch
          testID="chara-rim"
          label={t("rpg.rim_light")}
          checked={shell().rim}
          onChange={(enabled) =>
            void RyzaRpg.setRimEnabled(enabled).catch(toastRejection)
          }
        />
        <NsfwSwitch testID="chara-nsfw" />
      </Section>
    </ViewPanel>
  );
}

/** The live alternate-texture toggle; disabled until opted in (Settings). */
export function NsfwSwitch(props: { testID: string }) {
  return (
    <View class="gap-0.5">
      <Switch
        testID={props.testID}
        label={t("rpg.alternate_texture")}
        checked={nsfw().active}
        disabled={!nsfw().enabled}
        onChange={(active) =>
          void RyzaRpg.setNsfwActive(active).catch(toastRejection)
        }
      />
      <If when={!nsfw().enabled}>
        <Text class="text-xs text-muted-foreground">
          {t("rpg.nsfw_disabled")}
        </Text>
      </If>
    </View>
  );
}

/** Shows the stage's `variantMiss` event: the outfit has no alternate texture. */
export function announceVariantMiss(): void {
  toast.show(t("rpg.variant_missing"));
}
