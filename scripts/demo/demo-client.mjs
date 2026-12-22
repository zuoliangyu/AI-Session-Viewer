// 演示数据脚本共用：通过 Web API 找到会话，以及打开预置了令牌和偏好的浏览器页面。

export const VIEWPORT = { width: 1440, height: 900 };

/** 按项目名和会话标题片段找到会话，返回页面路径 */
export async function sessionPath({ base, token }, source, projectName, titleHint) {
  const api = async (path) => {
    const res = await fetch(base + path, { headers: { Authorization: `Bearer ${token}` } });
    if (!res.ok) throw new Error(`${path} -> ${res.status} ${await res.text()}`);
    return res.json();
  };
  const projects = await api(`/api/projects?source=${source}`);
  // 完整匹配：工作树项目的路径里也含有主仓库的名称
  const project = projects.find((p) => p.shortName === projectName);
  if (!project) throw new Error(`找不到项目 ${source}/${projectName}`);
  const sessions = await api(`/api/sessions?source=${source}&projectId=${encodeURIComponent(project.id)}`);
  const session = sessions.find((s) => JSON.stringify(s).includes(titleHint));
  if (!session) throw new Error(`找不到会话 ${source}/${projectName}/${titleHint}`);
  return {
    project: `/projects/${encodeURIComponent(project.id)}`,
    session: `/projects/${encodeURIComponent(project.id)}/session/${encodeURIComponent(session.filePath)}`,
  };
}

/** 新的浏览器上下文：中文、Asia/Shanghai，localStorage 只在首次打开时写入 */
export async function openContext(browser, token, { theme = "light", source = "claude", storage = {} } = {}) {
  const context = await browser.newContext({
    viewport: VIEWPORT,
    deviceScaleFactor: 1,
    colorScheme: theme,
    locale: "zh-CN",
    timezoneId: "Asia/Shanghai",
  });
  await context.addInitScript((entries) => {
    // 刷新页面后保留页面自己写入的偏好
    if (sessionStorage.getItem("demo-seeded")) return;
    sessionStorage.setItem("demo-seeded", "1");
    for (const [key, value] of Object.entries(entries)) localStorage.setItem(key, value);
  }, { asv_token: token, "asv.source": source, theme, timeZone: "Asia/Shanghai", ...storage });
  return context;
}
