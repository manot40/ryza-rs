// Cycles the time of day (morning → afternoon → evening → night); the stage
// relights through the Rust-owned `shell().tod`.
import { Text } from "nsh";
import { t } from "../../i18n";
import {
  nextTimeOfDay,
  setTimeOfDay,
  shell,
  timeOfDayCode,
  type TimeOfDayCode,
} from "../../state/game-loop";
import { toast } from "../../state/toast";
import { Button, Icon, type IconName } from "../../ui";

const ICON: Record<TimeOfDayCode, IconName> = {
  mor: "sunrise",
  aft: "sun",
  eve: "sunset",
  ngt: "moon",
};
const LABEL: Record<TimeOfDayCode, () => string> = {
  mor: () => t("todtoggle.morning"),
  aft: () => t("todtoggle.noon"),
  eve: () => t("todtoggle.evening"),
  ngt: () => t("todtoggle.night"),
};

export function TodToggle(props: { class?: string; iconSize?: number }) {
  const tod = () => timeOfDayCode(shell().tod);
  return (
    <Button
      variant="outline"
      size="sm"
      testID="tod-toggle"
      class={props.class}
      accessibilityLabel={t("shell.time_of_day", { tod: LABEL[tod()]() })}
      onPress={() => {
        setTimeOfDay(nextTimeOfDay(tod())).catch((error: unknown) =>
          toast.error(String(error)),
        );
      }}
    >
      <Icon name={ICON[tod()]} size={props.iconSize || 18} color="gold" />
      <Text class="text-xs font-medium text-foreground">{LABEL[tod()]()}</Text>
    </Button>
  );
}
