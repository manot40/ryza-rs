// A thin horizontal progress bar (`value` of `max`), in the primary color.
import { View } from 'nsh';

/** A progress bar; `max <= 0` reads as empty. */
export function Progress(props: { value: number; max: number; testID?: string }) {
  const percent = () =>
    props.max > 0 ? Math.min(100, Math.max(0, Math.round((props.value / props.max) * 100))) : 0;
  return (
    <View testID={props.testID} class="h-2 w-full overflow-hidden rounded-full bg-muted">
      <View class="h-full rounded-full bg-primary transition-all" style={{ width: `${percent()}%` }} />
    </View>
  );
}
