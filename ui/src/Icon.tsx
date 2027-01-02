/** Drawn in a square of 24, with lines only. */
const PATHS = {
  microphone: "M12 3a3 3 0 0 0-3 3v5a3 3 0 0 0 6 0V6a3 3 0 0 0-3-3ZM5 11a7 7 0 0 0 14 0M12 18v3",
  stop: "M7 7h10v10H7Z",
  play: "M7 4.5v15l12-7.5Z",
  download: "M12 4v11M7 10.5l5 5 5-5M5 20h14",
  retry: "M20 11a8 8 0 1 0-2.3 6.7M20 4v7h-7",
  settings:
    "M4 7h9M19 7h1M4 17h1M11 17h9M16 4.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5ZM8 14.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5Z",
  back: "M19 12H5M11 6l-6 6 6 6",
  reply: "M10 8V4l-7 7 7 7v-4c5 0 8 1.500 11 6-.5-7-4-12-11-12Z",
  delete: "M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13M10 11v5M14 11v5",
  close: "M6 6l12 12M18 6 6 18",
  menu: "M4 7h16M4 12h16M4 17h16",
  actions: "M13 3 5 14h6l-1 7 8-11h-6Z",
};

export type IconName = keyof typeof PATHS;

export function Icon({ name }: { name: IconName }) {
  return (
    <svg className="icon" viewBox="0 0 24 24" aria-hidden="true">
      <path d={PATHS[name]} />
    </svg>
  );
}
