import { useLayoutEffect, useRef, type KeyboardEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { isImeKey } from "../../utils/keyboard";

const FOCUSABLE = "button, a[href], select, input, textarea, summary, [tabindex='0']";

/**
 * Native modal dialog: the page behind it is inert, Escape or a click on the
 * backdrop closes it, Tab stays inside, and focus returns to where it was.
 * Mount it to open it. Key presses don't reach shortcuts of the page behind.
 */
export function ModalDialog({ label, onClose, onKeyDown, className = "", children }: {
  label: string;
  onClose: () => void;
  onKeyDown?: (event: KeyboardEvent<HTMLDialogElement>) => void;
  className?: string;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const composing = useRef(false);

  // Closed before React removes the element; otherwise focus is not restored.
  useLayoutEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    dialog.showModal();
    return () => dialog.close();
  }, []);

  return createPortal(
    <dialog
      ref={ref}
      aria-label={label}
      className={`max-w-none rounded-xl border border-border bg-card p-0 text-foreground shadow-2xl backdrop:bg-black/50 ${className}`}
      onCompositionStart={() => { composing.current = true; }}
      onCompositionEnd={() => { composing.current = false; }}
      onCancel={(event) => {
        event.preventDefault();
        if (!composing.current) onClose();
      }}
      // Some browsers close on a second Escape without a cancel event. A close
      // event from a remount in StrictMode arrives when it is open again.
      onClose={(event) => { if (event.target === ref.current && !ref.current.open) onClose(); }}
      onMouseDown={(event) => { if (event.target === event.currentTarget) onClose(); }}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (isImeKey(event.nativeEvent)) return;
        onKeyDown?.(event);
        if (event.key !== "Tab" || event.defaultPrevented) return;
        const items = Array.from(event.currentTarget.querySelectorAll<HTMLElement>(FOCUSABLE))
          .filter((item) => item.getClientRects().length > 0 && !item.matches(":disabled"));
        const edge = event.shiftKey ? items[0] : items[items.length - 1];
        if (document.activeElement !== edge) return;
        event.preventDefault();
        (event.shiftKey ? items[items.length - 1] : items[0])?.focus();
      }}
    >
      {children}
    </dialog>,
    document.body,
  );
}
