// The app's slider: `nsh/base`'s Slider (drag, keyboard, screen-reader roles)
// with a label, a formatted readout and this app's track/thumb look.
import { Text, View } from 'nsh';
import { Slider as BaseSlider } from 'nsh/base';

export interface SliderProps {
  value: number;
  min?: number;
  max?: number;
  step?: number;
  /** Visible label (also what screen readers say). */
  label: string;
  /** Formats the readout after the label (default: the number itself). */
  format?: (value: number) => string;
  disabled?: boolean;
  testID?: string;
  onChange: (value: number) => void;
}

function readNumber(value: number | [number, number]): number {
  return typeof value === 'number' ? value : value[0];
}

/** A single-thumb slider with a readout; the caller owns `value`. */
export function Slider(props: SliderProps) {
  const min = () => props.min ?? 0;
  const max = () => props.max ?? 100;
  const step = () => props.step ?? 1;
  const readout = () => {
    const formatted = props.format?.(props.value);
    return formatted ?? String(props.value);
  };
  return (
    <View class="gap-1">
      <View class="flex-row items-center justify-between gap-2">
        <Text class="text-xs font-medium text-foreground">{props.label}</Text>
        <Text testID={props.testID ? `${props.testID}-value` : undefined} class="font-mono text-xs text-gold">
          {readout()}
        </Text>
      </View>
      <BaseSlider
        testID={props.testID}
        class="w-full"
        value={props.value}
        min={min()}
        max={max()}
        step={step()}
        disabled={props.disabled}
        accessibilityLabel={props.label}
        trackClass="h-6 justify-center"
        indicatorClass="h-1.5 rounded-full bg-muted"
        rangeClass="rounded-full bg-primary"
        thumbClass="size-4 rounded-full border border-border bg-background focus-visible:border-ring data-dragging:bg-primary"
        onChange={(event) => props.onChange(readNumber(event.value))}
      />
    </View>
  );
}
