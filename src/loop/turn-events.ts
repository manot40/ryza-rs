// Per-turn view of the shared `RyzaAi.onStream` fan-out: the turn loop reads
// one turn's events top to bottom with `for await` while the backend pushes
// them through this filtered queue. Events for other turn ids and anything
// after the terminal event are dropped; closing keeps buffered events
// deliverable before the consumer sees the end.
import type { JsStreamEvent } from "core";

/** How a turn's stream ended. */
export type TurnEndKind = "done" | "error" | "cancelled";

/** The terminal outcome of a turn's event stream. */
export interface TurnEnd {
  kind: TurnEndKind;
  error: string;
}

const isTerminal = (kind: string): kind is TurnEndKind =>
  kind === "done" || kind === "error" || kind === "cancelled";

/** Single-consumer async queue for one turn id. */
export class TurnEvents implements AsyncIterable<JsStreamEvent> {
  readonly turnId: string;
  #buffer: JsStreamEvent[] = [];
  #ended: TurnEnd | null = null;
  #wake: (() => void) | null = null;

  constructor(turnId: string) {
    this.turnId = turnId;
  }

  /** The terminal outcome once closed, else null. */
  get ended(): TurnEnd | null {
    return this.#ended;
  }

  get closed(): boolean {
    return this.#ended !== null;
  }

  /** Feeds one stream event; ignores other turn ids and anything after close. */
  push(event: JsStreamEvent): void {
    if (this.#ended || event.turnId !== this.turnId) return;
    if (isTerminal(event.kind)) {
      this.close(event.kind, event.error ?? "");
      return;
    }
    this.#buffer.push(event);
    this.#notify();
  }

  /** Ends the stream (first end wins); buffered events are still delivered. */
  close(kind: TurnEndKind, error = ""): void {
    if (this.#ended) return;
    this.#ended = { kind, error };
    this.#notify();
  }

  #notify(): void {
    const wake = this.#wake;
    this.#wake = null;
    wake?.();
  }

  async *[Symbol.asyncIterator](): AsyncIterator<JsStreamEvent> {
    for (;;) {
      const next = this.#buffer.shift();
      if (next) {
        yield next;
        continue;
      }
      if (this.#ended) return;
      await new Promise<void>((resolve) => {
        this.#wake = resolve;
      });
    }
  }
}
