// A foreground alarm checker: while its owner (the alarm view) is mounted it
// asks Rust once per poll which alarms fire at the current local minute, and
// shows the alarm overlay for the first one, once per minute. Stops with its
// owner. (Background/OS-scheduled alarms are a platform feature for later.)
import { cleanup } from "nsh";
import { RyzaJournal } from "core";
import { showOverlay } from "./app-state";

const POLL_MS = 15_000;

/** Starts the checker for the current owner; returns the check for tests. */
export function useAlarmClock(now: () => Date = () => new Date()): () => Promise<void> {
  let lastFired = "";
  const check = async (): Promise<void> => {
    const date = now();
    const minuteKey = `${date.getFullYear()}-${date.getMonth()}-${date.getDate()} ${date.getHours()}:${date.getMinutes()}`;
    if (minuteKey === lastFired) return;
    const due = await RyzaJournal.dueAlarms(date.getHours(), date.getMinutes(), date.getDay());
    const first = due[0];
    if (!first) return;
    lastFired = minuteKey;
    showOverlay({ kind: "alarm", time: first.time, alarmType: first.alarmType });
  };
  // Check right away too: an alarm a few seconds before the next minute
  // boundary would otherwise be missed until the first poll.
  void check().catch(() => undefined);
  const timer = setInterval(() => {
    void check().catch(() => undefined);
  }, POLL_MS);
  cleanup(() => clearInterval(timer));
  return check;
}
