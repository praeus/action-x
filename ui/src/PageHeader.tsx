import type { ReactNode } from "react";

import { Icon } from "./Icon";

interface Props {
  children: ReactNode;
  onBack: () => void;
}

/** The title of a page that covers the main one, and the way back. */
export function PageHeader({ children, onBack }: Props) {
  return (
    <header>
      <button className="plain" aria-label="Back" title="Back" onClick={onBack}>
        <Icon name="back" />
      </button>
      <h1>{children}</h1>
    </header>
  );
}
