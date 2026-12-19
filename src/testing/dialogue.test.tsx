import { expect, test } from "nsh/test";
import { dialogueTurns } from "../components/talk/dialogue-turns";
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

test("dialogue turns keeps only the last five", () => {
  const history: { id: string; role: string; text: string }[] = [];
  for (let i = 1; i <= 7; i += 1) {
    history.push(user(`u${i}`, `prompt ${i}`), reply(`a${i}`, `reply ${i}`));
  }
  const turns = dialogueTurns(history, null);
  expect(turns.length).toBe(5);
  expect(turns[0].prompt).toBe("prompt 3");
  expect(turns[4].replyText).toBe("reply 7");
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
