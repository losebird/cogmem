import type { ReactElement } from "react";

export type IconName =
  | "home"
  | "search"
  | "memory"
  | "threads"
  | "distill"
  | "materials"
  | "graph"
  | "wiki"
  | "chat"
  | "skills"
  | "context"
  | "identity"
  | "workspace"
  | "digest"
  | "advice"
  | "impasse"
  | "sun"
  | "moon"
  | "settings"
  | "rail"
  | "globe"
  | "rebuild"
  | "mute"
  | "box"
  | "bell"
  | "lock"
  | "send"
  /* P9 追加 */
  | "shield"
  | "gauge";

const PATHS: Record<IconName, ReactElement> = {
  home: (
    <>
      <path d="M3 10.5 12 3l9 7.5" />
      <path d="M5 9.5V21h14V9.5" />
    </>
  ),
  search: (
    <>
      <circle cx="11" cy="11" r="7" />
      <path d="m20 20-3.5-3.5" />
    </>
  ),
  memory: (
    <>
      <path d="m12 3 9 5-9 5-9-5 9-5" />
      <path d="m3 13.5 9 5 9-5" />
    </>
  ),
  threads: (
    <path d="M21 15a2 2 0 0 1-2 2H8l-5 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z" />
  ),
  distill: (
    <>
      <path d="M3 4.5h18L14 12v7l-4 2.5V12z" />
    </>
  ),
  materials: (
    <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
  ),
  graph: (
    <>
      <circle cx="5" cy="6" r="2.5" />
      <circle cx="19" cy="6" r="2.5" />
      <circle cx="12" cy="18" r="2.5" />
      <path d="m6.2 7.8 4.6 8.4M17.8 7.8l-4.6 8.4M7.5 6h9" />
    </>
  ),
  wiki: (
    <>
      <path d="M12 6c-1.5-1.6-4-2-8-2v14c4 0 6.5.4 8 2 1.5-1.6 4-2 8-2V4c-4 0-6.5.4-8 2z" />
      <path d="M12 6v14" />
    </>
  ),
  chat: <path d="M12 3l1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9z" />,
  skills: <path d="m12 3 2.2 4.6 5 .7-3.6 3.6.9 5-4.5-2.4-4.5 2.4.9-5-3.6-3.6 5-.7z" />,
  context: (
    <>
      <rect x="4" y="4" width="7" height="7" rx="1.5" />
      <rect x="13" y="4" width="7" height="7" rx="1.5" />
      <rect x="4" y="13" width="7" height="7" rx="1.5" />
      <rect x="13" y="13" width="7" height="7" rx="1.5" />
    </>
  ),
  identity: (
    <>
      <circle cx="12" cy="8" r="3.5" />
      <path d="M5 20a7 7 0 0 1 14 0" />
    </>
  ),
  workspace: (
    <>
      <rect x="3.5" y="4" width="17" height="16" rx="2" />
      <path d="M3.5 10h17M10 10v10" />
    </>
  ),
  digest: (
    <>
      <path d="M5 5h14l2 8v6H3v-6z" />
      <path d="M3 13h5l2 3h4l2-3h5" />
    </>
  ),
  advice: (
    <>
      <path d="M12 3a6 6 0 0 1 4 10.4c-.6.6-1 1.6-1 2.6h-6c0-1-.4-2-1-2.6A6 6 0 0 1 12 3z" />
      <path d="M9.5 19h5M10.5 21.5h3" />
    </>
  ),
  impasse: (
    <>
      <path d="M12 4 2.5 20h19z" />
      <path d="M12 10.5v4" />
      <path d="M12 17.5v.1" />
    </>
  ),
  sun: (
    <>
      <circle cx="12" cy="12" r="4" />
      <path d="M12 2.5v2M12 19.5v2M2.5 12h2M19.5 12h2M5 5l1.4 1.4M17.6 17.6 19 19M19 5l-1.4 1.4M6.4 17.6 5 19" />
    </>
  ),
  moon: <path d="M20 14.5A8.5 8.5 0 1 1 9.5 4a7 7 0 0 0 10.5 10.5z" />,
  settings: (
    <>
      <path d="M4 8h9M19 8h1M4 16h1M11 16h9" />
      <circle cx="16" cy="8" r="2.2" />
      <circle cx="8" cy="16" r="2.2" />
    </>
  ),
  rail: (
    <>
      <rect x="3.5" y="4" width="17" height="16" rx="2" />
      <path d="M9.5 4v16" />
    </>
  ),
  globe: (
    <>
      <circle cx="12" cy="12" r="8.5" />
      <path d="M3.5 12h17" />
      <path d="M12 3.5c2.4 2.3 3.7 5.2 3.7 8.5s-1.3 6.2-3.7 8.5c-2.4-2.3-3.7-5.2-3.7-8.5s1.3-6.2 3.7-8.5z" />
    </>
  ),
  rebuild: (
    <>
      <path d="M20 11a8 8 0 1 0-2.3 6.3" />
      <path d="M20 5v6h-6" />
    </>
  ),
  mute: (
    <>
      <path d="M11 5 6.5 9H3v6h3.5L11 19z" />
      <path d="m16 9.5 5 5M21 9.5l-5 5" />
    </>
  ),
  box: (
    <>
      <path d="M3.5 8 12 3.5 20.5 8v8L12 20.5 3.5 16z" />
      <path d="M3.5 8 12 12.5 20.5 8M12 12.5v8" />
    </>
  ),
  bell: (
    <>
      <path d="M12 4a6 6 0 0 1 6 6v3.5l1.8 3H4.2l1.8-3V10a6 6 0 0 1 6-6z" />
      <path d="M10 16.5a2 2 0 0 0 4 0" />
    </>
  ),
  lock: (
    <>
      <rect x="5" y="10.5" width="14" height="9.5" rx="2" />
      <path d="M8 10.5V8a4 4 0 0 1 8 0v2.5" />
    </>
  ),
  send: (
    <>
      <path d="M12 19V5" />
      <path d="m6 11 6-6 6 6" />
    </>
  ),
  // P9 追加
  shield: (
    <>
      <path d="M12 3l7 3v5c0 4.5-3 8.5-7 10-4-1.5-7-5.5-7-10V6z" />
      <path d="m9 11.5 2 2 4-4.5" />
    </>
  ),
  gauge: (
    <>
      <path d="M4 14a8 8 0 1 1 16 0" />
      <path d="M12 14l3.5-3.5" />
      <path d="M3 18h18" />
    </>
  ),
};

export function Icon({
  name,
  size = 18,
}: {
  name: IconName;
  size?: number;
}): ReactElement {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.7}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {PATHS[name]}
    </svg>
  );
}