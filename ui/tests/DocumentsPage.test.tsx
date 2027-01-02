import { afterEach, beforeEach, expect, test } from "bun:test";
import { EditorView } from "@codemirror/view";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

import type { Document, JsonSchema } from "../src/api";
import { App } from "../src/App";

const PERSON: JsonSchema = {
  type: "object",
  required: ["name"],
  properties: {
    name: { type: "string", description: "In full" },
    age: { type: "integer" },
    mood: { enum: ["good", "bad"] },
  },
};

let documents: Document[];
let clock: number;

type Args = Record<string, any>;

const find = ({ scope, namespace, name }: Args) => {
  const where = scope === "global" ? "global" : namespace;
  return documents.find((document) => document.namespace === where && document.name === name);
};

function put(namespace: string, name: string, contents: unknown, schema: string | null = null) {
  clock += 1;
  const document = { namespace, name, schema, contents, created_at: clock, updated_at: clock };
  documents = [document, ...documents.filter((one) => one !== find({ namespace, name }))];
  return document;
}

const COMMANDS: Record<string, (args: Args) => unknown> = {
  history_list: () => ({ items: [], total: 0 }),
  doc_list: ({ query }) => ({ items: documents.slice(0, query.limit), total: documents.length }),
  doc_search: ({ text }) => {
    const items = documents.filter((one) => JSON.stringify(one).includes(text));
    return { items: items.map((document) => ({ document, snippet: `[${text}]` })), total: 1 };
  },
  doc_get: (args) => find(args) ?? null,
  doc_create: (args) => {
    const where = args.scope === "global" ? "global" : args.namespace;
    if (find(args)) throw { message: `already exists: document \`${args.name}\`` };
    return put(where, args.name, args.contents, args.schema);
  },
  doc_set: (args) => {
    const { namespace, name, schema } = find(args)!;
    return put(namespace, name, args.contents, schema);
  },
  doc_delete: (args) => {
    const document = find(args);
    documents = documents.filter((one) => one !== document);
    return document !== undefined;
  },
  schema_list: () => ["person"],
  schema_get: () => PERSON,
  plugin_list: () => ["docs", "gmail"],
};

beforeEach(() => {
  documents = [];
  clock = 1000;
  location.hash = "";
  mockIPC((name, args) => {
    if (name.endsWith("_status")) return { state: "ready" };
    const command = COMMANDS[name];
    if (!command) throw new Error(`no command ${name}`);
    return command(args as Args);
  });
});

afterEach(clearMocks);

async function start(item: string) {
  render(<App />);
  const user = userEvent.setup();
  await user.click(screen.getByRole("button", { name: item }));
  return user;
}

async function open(name: string) {
  const user = await start("Docs");
  await user.click(await screen.findByText(name));
  await screen.findByText("Delete this document");
  return user;
}

/** Also waits until the page has heard of it. */
const go = (address: string) =>
  act(async () => {
    location.hash = address;
    await new Promise((done) => setTimeout(done));
  });
const field = (label: string) => screen.getByLabelText(label) as HTMLInputElement;
const contents = (namespace: string, name: string) => find({ namespace, name })?.contents;

/** The CodeMirror editor of a field. */
async function editor(label: string): Promise<EditorView> {
  return waitFor(() => {
    for (const host of document.querySelectorAll(".json")) {
      const content = host.shadowRoot?.querySelector<HTMLElement>(`[aria-label="${label}"]`);
      if (content) return EditorView.findFromDOM(content)!;
    }
    throw new Error(`no editor ${label}`);
  });
}

async function typeJson(label: string, text: string) {
  const view = await editor(label);
  act(() => view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: text } }));
}

test("the list shows documents of every namespace, and can be searched", async () => {
  put("global", "groceries", { title: "Food", items: ["milk"] });
  put("gmail", "draft", "Dear Bob");
  const user = await start("Docs");
  await screen.findByText("Dear Bob");
  screen.getByText('Food · ["milk"]');
  await user.type(screen.getByLabelText("Search the documents"), "Bob");
  await screen.findByText("[Bob]");
  expect(screen.queryByText("groceries")).toBeNull();
});

test("fields are edited by their kind, nested ones as JSON", async () => {
  put("global", "trip", { title: "Rome", days: 3, paid: false, stops: ["A"], note: "a\r\nb" });
  const user = await open("trip");
  expect(screen.getByText("Save").hasAttribute("disabled")).toBe(true);
  await user.clear(field("title"));
  await user.clear(field("days"));
  await user.type(field("days"), "4");
  await user.selectOptions(field("paid"), "yes");
  await typeJson("stops", '["A", {"b": 1}]');
  await user.click(screen.getByText("Save"));
  await screen.findByText("Saved.");
  expect(contents("global", "trip")).toEqual({
    title: "",
    days: 4,
    paid: true,
    stops: ["A", { b: 1 }],
    // What is not touched stays exactly as it is.
    note: "a\r\nb",
  });
  expect((await editor("stops")).state.doc.lines).toBeGreaterThan(1);
});

test("JSON that cannot be read, and numbers that would change, are not saved", async () => {
  put("global", "trip", { stops: [] });
  const user = await open("trip");
  await typeJson("stops", "[1,");
  await user.click(screen.getByText("Save"));
  await screen.findByText(/it is not valid JSON/);
  await typeJson("stops", "[12345678901234567]");
  await user.click(screen.getByText("Save"));
  await screen.findByText(/more than 15 digits/);
  expect(contents("global", "trip")).toEqual({ stops: [] });
});

test("fields can be added and removed", async () => {
  put("gmail", "draft", { to: "Bob", cc: "Eve" });
  const user = await open("draft");
  await user.click(screen.getByRole("button", { name: "Remove cc" }));
  await user.type(field("Name of the new field"), "to{Enter}");
  await screen.findByText(/There already is a field/);
  await user.clear(field("Name of the new field"));
  await user.type(field("Name of the new field"), "tags");
  await user.selectOptions(field("Kind of the new field"), "List (JSON)");
  await user.click(screen.getByText("Add"));
  await editor("tags");
  await user.click(screen.getByText("Save"));
  await screen.findByText("Saved.");
  expect(contents("gmail", "draft")).toEqual({ to: "Bob", tags: [] });
});

test("a schema gives the fields that are not filled in", async () => {
  put("global", "ada", { name: "Ada", extra: 1 }, "person");
  const user = await open("ada");
  screen.getByText("In full");
  expect(screen.queryByRole("button", { name: "Remove name" })).toBeNull();
  await user.selectOptions(field("mood"), "good");
  await user.click(screen.getByText("Save"));
  await screen.findByText("Saved.");
  expect(contents("global", "ada")).toEqual({ name: "Ada", mood: "good", extra: 1 });
});

test("changes that are not saved are kept when leaving", async () => {
  put("global", "trip", { title: "Rome" });
  const user = await open("trip");
  await user.type(field("title"), "!");
  await go("#docs");
  await screen.findByText(/not saved yet/);
  await go("#docs/global/trip");
  expect(field("title").value).toBe("Rome!");
  await user.click(screen.getByText("Discard changes"));
  await waitFor(() => expect(field("title").value).toBe("Rome"));
  await go("#docs");
  await screen.findByText("trip");
  expect(screen.queryByText(/not saved yet/)).toBeNull();
});

test("a document that was changed elsewhere is not overwritten without asking", async () => {
  put("global", "trip", { title: "Rome" });
  const user = await open("trip");
  await user.type(field("title"), "!");
  put("global", "trip", { title: "Paris" });
  await user.click(screen.getByText("Save"));
  await screen.findByText(/changed elsewhere/);
  expect(contents("global", "trip")).toEqual({ title: "Paris" });
  await user.click(screen.getByText("Save mine"));
  await screen.findByText("Saved.");
  expect(contents("global", "trip")).toEqual({ title: "Rome!" });
  expect(screen.queryByText(/changed elsewhere/)).toBeNull();
});

test("a document is deleted after a question", async () => {
  put("global", "trip", "Rome");
  const user = await open("trip");
  await user.click(screen.getByText("Delete this document"));
  expect(documents.length).toBe(1);
  await user.click(screen.getByText("Delete this document"));
  await waitFor(() => expect(documents).toEqual([]));
});

test("a new document opens once it is created", async () => {
  put("gmail", "trip", {});
  const user = await start("New Doc");
  await user.type(field("Name of the new field"), "title{Enter}");
  await user.type(field("title"), "Rome");
  // The form is still there after leaving it.
  await go("");
  await go("#new-doc");
  expect(field("title").value).toBe("Rome");
  await user.type(screen.getByLabelText(/^NameLetters/), "trip");
  await user.selectOptions(screen.getByLabelText(/^For/), "gmail");
  await user.click(screen.getByText("Create"));
  await screen.findByText(/There already is a document/);
  await user.selectOptions(screen.getByLabelText(/^For/), "global");
  await user.click(screen.getByText("Create"));
  await screen.findByText("Delete this document");
  expect(contents("global", "trip")).toEqual({ title: "Rome" });
  await go("#new-doc");
  expect(screen.queryByLabelText("title")).toBeNull();
});

test("a new document can be a text, or follow a schema", async () => {
  const user = await start("New Doc");
  await user.selectOptions(screen.getByLabelText(/^Kind(?! of)/), "text");
  await user.type(field("Contents"), "hello");
  await user.selectOptions(screen.getByLabelText(/^Kind(?! of)/), "fields");
  await user.selectOptions(screen.getByLabelText(/^Kind(?! of)/), "text");
  expect(field("Contents").value).toBe("hello");
  await user.clear(field("Contents"));
  await user.selectOptions(await screen.findByLabelText(/^Schema/), "person");
  await user.type(await screen.findByLabelText("name"), "Ada");
  await user.type(screen.getByLabelText(/^NameLetters/), "ada");
  await user.click(screen.getByText("Create"));
  await screen.findByText("Delete this document");
  expect(find({ namespace: "global", name: "ada" })).toMatchObject({
    schema: "person",
    contents: { name: "Ada" },
  });
});

test("a file becomes a document after Create", async () => {
  const user = await start("Upload Doc");
  const choose = () => screen.getByLabelText(/^Choose a/);
  const files = userEvent.setup({ applyAccept: false });
  await files.upload(choose(), new File(["x"], "photo.png"));
  await screen.findByText(/Only Markdown/);
  await files.upload(choose(), new File(["{"], "a.json"));
  await screen.findByText(/The file is not valid JSON/);
  await files.upload(choose(), new File([new Uint8Array([0xff, 0xfe])], "a.txt"));
  await screen.findByText(/not text in UTF-8/);
  await files.upload(choose(), new File(["# Café\r\n"], "Café menu.v2.md"));
  await waitFor(() => expect(field("Contents").value).toContain("# Café"));
  expect(documents).toEqual([]);
  await user.click(screen.getByText("Create"));
  await screen.findByText("Delete this document");
  expect(contents("global", "Cafe-menu-v2")).toBe("# Café\r\n");

  await go("#upload-doc");
  await files.upload(choose(), new File(['{"a": [1]}'], "b.json"));
  await editor("a");
  await user.click(screen.getByText("Create"));
  await screen.findByText("Delete this document");
  expect(contents("global", "b")).toEqual({ a: [1] });
});
