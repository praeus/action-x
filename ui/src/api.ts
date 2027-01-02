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

export const modelsDownload = () => invoke<void>("models_download");
