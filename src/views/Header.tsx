// A panel header: optional close button, a gold title, then the panel's own
// actions on the right. Ported from `legacy/src/components/views/Header.svelte`
// (the sheet header); used by the talk log panel and later sheet-style views.
import type { JSX } from "nsh";
import { Text, View } from "nsh";
import { t } from "../i18n";
import { Button, Icon } from "../ui";

export interface HeaderProps {
  title: string;
  /** Shows a leading close button that calls this. */
  onClose?: () => void;
  /** Actions on the right (icon buttons from `ui`). */
  children?: JSX.Element;
  testID?: string;
}

export function Header(props: HeaderProps) {
  return (
    <View testID={props.testID} class="flex-row items-center justify-between gap-2 px-2 py-1">
      <View class="flex-1 flex-row items-center gap-2">
        <If when={props.onClose}>
          <Button
            size="icon"
            variant="ghost"
            accessibilityLabel={t("shell.close")}
            onPress={() => props.onClose?.()}
          >
            <Icon name="x" size={18} />
          </Button>
        </If>
        <Text role="header" class="line-clamp-1 flex-1 text-sm font-bold text-gold">
          {props.title}
        </Text>
      </View>
      <View class="flex-row items-center gap-1">{props.children}</View>
    </View>
  );
}
