import { useEffect, useState } from "react";

import { isTauri, llmStatus, transcriptionStatus, type ModelStatus } from "./api";

export interface Models {
  llm?: ModelStatus;
  transcription?: ModelStatus;
}

/** Where the models are in downloading and loading, asked for every second. */
export function useModels(): Models {
  const [models, setModels] = useState<Models>({});
  useEffect(() => {
    if (!isTauri()) return;
    let timer: ReturnType<typeof setTimeout>;
    let stopped = false;
    const poll = async () => {
      try {
        const [llm, transcription] = await Promise.all([llmStatus(), transcriptionStatus()]);
        if (!stopped) setModels({ llm, transcription });
      } catch (error) {
        console.warn("no status:", error);
      }
      if (!stopped) timer = setTimeout(poll, 1000);
    };
    void poll();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, []);
  return models;
}
