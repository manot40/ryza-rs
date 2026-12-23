// The body of a view hosted in the view sheet: the shared `Header` (its title
// and actions), then the content — scrolling by default, unless `scroll` is
// false for views with their own virtualized `List` or inner sticky footer.
import type { JSX } from 'nsh';
import { Scroll, Text, View } from 'nsh';
import { closeView } from '../state/views';
import { Header } from './Header';

export interface ViewPanelProps {
  /** The route's test id (`view-world`, ...), on the outermost view. */
  testID: string;
  title: string;
  /** Wraps the content in a `Scroll` (default true); false for own `List` views. */
  scroll?: boolean;
  /** Header actions on the right. */
  actions?: JSX.Element;
  /** Optional sticky footer rendered below the scroll region. */
  footer?: JSX.Element;
  children?: JSX.Element;
  beforeContent?: JSX.Element;
}

/** A view's header and body inside the view sheet. */
export function ViewPanel(props: ViewPanelProps) {
  return (
    <View testID={props.testID} class="min-h-0 flex-1 gap-2.5">
      <Header title={props.title} onClose={closeView}>
        {props.actions}
      </Header>
      <If when={props.beforeContent}>{props.beforeContent}</If>
      <If when={props.scroll !== false} else={<View class="min-h-0 flex-1">{props.children}</View>}>
        <Scroll class="min-h-0 flex-1" contentClass="gap-3 pb-3">
          {props.children}
        </Scroll>
      </If>
      <If when={props.footer}>
        <View class="shrink-0 flex-row items-center justify-end gap-2 border-t border-border/50 pt-2.5">
          {props.footer}
        </View>
      </If>
    </View>
  );
}

/** A small titled card group inside a panel. */
export function Section(props: { title: string; testID?: string; children?: JSX.Element }) {
  return (
    <View testID={props.testID} class="gap-3 rounded-(--radius) border border-border/60 bg-card/60 p-3">
      <Text role="header" class="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
        {props.title}
      </Text>
      {props.children}
    </View>
  );
}
