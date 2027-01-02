// The commands of `src-tauri/src/commands.rs` that the page uses, and their types, which
// are defined in `crates/acx-surface`.

import { invoke } from "@tauri-apps/api/core";

export { isTauri } from "@tauri-apps/api/core";

/** As far as the page looks into it: see `fields.ts`. */
export interface JsonSchema {
  type?: string | string[];
  description?: string;
  enum?: unknown[];
  const?: unknown;
  oneOf?: JsonSchema[];
  $ref?: string;
  properties?: Record<string, JsonSchema>;
  required?: string[];
}

export type Input = Record<string, unknown>;

export interface Action {
  namespace: string;
  name: string;
  description: string;
  read_only: boolean;
  input_schema: JsonSchema;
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

/** The text of anything that was thrown. */
export function errorMessage(error: unknown): string {
  const message = (error as Partial<ApiError> | null)?.message;
  return message ?? String(error);
}

export const commandPropose = (request: string) =>
  invoke<Answer>("command_propose", { request });

export const commandRun = (entry: number, input: Input, confirmed: boolean) =>
  invoke<unknown>("command_run", { entry, input, confirmed });

export const llmStatus = () => invoke<ModelStatus>("llm_status");

export const transcriptionStatus = () => invoke<ModelStatus>("transcription_status");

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
    context_size: number;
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
}

export const llmModels = () => invoke<LlmModels>("llm_models");

/** The models behind a link to Hugging Face. */
export const llmFindModels = (link: string) =>
  invoke<{ name: string; url: string; size: number }[]>("llm_find_models", { link });

export const llmDeleteModel = (id: string) => invoke<boolean>("llm_delete_model", { id });
