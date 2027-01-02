import { useState } from "react";

import { modelsDownload, type ModelStatus } from "./api";
import { percentage, readableSize } from "./format";
import { Icon, type IconName } from "./Icon";

interface Props {
  model: "llm" | "transcription";
  status: ModelStatus | undefined;
  /** What the button does once the model is ready. */
  label: string;
  icon: IconName;
  disabled?: boolean;
  main?: boolean;
  /** Left out for a button that submits its form. */
  onPress?: () => void;
  onError: (error: unknown) => void;
}

/** A button that needs a model. Until that is ready, it shows how far the model is, and
 * starts the download where that is up to the user. */
export function ModelButton(props: Props) {
  const { model, status, label, icon, disabled, main, onPress, onError } = props;
  const [starting, setStarting] = useState(false);
  const className = main ? "main" : undefined;

  async function download() {
    setStarting(true);
    try {
      await modelsDownload(model);
    } catch (error) {
      onError(error);
    } finally {
      setStarting(false);
    }
  }

  switch (status?.state) {
    case "ready":
      return (
        <button
          type={onPress ? "button" : "submit"}
          className={className}
          disabled={disabled}
          onClick={onPress}
        >
          <Icon name={icon} />
          {label}
        </button>
      );
    case "not_downloaded":
    case "failed": {
      const failed = status.state === "failed" || status.error !== null;
      const size = status.state === "not_downloaded" && status.size;
      const text = failed ? "Try again" : size ? `Download ${readableSize(size)}` : "Download";
      return (
        <button
          type="button"
          className={className}
          disabled={starting}
          aria-label={`${label}: ${text}`}
          onClick={download}
        >
          <Icon name={failed ? "retry" : "download"} />
          {text}
        </button>
      );
    }
    default: {
      const downloading = status?.state === "downloading";
      const text = downloading ? `Downloading ${percentage(status)}` : status ? "Loading…" : label;
      return (
        <button
          type="button"
          className={className}
          disabled
          aria-label={status ? `${label}: ${text}` : undefined}
        >
          <Icon name={downloading ? "download" : icon} />
          {text}
        </button>
      );
    }
  }
}
