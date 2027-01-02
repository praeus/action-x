import { lazy, Suspense, useId, useState } from "react";

import { errorMessage } from "./api";
import {
  canRemove,
  isOpen,
  KINDS,
  withField,
  withoutField,
  withText,
  type Draft,
  type DraftField,
  type Kind,
} from "./documents";
import { Entry } from "./FieldRows";
import { Icon } from "./Icon";
import { Prose } from "./Prose";

// They are large, and most of the app does without them.
const JsonEditor = lazy(() => import("./JsonEditor"));
const MarkdownEditor = lazy(() => import("./MarkdownEditor"));

interface Props {
  draft: Draft;
  onChange: (draft: Draft) => void;
}

/** The contents of a document, for the user to edit. */
export function DocumentFields({ draft, onChange }: Props) {
  return (
    <>
      {draft.fields.map((field) => (
        <Row
          key={field.name}
          field={field}
          whole={draft.whole}
          onChange={(text) => onChange(withText(draft, field.name, text))}
          onRemove={
            canRemove(draft, field) ? () => onChange(withoutField(draft, field.name)) : undefined
          }
        />
      ))}
      {!draft.whole && draft.fields.length === 0 && <p>It has no fields yet.</p>}
      {isOpen(draft) && <AddField draft={draft} onChange={onChange} />}
    </>
  );
}

interface RowProps {
  field: DraftField;
  whole: boolean;
  onChange: (text: string) => void;
  onRemove?: () => void;
}

function Row({ field, whole, onChange, onRemove }: RowProps) {
  const id = useId();
  const { name, control, note, text } = field;
  const label = whole ? "Contents" : name;
  const Editor =
    control.kind === "json"
      ? JsonEditor
      : control.kind === "text" && control.markdown
        ? MarkdownEditor
        : undefined;
  return (
    <div className={whole ? "field whole" : "field"}>
      <div className="head">
        {Editor ? (
          <span className="name">{label}</span>
        ) : (
          <label className="name" htmlFor={id}>
            {label}
          </label>
        )}
        {onRemove && (
          <button
            type="button"
            className="plain"
            aria-label={`Remove ${name}`}
            title="Remove this field"
            onClick={onRemove}
          >
            <Icon name="delete" />
          </button>
        )}
      </div>
      {Editor ? (
        <Suspense fallback={<div className="json loading" />}>
          <Editor key={field.id} label={label} text={text} onChange={onChange} />
        </Suspense>
      ) : (
        <Entry id={id} field={field} text={text} onChange={(_, text) => onChange(text)} />
      )}
      {note && (
        <span className="note">
          <Prose text={note} />
        </span>
      )}
    </div>
  );
}

function AddField({ draft, onChange }: Props) {
  const [name, setName] = useState("");
  const [kind, setKind] = useState<Kind>("text");
  const [error, setError] = useState<string>();

  function add() {
    try {
      onChange(withField(draft, name.trim(), kind));
      setName("");
      setError(undefined);
    } catch (error) {
      setError(errorMessage(error));
    }
  }

  // Not a form, since it is inside that of the document.
  return (
    <fieldset className="add">
      <legend>Add a field</legend>
      <input
        aria-label="Name of the new field"
        placeholder="Name"
        autoCapitalize="off"
        autoComplete="off"
        value={name}
        onChange={(event) => setName(event.target.value)}
        onKeyDown={(event) => {
          if (event.key !== "Enter") return;
          event.preventDefault();
          if (name.trim()) add();
        }}
      />
      <select
        aria-label="Kind of the new field"
        value={kind}
        onChange={(event) => setKind(event.target.value as Kind)}
      >
        {Object.entries(KINDS).map(([kind, { label }]) => (
          <option key={kind} value={kind}>
            {label}
          </option>
        ))}
      </select>
      <button type="button" disabled={!name.trim()} onClick={add}>
        Add
      </button>
      {error && (
        <p className="error" role="alert">
          <Prose text={error} />
        </p>
      )}
    </fieldset>
  );
}
