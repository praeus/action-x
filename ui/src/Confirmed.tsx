import { useState } from "react";

interface Props {
  label: string;
  question: string;
  onConfirm: () => void;
}

/** A button that asks before it does something that cannot be undone. */
export function Confirmed({ label, question, onConfirm }: Props) {
  const [asking, setAsking] = useState(false);
  if (!asking) return <button onClick={() => setAsking(true)}>{label}</button>;
  return (
    <div role="group" aria-label={question}>
      <p>{question}</p>
      <div className="buttons">
        <button
          className="danger"
          onClick={() => {
            setAsking(false);
            onConfirm();
          }}
        >
          {label}
        </button>
        <button autoFocus onClick={() => setAsking(false)}>
          Cancel
        </button>
      </div>
    </div>
  );
}
