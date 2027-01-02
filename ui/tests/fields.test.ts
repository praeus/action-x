import { expect, test } from "bun:test";

import type { Input, JsonSchema, Proposal } from "../src/api";
import { fieldsOf, inputOf, textsOf } from "../src/fields";

function proposal(schema: JsonSchema, input: Input = {}, missing: string[] = []): Proposal {
  const about = { description: "", phrases: [], read_only: false, output_schema: null };
  return { action: { namespace: "n", name: "a", ...about, input_schema: schema }, input, missing, from_result: [] };
}

const SCHEMA = {
  required: ["title"],
  properties: {
    count: { type: ["integer", "null"] },
    ratio: { type: "number" },
    title: { type: "string", description: "What it is called" },
    audience: { $ref: "#/$defs/Audience" },
    private: { type: "boolean" },
    size: { oneOf: [{ const: "s" }, { const: "l" }] },
    tags: { type: "array" },
    anything: {},
  },
  $defs: { Audience: { enum: ["public", "friends"] } },
};

test("required parameters come first, and those that are hard to check are folded away", () => {
  const fields = fieldsOf(proposal(SCHEMA, { ratio: 1 }, ["title"]));
  expect(fields[0]).toEqual({
    name: "title",
    note: "What it is called",
    control: { kind: "text" },
    required: true,
    missing: true,
    shown: true,
  });
  const shown = fields.filter((field) => field.shown).map((field) => field.name);
  expect(shown).toEqual(["title", "ratio", "audience", "private", "size"]);
});

test("values of every kind survive the form", () => {
  const input = {
    title: "Hi",
    count: 0,
    ratio: 0.5,
    audience: "friends",
    private: false,
    size: "l",
    tags: ["a", "b"],
    anything: { deep: [1] },
  };
  const fields = fieldsOf(proposal(SCHEMA, input));
  expect(inputOf(fields, textsOf(fields, input))).toEqual(input);
});

test("empty fields are left out", () => {
  const fields = fieldsOf(proposal(SCHEMA));
  expect(inputOf(fields, textsOf(fields, {}))).toEqual({});
});

test("only a parameter of any type takes text that is no JSON", () => {
  const fields = fieldsOf(proposal(SCHEMA));
  expect(inputOf(fields, { anything: "a b" })).toEqual({ anything: "a b" });
  expect(() => inputOf(fields, { tags: "a b" })).toThrow("tags: it is not valid JSON");
});

test("references that lead nowhere or in circles do not break the form", () => {
  const properties = { a: { $ref: "#/$defs/No" }, b: { $ref: "#/properties/b" } };
  expect(fieldsOf(proposal({ properties })).map((field) => field.name)).toEqual(["a", "b"]);
});
