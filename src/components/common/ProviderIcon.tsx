import { iconUrls, icons } from "../../icons/extracted";

/** A brand mark from `src/icons/extracted`, sized by `className` (e.g. `h-4 w-4`).
 *  Decorative: the accompanying text or the button's label names it. */
export function ProviderIcon({ icon, className = "" }: { icon: string; className?: string }) {
  const svg = icons[icon];
  if (svg) {
    return (
      <span
        aria-hidden="true"
        className={`inline-flex shrink-0 items-center justify-center [&>svg]:h-full [&>svg]:w-full ${className}`}
        dangerouslySetInnerHTML={{ __html: svg }}
      />
    );
  }
  const url = iconUrls[icon];
  if (url) {
    return <img src={url} alt="" aria-hidden="true" draggable={false} className={`inline-block shrink-0 object-contain ${className}`} />;
  }
  return null;
}
