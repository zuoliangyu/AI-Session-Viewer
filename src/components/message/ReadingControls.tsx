import { useTranslation } from "react-i18next";
import { Maximize, Minimize } from "lucide-react";
import { ActionMenu } from "../common/ActionMenu";
import { defaults, type ReadingSettings } from "../../services/reading";

export function ReadingControls({ settings, focus, change, toggle, children }: {
  children?: React.ReactNode;
  settings: ReadingSettings;
  focus: boolean;
  change: (settings: ReadingSettings) => void;
  toggle: () => void;
}) {
  const { t } = useTranslation();
  const slider = (key: "size" | "leading" | "code", label: string, min: number, max: number, step = 1) => (
    <label>
      <span>{label}</span>
      <input type="range" min={min} max={max} step={step} value={settings[key]}
        onChange={(event) => change({ ...settings, [key]: Number(event.target.value) })} />
      <span className="w-7 text-right tabular-nums">{settings[key]}</span>
    </label>
  );
  return <>
    <ActionMenu compact label="Aa" title={t("阅读设置")}>
      <p>{t("阅读设置")}</p>
      <label>{t("阅读模式")}
        <select value={settings.mode} onChange={(event) => change({ ...settings, mode: event.target.value as ReadingSettings["mode"] })}>
          <option value="simple">{t("精简阅读")}</option>
          <option value="smart">{t("智能阅读")}</option>
          <option value="full">{t("完整阅读")}</option>
        </select>
      </label>
      {slider("size", t("正文字号"), 13, 22)}
      {slider("leading", t("行间距"), 1.4, 2.2, 0.1)}
      <label>{t("阅读宽度")}
        <select value={settings.width} onChange={(e) => change({ ...settings, width: e.target.value as ReadingSettings["width"] })}>
          <option value="narrow">{t("窄")}</option><option value="medium">{t("适中")}</option>
          <option value="wide">{t("宽")}</option><option value="full">{t("全宽")}</option>
        </select>
      </label>
      <label>{t("消息间距")}
        <select value={settings.spacing} onChange={(e) => change({ ...settings, spacing: e.target.value as ReadingSettings["spacing"] })}>
          <option value="compact">{t("紧凑")}</option><option value="normal">{t("标准")}</option>
          <option value="loose">{t("宽松")}</option>
        </select>
      </label>
      {slider("code", t("代码字号"), 12, 18)}
      <label>{t("代码自动换行")}<input type="checkbox" checked={settings.wrap}
        onChange={(e) => change({ ...settings, wrap: e.target.checked })} /></label>
      <button onClick={() => change(defaults)}>{t("恢复默认阅读设置")}</button>
    </ActionMenu>
    {children}
    <button type="button" className="reader-tool" aria-pressed={focus}
      aria-label={focus ? t("退出专注阅读") : t("专注阅读")}
      title={focus ? t("退出专注阅读") : t("专注阅读")} onClick={toggle}>
      {focus ? <Minimize className="h-4 w-4" /> : <Maximize className="h-4 w-4" />}
    </button>
  </>;
}
