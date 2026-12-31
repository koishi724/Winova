/** The settings window's own glyphs: the Winova mark and Windows-style captions. */

export function LogoMark() {
  return (
    <svg
      className="brand-mark"
      width="18"
      height="17"
      viewBox="38 48 182 170"
      aria-hidden="true"
    >
      <g transform="rotate(-8 128 107)">
        <path
          d="M94 56H160L180 76V140Q180 158 162 158H94Q76 158 76 140V74Q76 56 94 56Z"
          fill="currentColor"
        />
      </g>
      <rect x="44" y="182" width="168" height="28" rx="14" fill="var(--accent)" />
    </svg>
  );
}

export function MinimizeIcon() {
  return (
    <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
      <path d="M2 5h6" stroke="currentColor" strokeWidth="1" />
    </svg>
  );
}

export function MaximizeIcon() {
  return (
    <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
      <rect
        x="2.2"
        y="2.2"
        width="5.6"
        height="5.6"
        rx=".6"
        fill="none"
        stroke="currentColor"
        strokeWidth="1"
      />
    </svg>
  );
}

export function CloseIcon() {
  return (
    <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
      <path d="M2.3 2.3l5.4 5.4M7.7 2.3L2.3 7.7" stroke="currentColor" strokeWidth="1" />
    </svg>
  );
}
