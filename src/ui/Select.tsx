// Searchable dropdown / sheet picker over `nsh/base`'s `Select` (popover on
// desktop, bottom sheet on mobile; full keyboard navigation & typeahead).
import { cn } from 'cn';
import { Text, View } from 'nsh';
import { Select as BaseSelect, type SelectItem } from 'nsh/base';
import { Icon } from './Icon';

export type { SelectItem };

export interface SelectProps {
  /** Selectable items (`value` + `title`). */
  items: readonly SelectItem[];
  /** Currently selected item value, or `null` when none matches. */
  value: string | null;
  /** Shown on the trigger when `value` is null or not in `items`. */
  placeholder?: string;
  /** Screen-reader name for the combobox. */
  accessibilityLabel: string;
  /** Enables a search input at the top of the list. */
  searchable?: boolean;
  /** Placeholder text for the search input. */
  searchPlaceholder?: string;
  /** Screen-reader name for the search input. */
  searchAccessibilityLabel?: string;
  /** Shown when no item matches the search query. */
  emptyLabel?: string;
  disabled?: boolean;
  testID?: string;
  searchTestID?: string;
  class?: string;
  onChange: (value: string | null) => void;
}

/** A theme-styled `Select` built on `nsh/base`. */
export function Select(props: SelectProps) {
  const selectedTitle = () => {
    const current = props.value;
    if (!current) return '';
    return props.items.find((item) => item.value === current)?.title ?? '';
  };

  return (
    <BaseSelect
      testID={props.testID}
      class={props.class}
      items={[...props.items]}
      value={props.value}
      placeholder={props.placeholder}
      accessibilityLabel={props.accessibilityLabel}
      searchable={props.searchable}
      searchPlaceholder={props.searchPlaceholder}
      searchAccessibilityLabel={props.searchAccessibilityLabel}
      searchTestID={props.searchTestID}
      disabled={props.disabled}
      onChange={(event) => props.onChange(event.value)}
      popupClass="overflow-hidden rounded-(--radius) border border-border bg-card shadow-lg"
      backdropClass="bg-background/60"
      searchClass="mx-2 mt-2 h-8 rounded-(--radius) border border-input bg-background px-2 text-xs text-foreground placeholder:text-muted-foreground"
      listClass="max-h-64 p-1"
      itemClass="rounded-(--radius) px-2.5 py-2 text-xs text-foreground focus:bg-accent focus:text-accent-foreground selected:bg-primary selected:text-primary-foreground disabled:opacity-50"
      empty={
        <View class="px-3 py-4 items-center">
          <Text class="text-xs text-muted-foreground">{props.emptyLabel ?? '—'}</Text>
        </View>
      }
      trigger={
        <View class="h-9 flex-row items-center justify-between gap-2 rounded-(--radius) border border-input bg-background px-2.5">
          <Text
            class={cn(
              'line-clamp-1 flex-1 text-xs',
              selectedTitle() ? 'text-foreground' : 'text-muted-foreground'
            )}>
            {selectedTitle() || props.placeholder || ''}
          </Text>
          <Icon name="chevron-down" size={14} color="muted-foreground" />
        </View>
      }
    />
  );
}
