import { useState } from "react";

import { modelsDownload } from "./api";
import type { Models } from "./useModels";

function readableSize(bytes: number): string {
  return bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${Math.round(bytes / 1e6)} MB`;
}

interface Props {
  models: Models;
  onError: (error: unknown) => void;
}

/** Asks for the download of the models that wait for it. */
export function ModelDownload({ models, onError }: Props) {
  const [starting, setStarting] = useState(false);
  const waiting = [models.llm, models.transcription].filter(
    (status) => status?.state === "not_downloaded",
  );
  if (waiting.length === 0) return null;
  const size = waiting.reduce((sum, status) => sum + status.size, 0);
  const error = waiting.map((status) => status.error).find(Boolean);

  async function download() {
    setStarting(true);
    try {
      await modelsDownload();
    } catch (error) {
      onError(error);
    } finally {
      setStarting(false);
    }
  }

  return (
    <div className="panel">
      <p>
        Action X needs models that run on this device to understand you. The download is about{" "}
        {readableSize(size)}, so Wi-Fi is best. It goes on while you use other apps.
      </p>
      {error && <p className="error">{error}</p>}
      <button className="main" disabled={starting} onClick={download}>
        Download
      </button>
    </div>
  );
}
