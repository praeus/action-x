import { useCallback, useEffect, useState, type FormEvent } from "react";

import {
  docDelete,
  docGet,
  docSet,
  docSetText,
  errorMessage,
  MARKDOWN,
  schemaGet,
  type Document,
  type JsonSchema,
} from "./api";
import { Confirmed } from "./Confirmed";
import { DocumentFields } from "./DocumentFields";
import { contentsOf, draftOf, isChanged, savedDraft, type Draft } from "./documents";
import { readableTime } from "./format";
import { hasPreview, Preview } from "./Preview";
import { Prose } from "./Prose";

/** A document and what the user has made of it so far. */
export interface Edited {
  document: Document;
  draft: Draft;
}

const edit = (document: Document, schema: JsonSchema | null): Edited => ({
  document,
  draft: draftOf(document.contents, schema),
});

interface Props {
  namespace: string;
  name: string;
  /** Show it as it is read, instead of its fields. */
  preview: boolean;
  onPreview: () => void;
  /** Changes that were not saved before the document was closed. */
  unsaved?: Edited;
  /** Keeps those for the next time. */
  onUnsaved: (edited: Edited | undefined) => void;
  onDeleted: () => void;
}

/** One document, to edit it by its fields. */
export function DocumentView(props: Props) {
  const { namespace, name, preview, onPreview, unsaved, onUnsaved, onDeleted } = props;
  const [edited, setEdited] = useState(unsaved);
  const [status, setStatus] = useState("");
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);
  /** Something else has changed it meanwhile. */
  const [conflict, setConflict] = useState(false);

  const load = useCallback(async () => {
    const document = await docGet(namespace, name);
    if (!document) throw new Error("this document is not there");
    return edit(document, document.schema === null ? null : await schemaGet(document.schema));
  }, [namespace, name]);

  const isLoaded = edited !== undefined;
  useEffect(() => {
    if (isLoaded) return;
    let current = true;
    load().then(
      (edited) => current && setEdited(edited),
      (error) => current && setError(errorMessage(error)),
    );
    return () => {
      current = false;
    };
  }, [isLoaded, load]);

  const changed = edited !== undefined && isChanged(edited.draft);
  useEffect(() => {
    if (edited) onUnsaved(changed ? edited : undefined);
    // `onUnsaved` is another function each time.
  }, [edited, changed]);

  async function attempt(work: () => Promise<string>) {
    if (busy) return;
    setBusy(true);
    setError(undefined);
    setStatus("");
    try {
      setStatus(await work());
    } catch (error) {
      setError(errorMessage(error));
    } finally {
      setBusy(false);
    }
  }

  /** With `schema`, the document, which is a text, gets that one. */
  const save = (overwrite: boolean, schema?: string) =>
    attempt(async () => {
      const { document, draft } = edited!;
      const contents = contentsOf(draft);
      if (!overwrite) {
        const stored = await docGet(namespace, name);
        if (stored && stored.updated_at !== document.updated_at) {
          setConflict(true);
          return "";
        }
      }
      if (schema) {
        setEdited(
          edit(
            await docSetText(namespace, name, schema, contents as string),
            await schemaGet(schema),
          ),
        );
        setConflict(false);
        return "Saved.";
      }
      const saved = await docSet(namespace, name, contents);
      setConflict(false);
      setEdited((now) =>
        // What was typed while it was being saved stays.
        ({
          document: saved,
          draft: now!.draft === draft ? savedDraft(saved.contents, draft) : now!.draft,
        }),
      );
      return "Saved.";
    });

  const discard = () =>
    attempt(async () => {
      setEdited(await load());
      setConflict(false);
      return "";
    });

  const remove = () =>
    attempt(async () => {
      await docDelete(namespace, name);
      onUnsaved(undefined);
      onDeleted();
      return "";
    });

  function submit(event: FormEvent) {
    event.preventDefault();
    void save(false);
  }

  const isPlainText =
    edited?.document.schema === null && typeof edited.document.contents === "string";
  return (
    <>
      {preview && edited && <Preview draft={edited.draft} />}
      {preview && error && <p className="error">{error}</p>}
      {/* Stays there, so that an editor keeps its place and what can be undone. */}
      <div hidden={preview}>
        {edited && (
          <>
            <p className="note">
              <code>{namespace}</code>
              {edited.document.schema !== null && ` · schema ${edited.document.schema}`}
              {" · changed "}
              <time>{readableTime(edited.document.updated_at)}</time>
            </p>
            <form onSubmit={submit}>
              <DocumentFields
                draft={edited.draft}
                onChange={(draft) => {
                  setStatus("");
                  setEdited((now) => ({ ...now!, draft }));
                }}
              />
              <div className="buttons">
                <button className="main" disabled={busy || !changed}>
                  Save
                </button>
                {hasPreview(edited.draft) && (
                  <button type="button" onClick={onPreview}>
                    Preview
                  </button>
                )}
                {isPlainText && (
                  <button type="button" disabled={busy} onClick={() => save(false, MARKDOWN)}>
                    Make it Markdown
                  </button>
                )}
                {changed && !conflict && (
                  <button type="button" disabled={busy} onClick={discard}>
                    Discard changes
                  </button>
                )}
              </div>
            </form>
          </>
        )}
        {conflict && (
          <div className="panel" role="alert">
            <p>This document was changed elsewhere after you opened it. Saving replaces that.</p>
            <div className="buttons">
              <button className="danger" disabled={busy} onClick={() => save(true)}>
                Save mine
              </button>
              <button disabled={busy} onClick={discard}>
                Show the other one
              </button>
            </div>
          </div>
        )}
        <p role="status" className={error ? "error" : undefined}>
          <Prose text={error ?? (status || (changed ? "Not saved yet." : ""))} />
        </p>
        {edited && (
          <section>
            <Confirmed
              label="Delete this document"
              question="Delete it? This cannot be undone."
              onConfirm={remove}
            />
          </section>
        )}
      </div>
    </>
  );
}
