import { afterEach, beforeEach, expect, test } from "bun:test";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

import type { Action, Input } from "../src/api";
import { App } from "../src/App";

let runs: unknown[];
let exec: (input: Input) => unknown;

function action(namespace: string, name: string, more: Partial<Action> = {}): Action {
  return {
    namespace,
    name,
    description: `Does ${name}`,
    phrases: [],
    read_only: false,
    input_schema: {},
    output_schema: {},
    ...more,
  };
}

const ACTIONS = [
  action("docs", "create", {
    phrases: ["save a note"],
    input_schema: {
      required: ["contents"],
      properties: { name: { type: "string" }, contents: {}, private: { type: "boolean" } },
    },
  }),
  action("docs", "list", { read_only: true }),
  action("http", "close", { output_schema: null }),
];

beforeEach(() => {
  runs = [];
  exec = () => null;
  location.hash = "";
  mockIPC((name, args) => {
    if (name.endsWith("_status")) return { state: "ready" };
    if (name === "history_list") return { items: [], total: 0 };
    if (name === "action_list") return { items: ACTIONS, total: ACTIONS.length };
    if (name !== "plugin_exec") throw new Error(`no command ${name}`);
    runs.push(args);
    return exec((args as { input: Input }).input);
  });
});

afterEach(clearMocks);

async function start() {
  render(<App />);
  const user = userEvent.setup();
  await user.click(screen.getByRole("button", { name: "Actions" }));
  await screen.findByRole("heading", { name: "docs" });
  return user;
}

const names = () =>
  screen.queryAllByRole("listitem").map((item) => item.querySelector(".name")?.textContent);

test("the menu opens the list, which can be searched, also by how to ask for an action", async () => {
  const user = await start();
  expect(names()).toEqual(["create", "list", "close"]);
  const search = screen.getByLabelText("Search the actions");
  await user.type(search, "NOTE save");
  expect(names()).toEqual(["create"]);
  await user.clear(search);
  await user.type(search, "http/");
  expect(names()).toEqual(["close"]);
  await user.type(search, "x");
  screen.getByText("Nothing found.");
});

test("an action runs with what is filled in, and shows its result", async () => {
  const user = await start();
  await user.click(screen.getByText("create"));
  await screen.findByRole("heading", { name: "docs/create" });
  screen.getByText("It can change, send or delete things.");
  screen.getByText("save a note");
  // It lacks something.
  await user.click(screen.getByText("Run"));
  expect(runs).toEqual([]);
  await user.type(screen.getByLabelText(/^contents \(required\)/), "hello");
  await user.selectOptions(screen.getByLabelText(/^private/), "no");
  exec = (input) => ({ saved: input.contents });
  await user.click(screen.getByText("Run"));
  await screen.findByText("Done.");
  expect(screen.getByLabelText("Result").textContent).toContain('"saved": "hello"');
  const input = { contents: "hello", private: false };
  expect(runs).toEqual([{ plugin: "docs", action: "create", input }]);
});

test("a failed action says why and keeps what was filled in", async () => {
  const user = await start();
  await user.click(screen.getByText("create"));
  const contents = await screen.findByLabelText(/^contents/);
  await user.type(contents, "hello");
  exec = () => {
    throw { kind: "not_found", message: "there is no a" };
  };
  await user.click(screen.getByText("Run"));
  await screen.findByText("There is no a.");
  expect(screen.queryByLabelText("Result")).toBeNull();
  expect((contents as HTMLTextAreaElement).value).toBe("hello");
  expect(screen.getByText("Run").hasAttribute("disabled")).toBe(false);
});

test("an action without a result only says that it is done", async () => {
  const user = await start();
  await user.click(screen.getByText("close"));
  await user.click(await screen.findByText("Run"));
  await screen.findByText("Done.");
  expect(screen.queryByLabelText("Result")).toBeNull();
});

test("back leads to the list as it was, and then to the request as it was", async () => {
  render(<App />);
  const user = userEvent.setup();
  await user.type(screen.getByLabelText("What to do"), "half a req");
  await user.click(screen.getByRole("button", { name: "Actions" }));
  await user.type(await screen.findByLabelText("Search the actions"), "list");
  await user.click(screen.getByText("list"));
  await screen.findByText("It only looks things up.");
  location.hash = "#actions";
  await waitFor(() => expect(names()).toEqual(["list"]));
  location.hash = "";
  await waitFor(() => expect(document.querySelector("main")?.hidden).toBe(false));
  expect(names()).toEqual([]);
  expect((screen.getByLabelText("What to do") as HTMLInputElement).value).toBe("half a req");
});

test("an address of an action that is gone says so", async () => {
  location.hash = "#actions/docs/gone";
  render(<App />);
  await screen.findByText("This action is not there.");
});
