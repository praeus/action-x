import { lazy, Suspense } from "react";

import { markdownOf, type Draft } from "./documents";

const MarkdownPreview = lazy(() => import("./MarkdownPreview"));

/** Whether there is a way to show the document as it is read. */
export function hasPreview(draft: Draft): boolean {
  return markdownOf(draft) !== undefined;
}

/** A document as it is read, with the changes that are not saved yet. */
export function Preview({ draft }: { draft: Draft }) {
  const markdown = markdownOf(draft);
  if (markdown === undefined) return <p>There is no preview for this document.</p>;
  if (!markdown.trim()) return <p>It is empty.</p>;
  return (
    <Suspense>
      <MarkdownPreview text={markdown} />
    </Suspense>
  );
}
