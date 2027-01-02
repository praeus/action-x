import { afterEach } from "bun:test";
import { GlobalRegistrator } from "@happy-dom/global-registrator";

GlobalRegistrator.register();
// What tells the page that it runs in the app.
Object.assign(globalThis, { isTauri: true, IS_REACT_ACT_ENVIRONMENT: true });

// Needs the document that was registered above.
const { cleanup } = await import("@testing-library/react");
afterEach(cleanup);
