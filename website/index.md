---
layout: home
title: AI Session Viewer
titleTemplate: AI 编程会话浏览器

hero:
  name: AI Session Viewer
  text: AI 编程会话，一处浏览
  tagline: 统一查看 Claude Code、Codex CLI、Grok CLI、Oh My Pi、Gemini CLI 与 Antigravity 的本地会话。全文搜索、Token 与花费统计、一键续聊，只读本机文件，不上传任何数据。
  actions:
    - theme: brand
      text: 免费下载
      link: '#download'
    - theme: alt
      text: 快速开始
      link: /start
    - theme: alt
      text: GitHub
      link: https://github.com/zuoliangyu/AI-Session-Viewer

features:
  - icon: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="m12 2 9 5-9 5-9-5 9-5Z"/><path d="m3 12 9 5 9-5"/><path d="m3 17 9 5 9-5"/></svg>'
    title: 六种来源统一浏览
    details: Claude Code、Codex CLI、Grok CLI、Oh My Pi、Gemini CLI 与 Antigravity 的会话按项目整理，在侧栏一键切换。
    link: /guide/features#六种数据源
    linkText: 数据源
  - icon: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/><path d="M8 9h8"/><path d="M8 13h5"/></svg>'
    title: 完整还原对话
    details: Markdown 与代码高亮，Read、Edit、Bash 等工具调用分别渲染，Edit 直接显示 Diff；长会话用提问目录和位置条跳转。
    link: /guide/features#消息详情
    linkText: 消息详情
  - icon: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 3v18h18"/><path d="M8 17v-5"/><path d="M13 17V8"/><path d="M18 17v-3"/></svg>'
    title: 搜索与花费统计
    details: 跨项目、跨来源全文搜索，结果直达对应消息；按日期、模型和项目统计 Token 与花费，支持逐请求账单。
    link: /guide/features#token-统计与花费分析
    linkText: 统计口径
  - icon: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="m4 17 6-6-6-6"/><path d="M12 19h8"/></svg>'
    title: 续聊与分叉
    details: 一键在终端恢复会话，或从任意一次提问分叉出新会话；Claude 与 Codex 可直接在应用内继续对话。
    link: /guide/features#恢复会话
    linkText: 恢复与分叉
  - icon: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z"/></svg>'
    title: 修复 thinking 块
    details: 切换供应商后续聊报 400（each thinking block must contain thinking）？一键清理异常的 thinking 块，会话 ID 不变，改写前自动备份。
    link: /faq
    linkText: 解决办法
  - icon: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="3" width="20" height="14" rx="2"/><path d="M8 21h8"/><path d="M12 17v4"/></svg>'
    title: 桌面端与 Web 版
    details: Windows / macOS / Linux 桌面应用；无 GUI 的服务器可运行 session-web，在浏览器中访问，支持多机节点。
    link: /guide/deployment
    linkText: 部署说明
---

<section class="asv-home-section">
  <div class="asv-section-head">
    <h2>界面预览</h2>
    <p>演示数据均为虚构，点击图片可放大查看。</p>
  </div>
  <GalleryGrid />
</section>

<section class="asv-home-section">
  <div class="asv-section-head">
    <h2>支持的工具</h2>
    <p>直接读取各 CLI 写在本机的会话文件，无需登录或配置。</p>
  </div>
  <div class="asv-source-grid">
    <div class="asv-source-card">
      <h3>Claude Code</h3>
      <p>浏览、搜索、导出、分叉、应用内续聊，以及修复 thinking 块。</p>
      <code>~/.claude/projects/</code>
    </div>
    <div class="asv-source-card">
      <h3>Codex CLI</h3>
      <p>浏览、搜索、导出、分叉、应用内续聊，Turn / Step 轨迹视图。</p>
      <code>~/.codex/sessions/</code>
    </div>
    <div class="asv-source-card">
      <h3>Grok CLI</h3>
      <p>浏览、搜索、导出、分叉与终端续聊，逐轮用量统计。</p>
      <code>~/.grok/sessions/</code>
    </div>
    <div class="asv-source-card">
      <h3>Oh My Pi</h3>
      <p>浏览、搜索、导出、分叉与终端续聊，子代理用量计入会话。</p>
      <code>~/.omp/agent/sessions/</code>
    </div>
    <div class="asv-source-card">
      <h3>Gemini CLI</h3>
      <p>浏览、搜索、导出、删除、跨机迁移与终端续聊。</p>
      <code>~/.gemini/tmp/</code>
    </div>
    <div class="asv-source-card">
      <h3>Antigravity</h3>
      <p>IDE 与 CLI 会话的浏览、搜索与导出；CLI 会话可续聊。</p>
      <code>~/.gemini/antigravity*/brain/</code>
    </div>
  </div>
</section>

<section id="download" class="asv-home-section">
  <div class="asv-section-head">
    <h2>下载</h2>
    <p>安装后打开即可使用，应用会自动扫描本机的会话目录。</p>
  </div>
  <DownloadGrid />

  <div class="asv-notice-strip">

**数据只在你的电脑上**：应用只读取本机的会话文件，不需要账号，也不会上传会话内容。删除、标签、修复等写操作只在你点击时执行，删除的会话先进入回收站。第一次使用请看[快速开始](/start)，遇到问题先查[常见问题](/faq)。

  </div>
</section>
