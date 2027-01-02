import { useMemo, useState, type MouseEvent } from "react";

import { errorMessage, openLink } from "./api";
import { anchorOf, toHtml } from "./markdown";

/** A text in Markdown, as it is read. */
export default function MarkdownPreview({ text }: { text: string }) {
  // The same object each time, so that React leaves the page as it is.
  const html = useMemo(() => ({ __html: toHtml(text) }), [text]);
  const [error, setError] = useState<string>();

  /** A link would replace the app itself, so it opens in the browser. */
  function follow(event: MouseEvent<HTMLElement>) {
    const target = (event.target as Element).closest("a")?.getAttribute("href");
    if (target == null) return;
    event.preventDefault();
    setError(undefined);
    if (!target.startsWith("#")) {
      openLink(target).catch((error) => setError(errorMessage(error)));
      return;
    }
    let wanted = target.slice(1);
    try {
      wanted = decodeURIComponent(wanted);
    } catch {
      // It is meant as it is.
    }
    const headings = [...event.currentTarget.querySelectorAll("h1, h2, h3, h4, h5, h6")];
    headings.find((heading) => anchorOf(heading.textContent ?? "") === wanted)?.scrollIntoView();
  }

  return (
    <>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      <article
        className="markdown"
        onClick={follow}
        onAuxClick={follow}
        dangerouslySetInnerHTML={html}
      />
    </>
  );
}
