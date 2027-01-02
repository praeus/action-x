import { useEffect, useState, type ChangeEvent, type FormEvent } from "react";

import {
  docCreate,
  errorMessage,
  GLOBAL,
  MARKDOWN,
  pluginList,
  schemaGet,
  schemaList,
  type Document,
} from "./api";
import { DocumentFields } from "./DocumentFields";
import { contentsOf, draftOf, emptyContents, isFields, readFile, type Draft } from "./documents";
import { PageHeader } from "./PageHeader";
import { Prose } from "./Prose";

/** A document that is not stored yet. */
export interface Unstored {
  name: string;
  namespace: string;
  /** Empty for none. */
  schema: string;
  draft: Draft;
  /** What was entered as the other kind of contents: fields or a text. */
  other?: Draft;
  /** The name of the file that it was read from. */
  file?: string;
}

const EMPTY: Unstored = { name: "", namespace: GLOBAL, schema: "", draft: draftOf({}, null) };

// Android knows no type for some of them, and would not let the user choose those.
const ACCEPT = /Android/.test(navigator.userAgent) ? undefined : ".md,.markdown,.txt,.json";

interface Props {
  /** Start with a file instead of nothing. */
  upload: boolean;
  /** One that was not created before the page was closed. */
  unstored?: Unstored;
  /** Keeps it for the next time. */
  onUnstored: (unstored: Unstored | undefined) => void;
  onCreated: (document: Document) => void;
  onBack: () => void;
}

/** A form for a new document, which can come from a file. */
export function NewDocument({ upload, unstored, onUnstored, onCreated, onBack }: Props) {
  const [entered, setEntered] = useState(unstored ?? (upload ? undefined : EMPTY));
  const [plugins, setPlugins] = useState<string[]>([]);
  const [schemas, setSchemas] = useState<string[]>([]);
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);

  async function attempt(work: () => Promise<void>) {
    setError(undefined);
    try {
      await work();
    } catch (error) {
      setError(errorMessage(error));
    }
  }

  useEffect(() => {
    void attempt(async () => setPlugins(await pluginList()));
    void attempt(async () => setSchemas(await schemaList()));
  }, []);

  function change(more: Partial<Unstored>) {
    const next = { ...(entered ?? EMPTY), ...more };
    setEntered(next);
    onUnstored(next);
  }

  function choose(event: ChangeEvent<HTMLInputElement>) {
    const input = event.target;
    const file = input.files?.[0];
    if (!file) return;
    void attempt(async () => {
      const { name, contents, schema: ofFile } = await readFile(file);
      // What was chosen stays, except the one that came with another file.
      const chosen = entered?.schema === MARKDOWN ? "" : (entered?.schema ?? "");
      const schema = ofFile ?? chosen;
      const draft = draftOf(contents, schema ? await schemaGet(schema) : null);
      change({ name, schema, draft, file: file.name });
    });
    // So that the same file can be chosen again.
    input.value = "";
  }

  const chooseSchema = (schema: string) =>
    attempt(async () => {
      const now = schema ? await schemaGet(schema) : null;
      let contents = contentsOf(entered!.draft, true);
      const isEmpty = contents === "" || (isFields(contents) && !Object.keys(contents).length);
      if (isEmpty && !entered!.file) contents = emptyContents(now);
      change({ schema, draft: draftOf(contents, now), other: undefined });
    });

  async function create(event: FormEvent) {
    event.preventDefault();
    if (busy || !entered) return;
    setBusy(true);
    await attempt(async () => {
      const { namespace, name, schema, draft } = entered;
      const document = await docCreate(namespace, name, schema || null, contentsOf(draft));
      onUnstored(undefined);
      onCreated(document);
    });
    setBusy(false);
  }

  return (
    <div className="page">
      <PageHeader onBack={onBack}>{upload ? "Upload Doc" : "New Doc"}</PageHeader>
      {upload && (
        <div className="field">
          <label className="button">
            {entered ? "Choose another file" : "Choose a file"}
            <input type="file" accept={ACCEPT} onChange={choose} />
          </label>
          <p className="note">
            {entered?.file
              ? `From ${entered.file}. Nothing is saved until you press Create.`
              : "A Markdown (.md), plain text (.txt) or JSON (.json) file."}
          </p>
        </div>
      )}
      {entered && (
        <form onSubmit={create}>
          <label className="field">
            <span className="name">Name</span>
            <input
              required
              pattern="[A-Za-z0-9_\-]+"
              title="Letters, digits, - and _ only"
              autoCapitalize="off"
              autoComplete="off"
              value={entered.name}
              onChange={(event) => change({ name: event.target.value })}
            />
            <span className="note">Letters, digits, - and _ only.</span>
          </label>
          <label className="field">
            <span className="name">For</span>
            <select
              value={entered.namespace}
              onChange={(event) => change({ namespace: event.target.value })}
            >
              <option value={GLOBAL}>Everything (global)</option>
              {plugins.map((plugin) => (
                <option key={plugin} value={plugin}>
                  Only the plugin {plugin}
                </option>
              ))}
            </select>
            <span className="note">Which plugins can use it. The assistant can use all of them.</span>
          </label>
          {schemas.length > 0 && (
            <label className="field">
              <span className="name">Schema</span>
              <select value={entered.schema} onChange={(event) => chooseSchema(event.target.value)}>
                <option value="">None</option>
                {schemas.map((schema) => (
                  <option key={schema}>{schema}</option>
                ))}
              </select>
              <span className="note">What the document must look like.</span>
            </label>
          )}
          {!entered.file && !entered.schema && (
            <label className="field">
              <span className="name">Kind</span>
              <select
                value={entered.draft.whole ? "text" : "fields"}
                onChange={(event) =>
                  change({
                    draft: entered.other ?? draftOf(event.target.value === "text" ? "" : {}, null),
                    other: entered.draft,
                  })
                }
              >
                <option value="fields">Fields</option>
                <option value="text">One text</option>
              </select>
            </label>
          )}
          <DocumentFields
            // Another file or schema brings other fields.
            key={`${entered.file}/${entered.schema}`}
            draft={entered.draft}
            onChange={(draft) => change({ draft })}
          />
          <div className="buttons">
            <button className="main" disabled={busy}>
              Create
            </button>
          </div>
        </form>
      )}
      <p role="status" className="error">
        <Prose text={error ?? ""} />
      </p>
    </div>
  );
}
