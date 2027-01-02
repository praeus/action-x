import { useEffect, useState, type FormEvent, type ReactNode } from "react";

import {
  assistantGet,
  assistantSet,
  errorMessage,
  historyClear,
  llmModels,
  settingsGet,
  settingsReset,
  settingsUpdate,
  type AssistantSettings,
  type LlmModels,
  type Settings,
  type SettingsPatch,
} from "./api";
import { modelError } from "./format";
import { Icon } from "./Icon";
import { ModelButton } from "./ModelButton";
import { readableError } from "./messages";
import { AddModel, ModelList } from "./ModelSettings";
import { Prose } from "./Prose";
import type { Models } from "./useModels";

const LANGUAGES: Record<string, string> = {
  auto: "Automatic",
  en: "English",
  zh: "Chinese",
  ja: "Japanese",
  ko: "Korean",
  yue: "Cantonese",
};

interface Props {
  models: Models;
  onClose: () => void;
}

export function SettingsPage({ models, onClose }: Props) {
  const [settings, setSettings] = useState<Settings>();
  const [llm, setLlm] = useState<LlmModels>();
  const [assistant, setAssistant] = useState<AssistantSettings>();
  const [error, setError] = useState<string>();
  const [note, setNote] = useState<string>();

  /** Do something that the user asked for, and show if it fails. */
  async function attempt(work: () => Promise<string | void>) {
    setError(undefined);
    setNote(undefined);
    try {
      setNote((await work()) ?? undefined);
    } catch (error) {
      setError(errorMessage(error));
    }
  }

  const save = (patch: SettingsPatch) =>
    attempt(async () => setSettings(await settingsUpdate(patch)));

  useEffect(() => {
    // The history may have been scrolled down.
    window.scrollTo(0, 0);
    void attempt(async () => {
      const [settings, assistant] = await Promise.all([settingsGet(), assistantGet()]);
      setSettings(settings);
      setAssistant(assistant);
    });
  }, []);

  // Which one is in use changes when the status does, or the settings.
  const state = models.llm?.state;
  const [turn, setTurn] = useState(0);
  useEffect(() => {
    let current = true;
    const load = () =>
      llmModels().then(
        (llm) => current && setLlm(llm),
        (error) => current && setError(errorMessage(error)),
      );
    void load();
    // The models follow the settings a moment later, maybe between two looks at the status.
    const timer = setTimeout(load, 1500);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [state, settings, turn]);

  return (
    <div className="settings">
      <header>
        <button className="plain" aria-label="Back" title="Back" onClick={onClose}>
          <Icon name="back" />
        </button>
        <h1>Settings</h1>
      </header>
      <p role="status" className={error ? "error" : undefined}>
        <Prose text={error ?? note ?? ""} />
      </p>
      {settings && llm && (
        <>
          <section>
            <h2>Language model</h2>
            <p className="note">
              It works out which action you mean. When you choose another one, the download of the
              one before is deleted once the new one works.
            </p>
            <ModelList
              settings={settings}
              models={llm}
              onChoose={(model) => save({ llm: { model } })}
              onChange={save}
              onDeleted={() => setTurn((turn) => turn + 1)}
              attempt={attempt}
            />
            {llm.problem && state === "ready" && (
              <p className="error">
                The model before is used, because the chosen one did not work:{" "}
                <Prose text={readableError(llm.problem)} />
              </p>
            )}
            {modelError(models.llm) && (
              <p className="error">
                <Prose text={modelError(models.llm) ?? ""} />
              </p>
            )}
            <ModelState models={models} problem={llm.problem} onError={(e) => setError(errorMessage(e))} />
            <AddModel settings={settings} taken={llm} onChange={save} attempt={attempt} />
          </section>
          <details>
            <summary>LLM Advanced Settings</summary>
            <AdvancedSettings
              // Shows the new values after a reset.
              key={JSON.stringify(settings.llm)}
              llm={settings.llm}
              graphicsCard={llm.graphics_card}
              contextSize={llm.context_size}
              onSave={(llm) =>
                attempt(async () => {
                  setSettings(await settingsUpdate({ llm }));
                  return "Saved.";
                })
              }
            />
          </details>
          <section>
            <h2>Speech</h2>
            <label className="field">
              <span className="name">Language</span>
              <select
                value={settings.transcription.language}
                onChange={(event) => save({ transcription: { language: event.target.value } })}
              >
                {Object.entries(LANGUAGES).map(([code, name]) => (
                  <option key={code} value={code}>
                    {name}
                  </option>
                ))}
              </select>
            </label>
          </section>
        </>
      )}
      {assistant && (
        <section>
          <h2>What the assistant may use</h2>
          <AssistantForm
            key={JSON.stringify(assistant)}
            assistant={assistant}
            onSave={(wanted) =>
              attempt(async () => {
                await assistantSet(wanted);
                setAssistant(await assistantGet());
                return "Saved.";
              })
            }
          />
        </section>
      )}
      <section>
        <h2>History</h2>
        <Confirmed
          label="Clear history"
          question="Delete all requests and their results?"
          onConfirm={() =>
            attempt(async () => {
              const count = await historyClear();
              return `Deleted ${count} ${count === 1 ? "request" : "requests"}.`;
            })
          }
        />
      </section>
      <section>
        <h2>Reset</h2>
        <p className="note">
          This restores the settings of the models and speech. Models you added are taken off the
          list, and downloads that are no longer needed are deleted.
        </p>
        <Confirmed
          label="Restore defaults"
          question="Restore the defaults?"
          onConfirm={() =>
            attempt(async () => {
              setSettings(await settingsReset());
              return "Restored.";
            })
          }
        />
      </section>
    </div>
  );
}

interface ModelStateProps {
  models: Models;
  problem: string | null;
  onError: (error: unknown) => void;
}

/** How far the chosen model is, unless it is ready. */
function ModelState({ models: { llm }, problem, onError }: ModelStateProps) {
  // Another model is in use, but the chosen one can have another try.
  const status = llm?.state === "ready" && problem ? { state: "failed" as const, error: problem } : llm;
  if (!status || status.state === "ready") return null;
  return (
    <ModelButton model="llm" status={status} label="Language model" icon="download" onError={onError} />
  );
}

interface AdvancedProps {
  llm: Settings["llm"];
  graphicsCard: boolean;
  /** What is in use, in tokens. */
  contextSize: number | null;
  onSave: (llm: NonNullable<SettingsPatch["llm"]>) => void;
}

function AdvancedSettings({ llm, graphicsCard, contextSize, onSave }: AdvancedProps) {
  const text = (value: number | null) => (value === null ? "" : String(value));
  const [context, setContext] = useState(text(llm.context_size));
  const [threads, setThreads] = useState(text(llm.threads));
  const [layers, setLayers] = useState(text(llm.gpu_layers));
  // Empty is the default.
  const number = (text: string) => (text === "" ? null : Number(text));

  const field = (
    name: string,
    note: string,
    value: string,
    set: (text: string) => void,
    min: number,
    automatic = "Automatic",
  ) => (
    <label className="field">
      <span className="name">{name}</span>
      <input
        type="number"
        step={1}
        min={min}
        placeholder={automatic}
        value={value}
        onChange={(event) => set(event.target.value)}
      />
      <span className="note">{note}</span>
    </label>
  );
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        const graphics = graphicsCard ? { gpu_layers: number(layers) } : {};
        onSave({ context_size: number(context), threads: number(threads), ...graphics });
      }}
    >
      {field(
        "Context size",
        "Tokens that a request and its answer may have together. With more, a reply can use more of a long result, and the model needs more memory. Automatic gives larger models more.",
        context,
        setContext,
        2048,
        // Otherwise it is the one that the user has set.
        llm.context_size === null && contextSize ? `Automatic (${contextSize})` : undefined,
      )}
      {field(
        "Threads",
        "How many the processor uses. Automatic is half of what it has, 8 at most.",
        threads,
        setThreads,
        1,
      )}
      {graphicsCard &&
        field(
          "Layers on the graphics card",
          "0 turns the graphics card off. Automatic puts all there if they fit.",
          layers,
          setLayers,
          0,
        )}
      <div className="buttons">
        <button className="main">Save</button>
      </div>
    </form>
  );
}

/** The host of a pasted address. Anything else is left for Rust to check. */
function hostOf(line: string): string {
  return /^https?:\/\//i.test(line) && URL.canParse(line) ? new URL(line).host : line;
}

interface AssistantProps {
  assistant: AssistantSettings;
  onSave: (assistant: AssistantSettings) => void;
}

function AssistantForm({ assistant, onSave }: AssistantProps) {
  const [actions, setActions] = useState(assistant.allowed_actions.join("\n"));
  const [hosts, setHosts] = useState(assistant.allowed_hosts.join("\n"));
  const lines = (text: string) =>
    text
      .split("\n")
      .map((line) => line.trim())
      .filter(Boolean);
  const area = (name: string, note: ReactNode, value: string, set: (text: string) => void) => (
    <label className="field">
      <span className="name">{name}</span>
      <textarea
        rows={Math.max(2, lines(value).length)}
        autoCapitalize="off"
        spellCheck={false}
        value={value}
        onChange={(event) => set(event.target.value)}
      />
      <span className="note">{note}</span>
    </label>
  );
  return (
    <form
      onSubmit={(event: FormEvent) => {
        event.preventDefault();
        onSave({ allowed_actions: lines(actions), allowed_hosts: lines(hosts).map(hostOf) });
      }}
    >
      {area(
        "Actions",
        <>
          One on each line: <code>docs/create</code> for one action, <code>docs/*</code> for all of
          a plugin.
        </>,
        actions,
        setActions,
      )}
      {area(
        "Websites",
        <>
          One on each line, such as <code>example.com</code> or <code>*.example.com</code>.
        </>,
        hosts,
        setHosts,
      )}
      <div className="buttons">
        <button className="main">Save</button>
      </div>
    </form>
  );
}

interface ConfirmedProps {
  label: string;
  question: string;
  onConfirm: () => void;
}

/** A button that asks before it does something that cannot be undone. */
function Confirmed({ label, question, onConfirm }: ConfirmedProps) {
  const [asking, setAsking] = useState(false);
  if (!asking) return <button onClick={() => setAsking(true)}>{label}</button>;
  return (
    <div role="group" aria-label={question}>
      <p>{question}</p>
      <div className="buttons">
        <button
          className="danger"
          onClick={() => {
            setAsking(false);
            onConfirm();
          }}
        >
          {label}
        </button>
        <button autoFocus onClick={() => setAsking(false)}>
          Cancel
        </button>
      </div>
    </div>
  );
}

