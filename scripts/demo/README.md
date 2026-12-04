# 演示数据与界面截图

README、`docs/screenshots.md` 和官网用的截图都在这里生成。数据全部是虚构的，不含任何真实会话。

| 文件 | 作用 |
|---|---|
| `generate-demo-data.mjs` | 生成六种来源（Claude、Codex、Grok、Oh My Pi、Gemini CLI、Antigravity）的虚构会话，以及标签、收藏、Skills。只用 Node 内置模块，输出确定 |
| `take-screenshots.mjs` | 用本机 Edge（找不到时用 Chrome）打开 Docker 里的 Web 版，截取各界面，写入仓库 `img/` |

## 步骤

在仓库根目录执行：

```bash
# 1. 生成演示数据到 .tmp-demo-home（已 gitignore）
node scripts/demo/generate-demo-data.mjs .tmp-demo-home

# 2. 用已发布的 Web 镜像启动服务（Git Bash 需要 MSYS_NO_PATHCONV=1）
MSYS_NO_PATHCONV=1 docker run --rm -d --name asv-demo -p 3917:3000 \
  -e ASV_TOKEN=demo -e TZ=Asia/Shanghai \
  -v "$PWD/.tmp-demo-home:/root" \
  -v "$PWD/.tmp-demo-home/demo-workspace:/home/demo" \
  ghcr.io/zuoliangyu/ai-session-viewer-web:<版本>

# 3. 截图（首次需安装 playwright-core，不下载浏览器）
cd scripts/demo
npm install
node take-screenshots.mjs                     # 全部截图，写入 ../../img
node take-screenshots.mjs --only stats,search # 只截部分
node take-screenshots.mjs --out ../../.tmp-shots/app   # 先输出到临时目录检查

# 4. 结束后停止容器
docker stop asv-demo
```

## 注意

- 第二个挂载 `/home/demo` 不能省：演示项目的路径是 `/home/demo/projects/<name>`，目录不存在时界面会标出“路径不存在”。
- 重新生成数据后要重启容器：服务把缓存写在 `.tmp-demo-home/.config/ai-session-viewer`，生成脚本每次会清掉它。
- 时间以 2026-12-04 为“今天”，分布在之前约 30 天，统计页选“全部”即可看到完整曲线。
- 截图尺寸为 1440×900，界面语言为简体中文，时区 Asia/Shanghai。
- 新增或改名截图时，同步更新 `docs/screenshots*.md` 和 `website/.vitepress/theme/components/GalleryGrid.vue`。
