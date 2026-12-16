// The app's one icon family: Lucide's 24×24 stroke paths, drawn on a `Canvas`
// in a theme token. Never use text glyphs or emoji as icons.
import { Canvas, Path2D, token } from "nsh";

/** Lucide path data (24×24 viewBox, 2px round stroke), one string per subpath group. */
const PATHS = {
  menu: ["M4 6h16", "M4 12h16", "M4 18h16"],
  x: ["M18 6 6 18", "m6 6 12 12"],
  "chevron-left": ["m15 18-6-6 6-6"],
  "chevron-right": ["m9 18 6-6-6-6"],
  "chevrons-left": ["m11 17-5-5 5-5", "m18 17-5-5 5-5"],
  "chevrons-right": ["m6 17 5-5-5-5", "m13 17 5-5-5-5"],
  "map-pin": [
    "M20 10c0 4.993-5.539 10.193-7.399 11.799a1 1 0 0 1-1.202 0C9.539 20.193 4 14.993 4 10a8 8 0 0 1 16 0",
    "M15 10a3 3 0 1 1-6 0 3 3 0 0 1 6 0",
  ],
  "message-circle": ["M7.9 20A9 9 0 1 0 4 16.1L2 22Z"],
  map: [
    "M14.106 5.553a2 2 0 0 0 1.788 0l3.659-1.83A1 1 0 0 1 21 4.619v12.764a1 1 0 0 1-.553.894l-4.553 2.277a2 2 0 0 1-1.788 0l-4.212-2.106a2 2 0 0 0-1.788 0l-3.659 1.83A1 1 0 0 1 3 19.381V6.618a1 1 0 0 1 .553-.894l4.553-2.277a2 2 0 0 1 1.788 0z",
    "M15 5.764v15",
    "M9 3.236v15",
  ],
  "list-checks": ["m3 17 2 2 4-4", "m3 7 2 2 4-4", "M13 6h8", "M13 12h8", "M13 18h8"],
  user: ["M19 21v-2a4 4 0 0 0-4-4H9a4 4 0 0 0-4 4v2", "M16 7a4 4 0 1 1-8 0 4 4 0 0 1 8 0"],
  settings: [
    "M21 4h-7",
    "M10 4H3",
    "M21 12h-9",
    "M8 12H3",
    "M21 20h-5",
    "M12 20H3",
    "M14 2v4",
    "M8 10v4",
    "M16 18v4",
  ],
  history: ["M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8", "M3 3v5h5", "M12 7v5l4 2"],
  "book-open": [
    "M12 7v14",
    "M3 18a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1h5a4 4 0 0 1 4 4 4 4 0 0 1 4-4h5a1 1 0 0 1 1 1v13a1 1 0 0 1-1 1h-6a3 3 0 0 0-3 3 3 3 0 0 0-3-3z",
  ],
  "alarm-clock": [
    "M20 13a8 8 0 1 1-16 0 8 8 0 0 1 16 0",
    "M12 9v4l2 2",
    "M5 3 2 6",
    "m22 6-3-3",
    "M6.38 18.7 4 21",
    "M17.64 18.67 20 21",
  ],
  "calendar-check": [
    "M3 6a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z",
    "M8 2v4",
    "M16 2v4",
    "M3 10h18",
    "m9 16 2 2 4-4",
  ],
  shirt: [
    "M20.38 3.46 16 2a4 4 0 0 1-8 0L3.62 3.46a2 2 0 0 0-1.34 2.23l.58 3.47a1 1 0 0 0 .99.84H6v10c0 1.1.9 2 2 2h8a2 2 0 0 0 2-2V10h2.15a1 1 0 0 0 .99-.84l.58-3.47a2 2 0 0 0-1.34-2.23z",
  ],
  gift: [
    "M20 12v10H4V12",
    "M2 7h20v5H2z",
    "M12 22V7",
    "M12 7H7.5a2.5 2.5 0 0 1 0-5C11 2 12 7 12 7z",
    "M12 7h4.5a2.5 2.5 0 0 0 0-5C13 2 12 7 12 7z",
  ],
  sun: [
    "M16 12a4 4 0 1 1-8 0 4 4 0 0 1 8 0",
    "M12 2v2",
    "M12 20v2",
    "m4.93 4.93 1.41 1.41",
    "m17.66 17.66 1.41 1.41",
    "M2 12h2",
    "M20 12h2",
    "m6.34 17.66-1.41 1.41",
    "m19.07 4.93-1.41 1.41",
  ],
  sunrise: [
    "M12 2v8",
    "m4.93 10.93 1.41 1.41",
    "M2 18h2",
    "M20 18h2",
    "m19.07 10.93-1.41 1.41",
    "M22 22H2",
    "m8 6 4-4 4 4",
    "M16 18a4 4 0 0 0-8 0",
  ],
  sunset: [
    "M12 10V2",
    "m4.93 10.93 1.41 1.41",
    "M2 18h2",
    "M20 18h2",
    "m19.07 10.93-1.41 1.41",
    "M22 22H2",
    "m16 6-4 4-4-4",
    "M16 18a4 4 0 0 0-8 0",
  ],
  moon: ["M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z"],
  zap: [
    "M4 14a1 1 0 0 1-.78-1.63l9.9-10.2a.5.5 0 0 1 .86.46l-1.92 6.02A1 1 0 0 0 13 10h7a1 1 0 0 1 .78 1.63l-9.9 10.2a.5.5 0 0 1-.86-.46l1.92-6.02A1 1 0 0 0 11 14z",
  ],
  coins: [
    "M13.744 17.736a6 6 0 1 1-7.48-7.48",
    "M15 6h1v4",
    "m6.134 14.768.866-.5 2 3.464",
    "M22 9a6 6 0 1 1-12 0 6 6 0 0 1 12 0",
  ],
  ellipsis: [
    "M13 12a1 1 0 1 1-2 0 1 1 0 0 1 2 0",
    "M20 12a1 1 0 1 1-2 0 1 1 0 0 1 2 0",
    "M6 12a1 1 0 1 1-2 0 1 1 0 0 1 2 0",
  ],
  sparkles: [
    "M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z",
  ],
} as const satisfies Record<string, readonly string[]>;

/** Every icon the app can draw. */
export type IconName = keyof typeof PATHS;

/** Color tokens an icon may take (theme roles, never raw colors). */
export type IconColor =
  | "foreground"
  | "muted-foreground"
  | "primary"
  | "primary-foreground"
  | "secondary"
  | "accent"
  | "destructive"
  | "gold"
  | "ember"
  | "leaf"
  | "sidebar-foreground"
  | "sidebar-primary";

/**
 * SVG document of `name` for `nsh/mobile`'s `TabBar`, which tints it itself
 * (only its alpha counts, so the stroke color is a placeholder).
 */
export function iconSvg(name: IconName): string {
  const paths = PATHS[name].map((d) => `<path d="${d}"/>`).join("");
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">${paths}</svg>`;
}

/** A decorative Lucide icon, `size` points square, drawn in the theme token `color`. */
export function Icon(props: { name: IconName; size?: number; color?: IconColor; strokeWidth?: number }) {
  const size = () => props.size ?? 20;
  return (
    <Canvas
      style={{ width: size(), height: size() }}
      accessibilityElementsHidden
      importantForAccessibility="no-hide-descendants"
      draw={(cx, area) => {
        cx.scale(area.width / 24, area.height / 24);
        cx.lineWidth = props.strokeWidth ?? 2;
        cx.lineCap = "round";
        cx.lineJoin = "round";
        cx.strokeStyle = token(props.color ?? "foreground");
        for (const d of PATHS[props.name]) cx.stroke(new Path2D(d));
      }}
    />
  );
}
