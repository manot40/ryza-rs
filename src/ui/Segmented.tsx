// A short row of mutually exclusive choices (view sections, filters):
// `nsh/base`'s Tabs/Tab (roles, arrow keys) with a sliding pill indicator.
import { cn } from 'cn';
import { Scroll, Text } from 'nsh';
import { Tab, Tabs } from 'nsh/base';

export interface SegmentedOption<T extends string> {
  value: T;
  label: string;
  testID?: string;
}

export interface SegmentedProps<T extends string> {
  value: T;
  options: readonly SegmentedOption<T>[];
  /** What screen readers call the group. */
  accessibilityLabel: string;
  /** Allows horizontal scrolling for strips with many options on narrow viewports. */
  scrollable?: boolean;
  testID?: string;
  onChange: (value: T) => void;
}

/** A segmented control; the caller owns `value`. */
export function Segmented<T extends string>(props: SegmentedProps<T>) {
  const tabs = () => (
    <Tabs
      testID={props.testID}
      orientation="horizontal"
      accessibilityLabel={props.accessibilityLabel}
      indicatorClass="inset-y-0.5 rounded-(--radius) bg-primary transition-all"
      class="flex-row rounded-(--radius) border border-border bg-card p-0.5">
      <Each of={[...props.options]}>
        {(option) => (
          <Tab
            testID={option().testID}
            selected={option().value === props.value}
            onPress={() => props.onChange(option().value)}
            class={cn(
              'h-8 items-center justify-center rounded-(--radius) focus-visible:border-ring',
              props.scrollable ? 'shrink-0 px-3' : 'flex-1 px-2'
            )}>
            <Text
              class={cn(
                'text-xs font-medium',
                option().value === props.value ? 'text-primary-foreground' : 'text-muted-foreground'
              )}>
              {option().label}
            </Text>
          </Tab>
        )}
      </Each>
    </Tabs>
  );

  return (
    <If when={props.scrollable} else={tabs()}>
      <Scroll horizontal>{tabs()}</Scroll>
    </If>
  );
}
