// What a form shows for the parameters of an action, from its JSON Schema.

import type { Input, JsonSchema, Proposal } from "./api";

/** How a parameter is entered. Each keeps its value as text, which is empty if not given. */
export type Control =
  /** The text is the index of an option. */
  | { kind: "choice"; options: unknown[]; labels: string[] }
  | { kind: "number"; whole: boolean }
  | { kind: "text"; markdown?: boolean }
  /** Anything else is entered as JSON. */
  | { kind: "json"; orText: boolean };

export interface Field {
  name: string;
  note: string;
  control: Control;
  required: boolean;
  /** Required, but the request does not give it. */
  missing: boolean;
  /** Not among the settings that are folded away. */
  shown: boolean;
}

/** The text of each field, by name. */
export type Texts = Record<string, string>;

/** Follow a reference into the definitions of the schema. */
export function resolve(schema: JsonSchema | undefined, root: JsonSchema): JsonSchema {
  let at: unknown = schema;
  for (let n = 0; n < 8; n++) {
    const ref = (at as JsonSchema | undefined)?.$ref;
    if (typeof ref !== "string" || !ref.startsWith("#/")) break;
    const path = ref.slice(2).split("/");
    at = path.reduce<unknown>((from, key) => (from as Input | undefined)?.[key], root);
  }
  return typeof at === "object" && at !== null ? at : {};
}

/** The choices of a parameter, if it has a fixed set. */
function choices(schema: JsonSchema): unknown[] | undefined {
  if (Array.isArray(schema.enum)) return schema.enum;
  const consts = schema.oneOf?.map((one) => one.const);
  return consts?.every((c) => c !== undefined) ? consts : undefined;
}

/** How a value of this schema is entered. */
export function controlOf(schema: JsonSchema): Control {
  const types = [schema.type ?? []].flat().filter((type) => type !== "null");
  const options = choices(schema);
  if (options) return { kind: "choice", options, labels: options.map(String) };
  switch (types.length === 1 ? types[0] : undefined) {
    case "boolean":
      return { kind: "choice", options: [true, false], labels: ["yes", "no"] };
    case "integer":
      return { kind: "number", whole: true };
    case "number":
      return { kind: "number", whole: false };
    case "string":
      return { kind: "text" };
    default:
      return { kind: "json", orText: types.length === 0 };
  }
}

/** The parameters of an action, the required ones first. */
export function fieldsOf({ action, input, missing }: Omit<Proposal, "from_result">): Field[] {
  const root = action.input_schema;
  const properties = root.properties ?? {};
  const required = root.required ?? [];
  const names = Object.keys(properties);
  names.sort((a, b) => Number(required.includes(b)) - Number(required.includes(a)));
  return names.map((name) => {
    const control = controlOf(resolve(properties[name], root));
    return {
      name,
      note: properties[name]?.description ?? "",
      control,
      required: required.includes(name),
      missing: missing.includes(name),
      // Models leave out settings such as `private`, so show those that are easy to check:
      // the ones with a few choices.
      shown: required.includes(name) || name in input || control.kind === "choice",
    };
  });
}

export function textsOf(fields: Field[], input: Input): Texts {
  const texts = fields.map(({ name, control }) => [name, textOf(control, input[name])]);
  return Object.fromEntries(texts);
}

export function textOf(control: Control, value: unknown): string {
  if (control.kind === "choice") {
    const chosen = control.options.indexOf(value);
    return chosen < 0 ? "" : String(chosen);
  }
  if (control.kind === "json") {
    return value === undefined ? "" : JSON.stringify(value, null, 2);
  }
  return String(value ?? "");
}

/** The parameters that the fields give. Fails if one of them cannot be read. */
export function inputOf(fields: Field[], texts: Texts): Input {
  const input: Input = {};
  for (const { name, control } of fields) {
    const value = valueOf(name, control, texts[name] ?? "");
    if (value !== undefined) input[name] = value;
  }
  return input;
}

export function valueOf(name: string, control: Control, text: string): unknown {
  if (text === "") return undefined;
  switch (control.kind) {
    case "choice":
      return control.options[Number(text)];
    case "number":
      return Number(text);
    case "text":
      return text;
    case "json":
      if (text.trim() === "") return undefined;
      try {
        return JSON.parse(text);
      } catch {
        // A parameter of any type: text that is no JSON is taken as text.
        if (control.orText) return text;
        throw new Error(`${name}: it is not valid JSON`);
      }
  }
}
