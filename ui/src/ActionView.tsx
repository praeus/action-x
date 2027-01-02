import { useState, type FormEvent } from "react";

import { errorMessage, pluginExec, type Action } from "./api";
import { FieldRows } from "./FieldRows";
import { fieldsOf, inputOf, textsOf } from "./fields";
import { Prose } from "./Prose";

/** How the last run ended. */
type Outcome = { result: unknown } | { error: string };

const json = (value: unknown) => JSON.stringify(value, null, 2);

/** What an action does, and a form to run it by hand. */
export function ActionView({ action }: { action: Action }) {
  const { namespace, name, description, phrases, read_only, input_schema, output_schema } = action;
  const [fields] = useState(() => fieldsOf({ action, input: {}, missing: [] }));
  const [texts, setTexts] = useState(() => textsOf(fields, {}));
  const [running, setRunning] = useState(false);
  const [outcome, setOutcome] = useState<Outcome>();

  async function run(event: FormEvent) {
    event.preventDefault();
    if (running) return;
    setRunning(true);
    setOutcome(undefined);
    try {
      setOutcome({ result: await pluginExec(namespace, name, inputOf(fields, texts)) });
    } catch (error) {
      setOutcome({ error: errorMessage(error) });
    } finally {
      setRunning(false);
    }
  }

  const error = outcome && "error" in outcome ? outcome.error : undefined;
  const status = running ? "Running…" : (error ?? (outcome ? "Done." : ""));
  return (
    <>
      <p>
        <Prose text={description} />
      </p>
      <p className="note">
        {read_only ? "It only looks things up." : "It can change, send or delete things."}
      </p>
      <form className="panel" onSubmit={run}>
        <h2>Run it</h2>
        <p className="note">
          It acts for the plugin <code>{namespace}</code>, without the limits of the assistant, and
          is not added to the history.
        </p>
        <FieldRows
          fields={fields}
          texts={texts}
          mark={(field) => field.required && " (required)"}
          onChange={(name, text) => setTexts((texts) => ({ ...texts, [name]: text }))}
        />
        <div className="buttons">
          <button className="main" disabled={running}>
            Run
          </button>
        </div>
      </form>
      <p role="status" className={error ? "error" : undefined}>
        <Prose text={status} />
      </p>
      {outcome && "result" in outcome && output_schema !== null && (
        <pre aria-label="Result">
          {typeof outcome.result === "string" ? outcome.result : json(outcome.result)}
        </pre>
      )}
      {phrases.length > 0 && (
        <section>
          <h2>Ways to ask for it</h2>
          <ul>
            {phrases.map((phrase) => (
              <li key={phrase}>{phrase}</li>
            ))}
          </ul>
        </section>
      )}
      <details>
        <summary>Technical details</summary>
        <p>Parameters, as a JSON Schema:</p>
        <pre>{json(input_schema)}</pre>
        {output_schema !== null && (
          <>
            <p>Result:</p>
            <pre>{json(output_schema)}</pre>
          </>
        )}
      </details>
    </>
  );
}
