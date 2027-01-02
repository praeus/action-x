import { useEffect, useRef, useState } from "react";

import { ActionsPage } from "./ActionsPage";
import { DocumentsPage } from "./DocumentsPage";
import type { Edited } from "./DocumentView";
import { Icon } from "./Icon";
import { MainPage } from "./MainPage";
import { Menu } from "./Menu";
import { NewDocument, type Unstored } from "./NewDocument";
import { SettingsPage } from "./SettingsPage";
import { useModels } from "./useModels";

const SETTINGS = "#settings";
const ACTIONS = "#actions";
const DOCS = "#docs";
const NEW_DOC = "#new-doc";
const UPLOAD_DOC = "#upload-doc";

/** What is open over the main page. Each has its own address, so that the back button of a
 * phone closes it. */
function useAddress(): string {
  const [address, setAddress] = useState(() => location.hash);
  useEffect(() => {
    const update = () => setAddress(location.hash);
    window.addEventListener("hashchange", update);
    return () => window.removeEventListener("hashchange", update);
  }, []);
  return address;
}

const go = (address: string) => (location.hash = address);
const back = () => history.back();

/** What an address says is open of a list: an item, nothing (""), or undefined if it is not
 * the address of the list. */
function within(list: string, address: string): string | undefined {
  if (address === list) return "";
  return address.startsWith(`${list}/`) ? address.slice(list.length + 1) : undefined;
}

export function App() {
  const models = useModels();
  const address = useAddress();
  const action = within(ACTIONS, address);
  const document = within(DOCS, address);
  const settingsOpen = address === SETTINGS;
  const newDoc = address === NEW_DOC || address === UPLOAD_DOC;
  const mainOpen = !settingsOpen && !newDoc && action === undefined && document === undefined;
  // What was typed for documents and not saved, so that leaving a page does not lose it.
  const unsaved = useRef(new Map<string, Edited>());
  const unstored = useRef(new Map<string, Unstored>());
  return (
    <>
      {/* Stays there, so that a form that is being filled in is kept. */}
      <main hidden={!mainOpen}>
        <MainPage models={models} visible={mainOpen} />
        <button
          className="plain corner"
          aria-label="Settings"
          title="Settings"
          onClick={() => go(SETTINGS)}
        >
          <Icon name="settings" />
        </button>
      </main>
      {settingsOpen && <SettingsPage models={models} onClose={back} />}
      {action !== undefined && (
        <ActionsPage
          open={action || undefined}
          onOpen={(action) => go(`${ACTIONS}/${action}`)}
          onBack={back}
        />
      )}
      {document !== undefined && (
        <DocumentsPage
          open={document || undefined}
          unsaved={unsaved.current}
          onOpen={(document) => go(`${DOCS}/${document}`)}
          onBack={back}
        />
      )}
      {newDoc && (
        <NewDocument
          key={address}
          upload={address === UPLOAD_DOC}
          unstored={unstored.current.get(address)}
          onUnstored={(entered) =>
            entered ? unstored.current.set(address, entered) : unstored.current.delete(address)
          }
          // Going back then leads to where the user was before the form.
          onCreated={({ namespace, name }) => location.replace(`${DOCS}/${namespace}/${name}`)}
          onBack={back}
        />
      )}
      {(mainOpen || action === "" || document === "") && (
        <Menu
          items={[
            { label: "Actions", icon: "actions", onChoose: () => go(ACTIONS) },
            { label: "Docs", icon: "document", onChoose: () => go(DOCS) },
            { label: "New Doc", icon: "add", onChoose: () => go(NEW_DOC) },
            { label: "Upload Doc", icon: "upload", onChoose: () => go(UPLOAD_DOC) },
          ]}
        />
      )}
    </>
  );
}
