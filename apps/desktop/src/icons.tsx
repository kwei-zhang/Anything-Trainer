// Stroke icons drawn on a 24×24 grid. Decorative: always paired with a text label.

const PATHS = {
  games:
    "M7 10h4M9 8v4M15 11h.01M18 13h.01M6.5 6h11a4 4 0 0 1 3.9 4.9l-1.2 5.1A3 3 0 0 1 15.4 17.6L14 16h-4l-1.4 1.6A3 3 0 0 1 3.8 16l-1.2-5.1A4 4 0 0 1 6.5 6z",
  trainer: "M4 6h9M17 6h3M4 12h3M11 12h9M4 18h11M19 18h1M15 4v4M9 10v4M17 16v4",
  provider:
    "M12 3l1.8 4.7 4.7 1.8-4.7 1.8L12 16l-1.8-4.7-4.7-1.8 4.7-1.8zM19 15l.8 2.2 2.2.8-2.2.8L19 21l-.8-2.2-2.2-.8 2.2-.8z",
  about: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18zM12 11v6M12 7.5h.01",
  folder: "M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z",
  allowed: "M12 3l7 3v5c0 4.5-3 8-7 10c-4-2-7-5.5-7-10V6zM9 12l2 2 4-4",
  offline:
    "M2 8.5a15 15 0 0 1 20 0M5 12a10 10 0 0 1 14 0M8.5 15.5a5 5 0 0 1 7 0M12 19h.01M3 3l18 18",
  blocked: "M8 3h8l5 5v8l-5 5H8l-5-5V8zM9 9l6 6M15 9l-6 6",
  cloud: "M7 18h10a4 4 0 0 0 .5-8a6 6 0 0 0-11.5 1.5A3.5 3.5 0 0 0 7 18z",
  computer: "M3 4h18v12H3zM8 20h8M12 16v4",
  sidebar: "M6 5h12a3 3 0 0 1 3 3v8a3 3 0 0 1-3 3H6a3 3 0 0 1-3-3V8a3 3 0 0 1 3-3zM9 5v14",
  bolt: "M14 2 5 14h6l-1 8 9-12h-6z",
  close: "M6 6l12 12M18 6L6 18",
  check: "M5 12.5l4.5 4.5L19 7",
  spark: "M12 3l1.9 5.6L19.5 10.5l-5.6 1.9L12 18l-1.9-5.6L4.5 10.5l5.6-1.9zM19 17v4M17 19h4",
  key: "M14.5 9.5a4 4 0 1 0-5.7 3.6L5 17v3h3l1-1v-2h2l1.6-1.6a4 4 0 0 0 1.9-5.9zM16 8h.01",
  trash: "M4 7h16M9 7V4.5h6V7M6.5 7l1 13h9l1-13",
} as const;

export type IconName = keyof typeof PATHS;

export function Icon({ name, size = 17, filled = false }: { name: IconName; size?: number; filled?: boolean }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill={filled ? "currentColor" : "none"}
      stroke={filled ? "none" : "currentColor"}
      strokeWidth={1.7}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      className="icon"
    >
      <path d={PATHS[name]} />
    </svg>
  );
}
