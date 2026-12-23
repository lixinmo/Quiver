import claudeIcon from "../assets/brands/claude.png";
import codexIcon from "../assets/brands/codex.png";
import antigravityIcon from "../assets/brands/antigravity.png";
import type { Provider } from "../types";

interface BrandIconProps {
  provider: Provider;
  size?: number;
  className?: string;
}

const BRAND_SRC: Record<Provider, { src: string; alt: string }> = {
  claude: { src: claudeIcon, alt: "Claude" },
  codex: { src: codexIcon, alt: "Codex" },
  agy: { src: antigravityIcon, alt: "Antigravity" },
};

export function BrandIcon({ provider, size = 20, className }: BrandIconProps) {
  const { src, alt } = BRAND_SRC[provider];
  return (
    <img
      src={src}
      width={size}
      height={size}
      alt={alt}
      draggable={false}
      className={`shrink-0 select-none ${className ?? ""}`}
    />
  );
}
