// The commands of `src-tauri/src/commands.rs` that the page uses, and their types, which
// are defined in `crates/acx-surface`.

import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";

import { readableError } from "./messages";

export { isTauri } from "@tauri-apps/api/core";

/** As far as the page looks into it: see `fields.ts`. */
export interface JsonSchema {
  type?: string | string[];
  description?: string;
  contentMediaType?: string;
  enum?: unknown[];
  const?: unknown;
  oneOf?: JsonSchema[];
  $ref?: string;
  properties?: Record<string, JsonSchema>;
  required?: string[];
  additionalProperties?: unknown;
}

export type Input = Record<string, unknown>;

export interface Action {
  namespace: string;
  name: string;
  description: string;
  /** Sample wordings that ask for it. */
  phrases: string[];
  read_only: boolean;
  input_schema: JsonSchema;
  /** Null if it gives no result. */
  output_schema: unknown;
}

export interface Proposal {
  action: Action;
  input: Input;
  /** The required parameters that the request does not give. */
  missing: string[];
  /** The parameters that may come from the result of the entry replied to. */
  from_result: string[];
}

export interface Answer {
  /** The id of the request in the history. */
  entry: number;
  /** Null if no action fits. */
  proposal: Proposal | null;
  /** The model's own answer, if the request takes no action. */
  text: string | null;
}

export type ModelStatus =
  | { state: "pending" | "loading" | "ready" }
  | { state: "not_downloaded"; size: number; error: string | null }
  | { state: "downloading"; file: string; downloaded: number; total: number | null }
  | { state: "failed"; error: string };

/** What a failed command throws. */
export interface ApiError {
  kind: string;
  message: string;
  details?: unknown;
}

/** The host that the assistant may not open yet, if that is why something failed. */
export function refusedHost(error: unknown): string | undefined {
  const { kind, details } = (error ?? {}) as Partial<ApiError>;
  if (kind !== "host_not_allowed") return undefined;
  const { caller, host } = details as { caller: string; host: string };
  // A plugin has its own list, in `plugins.json`.
  return caller === "assistant" ? host : undefined;
}

/** The text of anything that was thrown, for the user. */
export function errorMessage(error: unknown): string {
  const message = (error as Partial<ApiError> | null)?.message;
  return readableError(message ?? String(error));
}

/** `replyTo` is the id of the history entry that this is a reply to. */
export const commandPropose = (request: string, replyTo?: number) =>
  invoke<Answer>("command_propose", { request, replyTo });

export const commandRun = (entry: number, input: Input, confirmed: boolean) =>
  invoke<unknown>("command_run", { entry, input, confirmed });

export const actionGet = (namespace: string, name: string) =>
  invoke<Action | null>("action_get", { namespace, name });

/** All of them, by plugin and name. */
export async function actionList(): Promise<Action[]> {
  // The most that Rust returns at once.
  const query = { limit: 1000, sort: [{ key: "namespace" }, { key: "name" }] };
  return (await invoke<Page<Action>>("action_list", { query })).items;
}

/** Run an action for its own plugin, without the limits of the assistant. It is not added to
 * the history. */
export const pluginExec = (plugin: string, action: string, input: Input) =>
  invoke<unknown>("plugin_exec", { plugin, action, input });

export type HistoryState =
  | "finding"
  | "no_action"
  | "answered"
  | "proposed"
  | "running"
  | "done"
  | "failed"
  | "interrupted";

export interface HistoryEntry {
  id: number;
  request: string;
  reply_to: number | null;
  state: HistoryState;
  plugin: string | null;
  action: string | null;
  input: Input | null;
  result: unknown;
  /** `result` is only the start of it, as text. */
  result_cut: boolean;
  error: string | null;
  /** Unix time in milliseconds. */
  created_at: number;
  updated_at: number;
}

export interface Page<T> {
  items: T[];
  total: number;
}

/** Newest first. With `text`, only the entries that match it. */
export const historyPage = (text: string, limit: number) =>
  text.trim()
    ? invoke<Page<HistoryEntry>>("history_search", { text, query: { limit } })
    : invoke<Page<HistoryEntry>>("history_list", { query: { limit } });

export const historyDelete = (id: number) => invoke<boolean>("history_delete", { id });

export const historyClear = () => invoke<number>("history_clear");

/** What the assistant may use, such as `docs/*` and `example.com`. */
export interface AssistantSettings {
  allowed_actions: string[];
  allowed_hosts: string[];
}

export const assistantGet = () => invoke<AssistantSettings>("assistant_get");

export const assistantSet = (settings: AssistantSettings) =>
  invoke<void>("assistant_set", { settings });

export const llmStatus = () => invoke<ModelStatus>("llm_status");

export const transcriptionStatus = () => invoke<ModelStatus>("transcription_status");

/** `audio` holds 16-bit little-endian samples of one channel, as Base64. */
export const transcribePcm = (audio: string, sampleRate: number) =>
  invoke<{ text: string; language: string | null }>("transcribe_pcm", { audio, sampleRate });

/** Download a model, or try again after a failure. Without `model`, both. */
export const modelsDownload = (model?: "llm" | "transcription") =>
  invoke<void>("models_download", { model });

export interface CustomModel {
  /** Letters, digits, `-`, `_` and `.`. */
  id: string;
  name: string;
  source: { url: string } | { file: string };
  size: number | null;
}

export interface Settings {
  llm: {
    /** `auto`, or the id of a model. */
    model: string;
    custom_models: CustomModel[];
    context_size: number | null;
    threads: number | null;
    gpu_layers: number | null;
  };
  transcription: { language: string };
}

/** What is left out stays as it is, and null restores a default. */
export type SettingsPatch = {
  [Group in keyof Settings]?: {
    [Name in keyof Settings[Group]]?: Settings[Group][Name] | null;
  };
};

export const settingsGet = () => invoke<Settings>("settings_get");

export const settingsUpdate = (patch: SettingsPatch) =>
  invoke<Settings>("settings_update", { patch });

export const settingsReset = () => invoke<Settings>("settings_reset");

export interface LlmModels {
  items: {
    id: string;
    name: string;
    size: number | null;
    downloaded: boolean;
    custom: boolean;
  }[];
  /** The id of the one in use. */
  active: string | null;
  /** Why that is not the chosen one. */
  problem: string | null;
  /** Whether this build can use a graphics card. */
  graphics_card: boolean;
  /** In tokens, once the model is loaded. */
  context_size: number | null;
}

export const llmModels = () => invoke<LlmModels>("llm_models");

/** The models behind a link to Hugging Face. */
export const llmFindModels = (link: string) =>
  invoke<{ name: string; url: string; size: number }[]>("llm_find_models", { link });

/** Have the user pick a model file. Null if they pick none. */
export const llmPickModel = () =>
  invoke<{ name: string; file: string; size: number } | null>("llm_pick_model");

export const llmDeleteModel = (id: string) => invoke<boolean>("llm_delete_model", { id });

/** Open a web or mail address outside the app. */
export const openLink = (address: string) => openUrl(address);

/** The namespace of the documents that all plugins share. */
export const GLOBAL = "global";

/** The schema of documents that are one text in Markdown. It is always there. */
export const MARKDOWN = "Markdown";

export interface Document {
  /** `global`, or the plugin that it belongs to. */
  namespace: string;
  name: string;
  schema: string | null;
  contents: unknown;
  /** Unix time in milliseconds. */
  created_at: number;
  updated_at: number;
}

// Whom the page acts for, where the namespace does not matter.
const PAGE = "page";

/** How Rust is told where a document is. */
const at = (namespace: string) =>
  namespace === GLOBAL ? { namespace: PAGE, scope: "global" } : { namespace, scope: "namespace" };

export interface FoundDocument {
  document: Document;
  /** Where a search found something, with that between brackets. */
  snippet?: string;
}

/** Those of every namespace, the last changed first. With `text`, only the ones that have
 * its words in their names or contents, the best first. */
export async function docPage(text: string, limit: number): Promise<Page<FoundDocument>> {
  if (text.trim()) {
    const query = { scope: "all", limit };
    return invoke<Page<FoundDocument>>("doc_search", { namespace: PAGE, text, query });
  }
  const query = { scope: "all", limit, sort: [{ key: "updated_at", direction: "desc" }] };
  const { items, total } = await invoke<Page<Document>>("doc_list", { namespace: PAGE, query });
  return { items: items.map((document) => ({ document })), total };
}

export const docGet = (namespace: string, name: string) =>
  invoke<Document | null>("doc_get", { ...at(namespace), name });

/** Fails if the name is taken. */
export const docCreate = (
  namespace: string,
  name: string,
  schema: string | null,
  contents: unknown,
) => invoke<Document>("doc_create", { ...at(namespace), name, schema, contents });

/** Replace the contents. */
export const docSet = (namespace: string, name: string, contents: unknown) =>
  invoke<Document>("doc_set", { ...at(namespace), name, contents });

/** Replace a text, and say what the document must look like from now on. */
export const docSetText = (namespace: string, name: string, schema: string, text: string) =>
  invoke<Document>("doc_merge_upsert", { ...at(namespace), name, schema, patch: text });

export const docDelete = (namespace: string, name: string) =>
  invoke<boolean>("doc_delete", { ...at(namespace), name });

export const schemaList = () => invoke<string[]>("schema_list");

export const schemaGet = (name: string) => invoke<JsonSchema | null>("schema_get", { name });

/** The names of the plugins. */
export const pluginList = () => invoke<string[]>("plugin_list");
