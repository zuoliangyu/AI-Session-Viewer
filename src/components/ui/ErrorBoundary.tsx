import { Component, type ErrorInfo, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { AlertCircle, RefreshCw, RotateCcw } from "lucide-react";
import { errorText, isChunkLoadError } from "../../utils/errors";

export interface ErrorBoundaryProps {
  children: ReactNode;
  /** A changed value clears the error, e.g. the current path or message id. */
  resetKey?: unknown;
  /** Defaults to `ErrorFallback`. `retry` renders the children again. */
  fallback?: (error: Error, retry: () => void) => ReactNode;
}

interface ErrorBoundaryState {
  error: Error | null;
  resetKey: unknown;
}

function toError(value: unknown): Error {
  return value instanceof Error ? value : new Error(String(value));
}

/** Catches render errors below it, so one broken part doesn't blank the app. */
export class ErrorBoundary extends Component<ErrorBoundaryProps, ErrorBoundaryState> {
  state: ErrorBoundaryState = { error: null, resetKey: this.props.resetKey };

  static getDerivedStateFromError(error: unknown): Partial<ErrorBoundaryState> {
    return { error: toError(error) };
  }

  // Reset while rendering, so the new content never shows the old error first.
  static getDerivedStateFromProps(
    props: ErrorBoundaryProps,
    state: ErrorBoundaryState,
  ): Partial<ErrorBoundaryState> | null {
    return Object.is(props.resetKey, state.resetKey) ? null : { error: null, resetKey: props.resetKey };
  }

  componentDidCatch(error: unknown, info: ErrorInfo) {
    console.error("Render error:", error, info.componentStack);
  }

  retry = () => this.setState({ error: null });

  render() {
    const { error } = this.state;
    if (!error) return this.props.children;
    return this.props.fallback
      ? this.props.fallback(error, this.retry)
      : <ErrorFallback error={error} retry={this.retry} />;
  }
}

/** Full-area error message. A page chunk that failed to load stays failed in
 *  `React.lazy`, so only a reload can recover from it; retrying is not offered. */
export function ErrorFallback({ error, retry, className = "" }: { error: Error; retry: () => void; className?: string }) {
  const { t } = useTranslation();
  const chunk = isChunkLoadError(error);
  return (
    <div role="alert" className={`mx-auto flex h-full max-w-lg flex-col items-center justify-center gap-2 px-4 py-12 text-center ${className}`}>
      <AlertCircle className="h-8 w-8 text-destructive" aria-hidden />
      <p className="text-sm font-medium text-foreground">{chunk ? t("页面文件加载失败") : t("页面显示出错")}</p>
      <p className="text-xs text-muted-foreground">
        {chunk
          ? t("应用可能已更新，或网络连接中断。重新加载后即可继续。")
          : t("其他页面不受影响。可以重试，或重新加载应用。")}
      </p>
      <p className="max-h-32 overflow-auto break-all text-xs text-muted-foreground">{errorText(error)}</p>
      <div className="mt-1 flex flex-wrap justify-center gap-2">
        {!chunk && (
          <button type="button" onClick={retry} className="toolbar-button">
            <RotateCcw className="h-3.5 w-3.5" />{t("重试")}
          </button>
        )}
        <button type="button" onClick={() => window.location.reload()} className="toolbar-button">
          <RefreshCw className="h-3.5 w-3.5" />{t("重新加载")}
        </button>
      </div>
    </div>
  );
}
