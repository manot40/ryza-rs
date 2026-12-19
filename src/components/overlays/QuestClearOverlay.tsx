// The celebration after a quest, daily or welcome claim (legacy
// `QuestClearOverlay.svelte`): what was cleared, a praise line and the
// reward, over the confetti burst the claimer fired with `triggerConfetti()`.
import { Text, View } from "nsh";
import { t } from "../../i18n";
import { closeOverlay, type ActiveOverlay } from "../../state/views";
import { Button, Icon } from "../../ui";
import { OverlayFrame } from "./OverlayFrame";

type QuestClearPayload = Extract<ActiveOverlay, { kind: "questClear" }>;

export function QuestClearOverlay(props: { clear: QuestClearPayload }) {
  return (
    <OverlayFrame
      testID="overlay-quest-clear"
      accessibilityLabel={t("questclearoverlay.quest_cleared")}
    >
      <Icon name="trophy" size={40} color="gold" />
      <View class="items-center gap-2">
        <Text
          role="header"
          testID="clear-heading"
          class="text-center text-xl font-semibold text-gold"
        >
          {props.clear.heading ?? t("questclearoverlay.quest_cleared_2")}
        </Text>
        <Text
          testID="clear-title"
          class="text-center text-base font-medium text-card-foreground"
        >
          {props.clear.title}
        </Text>
        <If when={props.clear.praise}>
          <Text
            testID="clear-praise"
            class="text-center text-sm text-muted-foreground"
          >
            {props.clear.praise}
          </Text>
        </If>
        <If when={props.clear.rewardSummary}>
          <Text
            testID="clear-reward"
            class="text-center text-sm font-medium text-leaf"
          >
            {props.clear.rewardSummary}
          </Text>
        </If>
      </View>
      <Button
        testID="clear-ok"
        variant="default"
        class="w-full"
        onPress={closeOverlay}
      >
        <Text class="text-sm font-medium">{t("questclearoverlay.ok")}</Text>
      </Button>
    </OverlayFrame>
  );
}
