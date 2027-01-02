import { afterEach, beforeEach, expect, test } from "bun:test";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

import type { LlmModels, ModelStatus, Settings, SettingsPatch } from "../src/api";
import { idFor } from "../src/ModelSettings";
import { SettingsPage } from "../src/SettingsPage";

let calls: [string, unknown][];
let settings: Settings;
let models: LlmModels;
let replies: Record<string, unknown>;

beforeEach(() => {
  calls = [];
  settings = {
    llm: { model: "auto", custom_models: [], context_size: null, threads: null, gpu_layers: null },
    transcription: { language: "auto" },
  };
  const model = { size: 1e9, downloaded: false, custom: false };
  models = {
    items: [
      { ...model, id: "small", name: "Small" },
      { ...model, id: "big", name: "Big", downloaded: true },
      { ...model, id: "used", name: "Used", downloaded: true },
    ],
    active: "used",
    problem: null,
    graphics_card: false,
    context_size: 16384,
  };
  replies = {};
  mockIPC((name, args) => {
    if (name === "settings_get") return settings;
    if (name === "llm_models") return models;
    if (name === "assistant_get") return { allowed_actions: ["docs/*"], allowed_hosts: [] };
    calls.push([name, args]);
    if (name === "settings_update") {
      const { llm, transcription } = (args as { patch: SettingsPatch }).patch;
      settings = {
        llm: { ...settings.llm, ...llm } as Settings["llm"],
        transcription: { ...settings.transcription, ...transcription } as Settings["transcription"],
      };
      return settings;
    }
    if (!(name in replies)) throw new Error(`no command ${name}`);
    return replies[name];
  });
});

afterEach(clearMocks);

async function start(llm: ModelStatus = { state: "ready" }) {
  render(<SettingsPage models={{ llm }} onClose={() => {}} />);
  await screen.findByText("Small");
  return userEvent.setup();
}

const update = (patch: unknown) => ["settings_update", { patch }] as [string, unknown];

test("another model can be chosen, and unused downloads deleted", async () => {
  replies.llm_delete_model = true;
  const user = await start();
  screen.getByText("uses Used");
  await user.click(screen.getByLabelText(/^Small/));
  await waitFor(() => expect(screen.getByLabelText<HTMLInputElement>(/^Small/).checked).toBe(true));
  // Neither the one in use nor one without a file.
  expect(screen.getAllByRole("button", { name: /^Delete/ })).toHaveLength(1);
  await user.click(screen.getByRole("button", { name: "Delete Big" }));
  expect(calls).toEqual([
    update({ llm: { model: "small" } }),
    ["llm_delete_model", { id: "big" }],
  ]);
});

test("it says why the chosen model is not used, and can try again", async () => {
  settings.llm.model = "small";
  models.problem = "out of memory";
  replies.models_download = null;
  const user = await start();
  screen.getByText(/did not work: Out of memory\./);
  await user.click(screen.getByText("Try again"));
  expect(calls).toEqual([["models_download", { model: "llm" }]]);
});

test("models are added from a link and from a file, and removed", async () => {
  const url = "https://huggingface.co/a/b/resolve/main/My%20Model.gguf";
  replies.llm_find_models = [{ name: "My Model", url, size: 2e9 }];
  replies.llm_pick_model = { name: "small", file: "/m/small.gguf", size: 5 };
  replies.llm_delete_model = false;
  const user = await start();
  await user.click(screen.getByText("Add a model"));
  await user.type(screen.getByLabelText("Link to Hugging Face"), "a/b{Enter}");
  await user.click(await screen.findByRole("button", { name: "Add My Model" }));
  await screen.findByText("Added");
  const first = { id: "My-Model", name: "My Model", size: 2e9, source: { url } };
  await user.click(screen.getByText("Choose a file"));
  const second = { id: "small-2", name: "small", size: 5, source: { file: "/m/small.gguf" } };
  await waitFor(() => expect(settings.llm.custom_models).toEqual([first, second]));
  // The same file again is not a second model, but the list is asked for anew.
  await user.click(screen.getByText("Choose a file"));
  await waitFor(() => expect(calls.at(-1)).toEqual(update({})));
  expect(settings.llm.custom_models).toEqual([first, second]);

  models.items.push({ id: "My-Model", name: "My Model", size: 2e9, downloaded: false, custom: true });
  await user.click(screen.getByLabelText(/^Small/));
  await user.click(await screen.findByRole("button", { name: "Remove My Model" }));
  await waitFor(() => expect(settings.llm.custom_models).toEqual([second]));
  expect(calls[0]).toEqual(["llm_find_models", { link: "a/b" }]);
});

test("advanced settings are saved together, and empty ones are automatic", async () => {
  settings.llm.threads = 2;
  const user = await start();
  await user.click(screen.getByText("LLM Advanced Settings"));
  expect(screen.queryByLabelText(/^Layers/)).toBeNull();
  await user.clear(screen.getByLabelText(/^Threads/));
  const context = screen.getByLabelText(/^Context size/) as HTMLInputElement;
  expect([context.value, context.placeholder]).toEqual(["", "Automatic (16384)"]);
  await user.type(screen.getByLabelText(/^Context size/), "8192");
  await user.click(screen.getAllByText("Save")[0]!);
  await screen.findByText("Saved.");
  expect(calls).toEqual([update({ llm: { context_size: 8192, threads: null } })]);
});

test("layers on the graphics card are there only in builds that use one", async () => {
  models.graphics_card = true;
  const user = await start();
  await user.type(screen.getByLabelText(/^Layers/), "0");
  await user.click(screen.getAllByText("Save")[0]!);
  await screen.findByText("Saved.");
  expect(calls).toEqual([
    update({ llm: { context_size: null, threads: null, gpu_layers: 0 } }),
  ]);
});

test("the assistant's permissions, the language and the history", async () => {
  replies = { assistant_set: null, history_clear: 1 };
  const user = await start();
  await user.type(screen.getByLabelText(/^Actions/), "{Enter}history/*{Enter}");
  await user.type(screen.getByLabelText(/^Websites/), "https://www.reddit.com/r/all{Enter}*.a.com");
  await user.click(screen.getAllByText("Save")[1]!);
  await screen.findByText("Saved.");
  await user.selectOptions(screen.getByLabelText("Language"), "English");
  await user.click(screen.getByText("Clear history"));
  expect(calls).toHaveLength(2);
  await user.click(screen.getByText("Clear history"));
  await screen.findByText("Deleted 1 request.");
  const allowed = { allowed_actions: ["docs/*", "history/*"], allowed_hosts: ["www.reddit.com", "*.a.com"] };
  expect(calls).toEqual([
    ["assistant_set", { settings: allowed }],
    update({ transcription: { language: "en" } }),
    ["history_clear", {}],
  ]);
});

test("ids are valid and free", () => {
  expect(idFor("My model (1)", [])).toBe("My-model-1-");
  expect(idFor("..", [])).toBe("model");
  expect(idFor("auto", [])).toBe("auto-2");
  expect(idFor("a", ["A", "a-2"])).toBe("a-3");
});
