// Route `"alarm"` (legacy `AlarmView.svelte`): Ryza's voiced alarms with an
// add/edit form (time, weekdays, greeting type, voice style, snooze, vibrate),
// enable toggles and delete. While open, a foreground checker shows the alarm
// overlay when an enabled alarm fires.
import { signal, Text, View } from "nsh";
import { RyzaJournal, type AlarmInput, type AlarmItemSnapshot } from "core";
import { t } from "../i18n";
import { alarms } from "../state/game-loop";
import { useAlarmClock } from "../state/alarm-clock";
import { confirmDialog } from "../state/confirm";
import { toast } from "../state/toast";
import { Button, Dialog, Icon, Segmented, Switch, TextField } from "../ui";
import { ViewPanel } from "./ViewPanel";

type AlarmType = "goodMorning" | "playWithMe" | "task" | "wellDone";
type AlarmStyle = "normal" | "whisper";

const TYPES: readonly AlarmType[] = [
  "goodMorning",
  "playWithMe",
  "task",
  "wellDone",
];
const SNOOZES = [0, 5, 10] as const;

function typeLabel(type: string): string {
  switch (type) {
    case "playWithMe":
      return t("alarmview.play_with_me");
    case "task":
      return t("alarmview.task_reminder");
    case "wellDone":
      return t("alarmview.well_done");
    default:
      return t("alarmview.good_morning");
  }
}

/** Weekday labels, Sunday first (matching the stored `0` = Sunday). */
const weekdays = () => [
  t("alarmview.sun"),
  t("alarmview.mon"),
  t("alarmview.tue"),
  t("alarmview.wed"),
  t("alarmview.thu"),
  t("alarmview.fri"),
  t("alarmview.sat"),
];

function daysText(days: number[]): string {
  if (days.length === 0 || days.length === 7) return t("rpg.every_day");
  const labels = weekdays();
  return days.map((day) => labels[day] ?? "").join(" ");
}

function asType(raw: string): AlarmType {
  return TYPES.find((type) => type === raw) ?? "goodMorning";
}

const BLANK: AlarmInput = {
  id: "",
  time: "07:00",
  days: [],
  alarmType: "goodMorning",
  style: "normal",
  snoozeMin: 5,
  vibrate: true,
  enabled: true,
};

function fromItem(item: AlarmItemSnapshot): AlarmInput {
  return {
    id: item.id,
    time: item.time,
    days: [...item.days],
    alarmType: item.alarmType,
    style: item.style ?? "normal",
    snoozeMin: item.snoozeMin ?? 0,
    vibrate: item.vibrate,
    enabled: item.enabled,
  };
}

const fail = (error: unknown) => toast.error(String(error));

export function AlarmView() {
  useAlarmClock();
  const form = signal<AlarmInput | null>(null);
  const shown = signal<AlarmInput>(BLANK);
  /** The time field's text (validated by Rust on save). */
  const time = signal(BLANK.time);
  const edit = (next: AlarmInput) => {
    time.set(next.time);
    shown.set(next);
    form.set(next);
  };
  const patch = (change: Partial<AlarmInput>) => {
    const current = form();
    if (current) {
      const next = { ...current, ...change };
      form.set(next);
      shown.set(next);
    }
  };
  const toggleDay = (day: number) => {
    const days = shown().days;
    patch({
      days: days.includes(day)
        ? days.filter((d) => d !== day)
        : [...days, day].sort((a, b) => a - b),
    });
  };
  const save = () => {
    const draft = form();
    if (!draft) return;
    const current = { ...draft, time: time().trim() };
    void RyzaJournal.upsertAlarm(current)
      .then(() => {
        form.set(null);
        toast.show(t("rpg.alarm_saved_0", { p0: current.time }));
      })
      .catch((error: unknown) => {
        const code = String(error);
        toast.error(
          code.includes("invalid-time") ? t("rpg.invalid_time") : code,
        );
      });
  };
  const remove = (item: AlarmItemSnapshot) => {
    void confirmDialog
      .ask({
        title: t("rpg.delete_alarm_0", { p0: item.time }),
        destructive: true,
      })
      .then((confirmed) => {
        if (confirmed) void RyzaJournal.deleteAlarm(item.id).catch(fail);
      });
  };

  return (
    <ViewPanel
      testID="view-alarm"
      title={t("drawer.alarm_clock")}
      actions={
        <Button
          testID="new-alarm"
          size="sm"
          variant="default"
          onPress={() => edit({ ...BLANK, days: [] })}
        >
          <Icon name="plus" size={14} color="primary-foreground" />
          <Text class="text-xs">{t("alarmview.new_alarm_2")}</Text>
        </Button>
      }
    >
      <Text class="text-xs text-muted-foreground">
        {t("alarmview.set_the_wake_up_time_and_ryza_s_voiced_greeting_s")}
      </Text>
      <If when={alarms().items.length === 0}>
        <Text
          testID="alarm-empty"
          class="p-4 text-center text-sm text-muted-foreground"
        >
          {t("alarmview.no_alarms_set_yet_tap_new_alarm_to_add_one")}
        </Text>
      </If>
      <Each of={alarms().items} key={(item) => item.id}>
        {(item) => (
          <View
            testID={`alarm-${item().id}`}
            class={`flex-row items-center gap-2 rounded-(--radius) border border-border p-2 ${item().enabled ? "" : "opacity-60"}`}
          >
            <View class="flex-1 gap-0.5">
              <Text class="text-lg font-semibold text-card-foreground">
                {item().time}
              </Text>
              <Text class="text-xs text-muted-foreground">{`${typeLabel(item().alarmType)} · ${daysText(item().days)}`}</Text>
            </View>
            <Switch
              testID={`alarm-toggle-${item().id}`}
              label={t("rpg.enabled")}
              checked={item().enabled}
              onChange={(enabled) =>
                void RyzaJournal.toggleAlarm(item().id, enabled).catch(fail)
              }
            />
            <Button
              testID={`alarm-edit-${item().id}`}
              size="sm"
              variant="ghost"
              accessibilityLabel={t("alarmview.edit_alarm")}
              onPress={() => edit(fromItem(item()))}
            >
              <Icon name="pencil" size={14} color="muted-foreground" />
            </Button>
            <Button
              testID={`alarm-delete-${item().id}`}
              size="sm"
              variant="ghost"
              accessibilityLabel={t("rpg.delete")}
              onPress={() => remove(item())}
            >
              <Icon name="trash" size={14} color="destructive" />
            </Button>
          </View>
        )}
      </Each>
      <Dialog
        open={form() !== null}
        onOpenChange={(next) => {
          if (!next) form.set(null);
        }}
        title={
          shown().id ? t("alarmview.edit_alarm") : t("alarmview.new_alarm_2")
        }
        footer={
          <>
            <Button
              testID="alarm-cancel"
              variant="outline"
              onPress={() => form.set(null)}
            >
              <Text class="text-sm">{t("alarmview.cancel")}</Text>
            </Button>
            <Button testID="alarm-save" variant="default" onPress={save}>
              <Text class="text-sm">{t("alarmview.save_alarm")}</Text>
            </Button>
          </>
        }
      >
        <View class="gap-3">
          <View class="gap-1">
            <Text class="text-xs text-muted-foreground">
              {t("alarmview.time")}
            </Text>
            <TextField
              testID="alarm-time"
              value={time()}
              placeholder="07:00"
              accessibilityLabel={t("alarmview.time")}
              onChange={(value) => time.set(value)}
            />
          </View>
          <View class="gap-1">
            <Text class="text-xs text-muted-foreground">
              {t("alarmview.repeat_days")}
            </Text>
            <View class="flex-row flex-wrap gap-1">
              <Each of={weekdays()}>
                {(label, index) => (
                  <Button
                    testID={`alarm-day-${index()}`}
                    size="sm"
                    variant={
                      shown().days.includes(index()) ? "default" : "outline"
                    }
                    selected={shown().days.includes(index())}
                    onPress={() => toggleDay(index())}
                  >
                    <Text class="text-xs">{label()}</Text>
                  </Button>
                )}
              </Each>
            </View>
          </View>
          <View class="gap-1">
            <Text class="text-xs text-muted-foreground">
              {t("alarmview.greeting_type")}
            </Text>
            <View class="flex-row flex-wrap gap-1">
              <Each of={[...TYPES]}>
                {(type) => (
                  <Button
                    testID={`alarm-type-${type()}`}
                    size="sm"
                    variant={
                      asType(shown().alarmType) === type()
                        ? "default"
                        : "outline"
                    }
                    selected={asType(shown().alarmType) === type()}
                    onPress={() => patch({ alarmType: type() })}
                  >
                    <Text class="text-xs">{typeLabel(type())}</Text>
                  </Button>
                )}
              </Each>
            </View>
          </View>
          <Segmented<AlarmStyle>
            testID="alarm-style"
            accessibilityLabel={t("alarmview.voice_style")}
            value={shown().style === "whisper" ? "whisper" : "normal"}
            onChange={(style) => patch({ style })}
            options={[
              {
                value: "normal",
                label: t("alarmview.normal_tone"),
                testID: "alarm-style-normal",
              },
              {
                value: "whisper",
                label: t("alarmview.whisper_tone"),
                testID: "alarm-style-whisper",
              },
            ]}
          />
          <View class="flex-row flex-wrap items-center gap-1">
            <Text class="text-xs text-muted-foreground">
              {t("alarmoverlay.snooze")}
            </Text>
            <Each of={[...SNOOZES]}>
              {(minutes) => (
                <Button
                  testID={`alarm-snooze-${minutes()}`}
                  size="sm"
                  variant={
                    shown().snoozeMin === minutes() ? "default" : "outline"
                  }
                  selected={shown().snoozeMin === minutes()}
                  onPress={() => patch({ snoozeMin: minutes() })}
                >
                  <Text class="text-xs">
                    {minutes() === 0
                      ? t("rpg.off")
                      : t("rpg.minutes_0", { p0: minutes() })}
                  </Text>
                </Button>
              )}
            </Each>
          </View>
          <Switch
            testID="alarm-vibrate"
            label={t("rpg.vibrate")}
            checked={shown().vibrate}
            onChange={(vibrate) => patch({ vibrate })}
          />
        </View>
      </Dialog>
    </ViewPanel>
  );
}
