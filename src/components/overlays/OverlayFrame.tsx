// The scrim and centered card every full-screen overlay shares. It is a
// `nsh/base` Dialog, so it gets a native layer of its own above the modal view
// and quick sheets (a plain root `View` would sit under them). Escape and
// Android back close it like the shell's back handler does; a scrim press
// does not.
import type { JSX } from "nsh";
import { Dialog } from "nsh/base";
import { closeOverlay } from "../../state/views";
import { TopLayerFx } from "../shell/TopLayer";

export function OverlayFrame(props: {
  testID: string;
  accessibilityLabel: string;
  children?: JSX.Element;
}) {
  return (
    <Dialog
      testID={props.testID}
      open
      animation="fade"
      accessibilityLabel={props.accessibilityLabel}
      closeOnBackdropPress={false}
      onOpenChange={(event) => {
        if (!event.open) closeOverlay();
      }}
      backdropClass="bg-background/90"
      class="m-auto w-[420px] max-w-[92%] items-center gap-5 rounded-(--radius) border border-border bg-card p-6"
    >
      {props.children}
      <TopLayerFx layer="overlay" />
    </Dialog>
  );
}
