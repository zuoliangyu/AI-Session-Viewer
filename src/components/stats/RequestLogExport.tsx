import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Download, Loader2 } from "lucide-react";
import { api } from "../../services/api";
import { saveExport } from "../../services/exportHelpers";
import { buildRequestExport, type UsageFormat } from "../../services/usageExport";
import type { RequestLogFilter } from "../../types";
import { errorText } from "../../utils/errors";
import { ActionMenu } from "../common/ActionMenu";

interface Progress {
  loaded: number;
  total: number;
}

/** Saves every record of the applied filter, not only the page on screen. The
 *  records go straight into the file and never into the page state. */
export function RequestLogExport({ source, timeZone, filter, projectName, disabled }: {
  source: string;
  timeZone: string;
  /** Applied filter, without paging. */
  filter: RequestLogFilter;
  projectName: (projectId: string) => string;
  disabled: boolean;
}) {
  const { t } = useTranslation();
  const [running, setRunning] = useState<Progress | null>(null);
  const [error, setError] = useState<string | null>(null);
  const controllerRef = useRef<AbortController | null>(null);

  const cancel = () => {
    controllerRef.current?.abort();
    controllerRef.current = null;
    setRunning(null);
  };
  // Leaving the page or changing the source or zone drops the export.
  useEffect(() => () => {
    controllerRef.current?.abort();
    controllerRef.current = null;
    setRunning(null);
  }, [source, timeZone]);

  const start = async (format: UsageFormat) => {
    const controller = new AbortController();
    controllerRef.current = controller;
    setError(null);
    setRunning({ loaded: 0, total: 0 });
    try {
      const content = await buildRequestExport({
        format,
        source,
        timeZone,
        filter: {
          projectId: filter.projectId, sessionId: filter.sessionId, model: filter.model,
          startDate: filter.startDate, endDate: filter.endDate, sourceDeleted: filter.sourceDeleted,
        },
        projectName,
        fetchPage: (page, pageSize) => api.getRequestLog(source, { ...filter, timeZone, page, pageSize }),
        onProgress: (loaded, total) => {
          if (!controller.signal.aborted) setRunning({ loaded, total });
        },
        signal: controller.signal,
      });
      if (content === null) return;
      const range = filter.startDate || filter.endDate ? `-${filter.startDate || "start"}_${filter.endDate || "today"}` : "";
      await saveExport(content, `requests-${source}${range}`, format);
    } catch (e) {
      if (!controller.signal.aborted) setError(errorText(e));
    } finally {
      if (controllerRef.current === controller) {
        controllerRef.current = null;
        setRunning(null);
      }
    }
  };

  if (running) {
    return (
      <span className="flex items-center gap-2">
        <Loader2 className="h-3.5 w-3.5 animate-spin" />
        <span role="status">
          {running.total > 0
            ? t("正在导出 {{loaded}} / {{total}} 条", { loaded: running.loaded.toLocaleString(), total: running.total.toLocaleString() })
            : t("正在准备导出…")}
        </span>
        <button type="button" className="toolbar-button" onClick={cancel}>{t("取消")}</button>
      </span>
    );
  }
  return (
    <span className="flex min-w-0 items-center gap-2">
      {error && <span role="alert" className="min-w-0 break-words text-destructive">{t("导出失败：{{message}}", { message: error })}</span>}
      {!disabled && (
        <ActionMenu label={<><Download className="h-3.5 w-3.5" />{t("导出")}</>} title={t("导出当前筛选下的全部记录")}>
          <p>{t("导出当前筛选下的全部记录")}</p>
          <button type="button" onClick={() => void start("csv")}>CSV</button>
          <button type="button" onClick={() => void start("json")}>JSON</button>
        </ActionMenu>
      )}
    </span>
  );
}
