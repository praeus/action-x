import { expect, test } from "bun:test";

import { readableError } from "../src/messages";

test("errors are sentences without the names of their kinds", () => {
  for (const [message, expected] of [
    ["not allowed: the assistant may not open `a.com`", "The assistant may not open `a.com`."],
    ["http error: llm error: no", "The website did not answer: llm error: no."],
    ["not found: document `x`", "Not found: document `x`."],
    ["invalid argument: llm error: x", "The language model failed: x."],
    ["Wait…", "Wait…"],
  ] as const) {
    expect(readableError(message)).toBe(expected);
  }
});
