# 功能详解

**简体中文** | [English](./features.en.md) · [← 返回 README](../README.md)

各功能的完整说明。概览见 [README](../README.md#功能概览)。

## 六种数据源

侧边栏顶部的一行来源图标切换 Claude / Codex / Grok / Oh My Pi / Gemini / Antigravity，当前来源会被记住；切换时会立即清理上一数据源状态并显示加载进度，不会短暂展示旧项目或误报“0 个项目”。机器/节点选择器位于来源切换下方。

| 数据源 | CLI 工具 | 本地数据 | 特色内容块 |
|--------|---------|---------|-----------|
| **Claude** | [Claude Code](https://docs.anthropic.com/en/docs/claude-code) | `~/.claude/projects/` | Thinking、工具调用 |
| **Codex** | [Codex CLI](https://github.com/openai/codex) | `~/.codex/sessions/` | Reasoning、函数调用 |
| **Grok** | Grok CLI | `$GROK_HOME/sessions/` 或 `~/.grok/sessions/` | Reasoning、文本消息 |
| **Oh My Pi** | [Oh My Pi](https://github.com/can1357/oh-my-pi) | `~/.omp/agent/sessions/` 或已初始化的 `$XDG_DATA_HOME/omp/.../sessions/` | Thinking、工具调用、工具结果 |
| **Gemini** | [Gemini CLI](https://github.com/google-gemini/gemini-cli) | `~/.gemini/tmp/<项目>/chats/` | 思考摘要、工具调用、工具结果 |
| **Antigravity** | Antigravity IDE / CLI（`agy`） | `~/.gemini/antigravity*/brain/`，以及 cc-switch 的 `~/.cc-switch/agy/<供应商>/antigravity-cli/brain/` | Thinking、工具调用、工具结果 |

Gemini 与 Antigravity 为只读来源：支持浏览、搜索、导出、标签 / 别名、使用统计与终端续聊，不支持应用内对话和分叉。会话迁移中 Gemini CLI 可完整导出导入，Antigravity 仅可导出备份；Antigravity 的续聊与删除仅限 CLI 会话，删除经 `agy conversations clean` 永久执行、不进回收站，IDE 会话两个按钮置灰并提示到 IDE 中操作。

## 界面与导航

- 侧栏为二重列表：左侧窄栏是一级入口——六个来源（Claude / Codex / Grok / Oh My Pi / Gemini / Antigravity）、底部的「工具」「设置」和机器选择，每个图标下都显示名称；右侧面板是当前入口的二级内容。
- 选中来源时，右侧面板显示该来源的页面：所有项目、搜索会话、收藏、使用统计、Skills，以及按来源出现的无效项管理、Provider 同步（仅 Codex）；Claude 与 Codex 在面板标题旁有「新建对话」。下方是最近浏览（当前来源最近 5 条，按机器节点隔离）和最近活跃的 12 个项目，在筛选框输入时会在全部项目中查找。
- 「工具」包含回收站、会话迁移和「应用」页；进入「设置」时右侧面板隐藏，由设置页自己的分区列表导航。
- 切换来源时，搜索、收藏、Skills 等每个来源都有的页面保持不动，其他页面回到项目列表；从工具或设置点击来源会进入该来源的项目列表。
- 面板标题旁的「«」可把侧栏收起为只剩左侧窄栏，左栏顶部「»」展开，状态会记住。
- 机器按钮显示当前机器与连接状态，点击可切换机器或打开机器管理。各标签页独立选择机器，刷新后保留选择；修改当前机器地址或删除该机器会中止旧页面的待确认操作并返回项目列表。
- 在「工具 → 应用」中选择侧栏显示哪些来源（至少保留一个），并查看各来源在当前机器上的会话目录与是否检测到。
- 主题（亮色 / 跟随系统 / 暗色）在「设置 → 显示设置」中切换。
- 各页页头统一为「来源 › 项目 › 会话」面包屑，点击即可返回上一级。
- 项目和会话默认使用卡片网格，可切换为列表并分别记住选择。项目、会话和搜索页的标签筛选按需展开。
- 悬停或聚焦会话卡片后，右下角显示收藏、编辑、导出和续聊快捷按钮。触屏上常驻显示。点击「⋯」查看其他操作，右键卡片或按 `Shift+F10` 查看完整菜单。
- 智能和精简阅读将同一轮的连续回复对齐，遇到新提问或模型变化时重新显示头像和时间。悬停或用键盘聚焦可逐段复制。完整阅读保留逐条标题。
- 点击标题旁的已加载条数可加载全部消息。长会话可从「⋯」按百分比跳转。底部模型选择与输入框并排显示，输入多行时自动增高。
- 会话顶部可直接切换「消息 / 提问汇总 / 轨迹」（轨迹仅 Codex）。搜索、目录、分屏、专注阅读可直接打开。点击「Aa」调整阅读模式和排版，点击「⋯」管理时间戳、模型名称、展开与折叠、分屏方向，以及费用、标签、别名和续聊命令。
- 长会话右侧的位置条按真实位置标出每个提问，悬停查看提问内容，点击或拖动跳转；提问目录默认收起，点击「目录 · 数量」展开。
- 加载失败时显示错误原因与「重试」按钮；所有弹窗可按 Esc 关闭。
- 桌面与 Web 共用布局：宽度小于 1024px 时主导航改为抽屉；小于 1280px 时提问目录叠加在正文上，可点遮罩或按 Escape 关闭。

## 项目列表

启动即扫描数据源目录，秒开列出所有项目，按最近活跃时间排序，显示每个项目的会话数和最后活跃时间。

- **增量缓存**：Claude、Codex、Grok、Oh My Pi 均持久化项目/会话摘要，Gemini 与 Antigravity 在内存中缓存，都通过文件修改签名（高精度修改时间 + 文件长度）只重读新增或变化的历史文件；应用关闭期间产生的变化也会在下次启动时自动校验
- **工程操作菜单**（卡片 / 侧边栏行悬停出现的 `⋯`）：复制工程路径；删除会话数据支持除 Antigravity 外的所有数据源（Codex 含按日期合成的虚拟项目；Antigravity 只能在会话列表中逐个或批量删除 CLI 会话）；设置工程别名和删除源代码仍为 Claude 专属
- **批量删除项目**：列表右上角「选择」进入多选模式，勾选多个工程后底部操作条一键删除（移入回收站可还原），Claude 可选「同时清理 CC 配置」
- **工程别名**：设置自定义显示名，不改磁盘目录，删除工程时随目录自动清理
- **删除源代码保护**：可选连同本地源代码目录一起删，删前自动检查 Git 状态（未提交 / 未推送）并要求输入项目名确认
- **列表虚拟化**：项目和会话的列表模式单列，网格模式按可用宽度自适应 1~4 列，均保留行级虚拟化，仅渲染可见行；加载时显示扫描进度条
- **手动刷新缓存**：项目列表右上角可主动重建项目缓存；常规变化由增量签名与文件监听自动处理，手动刷新适合外部批量迁移后的立即核对
- **Codex 未归属会话**：codex 数据源中 `cwd` 字段为空的会话（CLI 在无 git/无目录上下文里启动等情况）会按 rollout 文件日期合成虚拟项目，名为「未归属 · YYYY-MM-DD」，侧栏用 `FolderClock` 图标区分，不再被静默丢弃

## 会话列表

点进工程时精确扫描该工程的会话，展示每个会话的首条 Prompt、消息数、Git 分支、创建 / 修改时间。

- Claude：Ctrl+C 退出的会话也不会丢失
- Codex：自动过滤非交互式会话（SubAgent、Exec 等内部会话）以及只有元数据、没有可见活动的 rollout
- Grok：读取 `summary.json` 与 `chat_history.jsonl`，自动忽略系统提示、合成提醒与空会话
- Oh My Pi：读取默认或命名 profile 的 `sessions/` 根目录及直属项目目录中的 session JSONL；Linux/macOS 支持已初始化的 XDG 数据目录；自动忽略有同名主会话的 artifact 子目录，删除时主会话与 artifact 目录作为一个回收站条目
- Gemini CLI：读取 `~/.gemini/tmp/<项目>/chats/session-*.jsonl`（兼容旧版 `session-*.json`，已迁移为同名 `.jsonl` 的不重复显示），项目路径取自 `.project_root` 或 `~/.gemini/projects.json`；自动隐藏注入的工作区上下文
- Antigravity：读取 IDE 与 CLI 的 `brain/<会话ID>/.system_generated/logs/transcript_full.jsonl`；标题与工作区取自只读打开的 `conversation_summaries.db`、annotations 与 CLI 历史记录，未关联工作区的会话归入「未关联工作区」；会话卡片标注 IDE / CLI 来源
- **会话导出**：点击会话卡片右下角的下载图标，选 JSON / Markdown / HTML 任一格式保存；桌面端走系统保存框，Web 端浏览器下载
- **批量选择**：右上角「选择」进入多选模式，可一次**批量导出**（每会话一个文件）或**批量删除**（移入回收站可还原）多个会话
- **清理空会话**：存在无消息的空会话时标题栏出现「清理空会话 (N)」，可逐条勾选或全选批量删除
- **列表虚拟化**：会话列表只渲染可见行，几百上千会话切换多选、滚动都不卡；首次进入显示扫描进度条

## 标签与别名

为任意会话设置自定义别名（替代首条 Prompt 作为标题）和多个标签。

- **与 Claude Code `/rename` 双向同步**：CC 里 `/rename xxx` 后 app 自动显示新名；app 内改别名 CC 也能识别
- 项目列表 / 会话列表 / 搜索结果三处均可按标签筛选
- 标签输入支持已有标签自动补全
- 存放位置：Claude 存在各项目目录的 `.session-viewer-meta.json`，Codex 存在 `~/.codex/.session-viewer-meta.json`；Grok、Oh My Pi、Gemini、Antigravity 不写入工具自身目录，按来源存在应用目录的 `metadata/<来源>.json`（应用目录见「数据安全」）

## 消息详情

消息分页与跳转按当前会话和窗口校验响应，旧请求不会拼入新窗口。“加载全部”仅作用于发起时的会话，离开页面、切换会话或替换窗口后停止；加载期间目录跳转暂不可用。

向前或向后翻页失败时保留当前消息和分页位置，暂停该方向的自动加载，可在出错的一端手动重试。

收藏、搜索和账单统一使用 `?scrollTo=` 定位，兼容旧账单 `#m=` 链接。目标可以是用户、助手或工具消息；未加载时先查询绝对位置，再加载附近 31 条消息，目标已删除或读取失败会显示提示并提供重试。旧版无 UUID 收藏若只保存了当时页面内的序号，无法可靠恢复原位置。

提问目录和消息位置共用独立的精简索引，保存有限预览、提问关系与 ID 位置，不为目录请求缓存整份消息内容。索引按文件长度与高精度修改时间失效，同一会话的并发索引请求共用一次扫描，最多缓存 20 个会话。

完整渲染会话所有消息，支持六种来源的内容块格式：

| 内容块 | Claude | Codex | Grok | Oh My Pi | Gemini | Antigravity | 渲染 |
|-------|--------|-------|------|-----------|--------|-------------|------|
| 文本 | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | Markdown + 语法高亮 |
| 思考 / 推理过程 | ✅ Thinking | ✅ Reasoning | ✅ Reasoning | ✅ Thinking | ✅ 思考摘要 | ✅ Thinking | 可折叠 |
| 工具 / 函数调用 | ✅ | ✅ | — | ✅ | ✅ | ✅ | 名称、参数、返回结果 |

- 大会话（上千条消息）分页加载不卡顿，默认从最新消息开始
- **Codex 轨迹视图**：在会话详情页查看 Turn / 近似 Step、工具耗时与失败、Reasoning、子 Agent、上下文压缩和逐 Turn Token 拆分；兼容 legacy 与 `history_base` 分段 rollout（[详细说明](../TRAJECTORY.md)）
- 首屏固定加载末尾 30 条；向上滚动或点击按钮时加载更早消息并保持滚动位置，不因视口较高自动扩张首屏 DOM
- 超过 24 条消息时仅立即渲染最近 18 条，较早消息在接近可视区时再解析 Markdown 和代码高亮
- 首页不预加载 Markdown 和高亮库。会话正文和更新说明按需加载 Markdown；消息、流式回复和工具预览共享代码高亮，按实际使用的语言加载语法。未知语言或高亮加载失败时仍显示代码原文。
- 文件监听按实际变更路径刷新；其他会话写入不会重复读取或重绘当前消息
- 桌面端项目与会话扫描在后台线程执行，启动时不重复深扫 rollout，避免列表刷新阻塞消息读取和窗口交互
- 会话账单在消息首屏完成后读取当前会话文件，并合并重复请求；仅当 Codex 会话记录了父线程时才枚举历史目录查找父会话
- 顶部「已加载 N / M 条」进度条，浮动「跳到顶部 / 底部」按钮
- **跳到百分比**：顶部 `0% / 25% / 50% / 75% / 100%` 预设按钮 + 数字输入框，右侧可拖动竖直滑条——长会话里一键定位到任意进度，只加载目标位置附近的一小段窗口，无需"加载全部"
- 时间戳 / 模型标签可切换显示（偏好持久化），工具输出自动清除 ANSI 控制字符

## 恢复会话

选中会话一键在系统终端恢复（Claude → `claude --resume {id}`，Codex → `codex resume {id}`，Grok → `grok -r {id}`，Oh My Pi → `omp --resume {id}`，Gemini → `gemini --resume {id}`，Antigravity → `agy --resume {id}`）。终端独立于本应用，关闭 Viewer 后继续运行。Windows / macOS / Linux 均支持，自动适配各平台终端。

Gemini CLI 与 `agy` 只在当前项目中查找会话，因此命令在会话所属的项目目录执行（应用内一键恢复会自动切换目录；复制命令时请先进入该目录）。Antigravity 仅 CLI 产生的会话可用 `agy` 恢复；IDE 会话的续聊按钮置灰，提示这是 IDE 创建的会话、`agy` 无法续聊，请在 Antigravity IDE 中打开。cc-switch 用 API Key 供应商运行 `agy` 产生的会话带上该供应商的 `--gemini_dir`（`agy --gemini_dir=<目录> --resume {id}`），续聊前终端环境需有该供应商的 `GEMINI_API_KEY`。

## 会话分叉（Fork）

在消息详情页中，每条用户提问下方常显“Fork 分叉”按钮，提问折叠时也可直接操作。鼠标悬停提问时还会显示终端续聊和收藏按钮。缺少分叉定位信息时，Fork 按钮禁用并提示刷新会话或更新应用后重试。

| 按钮 | 图标 | 功能 |
|------|------|------|
| Resume | ▶ Play | 在终端中恢复当前会话 |
| Fork | 🔀 GitFork | 从此消息处分叉出新会话 |
| Star | ⭐ Star | 收藏此消息 |

**Fork**：Claude、Codex、Grok 和 Oh My Pi 均支持从指定提问处分叉（Gemini 与 Antigravity 为只读来源，不提供分叉）。新会话保留此前历史和该轮完整回复（包括工具调用及结果），不包含下一条提问及后续对话；原会话保持不变。提问汇总页也提供“从此处分叉”按钮。OMP 会沿所选节点的祖先链保留历史，排除其他分支，并复制会话附件。

桌面本地模式创建分叉后打开系统终端，同时跳转到新会话。如果终端打开失败，已创建的新会话仍然保留，页面提示使用“恢复”按钮重试，无需再次分叉。

Web 模式和桌面连接远程节点时，分叉在会话所在服务器创建，成功后直接打开新会话。Claude 与 Codex 可在会话页底部继续对话（服务器需安装对应 CLI）；Grok、Oh My Pi、Gemini 与 Antigravity（CLI 会话）提供续聊命令，请在服务器的对应项目目录执行。

Codex 使用本机/服务器上的 `codex app-server` 原生 `thread/fork`，按持久化轮次定位分叉点，并核对新会话的历史边界。旧版 CLI 忽略指定轮次参数时，仅对新分叉执行原生回退并再次验证；无法可靠定位的记录会明确报错，请刷新会话或升级 CLI。回退记录在原始日志中保留，消息视图不会将已回退的轮次作为有效历史展示。

Grok 保留完整原始聊天记录及提示词上下文，重新生成会话 ID、摘要计数和请求标识。缺失祖先、损坏的中间记录或失效的分叉定位会报错，不会退化成仅复制可见文本。

Web API：`POST /api/sessions/fork`，JSON 请求为 `{ source, originalFilePath, userMsgUuid }`，返回 `{ newSessionId, newFilePath, projectPath, projectId }`。接口复用现有认证及各来源的会话路径校验；Codex/Grok 的消息标识包含原始行定位及内容摘要，不依赖当前分页位置。

## 修复 thinking 块（Claude）

同一个 Claude 会话换供应商或中转站续聊时，可能报 400：

- `each thinking block must contain thinking`：新模型经官方 API 返回的思考块只有签名，`thinking` 为空，部分中转站拒收。
- `Invalid signature in thinking block`：思考块的签名来自另一个渠道。

入口在会话卡片和消息页的「⋯」菜单；打开含空 thinking 块的 Claude 会话时，顶部提示条可直接修复，也可选择「不再提示」。弹窗先预览将删除的块数、移除与修改的行数，确认后执行：

| 模式 | 删除内容 | 适用报错 |
|------|----------|----------|
| 只删除空 thinking（默认） | `thinking` 为空的思考块 | `each thinking block must contain thinking` |
| 删除全部 thinking | 全部 `thinking` 与 `redacted_thinking` 块 | 另含 `Invalid signature in thinking block` |

历史轮次的 thinking 不进入模型上下文，删除后对话内容不变。Claude Code 把一条回复的各内容块分行记录；某行只剩 thinking 时整行删除，并把子记录的 `parentUuid` / `logicalParentUuid` / `leafUuid` 改接到它的父记录，会话链不断开。未改动的行原样写回。

修复直接改写原会话文件，会话 ID 和续聊命令不变；改写前原文件备份到应用数据目录的 `repair-backups/<项目>/<会话>.<时间>.jsonl`，需要还原时把它复制回原目录并改回 `<会话>.jsonl`。改写期间文件被修改、末行未写完或存在损坏行时放弃修复，并提示先退出正在使用该会话的 Claude Code。子代理记录（`subagents/`）不在修复范围内。「删除全部 thinking」后查看器中也不再显示这些思考内容。

Web API：`POST /api/sessions/repair-thinking`，请求 `{ source, filePath, mode: "empty" | "all", apply }`，`apply: false` 只返回预览统计；仅支持 `source: "claude"`。

## 全局搜索

输入新词、清空搜索、切换数据源或匹配范围会使旧搜索结果失效，较早请求的迟到响应不会覆盖当前结果。搜索失败时显示错误，可按当前关键词与范围重试。

跨项目标签的空结果也会缓存，打开无标签的数据源不会反复请求。读取标签失败时，页面提供“重试”；切换来源会清空旧来源的标签加载状态。

跨所有项目、所有会话全文搜索，搜索词同时命中会话别名和首条 Prompt（结果标注「会话名」区分）。会话先按原文、别名、标题和标签做一次预筛，命中后才完整解析，大量会话时也能较快返回。

- **两种视图**：消息模式（逐条匹配平铺）/ 会话模式（按会话分组，显示「X 条匹配 / 共 N 条」）
- 点击结果直接跳到第一条匹配处并高亮，无需手动翻找
- 关键词高亮、按标签筛选、悬停一键复制会话名

## Token 统计与花费分析

六种来源都提供统计，口径参考 [cc-switch](https://github.com/farion1231/cc-switch)。各来源的读取方式与计价规则：

| 来源 | 读取 | 计数规则 |
|------|------|---------|
| **Claude** | 主会话 + `<会话>/subagents/`（含 `workflows/wf_*`）下的子代理会话 | 按 API 消息 id 去重：流式写出的多行、resume / fork 复制进新会话的历史都只计一次，优先取带 `stop_reason` 的最终行；跳过全零用量行（如 `<synthetic>`）；1 小时缓存写入按 2× 输入价 |
| **Codex** | `sessions/` 与 `archived_sessions/`，含 `.jsonl.zst` 压缩会话（同一线程多种形态只读一次） | 优先用每次请求的 `last_token_usage`，否则按累计高水位差分；限额刷新重发的重复快照计为 0；fork / 子代理线程开头重放的父线程历史不重复计入；补记只写在 `token_usage_record` 里的远程压缩用量；`cached_input_tokens` 从输入拆出按缓存价计费 |
| **Gemini CLI** | 会话文件中每条回复的 `tokens` | `input` 含缓存命中，拆出后按缓存价计费；思考 token 按输出计费 |
| **Antigravity** | 转录中每个规划步骤的用量 | 输入不含缓存、输出已含思考，按面值计入；模型缺失时取用户切换模型的记录 |
| **Grok** | 会话目录（含 `archived_sessions`）中 `updates.jsonl` 的 `turn_completed` | 每轮按模型面值入账，不做相邻差分；`inputTokens` 含缓存读取；优先采用 CLI 自报的 `costUsdTicks`，`grok-4.x-build` 按 `grok-4.x` 计价 |
| **Oh My Pi** | assistant / toolResult 消息、compaction、branch_summary 与 `model_usage` 记录 | 输入不含缓存；优先采用会话记录的费用；子代理用量计入所属会话 |

工具自报的完整费用优先于本地价格；只有部分费用（下限）时按本地价格计算，本地没有价格才采用该下限。

Claude 增量统计按文件长度和高精度修改时间判断变化，同秒追加也会在下一次缓存刷新时重新扫描；读取过程中仍在变化的文件会留待后续刷新。升级后旧统计缓存自动重建一次，不修改原会话。

Codex Desktop 直连会话的账单按会话列表中的日期项目归组。分叉重放父会话历史时，匹配到的前缀内的上下文压缩用量不重复计入；找不到父会话时保留子会话的完整记录。升级到 v4 用量缓存后首次访问会重新解析旧数据。

汇总会话总数、请求总数、未缓存 Input / Output / Cache 读写 Token 用量、**累计 USD 花费**与**缓存命中率**，提供每日（或按小时）用量柱状图、花费趋势、缓存命中率走势、项目花费排行、按模型分组消耗。

- **逐请求账单（`/stats/requests`）**：虚拟滚动表格列出每条 assistant 请求的 token / 耗时 / cost，支持项目 / 模型 / 起止日期筛选，URL 参数可分享；点击行直接跳到对应消息。每页 500 条，底部可前后翻页并查看当前范围、总数与页码；翻页失败保留当前页并可重试目标页，筛选、来源或时区变化后回到第一页。
- **Codex 模型计价**：按各轮 `turn_context.model`、`thread_settings_applied` 或快照自带的模型名估算费用（去掉 `provider/` 前缀与日期后缀），会话中途切换模型时分别统计。缺失模型的用量显示为 `unknown` / 未定价，不将 Provider 名称视作模型。
- **统计缓存**：Claude 统计缓存与 Codex 用量缓存都持久化在应用配置目录（`stats-cache.json`、`codex-usage-cache.json`），只重新解析变化的文件；Codex 压缩会话边读边解压并并行解析，首次扫描大量压缩会话约需数十秒，之后读取磁盘缓存。Gemini / Antigravity / Grok / Oh My Pi 的用量在进程内按文件缓存。缓存不保存时区聚合，切换时区即时重算。
- **会话级账单徽标**：消息页「⋯」菜单中显示本会话累计 cost + 请求次数（Claude 含该会话的子代理），点击查看逐请求账单，「复制 Markdown」一键导出表格
- **项目花费排行 Top10**：水平柱状图按 cost 降序，点击柱形跳到该项目的逐请求账单
- **缓存命中率走势**：按模型分线 + 60% 经验参考线，Legend 改为可点选 chip 切换显示 / 隐藏曲线
- **「今天」自动按小时聚合**：单日筛选时图表自动切换为 24 小时桶视图，避免单点死图
- **模型价格**：价格来自 [LiteLLM](https://github.com/BerriAI/litellm) 社区价格表，覆盖 Claude、GPT、Grok、Gemini、DeepSeek、通义、Kimi、GLM 等模型。`npm run sync-prices` 生成随版本发布的快照 `crates/session-core/data/model-prices.json`；「设置 → 模型价格」可开启在线更新，每天下载一次并保存在应用目录的 `pricing/`，失败时继续使用原数据。表中没有的 Claude / GPT 模型使用内置官方价格。按模型区分缓存读取价（如 Opus 5.5 为 0.05×）、5 分钟 / 1 小时缓存写入价（1.25× / 2×），以及长上下文阶梯价（如 Haiku 5.5 超过 10 万、GPT-5.4 超过 27.2 万 Token）
- **未定价模型**：价格来源中都没有的模型明确显示「未定价」，不再把未知费用显示成 `$0`
- **性能**：进程内常驻 cache + Singleflight 节流 + 异步落盘 + Compact schema，57MB 大 cache 用户进入 Stats 页从 4-8 秒降到 ~50ms

## 显示设置

- 界面默认使用简体中文。在左下角「设置 → 显示设置 → 界面语言 / Language」选择 **English** 可立即切换英文，选择会保存在当前浏览器/桌面 WebView 的本地存储，重启后沿用；首次启动不根据系统语言自动切换。
- 中英文覆盖应用界面、弹窗、提示和相对时间。会话原文、项目名、自定义标签以及 CLI/服务器返回的原始诊断保留原样。语言和时区独立设置。
- 时区默认跟随用户系统，也可在「设置 → 显示设置」中选择浏览器支持的 IANA 时区；消息、账单、搜索结果、会话列表、管理页面以及统计日期筛选统一使用该时区
- 时区偏好保存在浏览器本地，不改变 JSONL 中的 UTC 原始时间；切换后统计数据会按新时区立即重新分日

## 应用内更新

| 安装方式 | 更新行为 |
|---------|---------|
| **安装版** (MSI/NSIS/DMG/DEB) | 应用内一键下载 + 自动安装 + 重启 |
| **便携版** (Windows Portable ZIP) | 检测到新版后引导跳转 GitHub Release 下载 |

- 启动约 1.5 秒后自动检查，发现新版直接打开更新详情弹窗，展示当前版本、最新版本和可滚动的 Markdown 更新说明；未提供说明时会明确提示。
- 「设置 → 更新检查」可手动检查或重新打开详情。手动检查也会显示已是最新版本或检查失败的结果。
- 「稍后更新」或关闭弹窗仅暂时收起；「忽略此版本」会停止该版本的自动提醒，仍可手动检查并查看详情。
- 安装版在详情弹窗内展示下载进度、安装状态和失败信息，确认更新后下载所展示的版本并重启；便携版通过「前往下载」打开该版本的 GitHub Release 页面。

## CLI 对话

侧边栏「新建对话」进入，选工作目录后即可在应用内直接和 Claude Code 或 Codex CLI 对话，无需切到终端。对话通过本机（或 Web 服务所在机器）安装的 CLI 执行，入口会自动检测对应 CLI 是否已安装；未检测到时可直接跳到「设置 → 对话设置」。Grok、Oh My Pi、Gemini 与 Antigravity 请使用终端续聊。

- 首轮回复完成后自动转入该会话的会话页，之后在底部常驻的输入框里继续；已有会话同样在会话页底部直接续聊，也可以选中文字「回复」引用
- 流式输出，实时渲染 AI 回复（Markdown + 代码高亮）
- **工具调用专用查看器**：Read（高亮 + 行号）、Edit（逐行 Diff，内容过大或计算超限时可分别展开完整新旧原文）、Write（预览）、Bash（终端风格）、Grep/Glob
- 对话按轮次分组（显示轮次编号与 token 用量），header 累计 token、每条消息分项明细
- 超过 30 轮自动虚拟滚动，长对话不卡
- 自动记住上次模型、续聊历史会话时自动匹配原会话模型；`/model` 或 `Ctrl+K` 切换模型
- Web 服务默认不允许客户端请求「跳过权限」或传入自定义 API Key / Base URL，需服务端显式开启（见上方参数表）

Codex 多窗格对话按线程分发通知；已关闭或未订阅线程的迟到事件不会进入其他会话。

Codex 通知积压超过缓冲上限或 app-server 退出时，受影响的流会明确报错并结束等待，可重新加载会话恢复。单个慢订阅不会阻塞其他正常订阅。

启动期间点击取消也会保留取消请求；Codex 只中断该任务在原运行实例中创建的 turn，同一实例的同一线程同时只能有一个发送任务。Web 聊天连接断开时，界面会结束该连接的全部活动流，服务器取消并等待关联任务退出，不支持脱离连接继续后台运行。取消失败或 CLI 未确认停止时会返回错误。

聊天失败或取消后保留当前输入、已收到的内容和错误信息。成功回复仅在确认出现在历史窗口后清理临时显示；历史刷新失败或仍浏览较早的历史窗口时继续保留。离开聊天页面或切换会话时会取消仍活动的任务，并撤销未发出的延时续聊。

## Skills 浏览 / 导入 / 删除

在左侧窄栏选中一个来源后，右侧面板的「Skills」进入该来源的 Skills 页；Claude 的会话页顶部另外内嵌一个可折叠的 Skills 面板。各来源读取自己的目录，和 cc-switch 一致：

| 来源 | 目录 | 可写 |
|------|------|------|
| **Claude Code** | `~/.claude/skills/`（**跟随符号链接**，正确收录 `lark-*` 等软链） | ✅ |
| **Codex** | `~/.codex/skills/` | ✅ |
| **Gemini CLI** | `~/.gemini/skills/` | ✅ |
| **Antigravity** | `~/.gemini/config/skills/` | ✅ |
| **Grok** | `$GROK_HOME/skills/`（默认 `~/.grok/skills/`） | ✅ |
| **Oh My Pi** | OMP agent 目录下的 `skills/`（默认 `~/.omp/agent/skills/`） | ✅ |
| **共享（每个来源下单独一组）** | `~/.agents/skills/`，cc-switch 等工具分发 skill 的统一存储 | 只读 |
| **插件（仅 Claude）** | `~/.claude/plugins/{marketplaces,cache}/**/SKILL.md`（按 name 去重） | 只读 |
| **项目级（仅 Claude）** | `<当前项目>/.claude/skills/`（取应用内正在浏览项目的真实路径） | ✅ |

- **查看全文**：点击任一 skill 弹窗渲染完整 `SKILL.md`（Markdown，自动剥离 frontmatter），可复制路径
- **导入压缩包**：选作用域（全局 / Claude 的项目）+ 选 `.zip` + 可勾「覆盖同名」；自动识别根级 `SKILL.md`（整包为一个 skill）或多个 `<子目录>/SKILL.md`（逐个导入），内置 zip-slip 防护
- **跨机同步**（仅 Claude）：显式选择源 `session-web` 和目标 `session-web`，预览全局 Skill 的新增/冲突项后逐项同步；同名覆盖前自动备份，写入后逐文件校验，失败则恢复旧版本
- **删除**（各来源自己的目录；插件与共享目录不动）：悬停删除 + 二次确认；**符号链接只移除链接、保留原始文件**，真实目录永久删除并提示不可恢复
- 在 Skills 页切换来源会停留在 Skills 页，方便对比不同 CLI 的 skills

跨机 Skill 备份保存在目标机器应用目录的 `skill-backups/`。当前只同步 Claude 的全局 Skill；其他来源的 Skill 与各来源的项目级 Skill 暂未接入。

Skill 与 MCP 同步预览绑定当前源、目标节点。切换任一节点后必须等待新预览完成；执行同步时固定节点选择，避免旧预览或重复提交写入错误配置。

## MCP 与插件跨机配置

Skills 页面中的「MCP / 插件」支持比较两个 `session-web` 节点的配置：

- **MCP**：读取 Claude `~/.claude.json` 的 `mcpServers` 与 Codex `~/.codex/config.toml` 的 `mcp_servers`，支持新增和显式覆盖
- **默认脱敏**：不传输名称匹配 `TOKEN`、`SECRET`、`PASSWORD`、`API_KEY`、`PRIVATE_KEY`、`AUTH` 的字段，也不传输 Bearer/Basic 凭据、URL 内嵌凭据、认证文件路径和机器绝对路径
- **目标保护**：覆盖时保留目标节点已有敏感字段；配置在预览后发生变化会拒绝写入，写入前完整备份到 `ai-session-viewer/config-backups/`
- **插件**：只预览 marketplace 与已安装插件的逻辑名称、版本和安全来源标识；不复制 cache、安装目录、下载产物或认证信息

插件声明目前只读，因为项目还没有稳定的跨版本插件安装 API；目标节点需通过自己的 Claude/Codex 插件安装流程完成安装。

## 无效项管理

侧边栏「无效项管理」按项目分组扫描异常数据（无效项目 = 路径不存在；无效会话 = 消息数为 0），批量勾选后统一清理，桌面端与 Web 端都移入回收站，可恢复。

> Codex 数据源当前仅支持清理无效会话，不支持删除无效项目索引。Antigravity 的回收站式清理不可用，此入口只读展示；CLI 会话请在会话列表中删除（永久删除）。

## Codex Provider 同步

同步、切换及克隆必须先成功保存所需备份，再修改源数据；备份失败会中止操作。切换备份保留修改前的 `config.toml`，并记录其原先不存在的状态，恢复时可回到隐式默认配置。多文件写入失败后仍需从备份恢复，不承诺跨文件自动事务回滚。

仅 Codex 数据源可见。切换 Codex 供应商后，老 rollout 文件和 `state_5.sqlite` 还指向旧 provider，导致 Codex Desktop / `/resume` 看不到历史会话。本工具一键追平：

- **状态总览**：按 provider 列出 `~/.codex/sessions/`、`~/.codex/archived_sessions/`、SQLite `threads` 表的分布与不一致计数，并扫出含 `encrypted_content` 的危险会话
- **同步 / 切换**：改 rollout 首行 `payload.model_provider`、SQLite 三类 update（model_provider / has_user_event / cwd 单事务）、规范化 `.codex-global-state.json` 的 Windows verbatim 路径；切换还会改写 `config.toml` 顶层 `model_provider`
- **备份与恢复**：每次写之前完整拷贝 SQLite/config/global-state 到 `~/.codex/backups_state/provider-sync/<时间戳>/`，rollout 改动只记首行原文 + mtime；恢复时可勾选粒度（config / db / sessions / global-state 各自独立开关）
- **修复旧会话**：在第三方登录与官方登录之间切换后，`config.toml` 里可能已没有旧会话记录的 provider 定义，Codex 打开旧会话会报 ``Model provider `custom` not found``。页面列出会话（rollout / 归档 / SQLite）引用、但既非内置也未在 `[model_providers.*]` 定义的 provider，并在 `config.toml` 末尾追加兼容定义：默认沿用当前 OpenAI 登录与默认地址（`wire_api = "responses"`、`requires_openai_auth = true`，不写 `base_url`），也可复制一个已配置 provider 的设置。只追加、不改动已有行，写入前校验 TOML 并检查文件未被并发修改；会话文件、SQLite 和登录信息不动；修复前备份 `config.toml`，可在备份历史中恢复

> 含加密内容的会话即使同步成功，"继续对话"或 compact 仍可能报 `invalid_encrypted_content` — 若需可靠续聊，请切回原 provider。

## 会话迁移（跨机导出 / 导入）

侧栏「工具 → 会话迁移」，用于把一台电脑上的会话整体搬到另一台：

- **导出**：勾选数据源（六种来源都可导出），每个数据源可选「全部项目」或指定项目，打包成一个 `.zip`。包内是原始会话文件（Claude 的子代理 / 工具结果目录、项目 memory、`sessions-index.json`；Codex 的 rollout、归档会话、`state_5.sqlite` 中对应的 `threads` 记录、`session_index.jsonl` 会话名；Gemini CLI 的 `chats/` 会话；Antigravity 的 `brain/<会话ID>/` 目录与 annotations），以及本应用的别名、标签和收藏。边读边写，GB 级数据也不会占满内存，可随时取消
- **导入**：选中 `.zip` 后先预览每个项目的会话数、本机是否已存在同名会话、原项目路径在本机是否存在。路径不同时可填写本机目录，会话中记录的工作目录（`cwd`）随之改写，Claude 项目目录名也按新路径重新编码，以便在本机续聊；消息正文不改动
- **Gemini CLI**：会话放回 `~/.gemini/tmp/<项目>/chats/`，并补登记 `.project_root` 与 `~/.gemini/projects.json`（已登记的不改动），`gemini --resume` 可直接找到；改到其他本机目录时，会话头部的 `projectHash` 随新路径重新计算。目标目录名已被其他项目占用时改用 `<名称>-2` 等
- **Antigravity 仅导出备份**：它的会话还登记在 Antigravity 自己正在使用的数据库（`conversation_summaries.db`）和 `conversations/` 目录中，这些是内部格式，外部写入可能损坏它的数据；只放回转录文件的话，`agy --resume` 和 IDE 都找不到这些会话。因此导入预览中 Antigravity 显示为「不可导入」并说明原因，导入时跳过；备份可用于存档，或解压后查看转录内容
- **冲突**：同一会话已存在时默认跳过；选择覆盖时，本机原文件先移入应用目录的 `transfer/backups/<时间戳>/`
- **安全**：导入前校验清单中的每个路径，拒绝绝对路径、`..` 与链接，写入位置限定在各数据源目录内；逐文件校验大小，单个会话写入失败会回滚，不影响其他会话

桌面端通过系统对话框直接读写本地文件。Web 端上传和下载都流式进行；服务器上的临时上传与导出文件保存在应用目录的 `transfer/` 下，超过 24 小时自动清理。

### 项目搬家（本机）

同一页面的「项目搬家」用于在本机把项目文件夹换个位置（改名、整理目录），并让各 AI 工具里的会话跟过去。填写原目录与新位置后先预览影响，再选择由本工具移动文件夹（需在同一磁盘分区）或「文件夹已手动移动」只更新记录：

- **Claude**：`~/.claude/projects/<编码路径>` 重命名为新路径的编码（新目录已存在时合并，同名文件保留原位置），会话 `cwd`、`sessions-index.json`、`~/.claude.json` 中的项目设置与 `history.jsonl` 的项目字段一并更新
- **Codex**：rollout 中的 `cwd`、`state_5.sqlite` 的 `threads.cwd`、`config.toml` 的 `[projects."<路径>"]` 信任设置、`.codex-global-state.json` 的工作区列表
- **Grok / Oh My Pi**：会话中的 `cwd`；按路径命名的项目目录可验证时一并改名
- **收藏**：按会话实际移动和改写结果分别更新文件路径与项目归属。取消后未处理的会话、合并时跳过的 Claude 同名文件保留原收藏位置。

原目录的子目录项目一起搬走；消息正文不改动。执行前把各工具的配置与索引文件备份到应用目录的 `transfer/backups/relocate-<时间戳>/`；每一步都可重复执行，中途取消或失败后选择「文件夹已手动移动」再执行即可补完，需要撤销时把新位置再搬回原目录。执行前请退出正在使用该项目的 AI 工具和编辑器。

> 会话可能包含代码、命令输出和密钥，请妥善保管导出文件。Codex 会话导入后可正常查看；含加密推理内容的会话换账号或 provider 后续聊可能报 `invalid_encrypted_content`。

## 实时刷新

新会话创建、会话更新时自动刷新界面。桌面端与 Web 端会收集防抖窗口内的全部变化路径，去重后批量刷新对应项目，不会因密集写入遗漏事件；持续写入设有最长批次时间，兼顾实时性与刷新频率。桌面端另有每 10 分钟一次的静默安全刷新。

两端每 5 秒检查配置的数据源根目录（六种来源，Antigravity 含 IDE 与 CLI 等多个 `brain/` 目录），启动后才创建或被删除重建的目录会重新注册监听。恢复监听时刷新对应来源及已打开的会话，覆盖监听空档内已写入的文件；普通文件事件仍按路径增量刷新。监听范围限于数据源根目录。

## 数据安全

- **应用目录**：本应用自己的数据（收藏 `bookmarks.json`、回收站、只读来源的别名与标签、价格表、统计缓存、迁移与配置备份、写锁）统一放在 `ai-session-viewer` 目录：Windows 为 `%APPDATA%\ai-session-viewer`，Linux 为 `~/.config/ai-session-viewer`，macOS 为 `~/Library/Application Support/ai-session-viewer`。改名前的 `~/.claude-code-viewer/` 与 `~/.session-viewer-bookmarks.json` 会在桌面端或 Web 端启动时自动搬入该目录并删除旧位置；两边都有的回收站清单和收藏逐条合并，其他同名文件保留较新的一份。搬运中途失败时旧数据保持原样，下次启动继续。
- **并发保存**：收藏、回收站清单和会话 metadata 通过应用目录的 `state-write-lock.sqlite` 协调同用户的桌面与 Web 进程，覆盖完整读改写和关联文件移动。等待写锁超过 5 秒会报错，可稍后重试；运行期间不要删除该锁文件。
- **原子写入**：收藏、回收站清单和会话 metadata 使用同目录唯一临时文件与原子替换。只有文件不存在时才按空数据处理；损坏或不可读文件会阻止写入，避免覆盖原数据。锁不协调外部编辑器，也不提供跨多个数据文件的整体自动回滚。
- **软删除回收站**：删除会话 / 项目 / 清理空项目均移入回收站，可随时恢复；Codex、OMP、Grok 与 Gemini 删除整个项目时合并为一条记录；「扫描孤儿目录」对 Claude 将孤儿 UUID 目录移入回收站，对 Codex 直接删除空日期目录
- **标签和别名**：新回收条目随会话保存已有的查看器元数据，整组回收时按批次处理。还原时优先保留同一会话后续写入的元数据。旧清单仍可读取，但无法补回旧版本已删除且未保存的元数据。
- **跨盘回收**：完整复制后若原目录清理失败，错误信息会标明保留副本的位置。该副本可能尚未登记在回收站列表中，请先按提示路径核对文件，再处理残留目录。
- **删除校验**：桌面端与 Web 端共用同一套校验，删除前确认文件位于该数据源目录内，并属于所选项目与会话
