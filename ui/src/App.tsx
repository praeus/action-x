import { useEffect, useState } from "react";

import { Icon } from "./Icon";
import { MainPage } from "./MainPage";
import { SettingsPage } from "./SettingsPage";
import { useModels } from "./useModels";

const SETTINGS = "#settings";

/** Whether the settings are open. They have their own address, so that the back button of a
 * phone closes them. */
function useSettingsOpen(): boolean {
  const [open, setOpen] = useState(() => location.hash === SETTINGS);
  useEffect(() => {
    const update = () => setOpen(location.hash === SETTINGS);
    window.addEventListener("hashchange", update);
    return () => window.removeEventListener("hashchange", update);
  }, []);
  return open;
}

export function App() {
  const models = useModels();
  const settingsOpen = useSettingsOpen();
  return (
    <>
      {/* Stays there, so that a form that is being filled in is kept. */}
      <main hidden={settingsOpen}>
        <MainPage models={models} visible={!settingsOpen} />
        <button
          className="plain corner"
          aria-label="Settings"
          title="Settings"
          onClick={() => (location.hash = SETTINGS)}
        >
          <Icon name="settings" />
        </button>
      </main>
      {settingsOpen && <SettingsPage models={models} onClose={() => history.back()} />}
    </>
  );
}
