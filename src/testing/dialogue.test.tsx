import { expect, test } from "nsh/test";
import { dialogueTurns, dotWindowStart } from "../components/talk/dialogue-turns";
import type { LiveTurn } from "../loop/talk-loop";

const user = (id: string, text: string) => ({ id, role: "user", text });
const reply = (id: string, text: string) => ({ id, role: "assistant", text });
const liveTurn = (overrides: Partial<LiveTurn>): LiveTurn => ({
  id: "live-1",
  userText: "live prompt",
  thinking: "",
  emotion: "",
  attitude: "",
  rewards: [],
  status: "streaming",
  recorded: null,
  ...overrides,
});

test("dialogue turns pairs replies with their prompts", () => {
  const turns = dialogueTurns(
    [user("u1", "hi"), reply("a1", "hey"), user("u2", "x"), reply("a2", "y")],
    null,
  );
  expect(
    turns.map((turn) => ({ prompt: turn.prompt, replyText: turn.replyText })),
  ).toEqual([
    { prompt: "hi", replyText: "hey" },
    { prompt: "x", replyText: "y" },
  ]);
  expect(turns[0].key).toBe("a1");
  expect(turns[0].replyEntryId).toBe("a1");
  expect(turns[0].live).toBe(false);
});

test("dialogue turns skips prompts without a reply", () => {
  const turns = dialogueTurns(
    [user("u1", "hi"), user("u2", "x"), reply("a2", "y")],
    null,
  );
  expect(turns.length).toBe(1);
  expect(turns[0].prompt).toBe("x");
  expect(turns[0].replyText).toBe("y");
});

test("dialogue turns keeps every turn of the session", () => {
  const history: { id: string; role: string; text: string }[] = [];
  for (let i = 1; i <= 7; i += 1) {
    history.push(user(`u${i}`, `prompt ${i}`), reply(`a${i}`, `reply ${i}`));
  }
  const turns = dialogueTurns(history, null);
  expect(turns.length).toBe(7);
  expect(turns[0].prompt).toBe("prompt 1");
  expect(turns[6].replyText).toBe("reply 7");
});

test("the dot window ends on the newest turn and slides past its middle", () => {
  // Fewer turns than dots: the window starts at the first.
  expect(dotWindowStart(2, 3)).toBe(0);
  // Seven turns: the newest (6) is the fifth dot of [2, 7).
  expect(dotWindowStart(6, 7)).toBe(2);
  expect(dotWindowStart(4, 7)).toBe(2);
  // Paging back past the middle slides the window.
  expect(dotWindowStart(3, 7)).toBe(1);
  expect(dotWindowStart(1, 7)).toBe(0);
  expect(dotWindowStart(0, 7)).toBe(0);
});

test("dialogue turns appends the live turn and hides its recorded rows", () => {
  const history = [
    user("u1", "hi"),
    reply("a1", "hey"),
    user("u3", "later"),
    reply("a3", "live reply"),
  ];
  const live = liveTurn({
    userText: "later",
    status: "done",
    recorded: { userId: "u3", replyId: "a3" },
  });
  const turns = dialogueTurns(history, live);
  expect(turns.length).toBe(2);
  expect(turns[1]).toEqual({
    key: "live-1",
    prompt: "later",
    replyText: "",
    replyEntryId: "a3",
    live: true,
  });
});
