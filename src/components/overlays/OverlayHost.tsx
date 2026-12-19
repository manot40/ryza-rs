// Mounts the one full-screen overlay `activeOverlay()` names (title, prologue,
// onboarding, alarm, faint, quest clear). The confirm modal is separate (it is
// a `nsh/base` Dialog with its own layer) and mounts beside this host.
import { activeOverlay, type ActiveOverlay } from "../../state/views";
import { AlarmOverlay } from "./AlarmOverlay";
import { FaintOverlay } from "./FaintOverlay";
import { OnboardingOverlay } from "./OnboardingOverlay";
import { PrologueOverlay } from "./PrologueOverlay";
import { QuestClearOverlay } from "./QuestClearOverlay";
import { TitleOverlay } from "./TitleOverlay";

/** The active overlay when it is of `kind`, else `null` (so `<If>` can pass the payload on). */
function overlayOf<K extends ActiveOverlay["kind"]>(
  kind: K,
): Extract<ActiveOverlay, { kind: K }> | null {
  const overlay = activeOverlay();
  return overlay?.kind === kind
    ? (overlay as Extract<ActiveOverlay, { kind: K }>)
    : null;
}

export function OverlayHost() {
  return (
    <>
      <If when={overlayOf("title")}>
        <TitleOverlay />
      </If>
      <If when={overlayOf("prologue")}>
        <PrologueOverlay />
      </If>
      <If when={overlayOf("onboarding")}>
        <OnboardingOverlay />
      </If>
      <If when={overlayOf("faint")}>
        <FaintOverlay />
      </If>
      <If when={overlayOf("alarm")}>
        {(alarm) => <AlarmOverlay alarm={alarm()} />}
      </If>
      <If when={overlayOf("questClear")}>
        {(clear) => <QuestClearOverlay clear={clear()} />}
      </If>
    </>
  );
}
