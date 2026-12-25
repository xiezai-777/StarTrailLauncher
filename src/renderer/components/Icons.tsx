import React from 'react';

type IconProps = { size?: number; className?: string };
const wrap = (path: React.ReactNode) => ({ size = 18, className }: IconProps) => (
  <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor"
    strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" className={className} aria-hidden="true">
    {path}
  </svg>
);

export const IconHome = wrap(<><path d="M3 10.5 12 3l9 7.5" /><path d="M5 9.5V21h14V9.5" /><path d="M10 21v-6h4v6" /></>);
export const IconDownload = wrap(<><path d="M12 3v12" /><path d="m7 10 5 5 5-5" /><path d="M4 20h16" /></>);
export const IconLayers = wrap(<><path d="m12 3 9 5-9 5-9-5 9-5Z" /><path d="m3 13 9 5 9-5" /><path d="m3 17 9 5 9-5" /></>);
export const IconTerminal = wrap(<><rect x="3" y="4" width="18" height="16" rx="2" /><path d="m7 9 3 3-3 3" /><path d="M13 15h4" /></>);
export const IconSettings = wrap(<><circle cx="12" cy="12" r="3" /><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.9l.1.1-2 2-.1-.1a1.7 1.7 0 0 0-1.9-.3 1.7 1.7 0 0 0-1 1.5V21h-3v-.1a1.7 1.7 0 0 0-1-1.5 1.7 1.7 0 0 0-1.9.3l-.1.1-2-2 .1-.1a1.7 1.7 0 0 0 .3-1.9 1.7 1.7 0 0 0-1.5-1H3v-3h.1a1.7 1.7 0 0 0 1.5-1 1.7 1.7 0 0 0-.3-1.9l-.1-.1 2-2 .1.1a1.7 1.7 0 0 0 1.9.3H9a1.7 1.7 0 0 0 1-1.5V3h3v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.9-.3l.1-.1 2 2-.1.1a1.7 1.7 0 0 0-.3 1.9V9a1.7 1.7 0 0 0 1.5 1H21v3h-.1a1.7 1.7 0 0 0-1.5 1Z" /></>);
export const IconPlay = wrap(<path d="m7 4 13 8-13 8V4Z" fill="currentColor" stroke="none" />);
export const IconStop = wrap(<rect x="6" y="6" width="12" height="12" rx="2" fill="currentColor" stroke="none" />);
export const IconPlus = wrap(<><path d="M12 5v14" /><path d="M5 12h14" /></>);
export const IconEdit = wrap(<><path d="M4 20h4l10-10-4-4L4 16v4Z" /><path d="m14 6 4 4" /></>);
export const IconCopy = wrap(<><rect x="9" y="9" width="11" height="11" rx="2" /><path d="M5 15H4a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1h10a1 1 0 0 1 1 1v1" /></>);
export const IconTrash = wrap(<><path d="M4 7h16" /><path d="M9 7V4h6v3" /><path d="M6 7l1 13h10l1-13" /></>);
export const IconFolder = wrap(<path d="M3 7a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7Z" />);
export const IconSearch = wrap(<><circle cx="11" cy="11" r="7" /><path d="m16 16 5 5" /></>);
export const IconSun = wrap(<><circle cx="12" cy="12" r="4" /><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4" /></>);
export const IconMoon = wrap(<path d="M20 14.5A8 8 0 0 1 9.5 4a8 8 0 1 0 10.5 10.5Z" />);
export const IconClose = wrap(<><path d="M6 6 18 18" /><path d="M18 6 6 18" /></>);
export const IconRefresh = wrap(<><path d="M20 11a8 8 0 1 0-2 6" /><path d="M20 5v6h-6" /></>);
export const IconCheck = wrap(<path d="m4 12 5 5L20 6" />);
export const IconAlert = wrap(<><circle cx="12" cy="12" r="9" /><path d="M12 8v5" /><path d="M12 16h.01" /></>);
export const IconKey = wrap(<><circle cx="8" cy="12" r="4" /><path d="m11 12 10 0" /><path d="M17 12v3" /><path d="M20 12v2" /></>);
export const IconUser = wrap(<><circle cx="12" cy="8" r="4" /><path d="M4 21c1.5-4 4.5-6 8-6s6.5 2 8 6" /></>);
export const IconPackage = wrap(<><path d="m12 3 9 5v8l-9 5-9-5V8l9-5Z" /><path d="m3 8 9 5 9-5" /><path d="M12 13v8" /></>);
export const IconArchive = wrap(<><rect x="3" y="4" width="18" height="5" rx="1" /><path d="M5 9v10a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V9" /><path d="M10 13h4" /></>);

export const BrandMark = ({ size = 36 }: { size?: number }) => (
  <svg width={size} height={size} viewBox="0 0 48 48" fill="none" aria-hidden="true">
    <defs>
      <linearGradient id="st-grad" x1="6" y1="6" x2="42" y2="42" gradientUnits="userSpaceOnUse">
        <stop stopColor="#5ec8c8" />
        <stop offset="1" stopColor="#e5a34e" />
      </linearGradient>
    </defs>
    <circle cx="24" cy="24" r="20" stroke="url(#st-grad)" strokeWidth="1.6" opacity=".45" />
    <ellipse cx="24" cy="24" rx="20" ry="8.5" transform="rotate(-32 24 24)" stroke="url(#st-grad)" strokeWidth="2" />
    <circle cx="24" cy="24" r="5.5" fill="url(#st-grad)" />
    <circle cx="38.7" cy="13.8" r="2.6" fill="#e5a34e" />
    <circle cx="9" cy="34" r="1.6" fill="#5ec8c8" />
  </svg>
);
