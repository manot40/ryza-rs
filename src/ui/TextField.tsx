// The app's single-line text field: `nsh/base`'s Input (focus, IME, return
// key) with this app's look. Features pass content and handlers, never styles.
import { cn } from 'cn';
import { Input, type InputProps } from 'nsh/base';
import { FIELD } from './motion';

export interface TextFieldProps {
  value: string;
  placeholder?: string;
  /** What screen readers say when there is no visible label. */
  accessibilityLabel?: string;
  returnKeyType?: InputProps['returnKeyType'];
  disabled?: boolean;
  /**
   * Lets the system correct spelling; for prose only. Off by default: most fields hold keys, URLs,
   * model ids and names, and Windows replaces misspelled words as they are typed.
   */
  autoCorrect?: boolean;
  testID?: string;
  /** Extra layout classes (width, flex); never colors or radii. */
  class?: string;
  onChange: (value: string) => void;
  /** Return was pressed (the field keeps focus). */
  onSubmit?: (text: string) => void;
}

/** A controlled one-line input. */
export function TextField(props: TextFieldProps) {
  return (
    <Input
      testID={props.testID}
      class={cn(
        'h-11 rounded-(--radius) border border-input bg-background px-3 text-sm text-foreground focus:border-ring disabled:opacity-50',
        FIELD,
        props.class
      )}
      value={props.value}
      placeholder={props.placeholder}
      accessibilityLabel={props.accessibilityLabel ?? props.placeholder}
      returnKeyType={props.returnKeyType}
      readonly={props.disabled}
      autoCorrect={props.autoCorrect ?? false}
      submitBehavior="submit"
      onChange={(event) => props.onChange(event.value)}
      onSubmit={(event) => props.onSubmit?.(event.text)}
    />
  );
}
