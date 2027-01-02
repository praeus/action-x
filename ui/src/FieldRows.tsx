import { useRef, type ReactNode } from "react";

import type { Field, Texts } from "./fields";
import { Prose } from "./Prose";

interface RowsProps {
  fields: Field[];
  texts: Texts;
  /** What follows the name of a field. */
  mark: (field: Field) => ReactNode;
  onChange: (name: string, text: string) => void;
}

/** The parameters of an action, for the user to fill in. */
export function FieldRows({ fields, texts, mark, onChange }: RowsProps) {
  const row = (field: Field) => (
    <label key={field.name} className={field.missing ? "field missing" : "field"}>
      <span className="name">
        {field.name}
        {mark(field)}
      </span>
      <Entry field={field} text={texts[field.name] ?? ""} onChange={onChange} />
      <span className="note">
        <Prose text={field.note} />
      </span>
    </label>
  );
  const folded = fields.filter((field) => !field.shown);
  return (
    <>
      {fields.filter((field) => field.shown).map(row)}
      {folded.length > 0 && (
        <details className="field">
          <summary>More settings</summary>
          {folded.map(row)}
        </details>
      )}
    </>
  );
}

interface EntryProps {
  /** For a label elsewhere. */
  id?: string;
  field: Field;
  text: string;
  onChange: (name: string, text: string) => void;
}

export function Entry({ id, field: { name, control, required }, text, onChange }: EntryProps) {
  // The size that suits the proposed text. Typing does not change it.
  const rows = useRef(control.kind === "json" ? 3 : text.length > 60 ? 4 : 1);
  const common = {
    id,
    value: text,
    required,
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
