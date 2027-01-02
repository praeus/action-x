import { useEffect, useRef } from "react";

import type { Action } from "./api";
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

  const row = (field: Field) => (
    <label key={field.name} className={field.missing ? "field missing" : "field"}>
      <span className="name">
        {field.name}
        {field.missing && ": please fill in"}
      </span>
      <Entry field={field} text={texts[field.name] ?? ""} onChange={onChange} />
      <span className="note">
        <Prose text={field.note} />
      </span>
    </label>
  );
  const folded = fields.filter((field) => !field.shown);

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
      {fields.filter((field) => field.shown).map(row)}
      {folded.length > 0 && (
        <details className="field">
          <summary>More settings</summary>
          {folded.map(row)}
        </details>
      )}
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

interface EntryProps {
  field: Field;
  text: string;
  onChange: (name: string, text: string) => void;
}

function Entry({ field: { name, control }, text, onChange }: EntryProps) {
  // The size that suits the proposed text. Typing does not change it.
  const rows = useRef(control.kind === "json" ? 3 : text.length > 60 ? 4 : 1);
  const common = {
    value: text,
    onChange: (event: { target: { value: string } }) => onChange(name, event.target.value),
  };
  switch (control.kind) {
    case "choice":
      return (
        <select {...common}>
          <option value="" />
          {control.labels.map((label, n) => (
            <option key={n} value={n}>
              {label}
            </option>
          ))}
        </select>
      );
    case "number":
      return <input type="number" step={control.whole ? 1 : "any"} {...common} />;
    default:
      return <textarea rows={rows.current} {...common} />;
  }
}
