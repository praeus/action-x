import { useEffect, useState } from "react";

import { ActionsPage } from "./ActionsPage";
import { Icon } from "./Icon";
import { MainPage } from "./MainPage";
import { Menu } from "./Menu";
import { SettingsPage } from "./SettingsPage";
import { useModels } from "./useModels";

const SETTINGS = "#settings";
const ACTIONS = "#actions";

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

export function App() {
  const models = useModels();
  const address = useAddress();
  const settingsOpen = address === SETTINGS;
  const actionsOpen = address === ACTIONS || address.startsWith(`${ACTIONS}/`);
  const action = actionsOpen ? address.slice(ACTIONS.length + 1) : "";
  const mainOpen = !settingsOpen && !actionsOpen;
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
      {actionsOpen && (
        <ActionsPage
          open={action || undefined}
          onOpen={(action) => go(`${ACTIONS}/${action}`)}
          onBack={back}
        />
      )}
      {(mainOpen || (actionsOpen && !action)) && (
        <Menu items={[{ label: "Actions", icon: "actions", onChoose: () => go(ACTIONS) }]} />
      )}
    </>
  );
}
