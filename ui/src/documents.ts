// What the page shows to edit a document, from its contents and its JSON Schema.

import { MARKDOWN, type Document, type Input, type JsonSchema } from "./api";
import { controlOf, resolve, textOf, valueOf, type Control, type Field } from "./fields";

/** A field of a document that is being edited. */
export interface DraftField extends Field {
  /** Another one whenever the field gets a text that the user did not type. */
  id: number;
  text: string;
  /** What is stored, and the text that shows it. Undefined if the document lacks it. */
  original: unknown;
  originalText: string;
  /** Whether the document has it, even if its text is empty. */
  given: boolean;
  /** Whether the schema describes it. */
  known: boolean;
}

/** The contents of a document that is being edited. */
export interface Draft {
  schema: JsonSchema | null;
  /** The contents have no fields, such as a text. `fields` holds one for all of it. */
  whole: boolean;
  fields: DraftField[];
  /** Whether fields were added or removed. */
  reshaped: boolean;
}

/** What can be added to a document without a schema for it. */
export const KINDS = {
  text: { label: "Text", control: { kind: "text" }, text: "" },
  number: { label: "Number", control: controlOf({ type: "number" }), text: "" },
  boolean: { label: "Yes or no", control: controlOf({ type: "boolean" }), text: "" },
  list: { label: "List (JSON)", control: controlOf({ type: "array" }), text: "[]" },
  group: { label: "Group of fields (JSON)", control: controlOf({ type: "object" }), text: "{}" },
} satisfies Record<string, { label: string; control: Control; text: string }>;

export type Kind = keyof typeof KINDS;

export function isFields(value: unknown): value is Input {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Whether a control can show a value and give it back. */
function suits(control: Control, value: unknown): boolean {
  switch (control.kind) {
    case "choice":
      return control.options.includes(value);
    case "number":
      return typeof value === "number" && (!control.whole || Number.isInteger(value));
    case "text":
      return typeof value === "string";
    case "json":
      return true;
  }
}

function controlFor(value: unknown, schema: JsonSchema | undefined): Control {
  if (schema) {
    const control = controlOf(schema);
    // An empty field can stand for a null that the schema allows.
    const empty = value === undefined || (value === null && [schema.type].flat().includes("null"));
    if (empty || suits(control, value)) {
      if (control.kind === "json") return { kind: "json", orText: false };
      const markdown = control.kind === "text" && schema.contentMediaType === "text/markdown";
      return markdown ? { kind: "text", markdown } : control;
    }
  }
  switch (typeof value) {
    case "string":
      return KINDS.text.control;
    case "number":
      return KINDS.number.control;
    case "boolean":
      return KINDS.boolean.control;
    default:
      return KINDS.group.control;
  }
}

let lastId = 0;

function fieldOf(name: string, value: unknown, needed: boolean, schema?: JsonSchema): DraftField {
  const control = controlFor(value, schema);
  const text = textOf(control, value);
  const given = value !== undefined;
  return {
    id: ++lastId,
    name,
    note: schema?.description ?? "",
    control,
    // A text that is there may be empty.
    required: (needed || (given && !schema)) && !(given && control.kind === "text"),
    missing: false,
    shown: true,
    text,
    original: value,
    originalText: text,
    given,
    known: schema !== undefined,
  };
}

export function draftOf(contents: unknown, schema: JsonSchema | null): Draft {
  const root = schema ? resolve(schema, schema) : undefined;
  if (!isFields(contents)) {
    const field = fieldOf("contents", contents, true, root);
    return { schema, whole: true, fields: [field], reshaped: false };
  }
  const properties = root?.properties ?? {};
  const needed = root?.required ?? [];
  const names = [...new Set([...Object.keys(properties), ...Object.keys(contents)])];
  names.sort((a, b) => Number(needed.includes(b)) - Number(needed.includes(a)));
  const fields = names.map((name) => {
    const own = Object.hasOwn(properties, name) ? properties[name] : undefined;
    const known = own && { ...resolve(own, schema!), description: own.description };
    const value = Object.hasOwn(contents, name) ? contents[name] : undefined;
    return fieldOf(name, value, needed.includes(name), known);
  });
  return { schema, whole: false, fields, reshaped: false };
}

/** The draft of what was just saved. A field whose text is still the same keeps its editor. */
export function savedDraft(contents: unknown, before: Draft): Draft {
  const draft = draftOf(contents, before.schema);
  const fields = draft.fields.map((field) => {
    const same = before.fields.find(({ name, text }) => name === field.name && text === field.text);
    return same ? { ...field, id: same.id } : field;
  });
  return { ...draft, fields };
}

/** The Markdown of a document that is nothing else. Undefined for other documents. */
export function markdownOf({ whole, fields }: Draft): string | undefined {
  const [field] = fields;
  const isMarkdown = whole && field?.control.kind === "text" && field.control.markdown;
  return isMarkdown ? field.text : undefined;
}

/** The contents of a new document with this schema. */
export function emptyContents(schema: JsonSchema | null): unknown {
  return schema && resolve(schema, schema).type === "string" ? "" : {};
}

export function isChanged({ fields, reshaped }: Draft): boolean {
  return reshaped || fields.some(({ text, originalText }) => text !== originalText);
}

/** Whether the field is one that the schema lets go. */
export function canRemove({ schema, whole }: Draft, { name, given, known }: DraftField): boolean {
  const needed = schema ? resolve(schema, schema).required : undefined;
  return !whole && (given || !known) && !needed?.includes(name);
}

export function withText(draft: Draft, name: string, text: string): Draft {
  const fields = draft.fields.map((field) => (field.name === name ? { ...field, text } : field));
  return { ...draft, fields };
}

export function withoutField(draft: Draft, name: string): Draft {
  const fields = draft.fields.flatMap((field) => {
    if (field.name !== name) return [field];
    // What the schema describes can be filled in again.
    const gone = {
      id: ++lastId,
      given: false,
      original: undefined,
      originalText: "",
      text: "",
    };
    return field.known ? [{ ...field, ...gone }] : [];
  });
  return { ...draft, fields, reshaped: true };
}

/** Fails if the field is there. */
export function withField(draft: Draft, name: string, kind: Kind): Draft {
  if (draft.fields.some((field) => field.name === name)) {
    throw new Error(`there already is a field \`${name}\``);
  }
  const { control, text } = KINDS[kind];
  const field: DraftField = {
    id: ++lastId,
    name,
    note: "",
    control,
    required: kind !== "text",
    missing: false,
    shown: true,
    text,
    original: undefined,
    originalText: "",
    given: true,
    known: false,
  };
  return { ...draft, fields: [...draft.fields, field], reshaped: true };
}

/** Whether new fields may be added. */
export function isOpen({ schema, whole }: Draft): boolean {
  return !whole && (!schema || resolve(schema, schema).additionalProperties !== false);
}

/** The contents that the fields give. Fails if one of them cannot be read, or if it is empty
 * but needed, unless the draft is `unfinished`. */
export function contentsOf({ whole, fields }: Draft, unfinished = false): unknown {
  const entries: [string, unknown][] = [];
  for (const field of fields) {
    const value = fieldValue(field, unfinished);
    checkNumbers(field.name, value);
    if (value !== undefined) entries.push([field.name, value]);
  }
  return whole ? (entries[0]?.[1] ?? null) : Object.fromEntries(entries);
}

function fieldValue(field: DraftField, unfinished: boolean): unknown {
  const { name, text, control, original, originalText, given, required } = field;
  // Exactly as it was: a text area changes line ends, for example.
  if (original !== undefined && text === originalText) return original;
  if (text.trim() === "" && control.kind !== "text") {
    if (required && !unfinished) throw new Error(`\`${name}\` is empty`);
    return undefined;
  }
  if (text === "") return given || (required && !unfinished) ? "" : undefined;
  return valueOf(`\`${name}\``, control, text);
}

/** Whole numbers that JavaScript rounds would be saved as others. */
function checkNumbers(name: string, value: unknown) {
  if (typeof value === "number") {
    if (Number.isInteger(value) && !Number.isSafeInteger(value) && Math.abs(value) <= 2 ** 64) {
      throw new Error(
        `\`${name}\` has a whole number of more than 15 digits, which would not be saved exactly. ` +
          "It can only be kept as a text",
      );
    }
  } else if (typeof value === "object" && value !== null) {
    for (const part of Object.values(value)) checkNumbers(name, part);
  }
}

/** The start of what is in a document, in one line. */
export function previewOf({ contents }: Document): string {
  const parts = isFields(contents) ? Object.values(contents) : [contents];
  const texts = parts.map((part) => (typeof part === "string" ? part : JSON.stringify(part)));
  const text = texts.map((text) => text.slice(0, 200)).join(" · ");
  return text.replace(/\s+/g, " ").trim().slice(0, 200);
}

export interface FileContents {
  name: string;
  contents: unknown;
  /** The schema for this kind of file, if there is one. */
  schema?: string;
}

/** The contents of a file, by its name. Fails if it cannot be a document. */
export async function readFile(file: File): Promise<FileContents> {
  const [, base = "", kind = ""] = /^(.*)\.(.*)$/.exec(file.name) ?? [];
  const isJson = kind.toLowerCase() === "json";
  const isMarkdown = ["md", "markdown"].includes(kind.toLowerCase());
  if (!isJson && !isMarkdown && kind.toLowerCase() !== "txt") {
    throw new Error("only Markdown (.md), plain text (.txt) and JSON (.json) files can be used");
  }
  if (file.size > 5e6) throw new Error("the file is larger than 5 MB");
  let text: string;
  try {
    text = new TextDecoder("utf-8", { fatal: true }).decode(await file.arrayBuffer());
  } catch {
    throw new Error("the file is not text in UTF-8");
  }
  let contents: unknown = text;
  if (isJson) {
    try {
      contents = JSON.parse(text);
    } catch (error) {
      throw new Error(`the file is not valid JSON: ${(error as Error).message}`);
    }
  }
  return { name: nameFrom(base), contents, schema: isMarkdown ? MARKDOWN : undefined };
}

/** The nearest name that a document can have. */
export function nameFrom(text: string): string {
  return text
    .normalize("NFD")
    .replace(/\p{M}/gu, "")
    .replace(/[^A-Za-z0-9_-]+/g, "-")
    .replace(/^-+|-+$/g, "");
}
