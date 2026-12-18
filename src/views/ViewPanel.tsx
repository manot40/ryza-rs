// The card a secondary route draws over the avatar stage. `layout="sheet"`
// leaves the top of the screen to the stage (pointer-transparent, so taps and
// drags still reach Ryza) and docks the card at the bottom; `layout="full"`
// fills the view slot. The card scrolls its content unless `scroll` is false
// (views with their own virtualized `List`).
import type { JSX } from "nsh";
import { Scroll, Text, View } from "nsh";
import { Header } from "./Header";

const PASS_THROUGH = { pointerEvents: "box-none" } as const;

export interface ViewPanelProps {
  /** The route's test id (`view-world`, ...), on the outermost view. */
  testID: string;
  title: string;
  layout?: "full" | "sheet";
  scroll?: boolean;
  /** Header actions on the right. */
  actions?: JSX.Element;
  /** Shows a close button that calls this. */
  onClose?: () => void;
  children?: JSX.Element;
}

export function ViewPanel(props: ViewPanelProps) {
  const sheet = () => props.layout === "sheet";
  return (
    <View testID={props.testID} class="flex-1" style={PASS_THROUGH}>
      <If when={sheet()}>
        <View class="flex-1" style={PASS_THROUGH} />
      </If>
      <View
        class={`mx-2 mb-2 gap-1 overflow-hidden rounded-(--radius) border border-border bg-card py-1 ${
          sheet() ? "max-h-[60%]" : "mt-2 flex-1"
        }`}
      >
        <Header title={props.title} onClose={props.onClose}>
          {props.actions}
        </Header>
        <If
          when={props.scroll !== false}
          else={<View class="min-h-0 flex-1 px-2 pb-1">{props.children}</View>}
        >
          <Scroll class={sheet() ? "min-h-0 shrink" : "min-h-0 flex-1"} contentClass="gap-3 px-3 pb-3">
            {props.children}
          </Scroll>
        </If>
      </View>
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
