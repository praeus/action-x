import { useCallback, useEffect, useState, type FormEvent } from "react";

import {
  docDelete,
  docGet,
  docSet,
  errorMessage,
  schemaGet,
  type Document,
  type JsonSchema,
} from "./api";
import { Confirmed } from "./Confirmed";
import { DocumentFields } from "./DocumentFields";
import { contentsOf, draftOf, isChanged, type Draft } from "./documents";
import { readableTime } from "./format";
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
  /** Changes that were not saved before the document was closed. */
  unsaved?: Edited;
  /** Keeps those for the next time. */
  onUnsaved: (edited: Edited | undefined) => void;
  onDeleted: () => void;
}

/** One document, to edit it by its fields. */
export function DocumentView({ namespace, name, unsaved, onUnsaved, onDeleted }: Props) {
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

  const save = (overwrite: boolean) =>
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
      const saved = await docSet(namespace, name, contents);
      setConflict(false);
      setEdited((now) =>
        // What was typed while it was being saved stays.
        now!.draft === draft ? edit(saved, draft.schema) : { document: saved, draft: now!.draft },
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

  return (
    <>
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
    </>
  );
}
