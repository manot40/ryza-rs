// Markdown in the app's reading style: `nsh/base`'s TextView (CommonMark + GFM,
// streaming-aware) with the chat's text size and theme colors.
import { TextView } from "nsh/base";

/** Renders `markdown`; pass `streaming` while a reply is still growing so only changed blocks re-render. */
export function Markdown(props: { markdown: string; streaming?: boolean; testID?: string }) {
  return (
    <TextView
      testID={props.testID}
      markdown={props.markdown}
      options={{ streaming: props.streaming ?? false }}
      selectable
      class="text-sm text-card-foreground"
      classes={{ code: "font-mono bg-muted", link: "text-primary" }}
    />
  );
}
