import { useEffect, useRef, useState } from "react";

import { transcribePcm, type ModelStatus } from "./api";
import { Icon } from "./Icon";
import { ModelButton } from "./ModelButton";
import { LONGEST, record, SAMPLE_RATE, type Recording } from "./recorder";

interface Props {
  status: ModelStatus | undefined;
  /** What the user said, which can be empty. */
  onText: (text: string) => void;
  onError: (error: unknown) => void;
}

/** Records until it is pressed again, and then turns the speech into text. */
export function TranscribeButton({ status, onText, onError }: Props) {
  const [state, setState] = useState<"idle" | "starting" | "recording" | "writing">("idle");
  const [seconds, setSeconds] = useState(0);
  const recording = useRef<Recording>(undefined);

  useEffect(() => () => recording.current?.cancel(), []);

  useEffect(() => {
    if (state !== "recording") return;
    const start = Date.now();
    const timer = setInterval(() => {
      const seconds = Math.floor((Date.now() - start) / 1000);
      setSeconds(seconds);
      if (seconds >= LONGEST) void finish();
    }, 250);
    return () => clearInterval(timer);
  }, [state]);

  async function start() {
    setState("starting");
    setSeconds(0);
    try {
      recording.current = await record();
      setState("recording");
    } catch (error) {
      setState("idle");
      onError(error);
    }
  }

  async function finish() {
    const current = recording.current;
    if (!current) return;
    recording.current = undefined;
    setState("writing");
    try {
      const { text } = await transcribePcm(await current.finish(), SAMPLE_RATE);
      onText(text);
    } catch (error) {
      onError(error);
    } finally {
      setState("idle");
    }
  }

  if (state === "recording") {
    const time = `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
    return (
      <button type="button" className="recording" aria-label="Stop recording" onClick={finish}>
        <Icon name="stop" />
        Stop {time}
      </button>
    );
  }
  return (
    <ModelButton
      model="transcription"
      status={status}
      label={state === "writing" ? "Writing…" : "Transcribe"}
      icon="microphone"
      disabled={state !== "idle"}
      onPress={start}
      onError={onError}
    />
  );
}
