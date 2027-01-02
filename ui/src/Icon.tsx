/** Drawn in a square of 24, with lines only. */
const PATHS = {
  microphone: "M12 3a3 3 0 0 0-3 3v5a3 3 0 0 0 6 0V6a3 3 0 0 0-3-3ZM5 11a7 7 0 0 0 14 0M12 18v3",
  stop: "M7 7h10v10H7Z",
  play: "M7 4.5v15l12-7.5Z",
  download: "M12 4v11M7 10.5l5 5 5-5M5 20h14",
  retry: "M20 11a8 8 0 1 0-2.3 6.7M20 4v7h-7",
  settings:
    "M10.4 5.0L10.6 2.5L13.4 2.5L13.6 5.0A7.2 7.2 0 0 1 15.9 5.9L17.7 4.3L19.7 6.3L18.1 8.1A7.2 7.2 0 0 1 19.0 10.4L21.5 10.6L21.5 13.4L19.0 13.6A7.2 7.2 0 0 1 18.1 15.9L19.7 17.7L17.7 19.7L15.9 18.1A7.2 7.2 0 0 1 13.6 19.0L13.4 21.5L10.6 21.5L10.4 19.0A7.2 7.2 0 0 1 8.1 18.1L6.3 19.7L4.3 17.7L5.9 15.9A7.2 7.2 0 0 1 5.0 13.6L2.5 13.4L2.5 10.6L5.0 10.4A7.2 7.2 0 0 1 5.9 8.1L4.3 6.3L6.3 4.3L8.1 5.9A7.2 7.2 0 0 1 10.4 5.0ZM12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6Z",
  back: "M19 12H5M11 6l-6 6 6 6",
  reply: "M10 8V4l-7 7 7 7v-4c5 0 8 1.500 11 6-.5-7-4-12-11-12Z",
  delete: "M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13M10 11v5M14 11v5",
  close: "M6 6l12 12M18 6 6 18",
  menu: "M4 7h16M4 12h16M4 17h16",
  actions: "M13 3 5 14h6l-1 7 8-11h-6Z",
  document: "M6 3h8l4 4v14H6ZM14 3v4h4M9 12h6M9 16h6",
  add: "M6 3h8l4 4v14H6ZM14 3v4h4M12 11v6M9 14h6",
  upload: "M12 15V4M7 8.500l5-5 5 5M5 20h14",
  bold: "M7 5h6a3.500 3.500 0 0 1 0 7H7ZM7 12h7a3.500 3.500 0 0 1 0 7H7Z",
  italic: "M10 5h8M6 19h8M14 5l-4 14",
  strike: "M4 12h16M16.500 7.500C16 5.500 14 5 12 5c-2.500 0-4.500 1-4.500 3.500M7.500 16c.5 2 2.500 3 4.500 3 2.500 0 4.500-1 4.500-3.500",
  bullets: "M9 6h11M9 12h11M9 18h11M4.500 6h.01M4.500 12h.01M4.500 18h.01",
  numbers: "M10 6h10M10 12h10M10 18h10M4 5l1.500-1v5M4 15h2.500L4 19h2.500",
  tasks: "M12 7h8M12 17h8M3.500 7l1.500 1.500 3-3.500M3.500 17l1.500 1.500 3-3.500",
  quote: "M5 5v14M9 8h11M9 12h11M9 16h7",
  code: "M8 7l-5 5 5 5M16 7l5 5-5 5",
  link: "M10 14a4 4 0 0 0 6 .5l3-3a4 4 0 0 0-6-6l-1 1M14 10a4 4 0 0 0-6-.5l-3 3a4 4 0 0 0 6 6l1-1",
  undo: "M9 5 4 10l5 5M4 10h10a5 5 0 0 1 0 10h-3",
  redo: "M15 5l5 5-5 5M20 10H10a5 5 0 0 0 0 10h3",
};

export type IconName = keyof typeof PATHS;

export function Icon({ name }: { name: IconName }) {
  return (
    <svg className="icon" viewBox="0 0 24 24" aria-hidden="true">
      <path d={PATHS[name]} />
    </svg>
  );
}
