import { expect, test } from "nsh/test";
import type { JsStreamEvent } from "core";
import { TurnEvents } from "../loop/turn-events";

const ev = (kind: string, turnId = "t1", extra: Partial<JsStreamEvent> = {}): JsStreamEvent =>
  ({ kind, turnId, ...extra }) as JsStreamEvent;

async function drain(events: TurnEvents): Promise<string[]> {
  const kinds: string[] = [];
  for await (const event of events) kinds.push(`${event.kind}:${event.text ?? ""}`);
  return kinds;
}

test("events pushed before iteration are buffered and delivered in order", async () => {
  const events = new TurnEvents("t1");
  events.push(ev("text", "t1", { text: "a" }));
  events.push(ev("text", "t1", { text: "b" }));
  events.push(ev("done"));
  expect(await drain(events)).toEqual(["text:a", "text:b"]);
  expect(events.ended).toEqual({ kind: "done", error: "" });
});

test("events pushed while the consumer waits wake it", async () => {
  const events = new TurnEvents("t1");
  const result = drain(events);
  await Promise.resolve();
  events.push(ev("thinking", "t1", { text: "x" }));
  events.push(ev("error", "t1", { error: "HTTP 500" }));
  expect(await result).toEqual(["thinking:x"]);
  expect(events.ended).toEqual({ kind: "error", error: "HTTP 500" });
});

test("other turn ids and events after the terminal event are ignored", async () => {
  const events = new TurnEvents("t1");
  events.push(ev("text", "t2", { text: "other" }));
  events.push(ev("text", "t1", { text: "mine" }));
  events.push(ev("cancelled", "t1", { error: "cancelled" }));
  events.push(ev("text", "t1", { text: "late" }));
  events.push(ev("done"));
  expect(await drain(events)).toEqual(["text:mine"]);
  expect(events.ended).toEqual({ kind: "cancelled", error: "cancelled" });
});

test("close ends a waiting consumer and the first end wins", async () => {
  const events = new TurnEvents("t1");
  const result = drain(events);
  await Promise.resolve();
  events.close("cancelled");
  events.close("done");
  expect(await result).toEqual([]);
  expect(events.closed).toBe(true);
  expect(events.ended).toEqual({ kind: "cancelled", error: "" });
});
