import { useEffect, useLayoutEffect, useRef, useState } from "react";

import { actionList, errorMessage, type Action } from "./api";
import { ActionView } from "./ActionView";
import { PageHeader } from "./PageHeader";
import { Prose } from "./Prose";

/** Whether an action has all words of a search somewhere in its texts. */
function matches({ namespace, name, description, phrases }: Action, search: string): boolean {
  const text = [`${namespace}/${name}`, description, ...phrases].join("\n").toLowerCase();
  return search
    .toLowerCase()
    .split(/\s+/)
    .every((word) => text.includes(word));
}

interface Props {
  /** The open action, as `plugin/name`. Without it, the list is shown. */
  open?: string;
  onOpen: (action: string) => void;
  onBack: () => void;
}

/** All actions that are there, and one of them to look at and run. */
export function ActionsPage({ open, onOpen, onBack }: Props) {
  const [actions, setActions] = useState<Action[]>();
  const [error, setError] = useState<string>();
  const [search, setSearch] = useState("");

  useEffect(() => {
    let current = true;
    actionList().then(
      (actions) => current && setActions(actions),
      (error) => current && setError(errorMessage(error)),
    );
    return () => {
      current = false;
    };
  }, []);

  // An action starts at its top, and the list is where it was left.
  const listScroll = useRef(0);
  useLayoutEffect(() => {
    window.scrollTo(0, open ? 0 : listScroll.current);
  }, [open]);

  if (open) {
    const action = actions?.find(({ namespace, name }) => `${namespace}/${name}` === open);
    return (
      <div className="page">
        <PageHeader onBack={onBack}>{open}</PageHeader>
        {error && <p className="error">{error}</p>}
        {action && <ActionView key={open} action={action} />}
        {actions && !action && <p className="error">This action is not there.</p>}
      </div>
    );
  }

  const found = actions?.filter((action) => matches(action, search)) ?? [];
  const plugins = [...new Set(found.map(({ namespace }) => namespace))];
  return (
    <div className="page">
      <PageHeader onBack={onBack}>Actions</PageHeader>
      {error && <p className="error">{error}</p>}
      <p>
        <input
          type="search"
          aria-label="Search the actions"
          placeholder="Search the actions"
          value={search}
          onChange={(event) => setSearch(event.target.value)}
        />
      </p>
      {actions && found.length === 0 && <p>Nothing found.</p>}
      {plugins.map((plugin) => (
        <section key={plugin} aria-label={plugin}>
          <h2>{plugin}</h2>
          <ul className="actions">
            {found
              .filter(({ namespace }) => namespace === plugin)
              .map(({ name, description }) => (
                <li key={name}>
                  <button
                    className="plain"
                    onClick={() => {
                      listScroll.current = window.scrollY;
                      onOpen(`${plugin}/${name}`);
                    }}
                  >
                    <span className="name">{name}</span>
                    <span className="note">
                      <Prose text={description} />
                    </span>
                  </button>
                </li>
              ))}
          </ul>
        </section>
      ))}
    </div>
  );
}
