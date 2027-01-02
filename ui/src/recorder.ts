// Records speech with the microphone.

/** What the speech model works with. */
export const SAMPLE_RATE = 16000;
/** The recording stops by itself after this many seconds. */
export const LONGEST = 120;

export interface Recording {
  /** Stop, and return the samples: 16-bit, little-endian, as Base64. */
  finish: () => Promise<string>;
  /** Stop, and forget it. */
  cancel: () => void;
}

/** Starts to record once the user has allowed it. */
export async function record(): Promise<Recording> {
  // Missing on pages that the browser does not trust, such as those of `tauri android dev`.
  if (!navigator.mediaDevices) throw new Error("There is no access to the microphone here.");
  let stream: MediaStream;
  try {
    stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1 } });
  } catch (error) {
    throw new Error(reason(error));
  }
  const release = () => stream.getTracks().forEach((track) => track.stop());
  try {
    const recorder = new MediaRecorder(stream);
    const parts: Blob[] = [];
    recorder.ondataavailable = ({ data }) => parts.push(data);
    const stopped = new Promise<void>((resolve) => (recorder.onstop = () => resolve()));
    recorder.start();
    const stop = () => {
      if (recorder.state !== "inactive") recorder.stop();
      release();
    };
    return {
      cancel: stop,
      async finish() {
        stop();
        await stopped;
        return base64(toPcm(await decode(new Blob(parts, { type: recorder.mimeType }))));
      },
    };
  } catch (error) {
    release();
    throw error;
  }
}

function reason(error: unknown): string {
  switch ((error as Partial<DOMException>).name) {
    case "NotAllowedError":
      return "The app may not use the microphone. Allow it in the settings of this device.";
    case "NotFoundError":
      return "No microphone was found.";
    default:
      return `The microphone does not work: ${(error as Partial<Error>).message ?? error}`;
  }
}

/** The samples at `SAMPLE_RATE`, to which the context converts them. */
async function decode(recorded: Blob): Promise<Float32Array> {
  const context = new AudioContext({ sampleRate: SAMPLE_RATE });
  try {
    const audio = await context.decodeAudioData(await recorded.arrayBuffer());
    const channels = Array.from({ length: audio.numberOfChannels }, (_, n) => audio.getChannelData(n));
    return channels.length === 1 ? channels[0]! : mixed(channels);
  } finally {
    void context.close();
  }
}

export function mixed(channels: Float32Array[]): Float32Array {
  return Float32Array.from(channels[0]!, (_, n) => {
    return channels.reduce((sum, channel) => sum + channel[n]!, 0) / channels.length;
  });
}

export function toPcm(samples: Float32Array): Uint8Array {
  const view = new DataView(new ArrayBuffer(samples.length * 2));
  samples.forEach((sample, n) => {
    const whole = Math.round(Math.max(-1, Math.min(1, sample)) * 32767);
    view.setInt16(n * 2, whole, true);
  });
  return new Uint8Array(view.buffer);
}

export function base64(bytes: Uint8Array): string {
  let text = "";
  // All at once would be too many arguments.
  for (let n = 0; n < bytes.length; n += 0x8000) {
    text += String.fromCharCode(...bytes.subarray(n, n + 0x8000));
  }
  return btoa(text);
}
