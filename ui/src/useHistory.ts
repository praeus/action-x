import { useCallback, useEffect, useRef, useState } from "react";

import { historyPage, isTauri, type HistoryEntry } from "./api";

const PAGE = 20;
/** The most that Rust returns at once. */
const MOST = 1000;

export interface History {
  entries: HistoryEntry[];
  /** How many there are, also those that are not loaded. */
  total: number;
  text: string;
  search: (text: string) => void;
  /** Load older ones, if there are any. */
  more?: () => void;
  /** Load again what is shown. */
  refresh: () => void;
}

/** The newest entries of the history, or those that a search finds. */
export function useHistory(onError: (error: unknown) => void): History {
  const [page, setPage] = useState<{ items: HistoryEntry[]; total: number }>({ items: [], total: 0 });
  const [wanted, setWanted] = useState({ text: "", limit: PAGE });
  const [turn, setTurn] = useState(0);
  const report = useRef(onError);
  report.current = onError;

  useEffect(() => {
    if (!isTauri()) return;
    let current = true;
    historyPage(wanted.text, wanted.limit).then(
      (page) => current && setPage(page),
      (error) => current && report.current(error),
    );
    return () => {
      current = false;
    };
  }, [wanted, turn]);

  const refresh = useCallback(() => setTurn((turn) => turn + 1), []);
  const search = useCallback((text: string) => setWanted({ text, limit: PAGE }), []);
  const more = useCallback(
    () => setWanted(({ text, limit }) => ({ text, limit: Math.min(limit + PAGE, MOST) })),
    [],
  );

  // Such as those that were running when the page was loaded again.
  const unfinished = page.items.some(({ state }) => state === "finding" || state === "running");
  useEffect(() => {
    if (!unfinished) return;
    const timer = setInterval(refresh, 1000);
    return () => clearInterval(timer);
  }, [unfinished, refresh]);

  const { items: entries, total } = page;
  const hasMore = entries.length < total && wanted.limit < MOST;
  return { entries, total, text: wanted.text, search, refresh, more: hasMore ? more : undefined };
}
