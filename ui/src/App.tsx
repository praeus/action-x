import { useRef, useState, type FormEvent } from "react";

import { commandPropose, commandRun, errorMessage, isTauri, type ModelStatus, type Proposal } from "./api";
import { fieldsOf, inputOf, textsOf, type Field, type Texts } from "./fields";
import { ModelDownload } from "./ModelDownload";
import { ProposalForm } from "./ProposalForm";
import { useModels } from "./useModels";

/** A proposal and what its form holds. */
interface Open {
  /** The id of the request in the history. */
  entry: number;
  proposal: Proposal;
  fields: Field[];
  texts: Texts;
}

type Message = { text: string; isError?: boolean } | "thinking";

const NOTHING: Message = { text: "" };
const IN_APP = isTauri();

export function App() {
  const models = useModels();
  const [request, setRequest] = useState("");
  const [message, setMessage] = useState<Message>(
    IN_APP ? NOTHING : { text: "Open this page in the app.", isError: true },
  );
  const [open, setOpen] = useState<Open>();
  const [result, setResult] = useState<unknown>(null);
  const [finding, setFinding] = useState(false);
  const [running, setRunning] = useState(false);
  const requestInput = useRef<HTMLInputElement>(null);
  // Counts requests, so that a late answer to an old one is dropped.
  const turn = useRef(0);

  const fail = (error: unknown) => setMessage({ text: errorMessage(error), isError: true });

  function clear() {
    setOpen(undefined);
    setResult(null);
    setMessage(NOTHING);
  }

  async function run({ entry, fields, texts }: Open, confirmed: boolean) {
    const mine = turn.current;
    setRunning(true);
    try {
      const input = inputOf(fields, texts);
      setMessage({ text: "Running…" });
      const result = await commandRun(entry, input, confirmed);
      if (mine !== turn.current) return;
      clear();
      setMessage({ text: "Done." });
      setResult(result);
    } catch (error) {
      if (mine === turn.current) fail(error);
    } finally {
      setRunning(false);
    }
  }

  async function find(event: FormEvent) {
    event.preventDefault();
    const mine = ++turn.current;
    clear();
    setFinding(true);
    setMessage("thinking");
    try {
      const { entry, proposal } = await commandPropose(request);
      if (mine !== turn.current) return;
      if (!proposal) {
        setMessage({ text: "I found no action for that." });
        return;
      }
      setMessage(NOTHING);
      const fields = fieldsOf(proposal);
      const found = { entry, proposal, fields, texts: textsOf(fields, proposal.input) };
      setOpen(found);
      // Only looks something up, and the user has nothing to fill in or to check.
      const { action, missing, from_result } = proposal;
      if (action.read_only && missing.length + from_result.length === 0) await run(found, false);
    } catch (error) {
      if (mine === turn.current) fail(error);
    } finally {
      setFinding(false);
    }
  }

  function cancel() {
    turn.current++;
    clear();
    requestInput.current?.focus();
  }

  const isError = message !== "thinking" && message.isError;
  return (
    <>
      <h1>Action X</h1>
      <form className="ask" onSubmit={find}>
        <input
          ref={requestInput}
          aria-label="What to do"
          placeholder="What should I do?"
          autoComplete="off"
          required
          value={request}
          onChange={(event) => setRequest(event.target.value)}
        />
        <button className="main" disabled={finding || !IN_APP}>
          Find
        </button>
      </form>
      <p role="status" className={isError ? "error" : undefined}>
        {message !== "thinking"
          ? message.text
          : models.llm?.state === "ready"
            ? "Thinking…"
            : "Waiting for the language model to get ready…"}
      </p>
      {open && (
        <ProposalForm
          key={open.entry}
          action={open.proposal.action}
          fields={open.fields}
          texts={open.texts}
          running={running}
          onChange={(name, text) =>
            setOpen((open) => open && { ...open, texts: { ...open.texts, [name]: text } })
          }
          // Pressing the button is the confirmation.
          onRun={() => run(open, true)}
          onCancel={cancel}
        />
      )}
      {result !== null && (
        <pre>{typeof result === "string" ? result : JSON.stringify(result, null, 2)}</pre>
      )}
      <ModelDownload models={models} onError={fail} />
      <footer>
        LLM: <code>{stateText(models.llm)}</code> · Transcription:{" "}
        <code>{stateText(models.transcription)}</code>
      </footer>
    </>
  );
}

function stateText(status: ModelStatus | undefined): string {
  if (!status) return "…";
  if (status.state === "downloading" && status.total) {
    return `downloading ${Math.round((100 * status.downloaded) / status.total)}%`;
  }
  return status.state.replace("_", " ");
}
