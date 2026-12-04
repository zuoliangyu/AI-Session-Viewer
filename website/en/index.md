---
layout: home
title: AI Session Viewer
titleTemplate: Browser for AI coding sessions

hero:
  name: AI Session Viewer
  text: All your AI coding sessions, in one place
  tagline: One viewer for local sessions from Claude Code, Codex CLI, Grok CLI, Oh My Pi, Gemini CLI and Antigravity. Full-text search, token and cost statistics, one-click resume. Reads local files only and uploads nothing.
  actions:
    - theme: brand
      text: Download for free
      link: '#download'
    - theme: alt
      text: Get started
      link: /en/start
    - theme: alt
      text: GitHub
      link: https://github.com/zuoliangyu/AI-Session-Viewer

features:
  - icon: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="m12 2 9 5-9 5-9-5 9-5Z"/><path d="m3 12 9 5 9-5"/><path d="m3 17 9 5 9-5"/></svg>'
    title: Six sources, one viewer
    details: Sessions from Claude Code, Codex CLI, Grok CLI, Oh My Pi, Gemini CLI and Antigravity, grouped by project. Switch sources from the sidebar.
    link: /en/guide/features#six-sources
    linkText: Sources
  - icon: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/><path d="M8 9h8"/><path d="M8 13h5"/></svg>'
    title: The whole conversation
    details: Markdown and syntax highlighting; Read, Edit, Bash and other tool calls each get their own view, and Edit calls show a diff. Jump around long sessions with the prompt outline and position bar.
    link: /en/guide/features
    linkText: Message view
  - icon: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 3v18h18"/><path d="M8 17v-5"/><path d="M13 17V8"/><path d="M18 17v-3"/></svg>'
    title: Search and cost statistics
    details: Full-text search across projects and sources, with results that open the exact message. Tokens and cost by day, model and project, down to per-request bills.
    link: /en/guide/features
    linkText: How it is counted
  - icon: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="m4 17 6-6-6-6"/><path d="M12 19h8"/></svg>'
    title: Resume and fork
    details: Resume a session in your terminal with one click, or fork a new session from any prompt. Claude and Codex sessions can continue right inside the app.
    link: /en/guide/features
    linkText: Resume and fork
  - icon: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z"/></svg>'
    title: Repair thinking blocks
    details: Resuming fails with 400 ("each thinking block must contain thinking") after switching providers? Clean up the broken thinking blocks in one click; the session ID stays and a backup is made first.
    link: /en/faq
    linkText: See the fix
  - icon: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="3" width="20" height="14" rx="2"/><path d="M8 21h8"/><path d="M12 17v4"/></svg>'
    title: Desktop and web
    details: Desktop apps for Windows, macOS and Linux. On a headless server, run session-web and open it in a browser, with multi-node support.
    link: /en/guide/deployment
    linkText: Deployment
---

<section class="asv-home-section">
  <div class="asv-section-head">
    <h2>A quick look</h2>
    <p>All demo data is fictional. Click a screenshot to enlarge it.</p>
  </div>
  <GalleryGrid />
</section>

<section class="asv-home-section">
  <div class="asv-section-head">
    <h2>Supported tools</h2>
    <p>Reads the session files each CLI writes on your machine. No sign-in, no setup.</p>
  </div>
  <div class="asv-source-grid">
    <div class="asv-source-card">
      <h3>Claude Code</h3>
      <p>Browse, search, export, fork, chat in the app, and repair thinking blocks.</p>
      <code>~/.claude/projects/</code>
    </div>
    <div class="asv-source-card">
      <h3>Codex CLI</h3>
      <p>Browse, search, export, fork, chat in the app, and the turn / step trace view.</p>
      <code>~/.codex/sessions/</code>
    </div>
    <div class="asv-source-card">
      <h3>Grok CLI</h3>
      <p>Browse, search, export, fork and resume in the terminal, with per-turn usage.</p>
      <code>~/.grok/sessions/</code>
    </div>
    <div class="asv-source-card">
      <h3>Oh My Pi</h3>
      <p>Browse, search, export, fork and resume; sub-agent usage counts toward the session.</p>
      <code>~/.omp/agent/sessions/</code>
    </div>
    <div class="asv-source-card">
      <h3>Gemini CLI</h3>
      <p>Browse, search, export, delete, migrate between machines and resume.</p>
      <code>~/.gemini/tmp/</code>
    </div>
    <div class="asv-source-card">
      <h3>Antigravity</h3>
      <p>Browse, search and export IDE and CLI sessions; CLI sessions can be resumed.</p>
      <code>~/.gemini/antigravity*/brain/</code>
    </div>
  </div>
</section>

<section id="download" class="asv-home-section">
  <div class="asv-section-head">
    <h2>Download</h2>
    <p>Open the app after installing; it finds your local session folders automatically.</p>
  </div>
  <DownloadGrid />

  <div class="asv-notice-strip">

**Your data stays on your computer**: the app only reads local session files, needs no account and never uploads session content. Deleting, tagging or repairing only happens when you click, and deleted sessions go to a recycle bin first. New here? Read [Get started](/en/start), or check the [FAQ](/en/faq).

  </div>
</section>
