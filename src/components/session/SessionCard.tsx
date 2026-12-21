import { useLayoutEffect, useRef, useState, type MouseEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { Ellipsis, type LucideIcon } from "lucide-react";
import { useTranslation } from "react-i18next";

export interface SessionAction {
  label: string;
  icon: LucideIcon;
  title?: string;
  quick?: boolean;
  pressed?: boolean;
  destructive?: boolean;
  run?: (event: MouseEvent<HTMLButtonElement>) => void;
}

type Anchor = { x: number; y: number; above: number; context: boolean };

export function SessionCard({ title, selected, selecting, actions, onOpen, children }: {
  title: string;
  selected: boolean;
  selecting: boolean;
  actions: SessionAction[];
  onOpen: () => void;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  const [anchor, setAnchor] = useState<Anchor | null>(null);
  const menu = useRef<HTMLDivElement>(null);
  const more = useRef<HTMLButtonElement>(null);
  const primary = useRef<HTMLButtonElement>(null);
  const quick = actions.filter((action) => action.quick);
  const secondary = actions.filter((action) => !action.quick);
  const open = !!anchor && !selecting;
  const showMore = secondary.length > 0;
  const restore = () => (anchor?.context ? primary : more).current?.focus({ preventScroll: true });

  // Only the open card has global listeners. A portal avoids clipping by the
  // transformed virtual rows, including the last row and rightmost column.
  useLayoutEffect(() => {
    if (selecting) setAnchor(null);
    const panel = menu.current;
    if (!anchor || !panel) return;
    const left = anchor.context ? anchor.x : anchor.x - panel.offsetWidth;
    const top = anchor.y + panel.offsetHeight < window.innerHeight - 8
      ? anchor.y : anchor.above - panel.offsetHeight;
    panel.style.left = Math.max(8, Math.min(left, window.innerWidth - panel.offsetWidth - 8)) + "px";
    panel.style.top = Math.max(8, Math.min(top, window.innerHeight - panel.offsetHeight - 8)) + "px";
    panel.querySelector<HTMLButtonElement>("button:enabled")?.focus({ preventScroll: true });
    const dismiss = (event: Event) => {
      if (event.target instanceof Node && panel.contains(event.target)) return;
      if (event.type === "pointerdown" && event.target instanceof Node && more.current?.contains(event.target)) return;
      setAnchor(null);
    };
    document.addEventListener("pointerdown", dismiss);
    window.addEventListener("scroll", dismiss, true);
    window.addEventListener("resize", dismiss);
    return () => {
      document.removeEventListener("pointerdown", dismiss);
      window.removeEventListener("scroll", dismiss, true);
      window.removeEventListener("resize", dismiss);
    };
  }, [anchor, selecting]);

  const actionButton = ({ label, title, icon: Icon, run, pressed, destructive }: SessionAction, compact: boolean) => (
    <button key={label} type="button" title={title ?? label} aria-label={label} disabled={!run}
      aria-pressed={pressed} role={compact ? undefined : "menuitem"}
      className={`session-action ${pressed ? "text-warning" : destructive ? "text-destructive" : "text-muted-foreground"}`}
      onClick={(event) => {
        if (!compact) {
          restore();
          setAnchor(null);
        }
        run?.(event);
      }}>
      <Icon className={`h-4 w-4 shrink-0 ${pressed ? "fill-current" : ""}`} />
      {!compact && label}
    </button>
  );

  return (
    <article className={`session-card relative min-w-0 rounded-lg border bg-card p-3 transition-colors hover:border-primary/50 focus-within:border-primary/50 ${selected ? "border-primary bg-primary/5" : "border-border"}`}
      data-menu-open={open} data-starred={quick.some((item) => item.pressed)}
      onContextMenu={(event) => {
        if (selecting || menu.current?.contains(event.target as Node)) return;
        event.preventDefault();
        const rect = event.currentTarget.getBoundingClientRect();
        const x = event.clientX || rect.left + 12;
        const y = event.clientY || rect.top + 12;
        setAnchor({ x, y, above: y, context: true });
      }}>
      <button type="button" ref={primary} aria-label={title} onClick={onOpen}
        aria-pressed={selecting ? selected : undefined} className="absolute inset-0 h-full w-full cursor-pointer rounded-lg"
        onKeyDown={(event) => {
          if (selecting || !(event.key === "ContextMenu" || (event.shiftKey && event.key === "F10"))) return;
          event.preventDefault();
          const rect = event.currentTarget.getBoundingClientRect();
          setAnchor({ x: rect.left + 12, y: rect.top + 12, above: rect.top, context: true });
        }} />
      {children}
      {!selecting && <div className="session-actions" role="group" aria-label={t("会话操作")}>
        {quick.map((item) => actionButton(item, true))}
        {showMore && <button type="button" ref={more} className="session-action text-muted-foreground"
          aria-label={t("更多操作")} title={t("更多操作")} aria-haspopup="menu" aria-expanded={open}
          onClick={(event) => {
            const rect = event.currentTarget.getBoundingClientRect();
            setAnchor(open ? null : { x: rect.right, y: rect.bottom + 4, above: rect.top - 4, context: false });
          }}>
          <Ellipsis className="h-4 w-4" />
        </button>}
      </div>}
      {open && createPortal(
        <div ref={menu} role="menu" aria-label={t("会话操作")} className="session-popup"
          onBlur={(event) => {
            const next = event.relatedTarget;
            // WebKit (macOS WKWebView) does not focus buttons on click: pressing
            // another menu item drops focus to <body> (relatedTarget null) on
            // mousedown, which would unmount the menu before its click fires.
            // Only close when focus moves to a real element outside the menu;
            // outside clicks are already handled by the pointerdown listener.
            if (!(next instanceof Node)) return;
            if (next !== more.current && !event.currentTarget.contains(next)) setAnchor(null);
          }}
          onKeyDown={(event) => {
            if (event.key === "Escape") {
              event.preventDefault();
              setAnchor(null);
              restore();
              return;
            }
            if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
            event.preventDefault();
            const buttons = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>("button:enabled"));
            const current = buttons.indexOf(document.activeElement as HTMLButtonElement);
            const next = event.key === "Home" ? 0 : event.key === "End" ? buttons.length - 1 :
              (current + (event.key === "ArrowUp" ? -1 : 1) + buttons.length) % buttons.length;
            buttons[next]?.focus();
          }}>
          {anchor.context && quick.map((item) => actionButton(item, false))}
          {anchor.context && showMore && <hr className="my-1 border-border" />}
          {secondary.map((item) => actionButton(item, false))}
        </div>, document.body)}
    </article>
  );
}
