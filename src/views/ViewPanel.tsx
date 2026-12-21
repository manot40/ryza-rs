// The body of a view hosted in the view sheet: the shared `Header` (its title
// and actions), then the content — scrolling by default, unless `scroll` is
// false for views with their own virtualized `List`.
import type { JSX } from 'nsh';
import { Scroll, Text, View } from 'nsh';
import { Header } from './Header';

export interface ViewPanelProps {
  /** The route's test id (`view-world`, ...), on the outermost view. */
  testID: string;
  title: string;
  /** Wraps the content in a `Scroll` (default true); false for own `List` views. */
  scroll?: boolean;
  /** Header actions on the right. */
  actions?: JSX.Element;
  children?: JSX.Element;
  beforeContent?: JSX.Element;
}

/** A view's header and body inside the view sheet. */
export function ViewPanel(props: ViewPanelProps) {
  return (
    <View testID={props.testID} class="min-h-0 flex-1 gap-2.5">
      <Header title={props.title}>{props.actions}</Header>
      <If when={props.beforeContent}>{props.beforeContent}</If>
      <If when={props.scroll !== false} else={<View class="min-h-0 flex-1 px-2 pb-1">{props.children}</View>}>
        <Scroll class="min-h-0 flex-1" contentClass="gap-3 pb-3">
          {props.children}
        </Scroll>
      </If>
    </View>
  );
}

/** A small titled group inside a panel. */
export function Section(props: { title: string; testID?: string; children?: JSX.Element }) {
  return (
    <View testID={props.testID} class="gap-2">
      <Text role="header" class="text-xs font-semibold uppercase text-muted-foreground">
        {props.title}
      </Text>
      {props.children}
    </View>
  );
}
