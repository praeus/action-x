import { useEffect, useRef, type ReactNode } from "react";

import type { HistoryEntry, HistoryState } from "./api";
import { readableTime } from "./format";
import { Icon } from "./Icon";
import { readableError } from "./messages";
import { Processing } from "./Processing";
import { Prose } from "./Prose";
import type { History } from "./useHistory";

const STATES: Record<HistoryState, ReactNode> = {
  finding: <Processing />,
  no_action: "No action found",
  answered: "The model's own answer: it can be wrong, and nothing was done or looked up",
  proposed: "Not run",
  running: "Running…",
  done: "Done",
  failed: "Failed",
  interrupted: "Interrupted",
};

interface Props {
  history: History;
  /** The entry whose result is unfolded. */
  latest?: number;
  onReply: (entry: HistoryEntry) => void;
  onOpen: (entry: HistoryEntry) => void;
  onDelete: (entry: HistoryEntry) => void;
}

/** Earlier requests and what came of them, newest first. */
export function HistoryList({ history, latest, onReply, onOpen, onDelete }: Props) {
  const { entries, total, text, search, more } = history;
  if (total === 0 && !text) return null;
  return (
    <section aria-label="History">
      <input
        type="search"
        aria-label="Search the history"
        placeholder="Search the history"
        value={text}
        onChange={(event) => search(event.target.value)}
      />
      {entries.length === 0 && <p>Nothing found.</p>}
      <ol className="history">
        {entries.map((entry) => (
          <li key={entry.id}>
            <Entry
              entry={entry}
              repliedTo={entries.find(({ id }) => id === entry.reply_to)}
              isLatest={entry.id === latest}
              onReply={() => onReply(entry)}
              onOpen={() => onOpen(entry)}
              onDelete={() => onDelete(entry)}
            />
          </li>
        ))}
      </ol>
      {more && <More key={entries.length} onMore={more} />}
    </section>
  );
}

interface EntryProps {
  entry: HistoryEntry;
  repliedTo?: HistoryEntry;
  isLatest: boolean;
  onReply: () => void;
  onOpen: () => void;
  onDelete: () => void;
}

function Entry({ entry, repliedTo, isLatest, onReply, onOpen, onDelete }: EntryProps) {
  const { request, state, plugin, action, error, result } = entry;
  const unfinished = state === "finding" || state === "running";
  const canRun = action !== null && !unfinished && state !== "done";
  return (
    <article>
      {entry.reply_to !== null && (
        <p className="note">
          Reply to {repliedTo ? `“${repliedTo.request}”` : "an earlier request"}
        </p>
      )}
      <p className="request">{request}</p>
      <p className="note">
        <span className={state === "failed" ? "error" : undefined}>{STATES[state]}</span>
        {action && (
          <>
            {" · "}
            <code>{`${plugin}/${action}`}</code>
          </>
        )}
        {" · "}
        <time>{readableTime(entry.created_at)}</time>
      </p>
      {error && (
        <p className="error">
          <Prose text={readableError(error)} />
        </p>
      )}
      {(state === "done" || state === "answered") && result !== null && (
        <details open={isLatest || undefined}>
          <summary>{state === "answered" ? "Answer" : "Result"}</summary>
          <pre className={state === "answered" ? "prose" : undefined}>{typeof result === "string" ? result : JSON.stringify(result, null, 2)}</pre>
          {entry.result_cut && <p className="note">The rest was too long to keep.</p>}
        </details>
      )}
      {!unfinished && (
        <div className="buttons">
          <button onClick={onReply}>
            <Icon name="reply" />
            Reply
          </button>
          {canRun && (
            <button onClick={onOpen}>
              <Icon name="play" />
              Open
            </button>
          )}
          <button className="plain" aria-label="Delete" title="Delete" onClick={onDelete}>
            <Icon name="delete" />
          </button>
        </div>
      )}
    </article>
  );
}

/** Loads more once the user has scrolled to it. */
function More({ onMore }: { onMore: () => void }) {
  const button = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!button.current) return;
    const observer = new IntersectionObserver((seen) => {
      if (seen.some((one) => one.isIntersecting)) onMore();
    });
    observer.observe(button.current);
    return () => observer.disconnect();
  }, [onMore]);
  return (
    <button ref={button} onClick={onMore}>
      Show more
    </button>
  );
}
