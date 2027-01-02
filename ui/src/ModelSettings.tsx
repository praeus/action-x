import { useState, type FormEvent } from "react";

import {
  llmDeleteModel,
  llmFindModels,
  llmPickModel,
  type CustomModel,
  type LlmModels,
  type Settings,
  type SettingsPatch,
} from "./api";
import { readableSize } from "./format";
import { Icon } from "./Icon";

type Attempt = (work: () => Promise<string | void>) => Promise<void>;

interface ListProps {
  settings: Settings;
  models: LlmModels;
  onChoose: (id: string) => void;
  onChange: (patch: SettingsPatch) => Promise<void>;
  onDeleted: () => void;
  attempt: Attempt;
}

/** The models to choose from. */
export function ModelList({ settings, models, onChoose, onChange, onDeleted, attempt }: ListProps) {
  const chosen = settings.llm.model;
  const active = models.items.find(({ id }) => id === models.active);

  const option = (id: string, name: string, note: string) => (
    <label>
      <input type="radio" name="model" checked={chosen === id} onChange={() => onChoose(id)} />
      <span>
        {name} <span className="note">{note}</span>
      </span>
    </label>
  );

  async function remove({ id, custom }: LlmModels["items"][number]) {
    let deleted = false;
    await attempt(async () => {
      await llmDeleteModel(id);
      deleted = true;
    });
    // Else nothing would tell that its file is still there.
    if (custom && deleted) {
      const custom_models = settings.llm.custom_models.filter((model) => model.id !== id);
      await onChange({ llm: { custom_models } });
    }
    onDeleted();
  }

  return (
    <ul className="models">
      <li>{option("auto", "Automatic", active && chosen === "auto" ? `uses ${active.name}` : "suits this device")}</li>
      {models.items.map((model) => {
        const { id, name, size, downloaded, custom } = model;
        const fromFile = settings.llm.custom_models.some((m) => m.id === id && "file" in m.source);
        const state = downloaded
          ? fromFile
            ? "from a file"
            : "downloaded"
          : fromFile
            ? "the file is gone"
            : "not downloaded";
        const inUse = id === models.active || id === chosen;
        return (
          <li key={id}>
            {option(id, name, [size && readableSize(size), state].filter(Boolean).join(", "))}
            {!inUse && (downloaded || custom) && (
              <button
                className="plain"
                aria-label={`${custom ? "Remove" : "Delete"} ${name}`}
                title={custom ? "Remove" : "Delete the download"}
                onClick={() => remove(model)}
              >
                <Icon name="delete" />
              </button>
            )}
          </li>
        );
      })}
      {chosen !== "auto" && !models.items.some(({ id }) => id === chosen) && (
        <li>{option(chosen, chosen, "no longer there")}</li>
      )}
    </ul>
  );
}

/** An id for a model of this name that none of the `taken` ones has. */
export function idFor(name: string, taken: string[]): string {
  const id = name.replace(/[^A-Za-z0-9._-]+/g, "-").replace(/^[.-]+/, "") || "model";
  const used = new Set(["auto", ...taken].map((id) => id.toLowerCase()));
  let free = id;
  for (let n = 2; used.has(free.toLowerCase()); n++) free = `${id}-${n}`;
  return free;
}

interface AddProps {
  settings: Settings;
  taken: LlmModels;
  onChange: (patch: SettingsPatch) => Promise<void>;
  attempt: Attempt;
}

/** Adds a model from Hugging Face or from a file. */
export function AddModel({ settings, taken, onChange, attempt }: AddProps) {
  const [link, setLink] = useState("");
  const [found, setFound] = useState<Awaited<ReturnType<typeof llmFindModels>>>();
  const [busy, setBusy] = useState<"finding" | "picking">();
  const added = settings.llm.custom_models;

  const isAdded = ({ source }: Pick<CustomModel, "source">) =>
    added.some((model) => JSON.stringify(model.source) === JSON.stringify(source));

  async function add(name: string, size: number, source: CustomModel["source"]) {
    // Its file may have been gone and be back now, so look again.
    if (isAdded({ source })) return onChange({});
    const id = idFor(name, taken.items.map(({ id }) => id));
    await onChange({ llm: { custom_models: [...added, { id, name, size, source }] } });
  }

  async function find(event: FormEvent) {
    event.preventDefault();
    setFound(undefined);
    setBusy("finding");
    await attempt(async () => setFound(await llmFindModels(link)));
    setBusy(undefined);
  }

  async function pick() {
    setBusy("picking");
    await attempt(async () => {
      const picked = await llmPickModel();
      if (picked) await add(picked.name, picked.size, { file: picked.file });
    });
    setBusy(undefined);
  }

  return (
    <details>
      <summary>Add a model</summary>
      <p className="note">
        It has to be one GGUF file. The app was tuned with the Qwen models, so others may pick the
        wrong action more often.
      </p>
      <form onSubmit={find}>
        <label className="field">
          <span className="name">Link to Hugging Face</span>
          <input
            inputMode="url"
            autoCapitalize="off"
            autoComplete="off"
            placeholder="https://huggingface.co/…"
            required
            value={link}
            onChange={(event) => setLink(event.target.value)}
          />
        </label>
        <div className="buttons">
          <button disabled={busy !== undefined}>{busy === "finding" ? "Looking…" : "Find models"}</button>
          <button type="button" disabled={busy !== undefined} onClick={pick}>
            {busy === "picking" ? "Waiting for the file…" : "Choose a file"}
          </button>
        </div>
      </form>
      {found && (
        <ul className="models" aria-label="Models found">
          {found.map(({ name, url, size }) => (
            <li key={url}>
              <span>
                {name} <span className="note">{readableSize(size)}</span>
              </span>
              {isAdded({ source: { url } }) ? (
                <span className="note">Added</span>
              ) : (
                <button aria-label={`Add ${name}`} onClick={() => add(name, size, { url })}>
                  Add
                </button>
              )}
            </li>
          ))}
        </ul>
      )}
    </details>
  );
}
