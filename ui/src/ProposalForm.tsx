import { useEffect, useRef } from "react";

import type { Action } from "./api";
import { FieldRows } from "./FieldRows";
import type { Field, Texts } from "./fields";
import { Prose } from "./Prose";

interface Props {
  action: Action;
  fields: Field[];
  texts: Texts;
  running: boolean;
  onChange: (name: string, text: string) => void;
  onRun: () => void;
  onCancel: () => void;
}

/** A proposed action, for the user to complete and confirm. */
export function ProposalForm({ action, fields, texts, running, onChange, onRun, onCancel }: Props) {
  const form = useRef<HTMLFormElement>(null);
  useEffect(() => {
    form.current?.querySelector<HTMLElement>(".missing :is(input, select, textarea)")?.focus();
  }, []);

  return (
    <form
      ref={form}
      className="panel"
      onSubmit={(event) => {
        event.preventDefault();
        onRun();
      }}
    >
      <h2>
        <Prose text={action.description} />
      </h2>
      <p>
        <code>{`${action.namespace}/${action.name}`}</code>
      </p>
      <FieldRows
        fields={fields}
        texts={texts}
        mark={(field) => field.missing && ": please fill in"}
        onChange={onChange}
      />
      <div className="buttons">
        <button className="main" disabled={running}>
          {action.read_only ? "Run" : "Confirm and run"}
        </button>
        <button type="button" onClick={onCancel}>
          Cancel
        </button>
      </div>
    </form>
  );
}
