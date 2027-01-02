import { afterEach, beforeEach, expect, mock, test } from "bun:test";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

import type { Answer, HistoryEntry } from "../src/api";
import { App } from "../src/App";

type Command = (args: Record<string, unknown>) => unknown;

let calls: [string, unknown][];
let commands: Record<string, Command>;
let past: HistoryEntry[];

beforeEach(() => {
  calls = [];
  past = [];
  location.hash = "";
  commands = {
    llm_status: () => ({ state: "ready" }),
    transcription_status: () => ({ state: "ready" }),
    history_list: ({ query }) => ({
      items: past.slice(0, (query as { limit: number }).limit),
      total: past.length,
    }),
    history_search: ({ text }) => {
      const items = past.filter(({ request }) => request.includes(text as string));
      return { items, total: items.length };
    },
  };
  mockIPC((name, args) => {
    if (!/_status$|^history_(list|search)$/.test(name)) calls.push([name, args]);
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
  const action = { namespace: "docs", name: "act", description: "Act on it", phrases: [], input_schema, output_schema: null };
  const proposal = { action: { ...action, read_only: readOnly }, input, missing, from_result: [] };
  return { entry: 7, proposal, text: null };
}

function entry(id: number, more: Partial<HistoryEntry> = {}): HistoryEntry {
  return {
    id,
    request: `request ${id}`,
    reply_to: null,
    state: "done",
    plugin: "docs",
    action: "act",
    input: { name: "a" },
    result: null,
    result_cut: false,
    error: null,
    created_at: 0,
    updated_at: 0,
    ...more,
  };
}

async function start() {
  render(<App />);
  await screen.findByRole("button", { name: "Do it" });
  return userEvent.setup();
}

async function ask(text = "do it") {
  const user = await start();
  await user.type(screen.getByLabelText("What to do"), `${text}{Enter}`);
  return user;
}

const run = (input: unknown, confirmed: boolean) => [
  "command_run",
  { entry: 7, input, confirmed },
];

test("a lookup runs at once and shows its result", async () => {
  commands.command_propose = () => answer(true, { name: "a" });
  commands.command_run = () => {
    past = [entry(7, { request: "find a", result: { found: 1 } })];
    return { found: 1 };
  };
  await ask("find a");
  await screen.findByText("Done.");
  expect(calls[0]).toEqual(["command_propose", { request: "find a" }]);
  expect(calls.slice(1)).toEqual([run({ name: "a" }, false)] as typeof calls);
  const result = await screen.findByText(/"found": 1/);
  expect(result.closest("details")?.open).toBe(true);
  expect((screen.getByLabelText("What to do") as HTMLInputElement).value).toBe("");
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
    return { entry, proposal: { ...proposal, from_result: ["name"] }, text: null };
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
  await waitFor(() => expect(screen.getByRole("status").textContent).toBe("There is no a."));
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

test("it shows that the model works on a request until the answer is there", async () => {
  let give = (_: Answer) => {};
  commands.command_propose = () => new Promise<Answer>((resolve) => (give = resolve));
  past = [entry(7, { state: "finding" })];
  await ask();
  expect(screen.getByRole("status").textContent).toBe("Processing");
  expect(screen.getByRole("status").querySelector(".spinner")).not.toBeNull();
  expect(screen.getByRole("article").textContent).toContain("Processing");
  await act(async () => give({ entry: 7, proposal: null, text: null }));
  expect(screen.getByRole("status").textContent).toBe("I found no action for that.");
  expect(screen.getByRole("status").querySelector(".spinner")).toBeNull();
});

test("it says when nothing fits", async () => {
  commands.command_propose = () => ({ entry: 7, proposal: null, text: null });
  await ask();
  await screen.findByText("I found no action for that.");
  // To say it in another way.
  expect((screen.getByLabelText("What to do") as HTMLInputElement).value).toBe("do it");
});

test("an answer of the model is shown as such, and nothing runs", async () => {
  commands.command_propose = () => {
    const answered = { state: "answered", plugin: null, action: null, input: null } as const;
    past = [entry(7, { request: "capital of France", result: "Paris.", ...answered })];
    return { entry: 7, proposal: null, text: "Paris." };
  };
  await ask("capital of France");
  await screen.findByText("Answered.");
  const text = await screen.findByText("Paris.");
  expect(text.closest("details")?.open).toBe(true);
  screen.getByText(/The model's own answer/);
  expect(screen.queryByText("Open")).toBeNull();
  expect((screen.getByLabelText("What to do") as HTMLInputElement).value).toBe("");
  expect(calls).toHaveLength(1);
});

test("each button shows how far its model is, and nothing runs before", async () => {
  commands.llm_status = () => ({ state: "downloading", file: "m", downloaded: 1, total: 4 });
  commands.transcription_status = () => ({ state: "loading" });
  render(<App />);
  const button = await screen.findByRole("button", { name: "Do it: Downloading 25%" });
  expect(button.textContent).toBe("Downloading 25%");
  expect(button.hasAttribute("disabled")).toBe(true);
  screen.getByRole("button", { name: "Transcribe: Loading…" });
  await userEvent.type(screen.getByLabelText("What to do"), "x{Enter}");
  expect(calls).toEqual([]);
});

test("each button downloads its own model, and tries again", async () => {
  commands.llm_status = () => ({ state: "not_downloaded", size: 1.3e9, error: null });
  commands.transcription_status = () => ({ state: "failed", error: "no connection" });
  commands.models_download = () => null;
  render(<App />);
  await userEvent.click(await screen.findByText("Download 1.3 GB"));
  screen.getByText("No connection.");
  await userEvent.click(screen.getByText("Try again"));
  expect(calls).toEqual([
    ["models_download", { model: "llm" }],
    ["models_download", { model: "transcription" }],
  ]);
});

test("a reply names the one entry, and the next request does not", async () => {
  past = [entry(2), entry(1)];
  commands.command_propose = () => answer(false, { name: "a" });
  const user = await start();
  await screen.findByText("request 1");
  await user.click(screen.getAllByText("Reply")[1]!);
  screen.getByText("Reply to “request 1”");
  const box = screen.getByLabelText("What to do");
  expect(document.activeElement).toBe(box);
  await user.type(box, "again{Enter}");
  await screen.findByText("Confirm and run");
  await user.type(box, "new{Enter}");
  await waitFor(() => expect(calls).toHaveLength(2));
  expect(calls[0]).toEqual(["command_propose", { request: "again", replyTo: 1 }]);
  expect(calls[1]).toEqual(["command_propose", { request: "new" }]);
});

test("a reply can be called off", async () => {
  past = [entry(1)];
  const user = await start();
  await user.click(await screen.findByText("Reply"));
  await user.click(screen.getByLabelText("Do not reply"));
  expect(screen.queryByText(/^Reply to/)).toBeNull();
});

test("an entry that was not run can be opened and run, but never by itself", async () => {
  past = [entry(3, { state: "proposed", input: {} }), entry(2), entry(1, { state: "no_action", action: null })];
  commands.action_get = () => answer(true).proposal?.action;
  commands.command_run = () => null;
  const user = await start();
  await screen.findByText("request 1");
  // Only the first has an action and is not done.
  await user.click(screen.getByText("Open"));
  await user.type(await screen.findByLabelText(/^name: please fill in/), "b");
  expect(calls).toEqual([["action_get", { namespace: "docs", name: "act" }]]);
  await user.click(screen.getByText("Run"));
  await screen.findByText("Done.", { selector: "[role=status]" });
  expect(calls[1]).toEqual(["command_run", { entry: 3, input: { name: "b" }, confirmed: true }]);
});

test("the history can be searched, loads more, and entries can be deleted", async () => {
  past = Array.from({ length: 30 }, (_, n) => entry(30 - n));
  commands.history_delete = ({ id }) => {
    past = past.filter((entry) => entry.id !== id);
    return true;
  };
  const user = await start();
  await screen.findByText("request 11");
  expect(screen.queryByText("request 10")).toBeNull();
  await user.click(screen.getByText("Show more"));
  await screen.findByText("request 1");
  expect(screen.queryByText("Show more")).toBeNull();
  await user.type(screen.getByLabelText("Search the history"), "request 7");
  await waitFor(() => expect(screen.getAllByRole("listitem")).toHaveLength(1));
  await user.click(screen.getByLabelText("Delete"));
  await screen.findByText("Nothing found.");
  expect(past).toHaveLength(29);
});

test("a result is shown as plain text", async () => {
  past = [entry(1, { result: "<b id=bad>x</b>", result_cut: true })];
  await start();
  await screen.findByText("<b id=bad>x</b>");
  screen.getByText("The rest was too long to keep.");
  expect(document.querySelector("#bad")).toBeNull();
});

/** A microphone that gives two samples. */
function microphone(getUserMedia: () => Promise<unknown>) {
  const stop = mock(() => {});
  class Recorder {
    state = "inactive";
    mimeType = "audio/webm";
    ondataavailable = (_: unknown) => {};
    onstop = () => {};
    start = () => (this.state = "recording");
    stop() {
      this.state = "inactive";
      this.ondataavailable({ data: new Blob(["x"]) });
      this.onstop();
    }
  }
  class Context {
    close = async () => {};
    decodeAudioData = async () => ({
      numberOfChannels: 1,
      getChannelData: () => new Float32Array([0, 1]),
    });
  }
  Object.assign(globalThis, { MediaRecorder: Recorder, AudioContext: Context });
  Object.defineProperty(navigator, "mediaDevices", {
    configurable: true,
    value: { getUserMedia },
  });
  return { stream: { getTracks: () => [{ stop }] }, stop };
}

test("speech is added to the box and does not run", async () => {
  const { stream, stop } = microphone(async () => stream);
  commands.transcribe_pcm = () => ({ text: "my documents", language: "en" });
  const user = await start();
  await user.type(screen.getByLabelText("What to do"), "show ");
  await user.click(screen.getByText("Transcribe"));
  await user.click(await screen.findByLabelText("Stop recording"));
  await screen.findByText("Transcribe");
  expect((screen.getByLabelText("What to do") as HTMLInputElement).value).toBe("show my documents");
  expect(stop).toHaveBeenCalled();
  expect(calls).toEqual([["transcribe_pcm", { audio: "AAD/fw==", sampleRate: 16000 }]]);
  commands.transcribe_pcm = () => ({ text: "", language: null });
  await user.click(screen.getByText("Transcribe"));
  await user.click(await screen.findByLabelText("Stop recording"));
  await screen.findByText("I heard nothing.");
});

test("it says when the microphone may not be used", async () => {
  microphone(() => Promise.reject(new DOMException("no", "NotAllowedError")));
  const user = await start();
  await user.click(screen.getByText("Transcribe"));
  await screen.findByText(/may not use the microphone/);
  screen.getByText("Transcribe");
});

test("a website that is not allowed can be, and the action runs again", async () => {
  commands.command_propose = () => answer(true, { name: "a" });
  let hosts = ["example.com"];
  commands.assistant_get = () => ({ allowed_actions: ["http/*"], allowed_hosts: hosts });
  commands.assistant_set = ({ settings }) => {
    hosts = (settings as { allowed_hosts: string[] }).allowed_hosts;
    return null;
  };
  const refuse = (caller: string) => {
    throw {
      kind: "host_not_allowed",
      message: "not allowed: the assistant may not open `www.reddit.com`",
      details: { caller, host: "www.reddit.com" },
    };
  };
  commands.command_run = () => (hosts.length > 1 ? null : refuse("assistant"));
  const user = await ask();
  await user.click(await screen.findByText("Allow www.reddit.com and run"));
  await screen.findByText("Done.", { selector: "[role=status]" });
  expect(hosts).toEqual(["example.com", "www.reddit.com"]);
  expect(calls.filter(([name]) => name === "command_run")).toHaveLength(2);

  // The list of a plugin is another one.
  commands.command_run = () => refuse("gmail");
  await user.type(screen.getByLabelText("What to do"), "x{Enter}");
  await waitFor(() =>
    expect(screen.getByRole("status").textContent).toBe("The assistant may not open www.reddit.com."),
  );
  expect(screen.queryByText(/^Allow/)).toBeNull();
});
