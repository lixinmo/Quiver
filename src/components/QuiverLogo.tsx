interface QuiverLogoProps {
  className?: string;
}

export function QuiverLogo({ className = "h-8 w-8" }: QuiverLogoProps) {
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      viewBox="100 100 824 824"
      className={`shrink-0 select-none ${className}`}
      aria-label="Quiver"
    >
      <defs>
        <linearGradient id="qv-ui-bg" x1="0" y1="0" x2="1" y2="1">
          <stop offset="0" stopColor="#4F46E5" />
          <stop offset="1" stopColor="#1E1B4B" />
        </linearGradient>
        <linearGradient id="qv-ui-shine" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" stopColor="#FFFFFF" stopOpacity="0.18" />
          <stop offset="0.5" stopColor="#FFFFFF" stopOpacity="0" />
        </linearGradient>
        <linearGradient id="qv-ui-codex" x1="0" y1="0" x2="1" y2="1">
          <stop offset="0" stopColor="#C7D2FE" />
          <stop offset="1" stopColor="#818CF8" />
        </linearGradient>
        <linearGradient id="qv-ui-agy" x1="0" y1="1" x2="1" y2="0">
          <stop offset="0" stopColor="#4285F4" />
          <stop offset="0.5" stopColor="#34A853" />
          <stop offset="1" stopColor="#FBBC05" />
        </linearGradient>
        <clipPath id="qv-ui-body">
          <path d="M394 438 h236 a24 24 0 0 1 24 24 v268 a96 96 0 0 1 -96 96 h-92 a96 96 0 0 1 -96 -96 v-268 a24 24 0 0 1 24 -24 z" />
        </clipPath>
      </defs>
      <rect x="100" y="100" width="824" height="824" rx="185" fill="url(#qv-ui-bg)" />
      <rect x="100" y="100" width="824" height="824" rx="185" fill="url(#qv-ui-shine)" />
      <g transform="rotate(-18 512 560)">
        <g stroke="#E0E7FF" strokeWidth="18" strokeLinecap="round">
          <line x1="442" y1="510" x2="442" y2="296" />
          <line x1="512" y1="510" x2="512" y2="242" />
          <line x1="582" y1="510" x2="582" y2="296" />
        </g>
        <path d="M442 232 l27 40 v54 l-27 -20 l-27 20 v-54 z" fill="#E07A5F" />
        <path d="M512 178 l27 40 v54 l-27 -20 l-27 20 v-54 z" fill="url(#qv-ui-codex)" />
        <path d="M582 232 l27 40 v54 l-27 -20 l-27 20 v-54 z" fill="url(#qv-ui-agy)" />
        <path
          d="M394 438 h236 a24 24 0 0 1 24 24 v268 a96 96 0 0 1 -96 96 h-92 a96 96 0 0 1 -96 -96 v-268 a24 24 0 0 1 24 -24 z"
          fill="#FFFFFF"
        />
        <g clipPath="url(#qv-ui-body)">
          <rect x="370" y="476" width="284" height="28" fill="#C7D2FE" />
          <rect x="370" y="740" width="284" height="22" fill="#E0E7FF" />
        </g>
      </g>
    </svg>
  );
}
