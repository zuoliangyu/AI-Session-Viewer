import { useTranslation } from "react-i18next";
import { X } from "lucide-react";
import { shortcutLabel } from "../../utils/keyboard";
import { ModalDialog } from "../ui/ModalDialog";

export function ShortcutsDialog({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const groups = [
    {
      title: t("全局"),
      items: [
        { keys: [shortcutLabel("P")], label: t("快速跳转") },
        { keys: [shortcutLabel("/")], label: t("快捷键一览") },
        { keys: ["Esc"], label: t("关闭弹窗或菜单") },
      ],
    },
    {
      title: t("会话列表"),
      items: [{ keys: ["Shift+F10"], label: t("打开会话卡片的操作菜单") }],
    },
    {
      title: t("消息详情"),
      items: [
        { keys: [shortcutLabel("F")], label: t("搜索当前对话") },
        { keys: ["Enter", "Shift+Enter"], label: t("搜索时跳到下一处 / 上一处") },
      ],
    },
    {
      title: t("输入框"),
      items: [
        { keys: ["Enter"], label: t("发送") },
        { keys: ["Shift+Enter"], label: t("换行") },
        { keys: [shortcutLabel("K")], label: t("选择模型") },
      ],
    },
    {
      title: t("活跃热力图"),
      items: [{ keys: ["↑", "↓", "←", "→"], label: t("逐日查看") }],
    },
  ];
  return (
    <ModalDialog label={t("快捷键一览")} onClose={onClose} className="m-auto w-[min(30rem,calc(100vw-2rem))]">
      <div className="flex max-h-[80vh] flex-col">
        <div className="flex items-center justify-between border-b border-border px-5 py-3">
          <h2 className="text-base font-semibold">{t("快捷键一览")}</h2>
          <button type="button" autoFocus onClick={onClose} aria-label={t("关闭")} className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground">
            <X className="h-4 w-4" />
          </button>
        </div>
        <div className="space-y-4 overflow-y-auto p-5">
          {groups.map((group) => (
            <section key={group.title}>
              <h3 className="mb-1.5 text-xs font-medium text-muted-foreground">{group.title}</h3>
              <dl className="space-y-1.5">
                {group.items.map((item) => (
                  <div key={item.label} className="flex items-center justify-between gap-4 text-sm">
                    <dt>{item.label}</dt>
                    <dd className="flex shrink-0 gap-1">
                      {item.keys.map((key) => (
                        <kbd key={key} className="rounded border border-border bg-muted px-1.5 py-0.5 font-mono text-[11px]">{key}</kbd>
                      ))}
                    </dd>
                  </div>
                ))}
              </dl>
            </section>
          ))}
        </div>
      </div>
    </ModalDialog>
  );
}
