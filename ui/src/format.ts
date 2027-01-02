// Values as the user reads them.

import type { ModelStatus } from "./api";
import { readableError } from "./messages";

export function readableSize(bytes: number): string {
  return bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${Math.round(bytes / 1e6)} MB`;
}

/** How much of a model has been downloaded, such as `42%`. */
export function percentage({ downloaded, total }: { downloaded: number; total: number | null }) {
  // Not 100% before it is done.
  return total ? `${Math.min(99, Math.floor((100 * downloaded) / total))}%` : readableSize(downloaded);
}

/** Why a model is not ready, if something went wrong. */
export function modelError(status: ModelStatus | undefined): string | null {
  const failed = status?.state === "failed" || status?.state === "not_downloaded";
  return failed && status.error ? readableError(status.error) : null;
}

/** The time alone if it is today. */
export function readableTime(milliseconds: number, now = new Date()): string {
  const time = new Date(milliseconds);
  const today = time.toDateString() === now.toDateString();
  return time.toLocaleString(undefined, {
    dateStyle: today ? undefined : "medium",
    timeStyle: "short",
  });
}
