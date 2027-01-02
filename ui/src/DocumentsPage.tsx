import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";

import { docPage, errorMessage, type FoundDocument, type Page } from "./api";
import { previewOf } from "./documents";
import { DocumentView, type Edited } from "./DocumentView";
import { readableTime } from "./format";
import { More } from "./More";
import { PageHeader } from "./PageHeader";

const PAGE = 50;
/** The most that Rust returns at once. */
const MOST = 1000;

interface Props {
  /** The open document, as `namespace/name`. Without it, the list is shown. */
  open?: string;
  /** Changes that are not saved, by document. They last until the app is closed. */
  unsaved: Map<string, Edited>;
  onOpen: (document: string) => void;
  onBack: () => void;
}

/** All documents that are there, and one of them to edit. */
export function DocumentsPage({ open, unsaved, onOpen, onBack }: Props) {
  const [found, setFound] = useState<Page<FoundDocument>>();
  const [error, setError] = useState<string>();
  const [wanted, setWanted] = useState({ text: "", limit: PAGE });

  useEffect(() => {
    // Loaded again after a document was open, which may have changed.
    if (open) return;
    let current = true;
    docPage(wanted.text, wanted.limit).then(
      (found) => {
        if (!current) return;
        setFound(found);
        setError(undefined);
      },
      (error) => current && setError(errorMessage(error)),
    );
    return () => {
      current = false;
    };
  }, [wanted, open]);

  const more = useCallback(
    () => setWanted(({ text, limit }) => ({ text, limit: Math.min(limit + PAGE, MOST) })),
    [],
  );

  // A document starts at its top, and the list is where it was left.
  const listScroll = useRef(0);
  useLayoutEffect(() => {
    window.scrollTo(0, open ? 0 : listScroll.current);
  }, [open]);

  if (open) {
    const [namespace = "", name = ""] = open.split("/");
    return (
      <div className="page">
        <PageHeader onBack={onBack}>{name}</PageHeader>
        <DocumentView
          key={open}
          namespace={namespace}
          name={name}
          unsaved={unsaved.get(open)}
          onUnsaved={(edited) => (edited ? unsaved.set(open, edited) : unsaved.delete(open))}
          onDeleted={onBack}
        />
      </div>
    );
  }

  const items = found?.items ?? [];
  const hasMore = found && items.length < found.total && wanted.limit < MOST;
  return (
    <div className="page">
      <PageHeader onBack={onBack}>Docs</PageHeader>
      {error && <p className="error">{error}</p>}
      <p>
        <input
          type="search"
          aria-label="Search the documents"
          placeholder="Search the documents"
          value={wanted.text}
          onChange={(event) => setWanted({ text: event.target.value, limit: PAGE })}
        />
      </p>
      {found && items.length === 0 && (
        <p>{wanted.text.trim() ? "Nothing found." : "There are no documents yet."}</p>
      )}
      <ul className="actions">
        {items.map(({ document, snippet }) => {
          const { namespace, name, schema, updated_at } = document;
          const key = `${namespace}/${name}`;
          return (
            <li key={key}>
              <button
                className="plain"
                onClick={() => {
                  listScroll.current = window.scrollY;
                  onOpen(key);
                }}
              >
                <span className="name">{name}</span>
                <span className="note preview">{snippet || previewOf(document)}</span>
                <span className="note">
                  {[namespace, schema, readableTime(updated_at)].filter(Boolean).join(" · ")}
                  {unsaved.has(key) && <strong> · not saved yet</strong>}
                </span>
              </button>
            </li>
          );
        })}
      </ul>
      {hasMore && <More key={items.length} onMore={more} />}
    </div>
  );
}
