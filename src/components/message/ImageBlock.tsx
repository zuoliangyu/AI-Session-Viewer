import { useCallback, useContext, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { AlertCircle, Image as ImageIcon, Loader2, RotateCcw, X } from "lucide-react";
import type { DisplayContentBlock } from "../../types";
import { api } from "../../services/api";
import { useAppStore } from "../../stores/appStore";
import { EscapeToClose } from "../common/EscapeToClose";
import { SessionFileContext } from "./SessionFileContext";

type ImageContent = Extract<DisplayContentBlock, { type: "image" }>;

function formatSize(bytes: number): string {
  return bytes >= 1024 * 1024
    ? `${(bytes / 1024 / 1024).toFixed(1)} MB`
    : `${Math.max(0.1, bytes / 1024).toFixed(1)} KB`;
}

/**
 * An image of a message, read from the session file the message belongs to:
 * the split pane's own file, otherwise the session open in the main view.
 */
export function ImageBlock({ block }: { block: ImageContent }) {
  const session = useContext(SessionFileContext);
  const mainSource = useAppStore((state) => state.source);
  const mainFilePath = useAppStore((state) => state.selectedFilePath);
  const source = session?.source ?? mainSource;
  const filePath = session?.filePath ?? mainFilePath;
  // Another file or image gets a new component: nothing loaded or failed is
  // carried over, and a late answer has no component left to write to.
  return (
    <SessionImage
      key={JSON.stringify([source, filePath, block.image_ref])}
      block={block}
      source={source}
      filePath={filePath}
    />
  );
}

/** Only fetched when the user clicks it. */
function SessionImage({ block, source, filePath }: {
  block: ImageContent;
  source: string;
  filePath: string | null;
}) {
  const { t } = useTranslation();
  const [status, setStatus] = useState<"idle" | "loading" | "loaded" | "error">("idle");
  const [url, setUrl] = useState("");
  const [error, setError] = useState("");
  const [zoomed, setZoomed] = useState(false);
  const thumbnail = useRef<HTMLButtonElement>(null);

  const load = async () => {
    if (!block.image_ref || !filePath) return;
    setStatus("loading");
    try {
      const image = await api.getMessageImage(source, filePath, block.image_ref);
      setUrl(`data:${image.mediaType};base64,${image.dataBase64}`);
      setStatus("loaded");
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setStatus("error");
    }
  };

  const close = useCallback(() => {
    setZoomed(false);
    thumbnail.current?.focus();
  }, []);

  const label = [
    block.media_type ?? t("未知类型"),
    block.byte_size === null ? "" : formatSize(block.byte_size),
  ].filter(Boolean).join(" · ");

  if (status === "loaded") {
    return (
      <>
        <button
          ref={thumbnail}
          type="button"
          onClick={() => setZoomed(true)}
          title={t("点击放大")}
          aria-label={t("放大图片（{{label}}）", { label })}
          className="my-2 block max-w-full cursor-zoom-in overflow-hidden rounded-md border border-border bg-muted/30"
        >
          <img
            src={url}
            alt={label}
            className="max-h-80 max-w-full object-contain"
            onError={() => {
              setError(t("图片内容已损坏，无法显示"));
              setStatus("error");
            }}
          />
        </button>
        {zoomed && <ImageLightbox url={url} label={label} onClose={close} />}
      </>
    );
  }

  // No file yet (a live chat that isn't on disk) or nothing to fetch.
  if (!block.image_ref || !filePath) {
    return (
      <div className="my-2 inline-flex max-w-full flex-wrap items-center gap-2 rounded-md border border-dashed border-border bg-muted/30 px-3 py-2 text-xs text-muted-foreground">
        <ImageIcon className="h-4 w-4 shrink-0" />
        <span>{t("图片")} · {label}</span>
        {!block.image_ref && <span>{t("无法加载此图片")}</span>}
      </div>
    );
  }

  return (
    <div className="my-2">
      <button
        type="button"
        onClick={() => void load()}
        disabled={status === "loading"}
        className="inline-flex max-w-full flex-wrap items-center gap-2 rounded-md border border-dashed border-border bg-muted/30 px-3 py-2 text-left text-xs text-muted-foreground transition-colors enabled:hover:bg-accent enabled:hover:text-foreground"
      >
        {status === "loading" ? <Loader2 className="h-4 w-4 shrink-0 animate-spin" />
          : status === "error" ? <RotateCcw className="h-4 w-4 shrink-0" />
          : <ImageIcon className="h-4 w-4 shrink-0" />}
        <span>{t("图片")} · {label}</span>
        <span className="text-primary">
          {status === "loading" ? t("加载中...")
            : status === "error" ? t("重试")
            : t("点击加载")}
        </span>
      </button>
      {status === "error" && (
        <p role="alert" className="mt-1 flex items-center gap-1 text-xs text-destructive">
          <AlertCircle className="h-3.5 w-3.5 shrink-0" />
          <span className="break-words">{t("图片加载失败：{{error}}", { error })}</span>
        </p>
      )}
    </div>
  );
}

function ImageLightbox({ url, label, onClose }: { url: string; label: string; onClose: () => void }) {
  const { t } = useTranslation();
  const closeButton = useRef<HTMLButtonElement>(null);
  useEffect(() => closeButton.current?.focus(), []);

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-label={t("图片")}
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/80 p-4"
      // React events bubble through the portal; the split view would start a
      // drag and capture the pointer.
      onPointerDown={(event) => event.stopPropagation()}
      onClick={(event) => {
        event.stopPropagation();
        onClose();
      }}
      onKeyDown={(event) => {
        // Handled here so the page underneath doesn't also leave its focus
        // mode or close its find bar on the same key.
        if (event.key === "Escape") {
          event.stopPropagation();
          onClose();
        } else if (event.key === "Tab") {
          event.preventDefault();
          closeButton.current?.focus();
        }
      }}
    >
      {/* Covers Escape while the focus is outside the dialog. */}
      <EscapeToClose onClose={onClose} />
      <img
        src={url}
        alt={label}
        className="max-h-full max-w-full object-contain"
        onClick={(event) => event.stopPropagation()}
      />
      <button
        ref={closeButton}
        type="button"
        onClick={onClose}
        title={t("关闭")}
        aria-label={t("关闭")}
        className="absolute right-4 top-4 rounded-full bg-black/60 p-2 text-white hover:bg-black/80"
      >
        <X className="h-5 w-5" />
      </button>
    </div>,
    document.body,
  );
}
