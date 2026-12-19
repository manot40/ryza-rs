// A firing alarm (legacy `AlarmOverlay.svelte`): the time, what kind of
// greeting it is, Snooze (when the alarm allows it) and Dismiss. Snoozing
// re-raises this overlay after the alarm's snooze length (`snoozeAlarm`).
import { Text, View } from "nsh";
import { t } from "../../i18n";
import { snoozeAlarm } from "../../state/alarm-clock";
import { closeOverlay, type ActiveOverlay } from "../../state/views";
import { Button, Icon } from "../../ui";
import { OverlayFrame } from "./OverlayFrame";

type AlarmPayload = Extract<ActiveOverlay, { kind: "alarm" }>;

function typeLabel(alarmType: string): string {
  switch (alarmType) {
    case "goodMorning":
      return t("alarmview.good_morning");
    case "playWithMe":
      return t("alarmview.play_with_me");
    case "task":
      return t("alarmview.task_reminder");
    case "wellDone":
      return t("alarmview.well_done");
    default:
      return alarmType;
  }
}

export function AlarmOverlay(props: { alarm: AlarmPayload }) {
  const canSnooze = () => props.alarm.snoozeMin !== 0;
  return (
    <OverlayFrame
      testID="overlay-alarm"
      accessibilityLabel={t("drawer.alarm_clock")}
    >
      <Icon name="alarm-clock" size={36} color="gold" />
      <View class="items-center gap-1">
        <Text
          testID="alarm-time"
          role="header"
          class="text-5xl font-extrabold text-gold"
        >
          {props.alarm.time}
        </Text>
        <Text
          testID="alarm-type"
          class="text-sm font-semibold text-muted-foreground"
        >
          {typeLabel(props.alarm.alarmType)}
        </Text>
      </View>
      <View class="w-full flex-row gap-2">
        <If when={canSnooze()}>
          <Button
            testID="alarm-snooze"
            variant="outline"
            class="flex-1"
            onPress={() => {
              snoozeAlarm(props.alarm);
              closeOverlay();
            }}
          >
            <Text class="text-sm font-medium">{t("alarmoverlay.snooze")}</Text>
          </Button>
        </If>
        <Button
          testID="alarm-dismiss"
          variant="default"
          class="flex-1"
          onPress={closeOverlay}
        >
          <Text class="text-sm font-medium">{t("alarmoverlay.dismiss")}</Text>
        </Button>
      </View>
    </OverlayFrame>
  );
}
