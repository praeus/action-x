import { afterEach, beforeEach, expect, test } from "bun:test";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

import type { Answer } from "../src/api";
import { App } from "../src/App";

type Command = (args: Record<string, unknown>) => unknown;

let calls: [string, unknown][];
let commands: Record<string, Command>;

beforeEach(() => {
  calls = [];
  commands = {
    llm_status: () => ({ state: "ready" }),
    transcription_status: () => ({ state: "ready" }),
  };
  mockIPC((name, args) => {
    if (!name.endsWith("_status")) calls.push([name, args]);
    const command = commands[name];
    if (!command) throw new Error(`no command ${name}`);
    return command(args as Record<string, unknown>);
  });
});

afterEach(clearMocks);

function answer(readOnly: boolean, input = {}, missing: string[] = []): Answer {
  const input_schema = {
    required: ["name"],
    properties: { name: { type: "string" }, limit: { type: "integer" } },
  };
  const action = { namespace: "docs", name: "act", description: "Act on it", input_schema };
  const proposal = { action: { ...action, read_only: readOnly }, input, missing, from_result: [] };
  return { entry: 7, proposal };
}

async function ask(text = "do it") {
  render(<App />);
  const user = userEvent.setup();
  await user.type(screen.getByLabelText("What to do"), `${text}{Enter}`);
  return user;
}

const run = (input: unknown, confirmed: boolean) => [
  "command_run",
  { entry: 7, input, confirmed },
];

test("a lookup runs at once and shows its result", async () => {
  commands.command_propose = () => answer(true, { name: "a" });
  commands.command_run = () => ({ found: 1 });
  await ask("find a");
  await screen.findByText("Done.");
  expect(calls[0]).toEqual(["command_propose", { request: "find a" }]);
  expect(calls.slice(1)).toEqual([run({ name: "a" }, false)] as typeof calls);
  expect(screen.getByText(/"found": 1/)).toBeDefined();
});

test("any other action waits until the user has completed and confirmed it", async () => {
  commands.command_propose = () => answer(false, {}, ["name"]);
  commands.command_run = () => null;
  const user = await ask();
  const name = await screen.findByLabelText(/^name: please fill in/);
  expect(document.activeElement).toBe(name);
  expect(calls).toHaveLength(1);
  await user.type(name, "b");
  await user.click(screen.getByText("Confirm and run"));
  await screen.findByText("Done.");
  expect(calls[1]).toEqual(run({ name: "b" }, true) as (typeof calls)[0]);
  expect(screen.queryByText("Confirm and run")).toBeNull();
});

test("a lookup that lacks something does not run by itself", async () => {
  commands.command_propose = () => answer(true, {}, ["name"]);
  await ask();
  await screen.findByText("Run");
  expect(calls).toHaveLength(1);
});

test("a lookup with values from a website does not run by itself", async () => {
  commands.command_propose = () => {
    const { entry, proposal } = answer(true, { name: "a" });
    return { entry, proposal: { ...proposal, from_result: ["name"] } };
  };
  await ask();
  await screen.findByText("Run");
  expect(calls).toHaveLength(1);
});

test("a failed action can be tried again", async () => {
  commands.command_propose = () => answer(false, { name: "a" });
  commands.command_run = () => {
    throw { kind: "not_found", message: "there is no a" };
  };
  const user = await ask();
  await user.click(await screen.findByText("Confirm and run"));
  await waitFor(() => expect(screen.getByRole("status").textContent).toBe("there is no a"));
  expect(screen.getByText("Confirm and run").hasAttribute("disabled")).toBe(false);
});

test("the result of a cancelled action is dropped", async () => {
  let finish = (_: unknown) => {};
  commands.command_propose = () => answer(false, { name: "a" });
  commands.command_run = () => new Promise((resolve) => (finish = resolve));
  const user = await ask();
  await user.click(await screen.findByText("Confirm and run"));
  await user.click(screen.getByText("Cancel"));
  await act(async () => {
    finish("late");
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
  expect(screen.queryByText("late")).toBeNull();
  expect(screen.getByRole("status").textContent).toBe("");
});

test("it says when nothing fits, and when the model is not ready", async () => {
  let reply = (_: unknown) => {};
  commands.llm_status = () => ({ state: "downloading", file: "m", downloaded: 1, total: 4 });
  commands.command_propose = () => new Promise((resolve) => (reply = resolve));
  await ask();
  await screen.findByText("downloading 25%");
  await screen.findByText(/^Waiting for the language model/);
  reply({ entry: 7, proposal: null });
  await screen.findByText("I found no action for that.");
});

test("models that wait for it are downloaded together", async () => {
  commands.llm_status = () => ({ state: "not_downloaded", size: 1.3e9, error: "no connection" });
  commands.transcription_status = () => ({ state: "not_downloaded", size: 2.4e8, error: null });
  commands.models_download = () => null;
  render(<App />);
  await screen.findByText(/about 1.5 GB/);
  await screen.findByText("no connection");
  await userEvent.click(screen.getByText("Download"));
  expect(calls).toEqual([["models_download", {}]]);
});
