import { useEffect, useRef, useState, type FormEvent } from "react";

import logo from "../../assets/app-icon.svg";
import {
  actionGet,
  assistantGet,
  assistantSet,
  commandPropose,
  commandRun,
  errorMessage,
  historyDelete,
  isTauri,
  refusedHost,
  type HistoryEntry,
  type Proposal,
} from "./api";
import { fieldsOf, inputOf, textsOf, type Field, type Texts } from "./fields";
import { modelError } from "./format";
import { HistoryList } from "./HistoryList";
import { Icon } from "./Icon";
import { ModelButton } from "./ModelButton";
import { Processing } from "./Processing";
import { Prose } from "./Prose";
import { ProposalForm } from "./ProposalForm";
import { TranscribeButton } from "./TranscribeButton";
import { useHistory } from "./useHistory";
import type { Models } from "./useModels";

/** A proposal and what its form holds. */
interface Open {
  /** The id of the request in the history. */
  entry: number;
  proposal: Proposal;
  fields: Field[];
  texts: Texts;
}

function opened(entry: number, proposal: Proposal): Open {
  const fields = fieldsOf(proposal);
  return { entry, proposal, fields, texts: textsOf(fields, proposal.input) };
}

interface Message {
  text: string;
  isError?: boolean;
  /** The model works on the request. */
  isProcessing?: boolean;
  /** A website that the assistant may not open, which the user can allow. */
  refused?: string;
}

const NOTHING: Message = { text: "" };
const IN_APP = isTauri();

interface Props {
  models: Models;
  /** False while the settings cover it. */
  visible: boolean;
}

export function MainPage({ models, visible }: Props) {
  const [request, setRequest] = useState("");
  const [replyTo, setReplyTo] = useState<HistoryEntry>();
  const [message, setMessage] = useState<Message>(
    IN_APP ? NOTHING : { text: "Open this page in the app.", isError: true },
  );
  const [open, setOpen] = useState<Open>();
  const [latest, setLatest] = useState<number>();
  const [finding, setFinding] = useState(false);
  const [running, setRunning] = useState(false);
  const requestInput = useRef<HTMLInputElement>(null);
  const top = useRef<HTMLDivElement>(null);
  // Counts requests, so that a late answer to an old one is dropped.
  const turn = useRef(0);

  const fail = (error: unknown) =>
    setMessage({ text: errorMessage(error), isError: true, refused: refusedHost(error) });
  const history = useHistory(fail);

  // The settings can clear it.
  const { refresh } = history;
  useEffect(() => {
    if (visible) refresh();
  }, [visible, refresh]);

  function clear() {
    setOpen(undefined);
    setMessage(NOTHING);
  }

  async function run({ entry, fields, texts }: Open, confirmed: boolean) {
    const mine = turn.current;
    setRunning(true);
    try {
      const input = inputOf(fields, texts);
      setMessage({ text: "Running…" });
      await commandRun(entry, input, confirmed);
      if (mine !== turn.current) return;
      clear();
      // Its result is in the history.
      setMessage({ text: "Done." });
      setLatest(entry);
    } catch (error) {
      if (mine === turn.current) fail(error);
    } finally {
      setRunning(false);
      history.refresh();
    }
  }

  async function find(event: FormEvent) {
    event.preventDefault();
    // Enter sends the form also while its button does something else.
    if (finding || models.llm?.state !== "ready") return;
    const mine = ++turn.current;
    clear();
    setFinding(true);
    setMessage({ text: "", isProcessing: true });
    try {
      const { entry, proposal, text } = await commandPropose(request, replyTo?.id);
      if (mine !== turn.current) return;
      if (!proposal && text === null) {
        setMessage({ text: "I found no action for that." });
        return;
      }
      setMessage(NOTHING);
      setRequest("");
      setReplyTo(undefined);
      history.search("");
      if (!proposal) {
        // The answer is in the history.
        setMessage({ text: "Answered." });
        setLatest(entry);
        return;
      }
      const found = opened(entry, proposal);
      setOpen(found);
      // Only looks something up, and the user has nothing to fill in or to check.
      const { action, missing, from_result } = proposal;
      if (action.read_only && missing.length + from_result.length === 0) await run(found, false);
    } catch (error) {
      if (mine === turn.current) fail(error);
    } finally {
      setFinding(false);
      history.refresh();
    }
  }

  /** Let the assistant open a website from now on, and run the action again. */
  async function allow(host: string, open: Open) {
    setRunning(true);
    try {
      const settings = await assistantGet();
      const allowed_hosts = [...settings.allowed_hosts, host];
      await assistantSet({ ...settings, allowed_hosts });
    } catch (error) {
      setRunning(false);
      fail(error);
      return;
    }
    await run(open, true);
  }

  function cancel() {
    turn.current++;
    clear();
    requestInput.current?.focus();
  }

  function reply(entry: HistoryEntry) {
    setReplyTo(entry);
    requestInput.current?.focus();
  }

  /** Put what was said into the box, for the user to check: a misheard word can change what
   * is done. */
  function heard(text: string) {
    if (!text) {
      setMessage({ text: "I heard nothing." });
      return;
    }
    setMessage((message) => (message.isError ? NOTHING : message));
    setRequest((request) => [request.trim(), text].filter(Boolean).join(" "));
    requestInput.current?.focus();
  }

  /** Open an entry that has an action and is not done, to run it after all. */
  async function reopen({ id, plugin, action: name, input }: HistoryEntry) {
    const mine = ++turn.current;
    clear();
    try {
      const action = await actionGet(plugin ?? "", name ?? "");
      if (mine !== turn.current) return;
      if (!action) throw new Error(`The action ${plugin}/${name} is no longer there.`);
      const given = input ?? {};
      const missing = (action.input_schema.required ?? []).filter((name) => !(name in given));
      // It was checked before, but not always confirmed: so it waits for that.
      setOpen(opened(id, { action, input: given, missing, from_result: [] }));
      top.current?.scrollIntoView?.();
    } catch (error) {
      if (mine === turn.current) fail(error);
    }
  }

  async function remove({ id }: HistoryEntry) {
    try {
      await historyDelete(id);
      if (replyTo?.id === id) setReplyTo(undefined);
      if (open?.entry === id) cancel();
    } catch (error) {
      fail(error);
    } finally {
      history.refresh();
    }
  }

  const errors = [models.llm, models.transcription].map(modelError).filter((e) => e !== null);
  const waits = [models.llm, models.transcription].some((s) => s?.state === "not_downloaded");
  return (
    <>
      <h1 className="brand">
        <img src={logo} alt="" />
        Action X
      </h1>
      <form className="ask" onSubmit={find}>
        {replyTo && (
          <p className="reply">
            <span>Reply to “{replyTo.request}”</span>
            <button
              type="button"
              className="plain"
              aria-label="Do not reply"
              title="Do not reply"
              onClick={() => setReplyTo(undefined)}
            >
              <Icon name="close" />
            </button>
          </p>
        )}
        <input
          ref={requestInput}
          aria-label="What to do"
          placeholder="What should I do?"
          autoComplete="off"
          required
          value={request}
          onChange={(event) => setRequest(event.target.value)}
        />
        <div className="buttons">
          <TranscribeButton status={models.transcription} onText={heard} onError={fail} />
          <ModelButton
            model="llm"
            status={models.llm}
            label="Do it"
            icon="play"
            main
            disabled={finding || running}
            onError={fail}
          />
        </div>
      </form>
      {waits && (
        <p className="note">
          These models run on this device, so they are downloaded once. Wi-Fi is best. The download
          goes on while you use other apps.
        </p>
      )}
      {[...new Set(errors)].map((error) => (
        <p key={error} className="error">
          <Prose text={error} />
        </p>
      ))}
      <div ref={top}>
        <p role="status" className={message.isError ? "error" : undefined}>
          {message.isProcessing ? <Processing /> : <Prose text={message.text} />}
        </p>
        {message.refused && open && (
          <div>
            <p className="note">
              You can allow it for all later requests too. The list is in the settings.
            </p>
            <button
              className="main"
              disabled={running}
              onClick={() => message.refused && allow(message.refused, open)}
            >
              Allow {message.refused} and run
            </button>
          </div>
        )}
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
      </div>
      <HistoryList
        history={history}
        latest={latest}
        onReply={reply}
        onOpen={reopen}
        onDelete={remove}
      />
    </>
  );
}
