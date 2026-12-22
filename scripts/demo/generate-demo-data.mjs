#!/usr/bin/env node
// Generate a fully fictional demo HOME directory for AI Session Viewer
// screenshots. Every project, person, prompt and token count below is invented;
// nothing is copied from real session data.
//
// Usage:
//   node scripts/demo/generate-demo-data.mjs <outDir> [--home <dir>] [--workspace <dir>]
//
// The paths recorded inside the data default to the Docker layout below. To run
// the web server directly on Linux with HOME=<outDir>, pass --home <outDir> and
// --workspace <outDir>/demo-workspace/projects (smoke.mjs does this).
//
// Creates (wiping and recreating only these on every run):
//   <outDir>/.claude  .codex  .grok  .omp  .gemini      session data of the six sources
//   <outDir>/.config/ai-session-viewer                 bookmarks + tags/aliases of read-only sources
//   <outDir>/demo-workspace/projects/<name>            fake project folders (so paths "exist")
//
// Run the published web server against it (Linux container, HOME=/root):
//   docker run --rm -d --name asv-demo -p 3917:3000 -e ASV_TOKEN=demo \
//     -v <outDir>:/root -v <outDir>/demo-workspace:/home/demo \
//     ghcr.io/zuoliangyu/ai-session-viewer-web:3.7.0
// (Git Bash: prefix with MSYS_NO_PATHCONV=1 and use E:/... style paths.)
//
// Only Node built-ins are used (22.15+ for zstd). Output is deterministic
// (seeded PRNG, fixed clock).

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { parseArgs } from "node:util";
import zlib from "node:zlib";

// ── Settings ──────────────────────────────────────────────────────────────

const { values: OPTIONS, positionals } = parseArgs({
  allowPositionals: true,
  options: { home: { type: "string" }, workspace: { type: "string" } },
});
const OUT = path.resolve(positionals[0] ?? ".tmp-demo-home");
/** HOME of the server that reads the data. */
const HOME = OPTIONS.home ?? "/root";
/** Fictional project root as the server sees it (demo-workspace/projects). */
const WS = OPTIONS.workspace ?? "/home/demo/projects";
/** "Now" for the demo: 2026-12-04 10:30 Asia/Shanghai. */
const NOW_LOCAL = { y: 2026, m: 12, d: 4 };
const TZ_OFFSET_H = 8;
const OWNED = [".claude", ".codex", ".grok", ".omp", ".gemini", path.join(".config", "ai-session-viewer"), "demo-workspace"];
const MARKER = ".asv-demo-home";

// ── Deterministic helpers ─────────────────────────────────────────────────

function mulberry32(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
const rand = mulberry32(20261204);
const ri = (min, max) => min + Math.floor(rand() * (max - min + 1));
const pick = (list) => list[Math.floor(rand() * list.length)];
const hex = (n) => Array.from({ length: n }, () => Math.floor(rand() * 16).toString(16)).join("");
const B62 = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const b62 = (n) => Array.from({ length: n }, () => B62[Math.floor(rand() * 62)]).join("");
function uuid() {
  const h = hex(32);
  const variant = (8 + Math.floor(rand() * 4)).toString(16);
  return `${h.slice(0, 8)}-${h.slice(8, 12)}-4${h.slice(13, 16)}-${variant}${h.slice(17, 20)}-${h.slice(20, 32)}`;
}
/** UUIDv7-style id whose prefix encodes the timestamp (Codex thread ids). */
function uuid7(ms) {
  const t = ms.toString(16).padStart(12, "0");
  const h = hex(20);
  return `${t.slice(0, 8)}-${t.slice(8, 12)}-7${h.slice(0, 3)}-${(8 + Math.floor(rand() * 4)).toString(16)}${h.slice(3, 6)}-${h.slice(6, 18)}`;
}

/** Epoch ms of a Beijing-time wall clock `daysAgo` days before the demo date. */
function local(daysAgo, hhmm) {
  const [hh, mm] = hhmm.split(":").map(Number);
  return Date.UTC(NOW_LOCAL.y, NOW_LOCAL.m - 1, NOW_LOCAL.d - daysAgo, hh - TZ_OFFSET_H, mm, ri(0, 59), ri(0, 999));
}
const iso = (ms) => new Date(ms).toISOString();
/** `YYYY-MM-DDTHH-MM-SS` in Beijing time (file names). */
function localStamp(ms) {
  const d = new Date(ms + TZ_OFFSET_H * 3600_000);
  const p = (n) => String(n).padStart(2, "0");
  return `${d.getUTCFullYear()}-${p(d.getUTCMonth() + 1)}-${p(d.getUTCDate())}T${p(d.getUTCHours())}-${p(d.getUTCMinutes())}-${p(d.getUTCSeconds())}`;
}
function localDateParts(ms) {
  const d = new Date(ms + TZ_OFFSET_H * 3600_000);
  const p = (n) => String(n).padStart(2, "0");
  return [String(d.getUTCFullYear()), p(d.getUTCMonth() + 1), p(d.getUTCDate())];
}
const encodeClaudePath = (p) => p.replace(/[^A-Za-z0-9]/g, "-");
const jsonl = (rows) => rows.map((row) => JSON.stringify(row)).join("\n") + "\n";
const F = "```";

/** `cat -n` style numbering used by Claude Code's Read tool. */
function numbered(text, from = 1) {
  return text
    .split("\n")
    .map((line, i) => `${String(i + from).padStart(6)}\t${line}`)
    .join("\n");
}

// ── File system helpers ───────────────────────────────────────────────────

function writeFile(file, content) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, content, "utf8");
}
function writeJson(file, value) {
  writeFile(file, JSON.stringify(value, null, 2) + "\n");
}
function setTime(file, ms) {
  const t = new Date(ms);
  fs.utimesSync(file, t, t);
}

function prepareOutDir() {
  const root = path.parse(OUT).root;
  if (OUT === root || OUT === path.resolve(os.homedir())) {
    throw new Error(`Refusing to use ${OUT} as the demo home`);
  }
  if (fs.existsSync(OUT)) {
    const entries = fs.readdirSync(OUT);
    const foreign = entries.filter((name) => name !== MARKER && name !== ".config" && !OWNED.includes(name));
    if (entries.length > 0 && !entries.includes(MARKER) && foreign.length > 0) {
      throw new Error(`${OUT} is not empty and was not created by this script (missing ${MARKER})`);
    }
  }
  fs.mkdirSync(OUT, { recursive: true });
  for (const name of OWNED) {
    fs.rmSync(path.join(OUT, name), { recursive: true, force: true });
  }
  writeFile(path.join(OUT, MARKER), "Generated by scripts/demo/generate-demo-data.mjs - fictional demo data.\n");
}

// ── Conversation model ────────────────────────────────────────────────────
//
// A session is written once in a neutral form and rendered by each source's
// writer:
//   { source, project, title, model, daysAgo, at, branch, tags, turns }
//   turn = { u: "user prompt", a: [step, ...] }
//   step = "plain reply" | { think, say, tools: [tool(name, input, result, isError)] }

function tool(name, input, result, isError = false) {
  return { name, input, result, isError };
}

/** 只有工具调用、没有文字的第一步，补一句开场白，避免“提问汇总”里出现“尚无可见回复” */
function leadIn(toolName, zh) {
  const lines = zh
    ? { Read: "我先看一下相关文件。", Grep: "我先搜一下用到的地方。", Glob: "我先找一下相关文件。", Bash: "我先跑一下看看现状。", Edit: "好的，我来改。", Write: "我新建这个文件。", shell: "我先跑一下看看现状。", apply_patch: "好的，我来改。" }
    : { Read: "Let me look at the relevant files first.", Grep: "Let me search for usages first.", Glob: "Let me find the relevant files.", Bash: "Let me check the current state first.", Edit: "Sure, making the change.", Write: "I'll create the file.", shell: "Let me check the current state first.", apply_patch: "Sure, making the change." };
  return lines[toolName] ?? (zh ? "好的，我来处理。" : "Sure, on it.");
}

/** Attach timestamps, ids and plausible token usage to a session. */
function expand(session) {
  const id = session.id ?? (session.source === "codex" ? null : uuid());
  let t = local(session.daysAgo, session.at);
  const start = t;
  // Agentic CLIs start every request with a large cached system prompt + tool
  // schema; Claude Code's is the biggest.
  const base = { claude: [22000, 30000], omp: [16000, 22000], codex: [12000, 18000] }[session.source] ?? [8000, 14000];
  let context = session.baseContext ?? ri(...base);
  let pending = 0;
  // 演示会话比真实会话短得多；按步数放大用量，让各会话的量级接近，统计图不会只有一根独高的柱子
  const totalSteps = session.turns.reduce((n, turn) => n + turn.a.length, 0);
  const scale = Math.min(8, Math.max(1, 36 / Math.max(totalSteps, 1)));
  const turns = session.turns.map((turn, turnIndex) => {
    if (turnIndex > 0) t += ri(50, 480) * 1000;
    const userTs = t;
    pending += turn.u.length + 40;
    const zh = /[一-龥]/.test(turn.u);
    const steps = turn.a.map((raw, stepIndex) => {
      let step = typeof raw === "string" ? { say: raw } : raw;
      if (stepIndex === 0 && !step.say && step.tools?.length) {
        step = { ...step, say: leadIn(step.tools[0].name, zh) };
      }
      t += ri(6, 38) * 1000;
      const ts = t;
      const tools = (step.tools ?? []).map((item) => {
        t += ri(1, 9) * 1000;
        return { ...item, id: null, resultTs: t };
      });
      const thinkLen = (step.think ?? "").length;
      const sayLen = (step.say ?? "").length;
      const toolInLen = tools.reduce((n, item) => n + JSON.stringify(item.input).length, 0);
      // Visible thinking is a summary; the billed reasoning is several times longer.
      const thinking = Math.round(thinkLen * 2.4) + (thinkLen ? ri(200, 900) : 0);
      const usage = {
        input: ri(2, 28),
        cacheRead: Math.round(context * scale),
        cacheWrite: Math.round((Math.round(pending * 1.3) + ri(300, 1600)) * scale),
        output: Math.round((thinking + Math.round(sayLen * 1.2 + toolInLen * 0.6) + ri(90, 420)) * Math.sqrt(scale)),
        thinking,
      };
      context += Math.round((usage.cacheWrite + usage.output) / scale);
      pending = tools.reduce((n, item) => n + Math.min(String(item.result).length, 6000), 0);
      return { think: step.think, say: step.say, tools, ts, usage };
    });
    return { user: turn.u, images: turn.images ?? [], ts: userTs, steps };
  });
  return { ...session, id, start, end: t, turns, cwd: `${WS}/${session.project}` };
}

function firstPrompt(session) {
  const text = session.turns[0].user;
  return text.length > 200 ? `${text.slice(0, 200)}…` : text;
}

// ── Claude Code ───────────────────────────────────────────────────────────

const CLAUDE_VERSION = "2.3.12";
const claudeMsgId = () => `msg_01${b62(22)}`;
const claudeReqId = () => `req_011C${b62(20)}`;
const claudeToolId = () => `toolu_01${b62(22)}`;
const signature = () => `Eu${b62(6)}${Buffer.from(hex(96), "hex").toString("base64")}`;

function writeClaude(sessions, projectAliases) {
  const projectsDir = path.join(OUT, ".claude", "projects");
  const byProject = groupBy(sessions, (s) => s.project);
  for (const [project, list] of byProject) {
    const cwd = `${WS}/${project}`;
    const encoded = encodeClaudePath(cwd);
    const dir = path.join(projectsDir, encoded);
    const indexEntries = [];
    const meta = { version: 1, sessions: {} };
    for (const s of list) {
      const rows = [];
      let parent = null;
      let count = 0;
      const base = () => ({
        parentUuid: parent,
        isSidechain: false,
        userType: "external",
        cwd,
        sessionId: s.id,
        version: CLAUDE_VERSION,
        gitBranch: s.branch ?? "main",
      });
      for (const turn of s.turns) {
        const userUuid = uuid();
        const content = turn.images.length
          ? [
              { type: "text", text: turn.user },
              ...turn.images.map((data) => ({ type: "image", source: { type: "base64", media_type: "image/png", data: data.toString("base64") } })),
            ]
          : turn.user;
        rows.push({ ...base(), type: "user", message: { role: "user", content }, uuid: userUuid, timestamp: iso(turn.ts) });
        parent = userUuid;
        count += 1;
        for (const step of turn.steps) {
          const content = [];
          if (s.emptyThinking) content.push({ type: "thinking", thinking: "", signature: signature() });
          else if (step.think) content.push({ type: "thinking", thinking: step.think, signature: signature() });
          if (step.say) content.push({ type: "text", text: step.say });
          for (const item of step.tools) {
            item.id = claudeToolId();
            content.push({ type: "tool_use", id: item.id, name: item.name, input: item.input });
          }
          const assistantUuid = uuid();
          const cache5m = step.usage.cacheWrite;
          rows.push({
            ...base(),
            message: {
              id: claudeMsgId(),
              type: "message",
              role: "assistant",
              model: s.model,
              content,
              stop_reason: step.tools.length ? "tool_use" : "end_turn",
              stop_sequence: null,
              usage: {
                input_tokens: step.usage.input,
                cache_creation_input_tokens: cache5m,
                cache_read_input_tokens: step.usage.cacheRead,
                cache_creation: { ephemeral_5m_input_tokens: cache5m, ephemeral_1h_input_tokens: 0 },
                output_tokens: step.usage.output,
                service_tier: "standard",
              },
            },
            requestId: claudeReqId(),
            type: "assistant",
            uuid: assistantUuid,
            timestamp: iso(step.ts),
          });
          parent = assistantUuid;
          count += 1;
          if (step.tools.length) {
            const resultUuid = uuid();
            rows.push({
              ...base(),
              type: "user",
              message: {
                role: "user",
                content: step.tools.map((item) => ({
                  tool_use_id: item.id,
                  type: "tool_result",
                  content: item.result,
                  ...(item.isError ? { is_error: true } : {}),
                })),
              },
              uuid: resultUuid,
              timestamp: iso(step.tools[step.tools.length - 1].resultTs),
            });
            parent = resultUuid;
            count += 1;
            for (const item of step.tools) item.uuid = resultUuid;
          }
          step.uuid = assistantUuid;
        }
        turn.uuid = userUuid;
      }
      if (s.showTitle) rows.push({ type: "custom-title", customTitle: s.title, sessionId: s.id });
      const file = path.join(dir, `${s.id}.jsonl`);
      writeFile(file, jsonl(rows));
      for (const agent of s.subagents ?? []) writeClaudeSubagent(dir, s, agent);
      s.file = `${HOME}/.claude/projects/${encoded}/${s.id}.jsonl`;
      s.projectId = encoded;
      s.localFile = file;
      indexEntries.push({
        sessionId: s.id,
        fullPath: s.file,
        fileMtime: s.end,
        firstPrompt: firstPrompt(s),
        messageCount: count,
        created: iso(s.start),
        modified: iso(s.end),
        gitBranch: s.branch ?? "main",
        projectPath: cwd,
        isSidechain: false,
      });
      if (s.tags?.length) meta.sessions[s.id] = { tags: s.tags };
    }
    writeJson(path.join(dir, "sessions-index.json"), { version: 1, entries: indexEntries, originalPath: cwd });
    if (Object.keys(meta.sessions).length) writeJson(path.join(dir, ".session-viewer-meta.json"), meta);
    if (projectAliases[project]) writeJson(path.join(dir, ".project-meta.json"), { alias: projectAliases[project] });
    for (const s of list) setTime(s.localFile, s.end);
    setTime(dir, Math.max(...list.map((s) => s.end)));
  }
}

/**
 * A Task/Explore sub-agent transcript at `<project>/<session>/subagents/`.
 * Not listed as a session; billed to its parent session in statistics.
 */
function writeClaudeSubagent(projectDir, s, agent) {
  const agentId = hex(16);
  const turn = s.turns[Math.min(agent.afterTurn ?? 0, s.turns.length - 1)];
  let t = turn.ts + ri(20, 60) * 1000;
  let context = ri(11000, 15000);
  let parent = null;
  const rows = [];
  const base = () => ({
    parentUuid: parent,
    isSidechain: true,
    userType: "external",
    cwd: s.cwd,
    sessionId: s.id,
    version: CLAUDE_VERSION,
    gitBranch: s.branch ?? "main",
    agentId,
  });
  const userRow = (content) => {
    const id = uuid();
    rows.push({ ...base(), type: "user", message: { role: "user", content }, uuid: id, timestamp: iso(t) });
    parent = id;
  };
  const assistantRow = (content, stop, pending) => {
    t += ri(3, 14) * 1000;
    const id = uuid();
    const write = Math.round(pending * 1.3) + ri(200, 900);
    const output = ri(60, 260) + Math.round(JSON.stringify(content).length * 0.5);
    rows.push({
      ...base(),
      message: {
        id: claudeMsgId(),
        type: "message",
        role: "assistant",
        model: agent.model,
        content,
        stop_reason: stop,
        stop_sequence: null,
        usage: {
          input_tokens: ri(2, 12),
          cache_creation_input_tokens: write,
          cache_read_input_tokens: context,
          cache_creation: { ephemeral_5m_input_tokens: write, ephemeral_1h_input_tokens: 0 },
          output_tokens: output,
          service_tier: "standard",
        },
      },
      requestId: claudeReqId(),
      type: "assistant",
      uuid: id,
      timestamp: iso(t),
    });
    parent = id;
    context += write + output;
  };
  userRow(agent.task);
  let pending = agent.task.length;
  for (const [name, input, result] of agent.probes) {
    const toolId = claudeToolId();
    assistantRow([{ type: "tool_use", id: toolId, name, input }], "tool_use", pending);
    t += ri(1, 4) * 1000;
    userRow([{ tool_use_id: toolId, type: "tool_result", content: result }]);
    pending = result.length;
  }
  assistantRow([{ type: "text", text: agent.summary }], "end_turn", pending);
  writeFile(path.join(projectDir, s.id, "subagents", `agent-${agentId}.jsonl`), jsonl(rows));
}

// ── Codex CLI ─────────────────────────────────────────────────────────────

const CODEX_VERSION = "0.98.0";

function writeCodex(sessions) {
  const home = path.join(OUT, ".codex");
  const index = [];
  const meta = { version: 1, sessions: {} };
  for (const s of sessions) {
    s.id = uuid7(s.start);
    const [y, m, d] = localDateParts(s.start);
    // Codex moves archived threads to a flat folder and compresses idle ones.
    const name = `rollout-${localStamp(s.start)}-${s.id}.jsonl${s.compressed ? ".zst" : ""}`;
    const folder = s.archived ? ["archived_sessions"] : ["sessions", y, m, d];
    const file = path.join(home, ...folder, name);
    const rows = [];
    const at = (ms, type, payload) => rows.push({ timestamp: iso(ms), type, payload });
    at(s.start - 900, "session_meta", {
      id: s.id,
      timestamp: iso(s.start - 900),
      cwd: s.cwd,
      originator: "codex_cli_rs",
      cli_version: CODEX_VERSION,
      source: "cli",
      model_provider: "openai",
      git: { commit_hash: hex(40), branch: s.branch ?? "main", repository_url: `git@example.com:demo/${s.project}.git` },
    });
    const total = { input_tokens: 0, cached_input_tokens: 0, output_tokens: 0, reasoning_output_tokens: 0, total_tokens: 0 };
    for (const turn of s.turns) {
      const turnId = uuid();
      at(turn.ts - 200, "event_msg", { type: "task_started", turn_id: turnId, model_context_window: 272000 });
      at(turn.ts - 150, "turn_context", {
        cwd: s.cwd,
        approval_policy: "on-request",
        sandbox_policy: { mode: "workspace-write", network_access: false },
        model: s.model,
        effort: s.effort ?? "medium",
        summary: "auto",
      });
      const images = turn.images.map((data) => ({ type: "input_image", image_url: `data:image/png;base64,${data.toString("base64")}` }));
      at(turn.ts, "response_item", { type: "message", role: "user", content: [{ type: "input_text", text: turn.user }, ...images] });
      at(turn.ts, "event_msg", { type: "user_message", message: turn.user, images: [] });
      let lastText = "";
      for (const step of turn.steps) {
        if (step.think) {
          at(step.ts - 2000, "response_item", {
            type: "reasoning",
            summary: [{ type: "summary_text", text: step.think }],
            content: null,
            encrypted_content: `gAAAAA${b62(120)}`,
          });
          at(step.ts - 2000, "event_msg", { type: "agent_reasoning", text: step.think });
        }
        if (step.say) {
          at(step.ts, "response_item", { type: "message", role: "assistant", content: [{ type: "output_text", text: step.say }] });
          at(step.ts, "event_msg", { type: "agent_message", message: step.say });
          lastText = step.say;
        }
        for (const item of step.tools) {
          item.id = `call_${b62(24)}`;
          // Newer CLIs send apply_patch as a free-form tool: plain text, no JSON.
          if (s.customTools && item.name === "apply_patch") {
            at(step.ts + 100, "response_item", { type: "custom_tool_call", status: "completed", call_id: item.id, name: item.name, input: item.input.input });
            at(item.resultTs, "response_item", { type: "custom_tool_call_output", call_id: item.id, output: item.result });
            continue;
          }
          at(step.ts + 100, "response_item", { type: "function_call", name: item.name, arguments: JSON.stringify(item.input), call_id: item.id });
          at(item.resultTs, "response_item", { type: "function_call_output", call_id: item.id, output: item.result });
        }
        const prompt = step.usage.input + step.usage.cacheRead + step.usage.cacheWrite;
        const last = {
          input_tokens: prompt,
          cached_input_tokens: step.usage.cacheRead,
          output_tokens: step.usage.output,
          reasoning_output_tokens: step.usage.thinking,
          total_tokens: prompt + step.usage.output,
        };
        for (const key of Object.keys(total)) total[key] += last[key];
        const done = step.tools.length ? step.tools[step.tools.length - 1].resultTs : step.ts;
        at(done + 300, "event_msg", {
          type: "token_count",
          info: { total_token_usage: { ...total }, last_token_usage: last, model_context_window: 272000 },
          rate_limits: {
            limit_id: "codex",
            primary: { used_percent: ri(8, 46), window_minutes: 300, resets_in_seconds: ri(600, 15000) },
            secondary: { used_percent: ri(10, 38), window_minutes: 10080, resets_in_seconds: ri(80000, 500000) },
          },
        });
      }
      const lastStep = turn.steps[turn.steps.length - 1];
      at(lastStep.ts + 500, "event_msg", { type: "task_complete", turn_id: turnId, last_agent_message: lastText });
    }
    writeFile(file, s.compressed ? zlib.zstdCompressSync(jsonl(rows)) : jsonl(rows));
    setTime(file, s.end + 600);
    s.file = `${HOME}/.codex/${folder.join("/")}/${name}`;
    s.projectId = s.cwd;
    index.push({ id: s.id, thread_name: s.title, updated_at: iso(s.end + 600) });
    if (s.tags?.length) meta.sessions[s.id] = { tags: s.tags };
  }
  writeFile(path.join(home, "session_index.jsonl"), jsonl(index.sort((a, b) => a.updated_at.localeCompare(b.updated_at))));
  writeJson(path.join(home, ".session-viewer-meta.json"), meta);
  writeFile(path.join(home, "config.toml"), 'model = "gpt-5.5"\nmodel_reasoning_effort = "medium"\napproval_policy = "on-request"\n');
}

// ── Grok CLI ──────────────────────────────────────────────────────────────

function writeGrok(sessions) {
  const root = path.join(OUT, ".grok", "sessions");
  for (const s of sessions) {
    const encoded = encodeClaudePath(s.cwd);
    const dir = path.join(root, encoded, s.id);
    const history = [
      { type: "system", content: "You are Grok, a coding assistant running in the user's terminal." },
      { type: "user", content: [{ type: "text", text: `<user_info>\nOS: linux\nShell: zsh\nWorkspace: ${s.cwd}\n</user_info>` }] },
    ];
    const updates = [];
    s.turns.forEach((turn, turnIndex) => {
      history.push({ type: "user", content: [{ type: "text", text: `<user_query>\n${turn.user}\n</user_query>` }] });
      const usage = { inputTokens: 0, outputTokens: 0, cachedReadTokens: 0, reasoningTokens: 0, apiDurationMs: 0 };
      for (const step of turn.steps) {
        if (step.think) history.push({ type: "reasoning", summary: [{ type: "summary_text", text: step.think }] });
        if (step.say) history.push({ type: "assistant", content: step.say, model_id: s.model });
        usage.inputTokens += step.usage.input + step.usage.cacheRead + step.usage.cacheWrite;
        usage.cachedReadTokens += step.usage.cacheRead;
        usage.outputTokens += step.usage.output;
        usage.reasoningTokens += step.usage.thinking;
        usage.apiDurationMs += ri(2500, 14000);
      }
      const last = turn.steps[turn.steps.length - 1];
      updates.push({
        timestamp: Math.round(last.ts / 1000),
        method: "_x.ai/session/update",
        params: {
          sessionId: s.id,
          update: { sessionUpdate: "turn_completed", prompt_id: `prompt-${turnIndex + 1}`, usage: { modelUsage: { [s.model]: usage } } },
        },
      });
    });
    writeJson(path.join(dir, "summary.json"), {
      info: { id: s.id, cwd: s.cwd },
      session_summary: s.title,
      created_at: iso(s.start),
      updated_at: iso(s.end),
      current_model_id: s.model,
    });
    writeFile(path.join(dir, "chat_history.jsonl"), jsonl(history));
    writeFile(path.join(dir, "updates.jsonl"), jsonl(updates));
    for (const name of ["summary.json", "chat_history.jsonl", "updates.jsonl"]) setTime(path.join(dir, name), s.end);
    s.file = `${HOME}/.grok/sessions/${encoded}/${s.id}/chat_history.jsonl`;
    s.projectId = s.cwd;
  }
}

// ── Oh My Pi ──────────────────────────────────────────────────────────────

function writeOmp(sessions) {
  const root = path.join(OUT, ".omp", "agent", "sessions");
  for (const s of sessions) {
    const folder = `-${encodeClaudePath(s.cwd)}--`;
    const name = `${iso(s.start).replace(/[:.]/g, "-")}_${s.id}.jsonl`;
    const rows = [{ type: "session", version: 3, id: s.id, timestamp: iso(s.start), cwd: s.cwd, title: s.title }];
    let parent = null;
    const push = (row) => {
      const id = hex(8);
      rows.push({ ...row, id, parentId: parent });
      parent = id;
      return id;
    };
    push({ type: "model_change", timestamp: iso(s.start), provider: s.provider, modelId: s.model });
    for (const turn of s.turns) {
      turn.uuid = push({ type: "message", timestamp: iso(turn.ts), message: { role: "user", content: [{ type: "text", text: turn.user }] } });
      for (const step of turn.steps) {
        const content = [];
        if (step.think) content.push({ type: "thinking", thinking: step.think });
        if (step.say) content.push({ type: "text", text: step.say });
        for (const item of step.tools) {
          item.id = `toolu_${b62(20)}`;
          content.push({ type: "toolCall", id: item.id, name: item.name, arguments: item.input });
        }
        step.uuid = push({
          type: "message",
          timestamp: iso(step.ts),
          message: {
            role: "assistant",
            content,
            api: s.provider === "anthropic" ? "anthropic-messages" : "openai-completions",
            provider: s.provider,
            model: s.model,
            usage: {
              input: step.usage.input,
              output: step.usage.output,
              cacheRead: step.usage.cacheRead,
              cacheWrite: step.usage.cacheWrite,
              totalTokens: step.usage.input + step.usage.output + step.usage.cacheRead + step.usage.cacheWrite,
            },
            stopReason: step.tools.length ? "toolUse" : "stop",
            duration: ri(2000, 16000),
          },
        });
        for (const item of step.tools) {
          push({
            type: "message",
            timestamp: iso(item.resultTs),
            message: { role: "toolResult", toolCallId: item.id, toolName: item.name, content: [{ type: "text", text: item.result }], isError: item.isError },
          });
        }
      }
    }
    const file = path.join(root, folder, name);
    writeFile(file, jsonl(rows));
    setTime(file, s.end);
    s.file = `${HOME}/.omp/agent/sessions/${folder}/${name}`;
    s.projectId = s.cwd;
  }
}

// ── Gemini CLI ────────────────────────────────────────────────────────────

function splitThought(text) {
  const [first, ...rest] = text.trim().split("\n");
  return { subject: first.replace(/^\*\*|\*\*$/g, "").trim(), description: rest.join("\n").trim() };
}

function writeGemini(sessions) {
  const home = path.join(OUT, ".gemini");
  const registry = {};
  for (const s of sessions) {
    const projectDir = path.join(home, "tmp", s.project);
    writeFile(path.join(projectDir, ".project_root"), `${s.cwd}\n`);
    registry[s.cwd] = s.project;
    const short = s.id.slice(0, 8);
    const name = `session-${localStamp(s.start).slice(0, 16)}-${short}.jsonl`;
    const rows = [
      { sessionId: s.id, projectHash: hex(64), startTime: iso(s.start), lastUpdated: iso(s.end), kind: "main", summary: s.title },
      {
        id: uuid(),
        timestamp: iso(s.start - 500),
        type: "user",
        content: [{ text: `<session_context>\nThis is the Gemini CLI. Workspace: ${s.cwd}\nOS: linux\n</session_context>` }],
      },
    ];
    for (const turn of s.turns) {
      turn.uuid = uuid();
      rows.push({ id: turn.uuid, timestamp: iso(turn.ts), type: "user", content: [{ text: turn.user }] });
      for (const step of turn.steps) {
        step.uuid = uuid();
        const record = { id: step.uuid, timestamp: iso(step.ts), type: "gemini", content: step.say ?? "" };
        if (step.think) record.thoughts = [{ ...splitThought(step.think), timestamp: iso(step.ts - 1500) }];
        if (step.tools.length) {
          record.toolCalls = step.tools.map((item) => {
            item.id = `${item.name}-${Math.round(step.ts)}-${hex(6)}`;
            return {
              id: item.id,
              name: item.name,
              args: item.input,
              result: [{ functionResponse: { id: item.id, name: item.name, response: { output: item.result } } }],
              status: item.isError ? "error" : "success",
              timestamp: iso(item.resultTs),
              displayName: item.name,
              resultDisplay: item.result,
            };
          });
        }
        const prompt = step.usage.input + step.usage.cacheRead + step.usage.cacheWrite;
        const thoughts = step.usage.thinking;
        const output = Math.max(step.usage.output - thoughts, 20);
        record.tokens = { input: prompt, output, cached: step.usage.cacheRead, thoughts, tool: 0, total: prompt + output + thoughts };
        record.model = s.model;
        rows.push(record);
      }
    }
    const file = path.join(projectDir, "chats", name);
    writeFile(file, jsonl(rows));
    setTime(file, s.end);
    s.file = `${HOME}/.gemini/tmp/${s.project}/chats/${name}`;
    s.projectId = s.project;
  }
  writeJson(path.join(home, "projects.json"), { projects: registry });
  writeJson(path.join(home, "settings.json"), { model: { name: "gemini-3.1-pro-preview" }, ui: { theme: "Default" } });
}

// ── Antigravity ───────────────────────────────────────────────────────────

const AGY_TOOL_STEP = {
  view_file: "VIEW_FILE",
  list_dir: "LIST_DIRECTORY",
  grep_search: "GREP_SEARCH",
  run_command: "RUN_COMMAND",
  write_to_file: "CODE_ACTION",
  replace_file_content: "CODE_ACTION",
};

function writeAntigravity(sessions) {
  const gemini = path.join(OUT, ".gemini");
  const histories = new Map();
  for (const s of sessions) {
    const rootName = s.app === "ide" ? "antigravity" : "antigravity-cli";
    const root = path.join(gemini, rootName);
    const steps = [];
    let index = 0;
    const fmt = (ms) => iso(ms).replace(/\.\d{3}Z$/, "Z");
    for (const turn of s.turns) {
      turn.uuid = `step-${index}`;
      steps.push({
        step_index: index++,
        source: "USER_EXPLICIT",
        type: "USER_INPUT",
        status: "DONE",
        created_at: fmt(turn.ts),
        content: `<USER_REQUEST>\n${turn.user}\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: ${iso(turn.ts + TZ_OFFSET_H * 3600_000).slice(0, 19)}+08:00.\nThe user's workspace is ${s.cwd}.\n</ADDITIONAL_METADATA>`,
      });
      for (const step of turn.steps) {
        step.uuid = `step-${index}`;
        const planner = {
          step_index: index++,
          source: "MODEL",
          type: "PLANNER_RESPONSE",
          status: "DONE",
          created_at: fmt(step.ts),
          model: s.model,
          input_tokens: step.usage.input + step.usage.cacheWrite,
          cache_read_tokens: step.usage.cacheRead,
          output_tokens: step.usage.output,
        };
        if (step.think) planner.thinking = step.think;
        if (step.say) planner.content = step.say;
        if (step.tools.length) planner.tool_calls = step.tools.map((item) => ({ name: item.name, args: item.input }));
        steps.push(planner);
        for (const item of step.tools) {
          steps.push({
            step_index: index++,
            source: "SYSTEM",
            type: AGY_TOOL_STEP[item.name] ?? "GENERIC",
            status: item.isError ? "ERROR" : "DONE",
            created_at: fmt(item.resultTs),
            content: `Created At: ${fmt(item.resultTs - 800)}\nCompleted At: ${fmt(item.resultTs)}\n${item.result}`,
          });
        }
      }
    }
    const brain = path.join(root, "brain", s.id);
    const transcript = path.join(brain, ".system_generated", "logs", "transcript_full.jsonl");
    writeFile(transcript, jsonl(steps));
    writeFile(path.join(brain, "task.md"), `# ${s.title}\n\n- [x] ${s.turns[0].user.split("\n")[0]}\n`);
    setTime(transcript, s.end);
    const escaped = s.title.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
    writeFile(path.join(root, "annotations", `${s.id}.pbtxt`), `title:"${escaped}"\nlast_user_view_time:{seconds:${Math.round(s.end / 1000)}}\n`);
    if (!histories.has(root)) histories.set(root, []);
    for (const turn of s.turns) {
      histories.get(root).push({ conversationId: s.id, workspace: s.cwd, prompt: turn.user, timestamp: iso(turn.ts) });
    }
    s.file = `${HOME}/.gemini/${rootName}/brain/${s.id}/.system_generated/logs/transcript_full.jsonl`;
    s.projectId = s.cwd;
  }
  for (const [root, rows] of histories) {
    writeFile(path.join(root, "history.jsonl"), jsonl(rows.sort((a, b) => a.timestamp.localeCompare(b.timestamp))));
  }
}

// ── App data (bookmarks, tags/aliases of read-only sources) ───────────────

function writeAppData(all) {
  const app = path.join(OUT, ".config", "ai-session-viewer");
  const bookmarks = [];
  for (const spec of BOOKMARKS) {
    const s = all.find((item) => item.source === spec.source && item.title === spec.title);
    if (!s) throw new Error(`Bookmark target not found: ${spec.title}`);
    const turn = s.turns[spec.turn ?? 0];
    const step = spec.step != null ? turn.steps[spec.step] : null;
    const messageId = step ? step.uuid : turn.uuid;
    const preview = (step?.say || turn.user).replace(/\s+/g, " ").slice(0, 120);
    bookmarks.push({
      id: hex(16),
      source: s.source,
      projectId: s.projectId,
      sessionId: s.id,
      filePath: s.file,
      messageId: messageId ?? null,
      preview,
      sessionTitle: s.title,
      projectName: s.project,
      createdAt: iso(Math.min(s.end + ri(600, 7200) * 1000, Date.UTC(2026, 11, 4, 2, 0, 0))),
    });
  }
  writeJson(path.join(app, "bookmarks.json"), { version: 1, bookmarks });
  for (const source of ["grok", "omp", "gemini", "antigravity"]) {
    const sessions = {};
    for (const s of all.filter((item) => item.source === source && (item.tags?.length || item.alias))) {
      sessions[s.id] = { ...(s.alias ? { alias: s.alias } : {}), ...(s.tags?.length ? { tags: s.tags } : {}) };
    }
    if (Object.keys(sessions).length) writeJson(path.join(app, "metadata", `${source}.json`), { version: 1, sessions });
  }
}

// ── Skills and fake workspaces ────────────────────────────────────────────

function skill(dir, name, description, body) {
  writeFile(path.join(dir, name, "SKILL.md"), `---\nname: ${name}\ndescription: ${description}\n---\n\n${body.trim()}\n`);
}

function writeSkillsAndWorkspace(all) {
  const claudeSkills = path.join(OUT, ".claude", "skills");
  skill(claudeSkills, "commit-message", "按约定式提交规范生成中文 commit message，并附上变更摘要。", `
# Commit Message

1. 运行 \`git diff --staged\` 了解改动。
2. 使用 \`type(scope): 摘要\` 格式，type 取 feat / fix / refactor / docs / test / chore。
3. 正文用列表说明动机和影响，不超过 72 列换行。`);
  skill(claudeSkills, "code-review", "对当前分支做一次代码审查：正确性、边界条件、测试覆盖与可读性。", `
# Code Review

- 先阅读改动涉及的调用方，再评价实现。
- 按「必须修改 / 建议 / 疑问」三类输出。
- 每条意见给出文件与行号。`);
  skill(claudeSkills, "release-notes", "根据两个 tag 之间的提交生成面向用户的发布说明。", `
# Release Notes

按「新功能 / 修复 / 其他」分组，省略内部重构，每条一句话说明对用户的影响。`);
  const codexSkills = path.join(OUT, ".codex", "skills");
  skill(codexSkills, "sql-migration", "编写可回滚的数据库迁移脚本，并检查索引与锁的影响。", `
# SQL Migration

每个迁移都提供 up / down，两者都要在本地空库上跑通。`);
  skill(codexSkills, "terraform-plan-review", "解读 terraform plan 输出，标出会销毁或替换的资源。", `
# Terraform Plan Review

重点关注 \`-/+\` 与 \`-\` 标记的资源，以及 IAM、安全组的变化。`);
  skill(path.join(OUT, ".gemini", "skills"), "perf-audit", "分析前端构建产物与首屏性能，给出按收益排序的优化建议。", `
# Perf Audit

先跑 \`npm run build -- --report\`，再结合 Lighthouse 结果给建议。`);

  const projects = new Set(all.map((s) => s.project));
  for (const project of projects) {
    if (WORKTREES[project]?.deleted) continue;
    const dir = path.join(OUT, "demo-workspace", "projects", project);
    const info = PROJECT_INFO[project] ?? "Demo project.";
    writeFile(path.join(dir, "README.md"), `# ${project}\n\n${info}\n\n> Fictional project generated for AI Session Viewer screenshots.\n`);
  }
  writeWorktrees();
  skill(path.join(OUT, "demo-workspace", "projects", "acme-dashboard", ".claude", "skills"), "ui-checklist", "提交前检查 UI 改动：暗色模式、窄屏、键盘可达性与加载态。", `
# UI Checklist

- [ ] 亮色 / 暗色下截图对比
- [ ] 375px 宽度下无横向滚动
- [ ] Tab 键可以走完主要操作`);
}

/** The files that tell a Git worktree from a repository of its own. The
 *  pointers are relative, so they hold wherever the workspace is mounted. */
function writeWorktrees() {
  const root = path.join(OUT, "demo-workspace", "projects");
  for (const [project, { of, deleted }] of Object.entries(WORKTREES)) {
    writeFile(path.join(root, of, ".git", "HEAD"), "ref: refs/heads/main\n");
    if (deleted) continue;
    const admin = path.join(root, of, ".git", "worktrees", project);
    writeFile(path.join(admin, "HEAD"), `ref: refs/heads/${project}\n`);
    writeFile(path.join(admin, "commondir"), "../..\n");
    writeFile(path.join(admin, "gitdir"), `../../../../${project}/.git\n`);
    writeFile(path.join(root, project, ".git"), `gitdir: ../${of}/.git/worktrees/${project}\n`);
  }
}

function groupBy(list, key) {
  const map = new Map();
  for (const item of list) {
    const k = key(item);
    if (!map.has(k)) map.set(k, []);
    map.get(k).push(item);
  }
  return map;
}

// ══════════════════════════════════════════════════════════════════════════
// Content — every project, file and conversation below is fictional.
// ══════════════════════════════════════════════════════════════════════════

const PROJECT_INFO = {
  "acme-dashboard": "运营数据仪表盘（React 19 + Vite + Tailwind + Recharts）。",
  "tidy-logs": "A small Rust CLI that tails, filters and colorizes structured logs.",
  "sales-pipeline": "每日销售数据 ETL：CSV 导入 → 清洗 → 聚合 → 报表（Python + Polars）。",
  "notes-blog": "个人技术博客（Astro + MDX）。",
  "go-shortlink": "短链服务（Go + chi + Redis）。",
  "inventory-api": "库存管理 REST API（TypeScript + Fastify + Prisma + PostgreSQL）。",
  "ml-forecast": "门店销量预测（PyTorch + LightGBM）。",
  "infra-terraform": "AWS 基础设施（Terraform 1.x，staging / prod 两套环境）。",
  "landing-page": "产品落地页（Next.js + Tailwind）。",
  "acme-dashboard-reports": "acme-dashboard 的工作树：报表导出分支。",
  "inventory-api-hotfix": "inventory-api 的工作树：线上修复分支。",
  "design-tokens-v2": "design-tokens 的工作树：v2 命名方案。",
  "design-tokens-docs": "design-tokens 的工作树：文档站分支。",
};

/** Git worktrees and the repository each belongs to. `design-tokens` has no
 *  sessions of its own; the deleted one follows Claude Code's own layout. */
const WORKTREES = {
  "acme-dashboard-reports": { of: "acme-dashboard" },
  "acme-dashboard/.claude/worktrees/bold-otter": { of: "acme-dashboard", deleted: true },
  "inventory-api-hotfix": { of: "inventory-api" },
  "design-tokens-v2": { of: "design-tokens" },
  "design-tokens-docs": { of: "design-tokens" },
};

/** A small bar chart as PNG, standing in for a pasted screenshot. */
function chartImage(bars) {
  const [width, height, bar] = [320, 180, Math.floor(280 / bars.length)];
  const raw = Buffer.alloc((width * 3 + 1) * height, 0xff);
  for (let y = 0; y < height; y++) {
    raw[y * (width * 3 + 1)] = 0;
    for (let x = 20; x < 20 + bar * bars.length; x++) {
      const index = Math.floor((x - 20) / bar);
      const filled = (x - 20) % bar < bar - 8 && height - 20 - y <= bars[index] && y < height - 20;
      if (filled) raw.set([0x4f, 0x46, 0xe5], y * (width * 3 + 1) + 1 + x * 3);
    }
  }
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type, "latin1"), data]);
    const framed = Buffer.alloc(body.length + 8);
    framed.writeUInt32BE(data.length, 0);
    body.copy(framed, 4);
    framed.writeUInt32BE(zlib.crc32(body), body.length + 4);
    return framed;
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header.set([8, 2, 0, 0, 0], 8); // 8-bit RGB
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", header),
    chunk("IDAT", zlib.deflateSync(raw)),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

const CLAUDE_PROJECT_ALIASES = { "sales-pipeline": "销售数据管道" };

const P = (project, file) => `${WS}/${project}/${file}`;
const edited = (file) => `The file ${file} has been updated successfully.`;
const created = (file) => `File created successfully at: ${file}`;

// ── Claude: acme-dashboard · long showcase session ────────────────────────

const TAILWIND_BEFORE = `import type { Config } from "tailwindcss";

export default {
  content: ["./index.html", "./src/**/*.{ts,tsx}"],
  theme: {
    extend: {
      colors: {
        brand: { 500: "#4f46e5", 600: "#4338ca" },
      },
      fontFamily: { sans: ["Inter", "system-ui", "sans-serif"] },
    },
  },
  plugins: [],
} satisfies Config;`;

const INDEX_CSS_BEFORE = `@tailwind base;
@tailwind components;
@tailwind utilities;

:root {
  --app-bg: #f8fafc;
  --card-bg: #ffffff;
  --text-main: #0f172a;
}

body {
  background: var(--app-bg);
  color: var(--text-main);
  font-family: Inter, system-ui, sans-serif;
}`;

const CSS_VARS = `:root {
  --background: 210 40% 98%;
  --foreground: 222 47% 11%;
  --card: 0 0% 100%;
  --card-foreground: 222 47% 11%;
  --muted: 210 40% 96%;
  --muted-foreground: 215 16% 47%;
  --border: 214 32% 91%;
  --primary: 243 75% 59%;
  --primary-foreground: 0 0% 100%;
}

.dark {
  --background: 222 47% 7%;
  --foreground: 210 40% 96%;
  --card: 222 40% 11%;
  --card-foreground: 210 40% 96%;
  --muted: 217 33% 17%;
  --muted-foreground: 215 20% 65%;
  --border: 217 33% 20%;
  --primary: 239 84% 67%;
  --primary-foreground: 222 47% 11%;
}`;

const THEME_PROVIDER = `import { createContext, useContext, useEffect, useMemo, useState } from "react";

export type Theme = "light" | "dark" | "system";

const STORAGE_KEY = "acme-theme";
const media = () => window.matchMedia("(prefers-color-scheme: dark)");

interface ThemeContextValue {
  theme: Theme;
  resolved: "light" | "dark";
  setTheme: (theme: Theme) => void;
}

const ThemeContext = createContext<ThemeContextValue | null>(null);

function readStored(): Theme {
  const value = localStorage.getItem(STORAGE_KEY);
  return value === "light" || value === "dark" ? value : "system";
}

export function ThemeProvider({ children }: { children: React.ReactNode }) {
  const [theme, setThemeState] = useState<Theme>(readStored);
  const [systemDark, setSystemDark] = useState(() => media().matches);

  useEffect(() => {
    const query = media();
    const onChange = (event: MediaQueryListEvent) => setSystemDark(event.matches);
    query.addEventListener("change", onChange);
    return () => query.removeEventListener("change", onChange);
  }, []);

  const resolved = theme === "system" ? (systemDark ? "dark" : "light") : theme;

  useEffect(() => {
    document.documentElement.classList.toggle("dark", resolved === "dark");
    document.documentElement.style.colorScheme = resolved;
  }, [resolved]);

  const value = useMemo<ThemeContextValue>(
    () => ({
      theme,
      resolved,
      setTheme: (next) => {
        localStorage.setItem(STORAGE_KEY, next);
        setThemeState(next);
      },
    }),
    [theme, resolved],
  );

  return <ThemeContext.Provider value={value}>{children}</ThemeContext.Provider>;
}

export function useTheme() {
  const context = useContext(ThemeContext);
  if (!context) throw new Error("useTheme must be used inside <ThemeProvider>");
  return context;
}`;

const THEME_TOGGLE = `import { Monitor, Moon, Sun } from "lucide-react";
import { useTheme, type Theme } from "../theme/ThemeProvider";

const OPTIONS: { value: Theme; label: string; Icon: typeof Sun }[] = [
  { value: "light", label: "亮色", Icon: Sun },
  { value: "dark", label: "暗色", Icon: Moon },
  { value: "system", label: "跟随系统", Icon: Monitor },
];

export function ThemeToggle() {
  const { theme, setTheme } = useTheme();
  return (
    <div role="radiogroup" aria-label="主题" className="flex rounded-lg border border-border p-0.5">
      {OPTIONS.map(({ value, label, Icon }) => (
        <button
          key={value}
          role="radio"
          aria-checked={theme === value}
          title={label}
          onClick={() => setTheme(value)}
          className="rounded-md p-1.5 text-muted-foreground aria-checked:bg-muted aria-checked:text-foreground"
        >
          <Icon className="h-4 w-4" />
        </button>
      ))}
    </div>
  );
}`;

const SIDEBAR_SRC = `import { NavLink } from "react-router-dom";
import { BarChart3, Boxes, Settings, Users } from "lucide-react";

const NAV = [
  { to: "/", label: "概览", Icon: BarChart3 },
  { to: "/orders", label: "订单", Icon: Boxes },
  { to: "/customers", label: "客户", Icon: Users },
  { to: "/settings", label: "设置", Icon: Settings },
];

export function Sidebar() {
  return (
    <aside className="w-60 bg-white border-r border-gray-200">
      <div className="h-14 px-4 flex items-center font-semibold">Acme 运营台</div>
      <nav className="px-2 space-y-1">
        {NAV.map(({ to, label, Icon }) => (
          <NavLink
            key={to}
            to={to}
            className="flex items-center gap-2 rounded-md px-3 py-2"
          >
            <Icon className="h-4 w-4" />
            {label}
          </NavLink>
        ))}
      </nav>
    </aside>
  );
}`;

const THEME_TEST = `import { act, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ThemeProvider, useTheme } from "./ThemeProvider";

function Probe() {
  const { theme, resolved, setTheme } = useTheme();
  return (
    <button onClick={() => setTheme("dark")}>
      {theme}:{resolved}
    </button>
  );
}

function mockSystem(dark: boolean) {
  vi.stubGlobal("matchMedia", () => ({
    matches: dark,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
  }));
}

describe("ThemeProvider", () => {
  beforeEach(() => {
    localStorage.clear();
    document.documentElement.className = "";
  });

  it("默认跟随系统", () => {
    mockSystem(true);
    render(<ThemeProvider><Probe /></ThemeProvider>);
    expect(screen.getByRole("button")).toHaveTextContent("system:dark");
    expect(document.documentElement).toHaveClass("dark");
  });

  it("读取本地存储的偏好", () => {
    mockSystem(true);
    localStorage.setItem("acme-theme", "light");
    render(<ThemeProvider><Probe /></ThemeProvider>);
    expect(screen.getByRole("button")).toHaveTextContent("light:light");
  });

  it("切换后写入本地存储", () => {
    mockSystem(false);
    render(<ThemeProvider><Probe /></ThemeProvider>);
    act(() => screen.getByRole("button").click());
    expect(localStorage.getItem("acme-theme")).toBe("dark");
    expect(document.documentElement).toHaveClass("dark");
  });

  it("在 Provider 外使用时抛错", () => {
    mockSystem(false);
    vi.spyOn(console, "error").mockImplementation(() => {});
    expect(() => render(<Probe />)).toThrow("useTheme must be used inside <ThemeProvider>");
  });
});`;

const DARK_THEME_SESSION = {
  project: "acme-dashboard",
  title: "给仪表盘加暗色主题",
  showTitle: true,
  model: "claude-opus-5-5",
  daysAgo: 1,
  at: "14:06",
  branch: "feat/dark-theme",
  tags: ["UI", "主题"],
  baseContext: 26400,
  subagents: [
    {
      afterTurn: 2,
      model: "claude-haiku-5-5",
      task: "在 src/ 下找出所有写死颜色值的位置（Tailwind 灰阶类名、十六进制颜色、Recharts 的 stroke/fill），按文件汇总。",
      probes: [
        ["Glob", { pattern: "src/**/*.tsx" }, "src/App.tsx\nsrc/components/Sidebar.tsx\nsrc/components/TopBar.tsx\nsrc/components/KpiCard.tsx\nsrc/components/DataTable.tsx\nsrc/components/EmptyState.tsx\nsrc/components/charts/RevenueChart.tsx\nsrc/components/charts/OrdersChart.tsx\nsrc/components/charts/ChannelPie.tsx\nsrc/pages/HomePage.tsx\nsrc/pages/LoginPage.tsx\nsrc/pages/OrdersPage.tsx"],
        ["Grep", { pattern: "#[0-9a-fA-F]{6}", path: "src", output_mode: "content", "-n": true }, "src/components/charts/RevenueChart.tsx:21:        <CartesianGrid stroke=\"#e5e7eb\" strokeDasharray=\"3 3\" />\nsrc/components/charts/OrdersChart.tsx:22:        <CartesianGrid stroke=\"#e5e7eb\" />\nsrc/components/charts/ChannelPie.tsx:9:const COLORS = [\"#4f46e5\", \"#06b6d4\", \"#f59e0b\", \"#10b981\"];"],
        ["Grep", { pattern: "text-gray-\\d+", path: "src", output_mode: "count" }, "src/components/Sidebar.tsx:1\nsrc/components/KpiCard.tsx:2\nsrc/components/DataTable.tsx:1\nsrc/components/EmptyState.tsx:1\nsrc/pages/LoginPage.tsx:1"],
        ["Read", { file_path: P("acme-dashboard", "src/components/EmptyState.tsx") }, numbered("export function EmptyState({ text }: { text: string }) {\n  return (\n    <div className=\"py-12 text-center\">\n      <div className=\"text-gray-400\">{text}</div>\n    </div>\n  );\n}")],
        ["Grep", { pattern: "bg-(white|gray-\\d+)", path: "src", output_mode: "count" }, "src/components/Sidebar.tsx:2\nsrc/components/KpiCard.tsx:1\nsrc/components/TopBar.tsx:1\nsrc/components/DataTable.tsx:2\nsrc/pages/LoginPage.tsx:2"],
      ],
      summary: "共 13 处写死的颜色：Tailwind 灰阶类名 10 处（Sidebar、KpiCard、TopBar、DataTable、LoginPage、EmptyState），十六进制颜色 3 处（三个图表组件）。",
    },
  ],
  turns: [
    {
      u: "我们的仪表盘（React + Vite + Tailwind）想加一个暗色主题，支持跟随系统和手动切换。先帮我看看现在的样式是怎么组织的。",
      a: [
        {
          think: "用户想加暗色主题。在动手之前需要弄清楚：颜色是写在 Tailwind 配置里、CSS 变量里，还是直接散落在组件的 class 里。先找样式入口文件，再看 tailwind.config。",
          say: "我先看一下样式入口和 Tailwind 配置。",
          tools: [
            tool("Glob", { pattern: "src/**/*.css" }, "src/index.css\nsrc/components/charts/chart.css"),
            tool("Read", { file_path: `${WS}/acme-dashboard/tailwind.config.ts` }, numbered(TAILWIND_BEFORE)),
            tool("Read", { file_path: `${WS}/acme-dashboard/src/index.css` }, numbered(INDEX_CSS_BEFORE)),
          ],
        },
        {
          think: "现状：只有 3 个零散的 CSS 变量，大部分颜色直接写在组件 class 里（bg-white / text-gray-900 之类），Tailwind 没有开启 darkMode。最稳妥的做法是语义化 CSS 变量 + `.dark` class。",
          say: `## 现状

| 位置 | 内容 | 问题 |
|------|------|------|
| \`tailwind.config.ts\` | 只扩展了 \`brand\` 色和字体 | 没有开启 \`darkMode\` |
| \`src/index.css\` | 3 个变量：\`--app-bg\` / \`--card-bg\` / \`--text-main\` | 命名不成体系，组件也没用上 |
| 各组件 | 直接写 \`bg-white\`、\`text-gray-900\` | 切换主题时无法统一替换 |

## 建议方案

1. **语义化 CSS 变量**：在 \`:root\` 和 \`.dark\` 下分别定义 \`--background\`、\`--foreground\`、\`--card\`、\`--muted\`、\`--border\`、\`--primary\` 等。
2. **Tailwind 映射**：\`darkMode: "class"\`，颜色写成 \`hsl(var(--background))\`，组件里用 \`bg-background\`、\`text-muted-foreground\`。
3. **ThemeProvider**：管理 \`light / dark / system\` 三种偏好，存 \`localStorage\`，监听 \`prefers-color-scheme\`。
4. **逐步替换**组件里写死的颜色。

要按这个方向来吗？`,
        },
      ],
    },
    {
      u: "方案用 CSS 变量 + `.dark` class 吧，和 shadcn 那套一致。先把变量定义好。",
      a: [
        {
          say: "好的，先改 `index.css` 定义两套变量，再让 Tailwind 引用它们。",
          tools: [
            tool(
              "Edit",
              {
                file_path: `${WS}/acme-dashboard/src/index.css`,
                old_string: `:root {\n  --app-bg: #f8fafc;\n  --card-bg: #ffffff;\n  --text-main: #0f172a;\n}\n\nbody {\n  background: var(--app-bg);\n  color: var(--text-main);`,
                new_string: `${CSS_VARS}\n\nbody {\n  background: hsl(var(--background));\n  color: hsl(var(--foreground));`,
              },
              `The file ${WS}/acme-dashboard/src/index.css has been updated successfully.`,
            ),
            tool(
              "Edit",
              {
                file_path: `${WS}/acme-dashboard/tailwind.config.ts`,
                old_string: `  theme: {\n    extend: {\n      colors: {\n        brand: { 500: "#4f46e5", 600: "#4338ca" },\n      },`,
                new_string: `  darkMode: "class",\n  theme: {\n    extend: {\n      colors: {\n        brand: { 500: "#4f46e5", 600: "#4338ca" },\n        background: "hsl(var(--background))",\n        foreground: "hsl(var(--foreground))",\n        card: { DEFAULT: "hsl(var(--card))", foreground: "hsl(var(--card-foreground))" },\n        muted: { DEFAULT: "hsl(var(--muted))", foreground: "hsl(var(--muted-foreground))" },\n        border: "hsl(var(--border))",\n        primary: { DEFAULT: "hsl(var(--primary))", foreground: "hsl(var(--primary-foreground))" },\n      },`,
              },
              `The file ${WS}/acme-dashboard/tailwind.config.ts has been updated successfully.`,
            ),
          ],
        },
        `变量已经就位：

- \`src/index.css\`：\`:root\` 定义亮色，\`.dark\` 定义暗色，统一使用 **HSL 三元组**（不带 \`hsl()\`），方便配合透明度写 \`bg-primary/10\`。
- \`tailwind.config.ts\`：开启 \`darkMode: "class"\`，新增 \`background / foreground / card / muted / border / primary\` 六组语义色。

旧的 \`--app-bg\` 等变量已删除，\`body\` 改为使用新变量。下一步可以替换组件里写死的颜色。`,
      ],
    },
    {
      u: "Grep 一下还有哪些组件里写死了颜色，比如 bg-white、text-gray-900 这种。",
      a: [
        {
          tools: [
            tool(
              "Grep",
              { pattern: "bg-white|bg-gray-\\d+|text-gray-\\d+|border-gray-\\d+", path: "src", output_mode: "content", "-n": true },
              `src/components/Sidebar.tsx:12:    <aside className="w-60 bg-white border-r border-gray-200">
src/components/Sidebar.tsx:27:          className="text-gray-700 hover:bg-gray-100"
src/components/KpiCard.tsx:9:    <div className="rounded-xl bg-white p-4 shadow-sm">
src/components/KpiCard.tsx:11:      <p className="text-sm text-gray-500">{label}</p>
src/components/KpiCard.tsx:12:      <p className="text-2xl font-semibold text-gray-900">{value}</p>
src/components/TopBar.tsx:8:    <header className="h-14 bg-white border-b border-gray-200 px-6">
src/components/DataTable.tsx:18:      <thead className="bg-gray-100 text-gray-600">
src/components/DataTable.tsx:31:        <tr className="even:bg-gray-50">
src/pages/LoginPage.tsx:22:    <div className="min-h-screen bg-gray-50">
src/pages/LoginPage.tsx:30:      <input className="border-gray-300 text-gray-900" />`,
            ),
          ],
        },
        `共 **10 处**，分布在 5 个文件：

| 文件 | 处数 | 替换建议 |
|------|-----:|----------|
| \`Sidebar.tsx\` | 2 | \`bg-white\` → \`bg-card\`，\`border-gray-200\` → \`border-border\`，hover 用 \`bg-muted\` |
| \`KpiCard.tsx\` | 3 | 标签用 \`text-muted-foreground\`，数值用 \`text-card-foreground\` |
| \`TopBar.tsx\` | 1 | 同 Sidebar |
| \`DataTable.tsx\` | 2 | 表头 \`bg-muted\`，斑马纹 \`even:bg-muted/40\` |
| \`LoginPage.tsx\` | 2 | 页面背景 \`bg-background\`，输入框 \`border-input\` |

建议先改 Sidebar 和 KpiCard，这两个在首页最显眼。`,
      ],
    },
    {
      u: "按你的建议替换掉，先改 Sidebar 和 KpiCard。",
      a: [
        {
          tools: [tool("Read", { file_path: `${WS}/acme-dashboard/src/components/Sidebar.tsx` }, numbered(SIDEBAR_SRC))],
        },
        {
          say: "NavLink 目前没有激活态样式，顺手用 `isActive` 补上。",
          tools: [
            tool(
              "Edit",
              {
                file_path: `${WS}/acme-dashboard/src/components/Sidebar.tsx`,
                old_string: `    <aside className="w-60 bg-white border-r border-gray-200">`,
                new_string: `    <aside className="w-60 bg-card border-r border-border">`,
              },
              `The file ${WS}/acme-dashboard/src/components/Sidebar.tsx has been updated successfully.`,
            ),
            tool(
              "Edit",
              {
                file_path: `${WS}/acme-dashboard/src/components/Sidebar.tsx`,
                old_string: `            className="flex items-center gap-2 rounded-md px-3 py-2"`,
                new_string: `            className={({ isActive }) =>\n              \`flex items-center gap-2 rounded-md px-3 py-2 \${\n                isActive ? "bg-muted text-foreground" : "text-muted-foreground hover:bg-muted"\n              }\`\n            }`,
              },
              `The file ${WS}/acme-dashboard/src/components/Sidebar.tsx has been updated successfully.`,
            ),
            tool(
              "Edit",
              {
                file_path: `${WS}/acme-dashboard/src/components/KpiCard.tsx`,
                old_string: `    <div className="rounded-xl bg-white p-4 shadow-sm">\n      <p className="text-sm text-gray-500">{label}</p>\n      <p className="text-2xl font-semibold text-gray-900">{value}</p>`,
                new_string: `    <div className="rounded-xl border border-border bg-card p-4 shadow-sm">\n      <p className="text-sm text-muted-foreground">{label}</p>\n      <p className="text-2xl font-semibold text-card-foreground">{value}</p>`,
              },
              `The file ${WS}/acme-dashboard/src/components/KpiCard.tsx has been updated successfully.`,
            ),
          ],
        },
        "已替换 Sidebar（2 处 + 新增激活态）和 KpiCard（3 处）。KpiCard 额外加了 `border border-border`：暗色下阴影几乎看不见，靠描边区分卡片层级。",
      ],
    },
    {
      u: "写一个 ThemeProvider，偏好存 localStorage，支持 light / dark / system 三种。",
      a: [
        {
          think: "要点：1）初始值同步读 localStorage，避免首帧错误；2）system 模式要监听 matchMedia 的 change 事件；3）把 resolved 结果写到 <html> 的 class 上，并设置 color-scheme 让原生滚动条、表单控件也跟着变；4）对外暴露 useTheme hook，在 Provider 外调用时报错，方便排查。",
          tools: [tool("Write", { file_path: `${WS}/acme-dashboard/src/theme/ThemeProvider.tsx`, content: THEME_PROVIDER }, `File created successfully at: ${WS}/acme-dashboard/src/theme/ThemeProvider.tsx`)],
        },
        `已创建 \`src/theme/ThemeProvider.tsx\`。用法：

${F}tsx
// main.tsx
createRoot(document.getElementById("root")!).render(
  <ThemeProvider>
    <App />
  </ThemeProvider>,
);

// 任意组件
const { theme, resolved, setTheme } = useTheme();
${F}

几点说明：

- **\`theme\`** 是用户偏好（\`light / dark / system\`），**\`resolved\`** 是实际生效的主题；
- 选择「跟随系统」时会监听 \`prefers-color-scheme\`，系统切换后页面即时变化；
- 同时设置了 \`color-scheme\`，滚动条和原生输入框也会变暗。`,
      ],
    },
    {
      u: "再加个切换按钮放在顶栏右侧，用 lucide 的图标。",
      a: [
        {
          tools: [
            tool("Write", { file_path: `${WS}/acme-dashboard/src/components/ThemeToggle.tsx`, content: THEME_TOGGLE }, `File created successfully at: ${WS}/acme-dashboard/src/components/ThemeToggle.tsx`),
            tool(
              "Edit",
              {
                file_path: `${WS}/acme-dashboard/src/components/TopBar.tsx`,
                old_string: `    <header className="h-14 bg-white border-b border-gray-200 px-6">\n      <SearchBox />\n      <UserMenu />`,
                new_string: `    <header className="h-14 bg-card border-b border-border px-6 flex items-center gap-3">\n      <SearchBox />\n      <div className="ml-auto flex items-center gap-2">\n        <ThemeToggle />\n        <UserMenu />\n      </div>`,
              },
              `The file ${WS}/acme-dashboard/src/components/TopBar.tsx has been updated successfully.`,
            ),
          ],
        },
        "顶栏右侧加了一个三段式切换（☀ 亮色 / ☾ 暗色 / 🖥 跟随系统），用 `role=\"radiogroup\"` 保证键盘和读屏可用。TopBar 本身的 `bg-white` 也一并换成了 `bg-card`。",
      ],
    },
    {
      u: "刷新页面的时候会先闪一下白色再变暗，怎么解决？",
      a: [
        {
          think: "这是典型的 FOUC：ThemeProvider 在 React 挂载后才给 <html> 加 dark class，首帧用的是亮色。解决办法是在 index.html 的 <head> 里放一段同步内联脚本，在任何样式渲染前读取偏好并设置 class。",
          tools: [
            tool(
              "Read",
              { file_path: `${WS}/acme-dashboard/index.html` },
              numbered(`<!doctype html>
<html lang="zh-CN">
  <head>
    <meta charset="UTF-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1.0" />
    <title>Acme 运营台</title>
  </head>
  <body>
    <div id="root"></div>
    <script type="module" src="/src/main.tsx"></script>
  </body>
</html>`),
            ),
          ],
        },
        {
          tools: [
            tool(
              "Edit",
              {
                file_path: `${WS}/acme-dashboard/index.html`,
                old_string: `    <title>Acme 运营台</title>\n  </head>`,
                new_string: `    <title>Acme 运营台</title>\n    <script>\n      (function () {\n        var stored = localStorage.getItem("acme-theme");\n        var dark = stored === "dark" ||\n          (stored !== "light" && matchMedia("(prefers-color-scheme: dark)").matches);\n        if (dark) document.documentElement.classList.add("dark");\n        document.documentElement.style.colorScheme = dark ? "dark" : "light";\n      })();\n    </script>\n  </head>`,
              },
              `The file ${WS}/acme-dashboard/index.html has been updated successfully.`,
            ),
          ],
        },
        `原因是 **主题 class 加得太晚**：React 挂载、\`useEffect\` 执行之后才切到暗色，在那之前浏览器已经按亮色画了一帧。

修复方式：在 \`index.html\` 的 \`<head>\` 里加一段 **同步内联脚本**，在首次绘制前就决定主题：

1. 读取 \`localStorage\` 中的偏好；
2. 偏好为 \`system\`（或没有）时看 \`prefers-color-scheme\`；
3. 直接给 \`<html>\` 加上 \`dark\` class。

> 这段脚本必须保持内联且不加 \`type="module"\`，否则会被延迟执行，闪烁依旧。`,
      ],
    },
    {
      u: "图表（Recharts）在暗色下网格线和文字看不清。",
      a: [
        {
          tools: [
            tool(
              "Read",
              { file_path: `${WS}/acme-dashboard/src/components/charts/RevenueChart.tsx`, offset: 18, limit: 16 },
              numbered(`  return (
    <ResponsiveContainer width="100%" height={280}>
      <AreaChart data={data}>
        <CartesianGrid stroke="#e5e7eb" strokeDasharray="3 3" />
        <XAxis dataKey="date" tick={{ fill: "#6b7280", fontSize: 12 }} />
        <YAxis tick={{ fill: "#6b7280", fontSize: 12 }} />
        <Tooltip contentStyle={{ background: "#fff", borderColor: "#e5e7eb" }} />
        <Area dataKey="revenue" stroke="#4f46e5" fill="#4f46e5" fillOpacity={0.15} />
      </AreaChart>
    </ResponsiveContainer>
  );`, 18),
            ),
          ],
        },
        {
          say: "Recharts 的颜色是通过 props 传进去的 SVG 属性，不会自动跟 CSS 变量走。我加一个 `useChartColors` hook，从 CSS 变量里读出当前主题的颜色。",
          tools: [
            tool(
              "Write",
              {
                file_path: `${WS}/acme-dashboard/src/theme/useChartColors.ts`,
                content: `import { useMemo } from "react";\nimport { useTheme } from "./ThemeProvider";\n\nconst read = (name: string) =>\n  \`hsl(\${getComputedStyle(document.documentElement).getPropertyValue(name).trim()})\`;\n\nexport function useChartColors() {\n  const { resolved } = useTheme();\n  return useMemo(\n    () => ({\n      grid: read("--border"),\n      axis: read("--muted-foreground"),\n      surface: read("--card"),\n      primary: read("--primary"),\n    }),\n    // eslint-disable-next-line react-hooks/exhaustive-deps\n    [resolved],\n  );\n}`,
              },
              `File created successfully at: ${WS}/acme-dashboard/src/theme/useChartColors.ts`,
            ),
            tool(
              "Edit",
              {
                file_path: `${WS}/acme-dashboard/src/components/charts/RevenueChart.tsx`,
                old_string: `        <CartesianGrid stroke="#e5e7eb" strokeDasharray="3 3" />\n        <XAxis dataKey="date" tick={{ fill: "#6b7280", fontSize: 12 }} />\n        <YAxis tick={{ fill: "#6b7280", fontSize: 12 }} />\n        <Tooltip contentStyle={{ background: "#fff", borderColor: "#e5e7eb" }} />\n        <Area dataKey="revenue" stroke="#4f46e5" fill="#4f46e5" fillOpacity={0.15} />`,
                new_string: `        <CartesianGrid stroke={colors.grid} strokeDasharray="3 3" />\n        <XAxis dataKey="date" tick={{ fill: colors.axis, fontSize: 12 }} />\n        <YAxis tick={{ fill: colors.axis, fontSize: 12 }} />\n        <Tooltip contentStyle={{ background: colors.surface, borderColor: colors.grid }} />\n        <Area dataKey="revenue" stroke={colors.primary} fill={colors.primary} fillOpacity={0.15} />`,
              },
              `The file ${WS}/acme-dashboard/src/components/charts/RevenueChart.tsx has been updated successfully.`,
            ),
          ],
        },
        "改好了：网格线、坐标轴文字、Tooltip 背景和面积图主色都改为从 CSS 变量读取，并且以 `resolved` 作为依赖，切换主题时会重新计算。另外两个图表（`OrdersChart`、`ChannelPie`）结构相同，需要的话我一起改。",
      ],
    },
    {
      u: "跑一下类型检查和测试。",
      a: [
        {
          tools: [
            tool(
              "Bash",
              { command: "npx tsc --noEmit", description: "类型检查" },
              "src/components/ThemeToggle.tsx(14,9): error TS2322: Type '\"auto\"' is not assignable to type 'Theme'.\n\nFound 1 error in src/components/ThemeToggle.tsx:14",
              true,
            ),
          ],
        },
        {
          think: "ThemeToggle 第 14 行……我写的 OPTIONS 里是 system，没有 auto。应该是 TopBar 的旧代码里有一处 setTheme(\"auto\")？不对，报错文件就是 ThemeToggle。检查一下：可能是我在 title 的默认值里写错了。直接修正为 system。",
          tools: [
            tool(
              "Edit",
              { file_path: `${WS}/acme-dashboard/src/components/ThemeToggle.tsx`, old_string: `  const { theme = "auto", setTheme } = useTheme();`, new_string: `  const { theme, setTheme } = useTheme();` },
              `The file ${WS}/acme-dashboard/src/components/ThemeToggle.tsx has been updated successfully.`,
            ),
            tool(
              "Bash",
              { command: "npx tsc --noEmit && npm run test -- --run", description: "类型检查并运行单元测试" },
              ` RUN  v3.2.4 ${WS}/acme-dashboard

 ✓ src/utils/format.test.ts (12 tests) 9ms
 ✓ src/components/KpiCard.test.tsx (6 tests) 41ms
 ✓ src/components/DataTable.test.tsx (9 tests) 88ms
 ✓ src/hooks/useOrders.test.ts (8 tests) 23ms
 ✓ src/pages/LoginPage.test.tsx (7 tests) 132ms

 Test Files  5 passed (5)
      Tests  42 passed (42)
   Start at  14:31:07
   Duration  2.41s (transform 412ms, setup 380ms, collect 1.02s, tests 293ms)`,
            ),
          ],
        },
        "类型检查有 1 处错误：`ThemeToggle` 里解构时给 `theme` 写了个默认值 `\"auto\"`，不在 `Theme` 联合类型里，已删掉。现在 **tsc 通过，42 个测试全部通过**。",
      ],
    },
    {
      u: "给 ThemeProvider 补几个单元测试。",
      a: [
        {
          tools: [
            tool("Write", { file_path: `${WS}/acme-dashboard/src/theme/ThemeProvider.test.tsx`, content: THEME_TEST }, `File created successfully at: ${WS}/acme-dashboard/src/theme/ThemeProvider.test.tsx`),
            tool(
              "Bash",
              { command: "npm run test -- --run src/theme", description: "运行主题相关测试" },
              ` RUN  v3.2.4 ${WS}/acme-dashboard

 ✓ src/theme/ThemeProvider.test.tsx (4 tests) 57ms
   ✓ ThemeProvider > 默认跟随系统
   ✓ ThemeProvider > 读取本地存储的偏好
   ✓ ThemeProvider > 切换后写入本地存储
   ✓ ThemeProvider > 在 Provider 外使用时抛错

 Test Files  1 passed (1)
      Tests  4 passed (4)`,
            ),
          ],
        },
        "新增 4 个用例，覆盖：默认跟随系统、读取已保存偏好、切换后持久化、在 Provider 外调用报错。`matchMedia` 用 `vi.stubGlobal` 模拟，不依赖 jsdom 的实现。",
      ],
    },
    {
      u: "暗色下的对比度达标吗？帮我核对一下主要的文字/背景组合。",
      a: [
        {
          think: "按 WCAG 2.2 计算几组关键组合的对比度。正文 foreground(210 40% 96%) 对 background(222 47% 7%) 很高；muted-foreground(215 20% 65%) 对 card(222 40% 11%) 约 6.9:1，没问题；但 muted-foreground 对 muted(217 33% 17%) 约 5.2:1，小字号勉强；primary(239 84% 67%) 上放 primary-foreground 深色文字约 5.9:1。亮色模式 muted-foreground 47% 对白色约 4.8:1，刚过 AA。整体达标，可以把暗色 muted-foreground 提到 70% 留点余量。",
          say: `按 **WCAG 2.2 AA**（正文 ≥ 4.5:1，大字 ≥ 3:1）核对：

| 组合 | 亮色 | 暗色 | 结论 |
|------|-----:|-----:|------|
| 正文 \`foreground\` / \`background\` | 16.1 | 15.4 | ✅ |
| 卡片文字 \`card-foreground\` / \`card\` | 15.8 | 14.2 | ✅ |
| 次要文字 \`muted-foreground\` / \`card\` | 4.8 | 6.9 | ✅ |
| 次要文字 \`muted-foreground\` / \`muted\` | 4.6 | 5.2 | ⚠️ 余量小 |
| 按钮 \`primary-foreground\` / \`primary\` | 4.9 | 5.9 | ✅ |

全部达到 AA。只有表头这类「次要文字放在 muted 背景上」的组合余量偏小，我把暗色的 \`--muted-foreground\` 从 65% 提到 70%（对比度约 5.9:1）。`,
          tools: [
            tool(
              "Edit",
              { file_path: `${WS}/acme-dashboard/src/index.css`, old_string: "  --muted-foreground: 215 20% 65%;", new_string: "  --muted-foreground: 215 20% 70%;" },
              `The file ${WS}/acme-dashboard/src/index.css has been updated successfully.`,
            ),
          ],
        },
        "已调整。需要的话可以在 CI 里加 `@axe-core/playwright`，自动检查两种主题下的对比度。",
      ],
    },
    {
      u: "表格的斑马纹在暗色下太亮了。",
      a: [
        {
          tools: [
            tool("Grep", { pattern: "even:bg", path: "src", output_mode: "content", "-n": true }, `src/components/DataTable.tsx:31:        <tr className="even:bg-gray-50">`),
            tool(
              "Edit",
              {
                file_path: `${WS}/acme-dashboard/src/components/DataTable.tsx`,
                old_string: `      <thead className="bg-gray-100 text-gray-600">`,
                new_string: `      <thead className="bg-muted text-muted-foreground">`,
              },
              `The file ${WS}/acme-dashboard/src/components/DataTable.tsx has been updated successfully.`,
            ),
            tool(
              "Edit",
              {
                file_path: `${WS}/acme-dashboard/src/components/DataTable.tsx`,
                old_string: `        <tr className="even:bg-gray-50">`,
                new_string: `        <tr className="border-b border-border even:bg-muted/40 hover:bg-muted/70">`,
              },
              `The file ${WS}/acme-dashboard/src/components/DataTable.tsx has been updated successfully.`,
            ),
          ],
        },
        "斑马纹改成 `even:bg-muted/40`（暗色下约等于背景提亮 4%），并加了行分隔线和悬停高亮；表头同步换成语义色。",
      ],
    },
    {
      u: "顺便把登录页也适配一下。",
      a: [
        {
          tools: [
            tool(
              "Read",
              { file_path: `${WS}/acme-dashboard/src/pages/LoginPage.tsx`, offset: 20, limit: 14 },
              numbered(`  return (
    <div className="min-h-screen bg-gray-50">
      <form onSubmit={onSubmit} className="mx-auto mt-32 w-96 rounded-xl bg-white p-8 shadow">
        <h1 className="mb-6 text-xl font-semibold">登录 Acme 运营台</h1>
        <label className="text-sm">邮箱</label>
        <input className="border-gray-300 text-gray-900" />
        <label className="text-sm">密码</label>
        <input type="password" className="border-gray-300 text-gray-900" />
        <button className="mt-6 w-full rounded-md bg-brand-500 py-2 text-white">登录</button>
      </form>
    </div>
  );`, 20),
            ),
          ],
        },
        {
          tools: [
            tool(
              "Edit",
              {
                file_path: `${WS}/acme-dashboard/src/pages/LoginPage.tsx`,
                old_string: `    <div className="min-h-screen bg-gray-50">\n      <form onSubmit={onSubmit} className="mx-auto mt-32 w-96 rounded-xl bg-white p-8 shadow">`,
                new_string: `    <div className="min-h-screen bg-background">\n      <form onSubmit={onSubmit} className="mx-auto mt-32 w-96 rounded-xl border border-border bg-card p-8 shadow">`,
              },
              `The file ${WS}/acme-dashboard/src/pages/LoginPage.tsx has been updated successfully.`,
            ),
            tool(
              "Edit",
              {
                file_path: `${WS}/acme-dashboard/src/pages/LoginPage.tsx`,
                old_string: `        <input className="border-gray-300 text-gray-900" />\n        <label className="text-sm">密码</label>\n        <input type="password" className="border-gray-300 text-gray-900" />\n        <button className="mt-6 w-full rounded-md bg-brand-500 py-2 text-white">登录</button>`,
                new_string: `        <input className="border-border bg-background text-foreground" />\n        <label className="text-sm">密码</label>\n        <input type="password" className="border-border bg-background text-foreground" />\n        <button className="mt-6 w-full rounded-md bg-primary py-2 text-primary-foreground">登录</button>`,
              },
              `The file ${WS}/acme-dashboard/src/pages/LoginPage.tsx has been updated successfully.`,
            ),
          ],
        },
        "登录页已适配：页面背景、表单卡片、输入框和按钮都换成了语义色。按钮从 `brand-500` 改为 `primary`，暗色下会自动提亮。",
      ],
    },
    {
      u: "切换主题时加个过渡动画，但别影响首屏。",
      a: [
        {
          think: "如果直接给 * 加 transition，首屏内联脚本加 dark class 时也会触发过渡，而且所有 hover 动画都会变慢。更好的做法：只在用户主动切换时，给 <html> 临时加一个 theme-transition class，过渡结束后移除。",
          tools: [
            tool(
              "Edit",
              {
                file_path: `${WS}/acme-dashboard/src/index.css`,
                old_string: "body {\n  background: hsl(var(--background));",
                new_string: "html.theme-transition,\nhtml.theme-transition *,\nhtml.theme-transition *::before,\nhtml.theme-transition *::after {\n  transition: background-color 200ms ease, border-color 200ms ease, color 200ms ease !important;\n}\n\nbody {\n  background: hsl(var(--background));",
              },
              `The file ${WS}/acme-dashboard/src/index.css has been updated successfully.`,
            ),
            tool(
              "Edit",
              {
                file_path: `${WS}/acme-dashboard/src/theme/ThemeProvider.tsx`,
                old_string: "      setTheme: (next) => {\n        localStorage.setItem(STORAGE_KEY, next);\n        setThemeState(next);\n      },",
                new_string: "      setTheme: (next) => {\n        const root = document.documentElement;\n        root.classList.add(\"theme-transition\");\n        window.setTimeout(() => root.classList.remove(\"theme-transition\"), 250);\n        localStorage.setItem(STORAGE_KEY, next);\n        setThemeState(next);\n      },",
              },
              `The file ${WS}/acme-dashboard/src/theme/ThemeProvider.tsx has been updated successfully.`,
            ),
          ],
        },
        `实现思路：**只在用户点击切换时临时开启过渡**。

- \`index.css\`：\`html.theme-transition\` 下给背景、边框、文字颜色加 200ms 过渡；
- \`setTheme\`：切换前加上 \`theme-transition\`，250ms 后移除。

这样首屏的内联脚本不会触发动画，平时的 hover 动画也不受影响。系统主题自动切换时不加过渡，避免用户没操作时页面"自己动"。`,
      ],
    },
    {
      u: "跑一下 e2e 看看有没有截图回归。",
      a: [
        {
          tools: [
            tool(
              "Bash",
              { command: "npx playwright test --project=chromium", description: "运行 Playwright 端到端测试", timeout: 300000 },
              `Running 20 tests using 4 workers

  ✓   1 [chromium] › auth.spec.ts:12:3 › 登录 › 正确的账号可以登录 (1.8s)
  ✓   2 [chromium] › auth.spec.ts:27:3 › 登录 › 错误密码提示 (1.2s)
  ✓   3 [chromium] › orders.spec.ts:9:3 › 订单 › 按状态筛选 (2.4s)
  ...
  ✘  17 [chromium] › visual.spec.ts:8:3 › 视觉回归 › 首页 (3.1s)
  ✘  18 [chromium] › visual.spec.ts:15:3 › 视觉回归 › 订单列表 (2.9s)

  2 failed
    [chromium] › visual.spec.ts:8:3 › 视觉回归 › 首页
      Error: Screenshot comparison failed: 18234 pixels (ratio 0.02 of all image pixels) are different.
    [chromium] › visual.spec.ts:15:3 › 视觉回归 › 订单列表
      Error: Screenshot comparison failed: 9120 pixels (ratio 0.01 of all image pixels) are different.
  18 passed (41.6s)`,
              true,
            ),
          ],
        },
        `**18 通过，2 失败**，失败的都是视觉回归用例：

| 用例 | 差异像素 | 原因判断 |
|------|---------:|----------|
| 首页 | 18,234 (2%) | KPI 卡片新增描边、侧边栏激活态 |
| 订单列表 | 9,120 (1%) | 表头颜色、行分隔线 |

差异都对应这次有意的样式改动，不是 bug。确认无误后可以更新基线快照。`,
      ],
    },
    {
      u: "这两个是预期变化，更新快照吧。",
      a: [
        {
          tools: [
            tool(
              "Bash",
              { command: "npx playwright test visual.spec.ts --project=chromium --update-snapshots", description: "更新视觉回归基线" },
              `Running 2 tests using 2 workers

  ✓  1 [chromium] › visual.spec.ts:8:3 › 视觉回归 › 首页 (2.7s)
  ✓  2 [chromium] › visual.spec.ts:15:3 › 视觉回归 › 订单列表 (2.5s)

  2 passed (6.3s)`,
            ),
          ],
        },
        "快照已更新，`tests/visual.spec.ts-snapshots/` 下的两张图会出现在 diff 里。建议再加一组暗色截图用例，我可以在 `visual.spec.ts` 里用 `page.emulateMedia({ colorScheme: \"dark\" })` 补上。",
      ],
    },
    {
      u: "整理一下这次改动，写个 PR 描述。",
      a: [
        {
          tools: [
            tool(
              "Bash",
              { command: "git diff --stat main...HEAD", description: "查看分支改动统计" },
              ` index.html                                     | 10 ++++
 src/components/DataTable.tsx                   |  4 +-
 src/components/KpiCard.tsx                     |  6 +-
 src/components/Sidebar.tsx                     | 10 ++-
 src/components/ThemeToggle.tsx                 | 33 ++++++++++
 src/components/TopBar.tsx                      |  8 ++-
 src/components/charts/RevenueChart.tsx         | 12 ++--
 src/index.css                                  | 41 ++++++++----
 src/pages/LoginPage.tsx                        | 12 ++--
 src/theme/ThemeProvider.test.tsx               | 58 +++++++++++++++
 src/theme/ThemeProvider.tsx                    | 66 +++++++++++++++++
 src/theme/useChartColors.ts                    | 21 ++++++
 tailwind.config.ts                             |  8 +++
 tests/visual.spec.ts-snapshots/home.png        | Bin 182340 -> 179912 bytes
 tests/visual.spec.ts-snapshots/orders.png      | Bin 151208 -> 150776 bytes
 15 files changed, 262 insertions(+), 27 deletions(-)`,
            ),
          ],
        },
        `PR 描述整理好了：

## feat(theme): 支持暗色主题与跟随系统

### 概要
为运营台加入亮色 / 暗色 / 跟随系统三种主题，偏好保存在本地，刷新无闪烁。

### 主要改动
- **设计令牌**：\`index.css\` 定义 \`:root\` / \`.dark\` 两套语义化 CSS 变量，Tailwind 通过 \`hsl(var(--x))\` 引用
- **ThemeProvider**：管理主题偏好，监听 \`prefers-color-scheme\`，同步 \`color-scheme\`
- **防闪烁**：\`index.html\` 内联脚本在首帧前设置 \`dark\` class
- **组件适配**：Sidebar、TopBar、KpiCard、DataTable、LoginPage 去除写死的灰阶颜色
- **图表**：新增 \`useChartColors\`，Recharts 网格 / 坐标轴 / Tooltip 跟随主题
- **过渡动画**：仅在手动切换时启用 200ms 颜色过渡

### 测试
- [x] \`tsc --noEmit\`
- [x] Vitest：46 个用例通过（新增 ThemeProvider 4 个）
- [x] Playwright：20 个用例通过，更新 2 张视觉基线
- [x] 对比度：两种主题下主要文字组合均满足 WCAG AA

### 截图
| 亮色 | 暗色 |
|------|------|
| 首页、订单页通过 | 首页、订单页通过 |

需要我直接用 \`gh pr create\` 提交吗？`,
      ],
    },
    {
      u: "好的，提交吧，commit message 用约定式提交。",
      a: [
        {
          tools: [
            tool(
              "Bash",
              { command: "git add -A && git commit -m \"feat(theme): 支持暗色主题与跟随系统\" -m \"- 语义化 CSS 变量与 Tailwind 映射\n- ThemeProvider + 顶栏切换按钮\n- 首帧防闪烁、图表配色跟随主题\n- 更新视觉回归基线\"", description: "提交改动" },
              `[feat/dark-theme 4e1c9a2] feat(theme): 支持暗色主题与跟随系统
 15 files changed, 262 insertions(+), 27 deletions(-)
 create mode 100644 src/components/ThemeToggle.tsx
 create mode 100644 src/theme/ThemeProvider.test.tsx
 create mode 100644 src/theme/ThemeProvider.tsx
 create mode 100644 src/theme/useChartColors.ts`,
            ),
          ],
        },
        "已提交到 `feat/dark-theme`（`4e1c9a2`）。推送后就可以开 PR 了，描述可以直接用上面那份。",
      ],
    },
  ],
};

// ── Claude: other sessions ────────────────────────────────────────────────

const CLAUDE_SESSIONS = [
  DARK_THEME_SESSION,

  // acme-dashboard ─────────────────────────────────────────────────────────
  {
    project: "acme-dashboard",
    title: "把 axios 迁移到 fetch 封装",
    showTitle: true,
    model: "claude-opus-5-5",
    emptyThinking: true,
    daysAgo: 4,
    at: "10:12",
    branch: "refactor/fetch-client",
    tags: ["重构"],
    turns: [
      {
        u: "项目里只有十几个接口，想把 axios 去掉，换成一个基于 fetch 的小封装，保留拦截器那种能力（自动带 token、401 跳登录）。",
        a: [
          {
            tools: [
              tool("Grep", { pattern: "from \"axios\"", path: "src", output_mode: "files_with_matches" }, "src/api/client.ts\nsrc/api/orders.ts\nsrc/api/customers.ts\nsrc/api/auth.ts\nsrc/hooks/useExport.ts"),
              tool("Read", { file_path: P("acme-dashboard", "src/api/client.ts") }, numbered(`import axios from "axios";
import { getToken, logout } from "../auth/session";

export const client = axios.create({ baseURL: "/api", timeout: 15000 });

client.interceptors.request.use((config) => {
  const token = getToken();
  if (token) config.headers.Authorization = \`Bearer \${token}\`;
  return config;
});

client.interceptors.response.use(
  (response) => response.data,
  (error) => {
    if (error.response?.status === 401) logout();
    return Promise.reject(error);
  },
);`)),
            ],
          },
          {
            say: "axios 只在 5 个文件里用到，拦截器逻辑也很简单。我写一个 `request` 函数覆盖现有用法：",
            tools: [
              tool(
                "Write",
                {
                  file_path: P("acme-dashboard", "src/api/client.ts"),
                  content: `import { getToken, logout } from "../auth/session";

export class ApiError extends Error {
  constructor(public status: number, message: string, public body?: unknown) {
    super(message);
  }
}

interface RequestOptions extends Omit<RequestInit, "body"> {
  query?: Record<string, string | number | undefined>;
  body?: unknown;
  timeout?: number;
}

export async function request<T>(path: string, options: RequestOptions = {}): Promise<T> {
  const { query, body, timeout = 15000, headers, ...init } = options;
  const url = new URL(\`/api\${path}\`, location.origin);
  for (const [key, value] of Object.entries(query ?? {})) {
    if (value !== undefined) url.searchParams.set(key, String(value));
  }

  const token = getToken();
  const response = await fetch(url, {
    ...init,
    headers: {
      ...(body !== undefined ? { "Content-Type": "application/json" } : {}),
      ...(token ? { Authorization: \`Bearer \${token}\` } : {}),
      ...headers,
    },
    body: body !== undefined ? JSON.stringify(body) : undefined,
    signal: init.signal ?? AbortSignal.timeout(timeout),
  });

  if (response.status === 401) logout();
  const data = response.headers.get("content-type")?.includes("json") ? await response.json() : await response.text();
  if (!response.ok) throw new ApiError(response.status, response.statusText, data);
  return data as T;
}`,
                },
                created(P("acme-dashboard", "src/api/client.ts")),
              ),
            ],
          },
          `新的 \`request<T>()\` 对应关系：

| axios | fetch 封装 |
|-------|-----------|
| \`baseURL\` | 固定前缀 \`/api\` |
| \`timeout\` | \`AbortSignal.timeout()\` |
| 请求拦截器 | 统一注入 \`Authorization\` |
| 响应拦截器 | 401 调用 \`logout()\`，非 2xx 抛 \`ApiError\` |
| \`params\` | \`query\` 参数 |

接下来替换 4 个调用文件。`,
        ],
      },
      {
        u: "替换吧，顺便把 package.json 里的 axios 删掉。",
        a: [
          {
            tools: [
              tool("Edit", { file_path: P("acme-dashboard", "src/api/orders.ts"), old_string: "  const { data } = await client.get<OrderPage>(\"/orders\", { params: { page, status } });\n  return data;", new_string: "  return request<OrderPage>(\"/orders\", { query: { page, status } });" }, edited(P("acme-dashboard", "src/api/orders.ts"))),
              tool("Edit", { file_path: P("acme-dashboard", "src/api/customers.ts"), old_string: "  const { data } = await client.get<Customer[]>(\"/customers\");\n  return data;", new_string: "  return request<Customer[]>(\"/customers\");" }, edited(P("acme-dashboard", "src/api/customers.ts"))),
              tool("Edit", { file_path: P("acme-dashboard", "src/api/auth.ts"), old_string: "  const { data } = await client.post<Session>(\"/auth/login\", credentials);\n  return data;", new_string: "  return request<Session>(\"/auth/login\", { method: \"POST\", body: credentials });" }, edited(P("acme-dashboard", "src/api/auth.ts"))),
              tool("Bash", { command: "npm uninstall axios && npx tsc --noEmit", description: "移除 axios 并做类型检查" }, "\nremoved 9 packages, and audited 412 packages in 3s\n\nfound 0 vulnerabilities"),
            ],
          },
          "替换完成，`axios` 已从依赖中移除（顺带少了 9 个间接依赖），类型检查通过。`useExport.ts` 下载文件用的是 `responseType: \"blob\"`，我单独处理一下。",
        ],
      },
      {
        u: "导出那个需要拿到文件名，后端是在 Content-Disposition 里给的。",
        a: [
          {
            tools: [
              tool(
                "Edit",
                {
                  file_path: P("acme-dashboard", "src/hooks/useExport.ts"),
                  old_string: "  const response = await client.get(\"/orders/export\", { params: filters, responseType: \"blob\" });\n  saveAs(response.data, \"orders.xlsx\");",
                  new_string: "  const response = await fetch(`/api/orders/export?${new URLSearchParams(filters)}`, {\n    headers: authHeaders(),\n  });\n  if (!response.ok) throw new ApiError(response.status, response.statusText);\n  const disposition = response.headers.get(\"content-disposition\") ?? \"\";\n  const match = /filename\\*=UTF-8''([^;]+)/i.exec(disposition);\n  const name = match ? decodeURIComponent(match[1]) : \"orders.xlsx\";\n  saveAs(await response.blob(), name);",
                },
                edited(P("acme-dashboard", "src/hooks/useExport.ts")),
              ),
            ],
          },
          "导出改为直接用 `fetch` 拿 `Blob`，并从 `Content-Disposition` 的 `filename*=UTF-8''...` 解析文件名，中文文件名也能正确还原；解析失败时回退到 `orders.xlsx`。",
        ],
      },
    ],
  },
  {
    project: "acme-dashboard",
    title: "修复图表在窄屏下溢出",
    model: "claude-sonnet-5-5",
    daysAgo: 9,
    at: "16:40",
    branch: "fix/chart-overflow",
    turns: [
      {
        u: "首页的营收图在手机上会撑出横向滚动条，375px 宽度下最明显。",
        a: [
          {
            think: "ResponsiveContainer 放在 flex 子元素里时，子元素默认 min-width: auto，会被图表内容撑开。常见修复是给容器加 min-w-0。",
            tools: [tool("Grep", { pattern: "ResponsiveContainer", path: "src", output_mode: "content", "-n": true, "-B": 2 }, "src/pages/HomePage.tsx-40-      <section className=\"flex gap-4\">\nsrc/pages/HomePage.tsx-41-        <div className=\"flex-1 rounded-xl bg-card p-4\">\nsrc/components/charts/RevenueChart.tsx:19:    <ResponsiveContainer width=\"100%\" height={280}>")],
          },
          {
            tools: [tool("Edit", { file_path: P("acme-dashboard", "src/pages/HomePage.tsx"), old_string: "      <section className=\"flex gap-4\">\n        <div className=\"flex-1 rounded-xl bg-card p-4\">", new_string: "      <section className=\"flex flex-col gap-4 lg:flex-row\">\n        <div className=\"min-w-0 flex-1 rounded-xl bg-card p-4\">" }, edited(P("acme-dashboard", "src/pages/HomePage.tsx")))],
          },
          "原因是 flex 子元素默认 `min-width: auto`，`ResponsiveContainer` 测量到的宽度被图表内容撑大。加上 `min-w-0` 后容器可以收缩；同时让这一行在 `lg` 以下改为纵向排列，窄屏上两个图表上下堆叠。",
        ],
      },
      {
        u: "X 轴的日期标签在窄屏上挤在一起了。",
        a: [
          `可以根据容器宽度减少刻度数量，并把日期格式缩短：

${F}tsx
<XAxis
  dataKey="date"
  interval="preserveStartEnd"
  minTickGap={24}
  tickFormatter={(d) => dayjs(d).format(isNarrow ? "M/D" : "MM-DD")}
/>
${F}

- \`minTickGap\` 让 Recharts 自动跳过放不下的刻度；
- \`preserveStartEnd\` 保证首尾日期始终显示；
- \`isNarrow\` 可以用 \`useMediaQuery("(max-width: 640px)")\` 得到。`,
        ],
      },
    ],
  },
  {
    project: "acme-dashboard",
    title: "为 KPI 卡片补充单元测试",
    showTitle: true,
    model: "claude-sonnet-5-5",
    daysAgo: 16,
    at: "11:25",
    branch: "test/kpi-card",
    tags: ["测试"],
    turns: [
      {
        u: "KpiCard 组件现在没有测试，帮我补一下，重点是环比箭头和数字格式化。",
        a: [
          {
            tools: [
              tool("Read", { file_path: P("acme-dashboard", "src/components/KpiCard.tsx") }, numbered(`interface KpiCardProps {
  label: string;
  value: number;
  previous?: number;
  format?: "number" | "currency" | "percent";
}

export function KpiCard({ label, value, previous, format = "number" }: KpiCardProps) {
  const change = previous ? (value - previous) / previous : null;
  return (
    <div className="rounded-xl bg-white p-4 shadow-sm">
      <p className="text-sm text-gray-500">{label}</p>
      <p className="text-2xl font-semibold text-gray-900">{formatValue(value, format)}</p>
      {change !== null && <Trend change={change} />}
    </div>
  );
}`)),
            ],
          },
          {
            think: "边界：previous 为 0 时 `previous ?` 判断为假，change 为 null，不显示箭头——这其实掩盖了除零问题，但行为合理，测试里明确下来。还要测负增长、货币格式、百分比格式。",
            tools: [
              tool(
                "Write",
                {
                  file_path: P("acme-dashboard", "src/components/KpiCard.test.tsx"),
                  content: `import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { KpiCard } from "./KpiCard";

describe("KpiCard", () => {
  it("货币格式带千分位", () => {
    render(<KpiCard label="营收" value={1284300} format="currency" />);
    expect(screen.getByText("¥1,284,300")).toBeInTheDocument();
  });

  it("增长时显示上升箭头和百分比", () => {
    render(<KpiCard label="订单" value={120} previous={100} />);
    expect(screen.getByLabelText("环比上升")).toHaveTextContent("20.0%");
  });

  it("下降时显示下降箭头", () => {
    render(<KpiCard label="退款" value={45} previous={60} />);
    expect(screen.getByLabelText("环比下降")).toHaveTextContent("25.0%");
  });

  it("上期为 0 时不显示环比", () => {
    render(<KpiCard label="新客户" value={8} previous={0} />);
    expect(screen.queryByLabelText(/环比/)).toBeNull();
  });

  it("百分比格式保留一位小数", () => {
    render(<KpiCard label="转化率" value={0.0342} format="percent" />);
    expect(screen.getByText("3.4%")).toBeInTheDocument();
  });

  it("没有上期数据时不显示环比", () => {
    render(<KpiCard label="客单价" value={86} />);
    expect(screen.queryByLabelText(/环比/)).toBeNull();
  });
});`,
                },
                created(P("acme-dashboard", "src/components/KpiCard.test.tsx")),
              ),
              tool("Bash", { command: "npm run test -- --run KpiCard", description: "运行 KpiCard 测试" }, " ✓ src/components/KpiCard.test.tsx (6 tests) 38ms\n\n Test Files  1 passed (1)\n      Tests  6 passed (6)"),
            ],
          },
          "6 个用例全部通过，覆盖了三种格式、增长 / 下降 / 无上期 / 上期为 0 四种环比情况。\n\n> 注意：`previous={0}` 时目前是**静默不显示**环比，如果产品希望显示「新增」之类的文案，需要单独处理。",
        ],
      },
    ],
  },
  {
    project: "acme-dashboard",
    title: "解释一下 useMemo 和 useCallback 的区别",
    model: "claude-haiku-5-5",
    daysAgo: 22,
    at: "21:14",
    turns: [
      {
        u: "解释一下 useMemo 和 useCallback 的区别，什么时候真的需要用？",
        a: [
          `两者都是**缓存**，区别只在缓存的东西：

| | 缓存什么 | 等价写法 |
|---|---|---|
| \`useMemo(fn, deps)\` | \`fn()\` 的**返回值** | — |
| \`useCallback(fn, deps)\` | **函数本身** | \`useMemo(() => fn, deps)\` |

**真正需要的场景**通常只有三种：

1. **计算开销大**：比如对上万行数据排序、分组 → \`useMemo\`
2. **引用稳定性影响子组件**：子组件用了 \`React.memo\`，传入的对象 / 函数每次都是新引用会让 memo 失效 → \`useMemo\` / \`useCallback\`
3. **作为其他 hook 的依赖**：例如放进 \`useEffect\` 的依赖数组，避免每次渲染都触发

其余情况（普通的事件处理函数、简单计算）加了反而增加阅读负担。React 19 的编译器（React Compiler）开启后，大部分手写的 memo 都可以去掉。`,
        ],
      },
    ],
  },
  {
    project: "acme-dashboard",
    title: "日期格式化统一成 dayjs",
    model: "claude-sonnet-5-5",
    daysAgo: 27,
    at: "15:02",
    turns: [
      {
        u: "代码里日期格式化有 toLocaleDateString、moment、手写 padStart 好几种，统一成 dayjs。",
        a: [
          {
            tools: [
              tool("Grep", { pattern: "toLocaleDateString|moment\\(|padStart\\(2", path: "src", output_mode: "count" }, "src/components/DataTable.tsx:3\nsrc/pages/OrdersPage.tsx:2\nsrc/utils/format.ts:4\nsrc/hooks/useExport.ts:1"),
            ],
          },
          {
            tools: [
              tool(
                "Edit",
                {
                  file_path: P("acme-dashboard", "src/utils/format.ts"),
                  old_string: "export function formatDate(d: Date) {\n  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, \"0\")}-${String(d.getDate()).padStart(2, \"0\")}`;\n}",
                  new_string: "import dayjs from \"dayjs\";\n\nexport const formatDate = (d: dayjs.ConfigType) => dayjs(d).format(\"YYYY-MM-DD\");\nexport const formatDateTime = (d: dayjs.ConfigType) => dayjs(d).format(\"YYYY-MM-DD HH:mm\");",
                },
                edited(P("acme-dashboard", "src/utils/format.ts")),
              ),
            ],
          },
          "共 10 处，已在 `utils/format.ts` 提供 `formatDate` / `formatDateTime` 两个出口，其余文件改为调用它们；`moment` 可以从依赖里移除了（包体积约减少 67 KB gzip）。",
        ],
      },
    ],
  },

  // tidy-logs (Rust CLI) ───────────────────────────────────────────────────
  {
    project: "tidy-logs",
    title: "实现 --follow 实时追踪模式",
    showTitle: true,
    model: "claude-opus-5-5",
    daysAgo: 6,
    at: "20:18",
    branch: "feat/follow",
    tags: ["功能"],
    turns: [
      {
        u: "给 tidy-logs 加一个 `--follow` 参数，类似 `tail -f`：文件有新内容就继续解析输出，文件被轮转（rename + 新建）也要能跟上。",
        a: [
          {
            think: "需要处理两种情况：追加写入，以及 logrotate 的 rename+create。轮询方案最简单可靠：记录 inode（unix）/ 文件长度，长度变短或 inode 变化就重新打开。也可以用 notify crate，但跨平台行为差异大，先用 200ms 轮询。",
            tools: [
              tool("Read", { file_path: P("tidy-logs", "src/main.rs") }, numbered(`use clap::Parser;
use std::io::{BufRead, BufReader};

mod filter;
mod format;

#[derive(Parser)]
#[command(version, about = "Tail, filter and colorize structured logs")]
struct Args {
    /// Log file to read (stdin if omitted)
    path: Option<std::path::PathBuf>,
    /// Minimum level: trace, debug, info, warn, error
    #[arg(short, long, default_value = "info")]
    level: filter::Level,
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let reader: Box<dyn BufRead> = match &args.path {
        Some(path) => Box::new(BufReader::new(std::fs::File::open(path)?)),
        None => Box::new(BufReader::new(std::io::stdin())),
    };
    for line in reader.lines() {
        format::print_line(&line?, args.level);
    }
    Ok(())
}`)),
            ],
          },
          {
            say: "我新建一个 `follow.rs`，用轮询 + inode 检测实现，避免引入额外依赖：",
            tools: [
              tool(
                "Write",
                {
                  file_path: P("tidy-logs", "src/follow.rs"),
                  content: `use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

const POLL: Duration = Duration::from_millis(200);

/// Follow \`path\` like \`tail -F\`: keep reading appended lines and reopen the
/// file when it is truncated or replaced by log rotation.
pub fn follow(path: &Path, mut on_line: impl FnMut(&str)) -> anyhow::Result<()> {
    let mut file = File::open(path)?;
    let mut identity = identity(&file)?;
    file.seek(SeekFrom::End(0))?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();

    loop {
        line.clear();
        if reader.read_line(&mut line)? > 0 {
            on_line(line.trim_end_matches(['\\r', '\\n']));
            continue;
        }
        sleep(POLL);
        let Ok(current) = File::open(path) else { continue };
        let current_identity = identity(&current)?;
        let position = reader.stream_position()?;
        if current_identity != identity || current.metadata()?.len() < position {
            identity = current_identity;
            reader = BufReader::new(current);
        }
    }
}

#[cfg(unix)]
fn identity(file: &File) -> std::io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(file.metadata()?.ino())
}

#[cfg(not(unix))]
fn identity(file: &File) -> std::io::Result<u64> {
    Ok(file.metadata()?.created()?.elapsed().map(|d| d.as_secs()).unwrap_or(0))
}`,
                },
                created(P("tidy-logs", "src/follow.rs")),
              ),
              tool(
                "Edit",
                {
                  file_path: P("tidy-logs", "src/main.rs"),
                  old_string: "    level: filter::Level,\n}",
                  new_string: "    level: filter::Level,\n    /// Keep reading as the file grows (survives log rotation)\n    #[arg(short, long, requires = \"path\")]\n    follow: bool,\n}",
                },
                edited(P("tidy-logs", "src/main.rs")),
              ),
              tool(
                "Edit",
                {
                  file_path: P("tidy-logs", "src/main.rs"),
                  old_string: "    let args = Args::parse();\n",
                  new_string: "    let args = Args::parse();\n    if args.follow {\n        let path = args.path.as_deref().expect(\"clap enforces --follow requires path\");\n        return follow::follow(path, |line| format::print_line(line, args.level));\n    }\n",
                },
                edited(P("tidy-logs", "src/main.rs")),
              ),
            ],
          },
          `已实现 \`--follow\`（简写 \`-f\`）：

- **追加写入**：读到 EOF 后每 200ms 轮询一次；
- **截断**：文件长度小于当前读取位置时从头重新读；
- **轮转**（rename + create）：Unix 上比较 inode，变化后重新打开新文件；
- \`--follow\` 必须配合文件路径使用（\`requires = "path"\`），从 stdin 读取时没有意义。`,
        ],
      },
      {
        u: "写个集成测试模拟一次轮转。",
        a: [
          {
            tools: [
              tool(
                "Write",
                {
                  file_path: P("tidy-logs", "tests/follow.rs"),
                  content: `use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

#[test]
fn follows_across_rotation() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("app.log");
    std::fs::write(&log, "").unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_tidy-logs"))
        .args(["--follow", "--level", "debug"])
        .arg(&log)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(300));

    writeln!(std::fs::OpenOptions::new().append(true).open(&log).unwrap(), r#"{{"level":"info","msg":"before rotate"}}"#).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    std::fs::rename(&log, dir.path().join("app.log.1")).unwrap();
    std::fs::write(&log, "{\\"level\\":\\"warn\\",\\"msg\\":\\"after rotate\\"}\\n").unwrap();
    std::thread::sleep(Duration::from_millis(600));

    child.kill().unwrap();
    let output = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    assert!(output.contains("before rotate"));
    assert!(output.contains("after rotate"));
}`,
                },
                created(P("tidy-logs", "tests/follow.rs")),
              ),
              tool(
                "Bash",
                { command: "cargo test --test follow", description: "运行轮转集成测试" },
                `   Compiling tidy-logs v0.4.0 (${WS}/tidy-logs)
    Finished \`test\` profile [unoptimized + debuginfo] target(s) in 3.84s
     Running tests/follow.rs (target/debug/deps/follow-5c1f0e9b7a2d3e41)

running 1 test
test follows_across_rotation ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.42s`,
              ),
            ],
          },
          "测试通过：先写入一行、再把 `app.log` 重命名为 `app.log.1` 并新建同名文件，两行都能被输出。测试依赖 `tempfile`，我已经加到 `[dev-dependencies]`。",
        ],
      },
      {
        u: "Windows 上那个 identity 用创建时间靠谱吗？",
        a: [
          {
            think: "不太靠谱：created().elapsed() 每次调用都会变，比较必然不等，会导致每次轮询都重新打开文件——虽然功能上能工作（会从头重读，造成重复输出！），这是 bug。Windows 上应该用 file index（GetFileInformationByHandle 的 nFileIndexHigh/Low），std 里 windows::fs::MetadataExt::file_index 还是 unstable。可行方案：比较 creation_time() 原始值（MetadataExt::creation_time，稳定 API）。",
            say: `不靠谱，而且有 bug：\`created()?.elapsed()\` 是「距今多久」，**每次调用都会变**，导致每轮询一次就判定文件被替换、从头重读，会重复输出。

修正为比较创建时间的原始值（\`std::os::windows::fs::MetadataExt::creation_time\`，稳定 API）：

${F}rust
#[cfg(windows)]
fn identity(file: &File) -> std::io::Result<u64> {
    use std::os::windows::fs::MetadataExt;
    Ok(file.metadata()?.creation_time())
}
${F}

更严格的做法是用 \`GetFileInformationByHandle\` 取 file index，但需要 \`windows-sys\` 依赖；对日志轮转场景，创建时间已经足够区分新旧文件。`,
            tools: [
              tool("Edit", { file_path: P("tidy-logs", "src/follow.rs"), old_string: "#[cfg(not(unix))]\nfn identity(file: &File) -> std::io::Result<u64> {\n    Ok(file.metadata()?.created()?.elapsed().map(|d| d.as_secs()).unwrap_or(0))\n}", new_string: "#[cfg(windows)]\nfn identity(file: &File) -> std::io::Result<u64> {\n    use std::os::windows::fs::MetadataExt;\n    Ok(file.metadata()?.creation_time())\n}" }, edited(P("tidy-logs", "src/follow.rs"))),
            ],
          },
          "已修复。",
        ],
      },
    ],
  },
  {
    project: "tidy-logs",
    title: "修复 clippy 警告",
    model: "claude-sonnet-5-5",
    daysAgo: 12,
    at: "09:48",
    turns: [
      {
        u: "跑一下 cargo clippy --all-targets -- -D warnings，把警告都修掉。",
        a: [
          {
            tools: [
              tool(
                "Bash",
                { command: "cargo clippy --all-targets -- -D warnings", description: "运行 clippy" },
                `    Checking tidy-logs v0.4.0 (${WS}/tidy-logs)
error: this \`if\` statement can be collapsed
  --> src/filter.rs:42:9
   |
42 | /         if let Some(level) = value.get("level") {
43 | |             if let Some(level) = level.as_str() {
   | |_____________^
   = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#collapsible_match

error: redundant clone
  --> src/format.rs:17:31
   |
17 |     let message = record.message.clone();
   |                               ^^^^^^^^ help: remove this

error: could not compile \`tidy-logs\` (bin "tidy-logs") due to 2 previous errors`,
                true,
              ),
            ],
          },
          {
            tools: [
              tool("Edit", { file_path: P("tidy-logs", "src/filter.rs"), old_string: "        if let Some(level) = value.get(\"level\") {\n            if let Some(level) = level.as_str() {", new_string: "        if let Some(level) = value.get(\"level\").and_then(|level| level.as_str()) {\n            {" }, edited(P("tidy-logs", "src/filter.rs"))),
              tool("Edit", { file_path: P("tidy-logs", "src/format.rs"), old_string: "    let message = record.message.clone();", new_string: "    let message = record.message;" }, edited(P("tidy-logs", "src/format.rs"))),
              tool("Bash", { command: "cargo clippy --all-targets -- -D warnings", description: "复查 clippy" }, `    Checking tidy-logs v0.4.0 (${WS}/tidy-logs)\n    Finished \`dev\` profile [unoptimized + debuginfo] target(s) in 1.07s`),
            ],
          },
          "两处警告已修复（合并嵌套 `if let`、去掉多余的 `clone`），clippy 现在零警告。",
        ],
      },
    ],
  },
  {
    project: "tidy-logs",
    title: "写 README 的使用示例",
    model: "claude-haiku-5-5",
    daysAgo: 25,
    at: "22:30",
    turns: [
      {
        u: "README 的 Usage 部分写几个常用例子。",
        a: [
          {
            tools: [
              tool(
                "Edit",
                {
                  file_path: P("tidy-logs", "README.md"),
                  old_string: "## Usage\n\nTODO",
                  new_string: "## Usage\n\n```sh\n# 只看 warn 及以上\ntidy-logs app.log --level warn\n\n# 实时追踪，日志轮转后自动跟上\ntidy-logs -f /var/log/app/current.log\n\n# 从管道读取\nkubectl logs deploy/api | tidy-logs --level debug\n\n# 按字段过滤并输出 JSON\ntidy-logs app.log --where 'status>=500' --output json\n```",
                },
                edited(P("tidy-logs", "README.md")),
              ),
            ],
          },
          "加了 4 个例子：按级别过滤、`-f` 实时追踪、管道输入、按字段过滤输出 JSON。",
        ],
      },
    ],
  },

  // sales-pipeline (Python) ────────────────────────────────────────────────
  {
    project: "sales-pipeline",
    title: "修复 CSV 导入时的编码问题",
    showTitle: true,
    model: "claude-sonnet-5-5",
    daysAgo: 1,
    at: "09:35",
    branch: "fix/csv-encoding",
    tags: ["Bug", "数据"],
    subagents: [
      {
        model: "claude-haiku-5-5",
        task: "找出 pipeline/ 中所有读取 CSV 或调用 load_csv 的位置，确认哪些地方假设了 UTF-8 编码。",
        probes: [
          ["Grep", { pattern: "read_csv|load_csv|encoding=", path: "pipeline", output_mode: "content", "-n": true }, "pipeline/importer.py:31:    return pl.read_csv(path, encoding=\"utf8\")\npipeline/importer.py:58:        frames.append(load_csv(path))\npipeline/backfill.py:22:    df = load_csv(Path(args.file))\npipeline/stores.py:14:    return pl.read_csv(STORES_FILE, encoding=\"utf8\")"],
          ["Read", { file_path: P("sales-pipeline", "pipeline/stores.py"), limit: 20 }, numbered("from pathlib import Path\n\nimport polars as pl\n\nSTORES_FILE = Path(\"config/stores.csv\")\n\n\ndef load_stores() -> pl.DataFrame:\n    # 由运营在 Excel 中维护，导出为 UTF-8\n    return pl.read_csv(STORES_FILE, encoding=\"utf8\")")],
          ["Bash", { command: "file -i inbox/2026-12-02/*.csv | awk -F'charset=' '{print $2}' | sort | uniq -c", description: "统计各文件编码" }, "     29 utf-8\n      9 iso-8859-1"],
        ],
        summary: "读取入口共 3 处：importer.load_csv（门店上传）、backfill 复用 load_csv、stores.py 读取运营维护的门店表。只有门店上传的文件会出现 GBK（本批 9 个被识别为 iso-8859-1，实际为 GBK），stores.csv 是 UTF-8。",
      },
    ],
    turns: [
      {
        u: "门店上传的 CSV 有的是 GBK 编码，导入时报 UnicodeDecodeError，整个任务就挂了。日志在 logs/import-1203.log。",
        a: [
          {
            tools: [
              tool(
                "Bash",
                { command: "tail -n 20 logs/import-1203.log", description: "查看导入日志" },
                `2026-12-03 02:00:04 INFO  importer: found 38 files in inbox/2026-12-02
2026-12-03 02:00:05 INFO  importer: store_0012.csv -> 1,204 rows
2026-12-03 02:00:05 INFO  importer: store_0013.csv -> 987 rows
2026-12-03 02:00:06 ERROR importer: failed on store_0027.csv
Traceback (most recent call last):
  File "/home/demo/projects/sales-pipeline/pipeline/importer.py", line 31, in load_csv
    return pl.read_csv(path, encoding="utf8")
  File ".venv/lib/python3.12/site-packages/polars/io/csv/functions.py", line 418, in read_csv
    ...
polars.exceptions.ComputeError: invalid utf-8 sequence in csv
2026-12-03 02:00:06 ERROR pipeline: job aborted, 26 of 38 files imported`,
              ),
              tool("Bash", { command: "file -i inbox/2026-12-02/store_0027.csv && head -c 120 inbox/2026-12-02/store_0027.csv | xxd | head -4", description: "检查文件编码" }, `inbox/2026-12-02/store_0027.csv: text/plain; charset=iso-8859-1
00000000: c3c5 b5ea b1e0 bac5 2cc8 d5c6 da2c c9cc  ........,....,..
00000010: c6b7 2cca fdc1 bf2c bdf0 b6ee 0d0a 3030  ..,....,......00
00000020: 3237 2c32 3032 362d 3132 2d30 322c 5348  27,2026-12-02,SH
00000030: 2d30 3031 382c 342c 3135 362e 3030 0d0a  -0018,4,156.00..`),
            ],
          },
          {
            think: "`file` 误判成 iso-8859-1，实际字节 c3c5 b5ea = GBK 的「门店」。所以是 GBK/GB18030。修复：先尝试 utf-8（含 BOM），失败则回退 gb18030（GBK 的超集），统一转成 UTF-8 再交给 polars。另外单个文件失败不应该中断整个任务。",
            say: "`file` 把它识别成了 iso-8859-1，但前几个字节 `c3c5 b5ea` 解码成 GBK 正好是「门店」，所以实际是 **GBK** 编码。我改成按编码探测读取，并让单个文件失败时跳过而不是中断整个任务。",
            tools: [
              tool(
                "Edit",
                {
                  file_path: P("sales-pipeline", "pipeline/importer.py"),
                  old_string: "def load_csv(path: Path) -> pl.DataFrame:\n    return pl.read_csv(path, encoding=\"utf8\")",
                  new_string: "ENCODINGS = (\"utf-8-sig\", \"gb18030\")\n\n\ndef load_csv(path: Path) -> pl.DataFrame:\n    raw = path.read_bytes()\n    for encoding in ENCODINGS:\n        try:\n            text = raw.decode(encoding)\n        except UnicodeDecodeError:\n            continue\n        if encoding != \"utf-8-sig\":\n            log.warning(\"%s decoded as %s\", path.name, encoding)\n        return pl.read_csv(io.StringIO(text))\n    raise ImportError(f\"{path.name}: unsupported encoding\")",
                },
                edited(P("sales-pipeline", "pipeline/importer.py")),
              ),
              tool(
                "Edit",
                {
                  file_path: P("sales-pipeline", "pipeline/importer.py"),
                  old_string: "    for path in sorted(inbox.glob(\"*.csv\")):\n        frames.append(load_csv(path))",
                  new_string: "    failed: list[str] = []\n    for path in sorted(inbox.glob(\"*.csv\")):\n        try:\n            frames.append(load_csv(path))\n        except Exception:\n            log.exception(\"skip %s\", path.name)\n            failed.append(path.name)\n    if failed:\n        notify.warn(f\"{len(failed)} 个文件导入失败: {', '.join(failed)}\")",
                },
                edited(P("sales-pipeline", "pipeline/importer.py")),
              ),
            ],
          },
          `修复内容：

1. **编码探测**：依次尝试 \`utf-8-sig\`（兼容带 BOM 的 Excel 导出）和 \`gb18030\`（GBK 的超集，覆盖生僻字），非 UTF-8 时记一条 warning；
2. **容错**：单个文件失败只跳过并记录，最后汇总通知，不再中断整批任务。

> 为什么不用 \`chardet\`：对短文件误判率高（就像 \`file\` 这次的误判），而门店数据只可能是这两种编码，按顺序尝试更可靠。`,
        ],
      },
      {
        u: "加个测试，用一个 GBK 的样例文件。",
        a: [
          {
            tools: [
              tool(
                "Write",
                {
                  file_path: P("sales-pipeline", "tests/test_importer.py"),
                  content: `from pathlib import Path

import polars as pl

from pipeline.importer import load_csv

ROWS = "门店编号,日期,商品,数量,金额\\n0027,2026-12-02,SH-0018,4,156.00\\n"


def write(tmp_path: Path, name: str, encoding: str) -> Path:
    path = tmp_path / name
    path.write_bytes(ROWS.encode(encoding))
    return path


def test_reads_gbk(tmp_path):
    df = load_csv(write(tmp_path, "gbk.csv", "gbk"))
    assert df.columns == ["门店编号", "日期", "商品", "数量", "金额"]
    assert df["金额"].to_list() == [156.0]


def test_reads_utf8_with_bom(tmp_path):
    df = load_csv(write(tmp_path, "bom.csv", "utf-8-sig"))
    assert df.columns[0] == "门店编号"


def test_same_result_for_both_encodings(tmp_path):
    a = load_csv(write(tmp_path, "a.csv", "gbk"))
    b = load_csv(write(tmp_path, "b.csv", "utf-8"))
    assert a.equals(b)
`,
                },
                created(P("sales-pipeline", "tests/test_importer.py")),
              ),
              tool("Bash", { command: "uv run pytest tests/test_importer.py -q", description: "运行导入测试" }, "...                                                                      [100%]\n3 passed in 0.41s"),
            ],
          },
          "3 个测试通过：GBK、带 BOM 的 UTF-8，以及两种编码读取结果一致。样例数据直接在测试里生成，不需要提交二进制样例文件。",
        ],
      },
      {
        u: "把昨天失败的那 12 个文件补跑一下。",
        a: [
          {
            tools: [
              tool(
                "Bash",
                { command: "uv run python -m pipeline.run --date 2026-12-02 --only-failed", description: "补跑失败文件" },
                `2026-12-03 09:52:11 INFO  importer: retry 12 files from inbox/2026-12-02
2026-12-03 09:52:11 WARNING importer: store_0027.csv decoded as gb18030
2026-12-03 09:52:11 WARNING importer: store_0028.csv decoded as gb18030
...
2026-12-03 09:52:13 INFO  importer: 12 files -> 13,486 rows
2026-12-03 09:52:15 INFO  aggregate: daily_sales 2026-12-02 rebuilt (38 stores)
2026-12-03 09:52:16 INFO  report: uploaded reports/daily/2026-12-02.xlsx`,
              ),
            ],
          },
          "补跑完成：12 个文件（其中 9 个是 GBK）共 13,486 行，12 月 2 日的日报已按 38 家门店重新生成并上传。",
        ],
      },
    ],
  },
  {
    project: "sales-pipeline",
    title: "用 Polars 重写聚合步骤",
    showTitle: true,
    model: "claude-opus-5-5",
    daysAgo: 11,
    at: "14:50",
    branch: "perf/polars-aggregate",
    tags: ["性能"],
    turns: [
      {
        u: "aggregate.py 里用 pandas 做的按门店/品类汇总，数据量上来以后要跑 6 分钟，试试改成 Polars 的 lazy API。",
        a: [
          {
            tools: [
              tool("Read", { file_path: P("sales-pipeline", "pipeline/aggregate.py") }, numbered(`import pandas as pd


def daily_summary(orders: pd.DataFrame, products: pd.DataFrame) -> pd.DataFrame:
    df = orders.merge(products, on="sku", how="left")
    df["revenue"] = df["qty"] * df["price"]
    df = df[df["status"] != "refunded"]
    summary = (
        df.groupby(["store_id", "category"])
        .agg(orders=("order_id", "nunique"), qty=("qty", "sum"), revenue=("revenue", "sum"))
        .reset_index()
    )
    summary["avg_price"] = summary["revenue"] / summary["qty"]
    return summary.sort_values(["store_id", "revenue"], ascending=[True, False])`)),
            ],
          },
          {
            think: "pandas 版本先 merge 再过滤，退款订单也参与了 join。Polars lazy 会做谓词下推，把过滤提前；n_unique 在 group_by 里是并行的。注意 pandas 的 merge how=left 后 price 可能为 NaN，revenue 为 NaN，sum 会跳过；Polars 里 null 的 sum 也会跳过，行为一致。",
            tools: [
              tool(
                "Write",
                {
                  file_path: P("sales-pipeline", "pipeline/aggregate.py"),
                  content: `import polars as pl


def daily_summary(orders: pl.LazyFrame, products: pl.LazyFrame) -> pl.DataFrame:
    return (
        orders.filter(pl.col("status") != "refunded")
        .join(products, on="sku", how="left")
        .with_columns(revenue=pl.col("qty") * pl.col("price"))
        .group_by("store_id", "category")
        .agg(
            orders=pl.col("order_id").n_unique(),
            qty=pl.col("qty").sum(),
            revenue=pl.col("revenue").sum(),
        )
        .with_columns(avg_price=pl.col("revenue") / pl.col("qty"))
        .sort(["store_id", "revenue"], descending=[False, True])
        .collect()
    )
`,
                },
                created(P("sales-pipeline", "pipeline/aggregate.py")),
              ),
              tool(
                "Bash",
                { command: "uv run python scripts/bench_aggregate.py --rows 20_000_000", description: "对比新旧实现耗时" },
                `rows: 20,000,000  stores: 412  skus: 18,530
pandas  daily_summary: 371.4 s  peak RSS 9.8 GB
polars  daily_summary:  11.2 s  peak RSS 2.1 GB
results equal: True`,
              ),
            ],
          },
          `| 实现 | 耗时 | 峰值内存 |
|------|-----:|--------:|
| pandas | 371.4 s | 9.8 GB |
| **Polars lazy** | **11.2 s** | **2.1 GB** |

约 **33 倍** 提速，内存降到约 1/5，结果与旧实现逐行一致。主要收益来自：

- **谓词下推**：退款订单在 join 之前就被过滤掉；
- **并行 group_by**：\`n_unique\` 和 \`sum\` 在多核上并行；
- **只读需要的列**：上游改成 \`scan_parquet\` 后，未使用的列不会被加载。

调用方需要把 \`read_parquet\` 改为 \`scan_parquet\`，传入 \`LazyFrame\`。`,
        ],
      },
      {
        u: "上游那两处一起改了。",
        a: [
          {
            tools: [
              tool("Edit", { file_path: P("sales-pipeline", "pipeline/run.py"), old_string: "    orders = pd.read_parquet(warehouse / \"orders\" / f\"{day}.parquet\")\n    products = pd.read_parquet(warehouse / \"products.parquet\")", new_string: "    orders = pl.scan_parquet(warehouse / \"orders\" / f\"{day}.parquet\")\n    products = pl.scan_parquet(warehouse / \"products.parquet\")" }, edited(P("sales-pipeline", "pipeline/run.py"))),
              tool("Bash", { command: "uv run pytest -q", description: "运行全部测试" }, "..........................                                               [100%]\n26 passed in 3.87s"),
            ],
          },
          "已改为 `scan_parquet`，全部 26 个测试通过。",
        ],
      },
    ],
  },
  {
    project: "sales-pipeline",
    title: "添加每日调度与失败告警",
    model: "claude-sonnet-5-5",
    daysAgo: 19,
    at: "17:20",
    turns: [
      {
        u: "现在是手动跑的，帮我配成每天凌晨 2 点自动执行，失败时发企业微信群机器人通知。",
        a: [
          {
            tools: [
              tool(
                "Write",
                {
                  file_path: P("sales-pipeline", "deploy/sales-pipeline.service"),
                  content: "[Unit]\nDescription=Daily sales pipeline\nOnFailure=sales-pipeline-alert.service\n\n[Service]\nType=oneshot\nWorkingDirectory=/home/demo/projects/sales-pipeline\nExecStart=/home/demo/.local/bin/uv run python -m pipeline.run --date yesterday\n",
                },
                created(P("sales-pipeline", "deploy/sales-pipeline.service")),
              ),
              tool(
                "Write",
                { file_path: P("sales-pipeline", "deploy/sales-pipeline.timer"), content: "[Unit]\nDescription=Run sales pipeline every day at 02:00\n\n[Timer]\nOnCalendar=*-*-* 02:00:00\nPersistent=true\nRandomizedDelaySec=120\n\n[Install]\nWantedBy=timers.target\n" },
                created(P("sales-pipeline", "deploy/sales-pipeline.timer")),
              ),
              tool(
                "Write",
                {
                  file_path: P("sales-pipeline", "deploy/alert.sh"),
                  content: "#!/usr/bin/env bash\nset -euo pipefail\nlog=$(journalctl -u sales-pipeline.service -n 15 --no-pager | tail -c 1500)\ncurl -sS -X POST \"$WEBHOOK_URL\" -H 'Content-Type: application/json' \\\n  -d \"$(jq -n --arg log \"$log\" '{msgtype:\"markdown\",markdown:{content:(\"**销售数据管道执行失败**\\n```\\n\" + $log + \"\\n```\")}}')\"\n",
                },
                created(P("sales-pipeline", "deploy/alert.sh")),
              ),
            ],
          },
          `用 **systemd timer** 实现（比 cron 多了失败钩子和错过补跑）：

| 文件 | 作用 |
|------|------|
| \`sales-pipeline.service\` | 执行一次管道，失败时触发 \`OnFailure\` |
| \`sales-pipeline.timer\` | 每天 02:00，\`Persistent=true\` 关机错过会补跑 |
| \`alert.sh\` | 取最后 15 行日志，发到群机器人 |

安装：

${F}bash
sudo cp deploy/*.service deploy/*.timer /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now sales-pipeline.timer
systemctl list-timers sales-pipeline.timer
${F}

\`WEBHOOK_URL\` 放在 \`/etc/sales-pipeline.env\`，通过 \`EnvironmentFile=\` 引入，不要写进仓库。`,
        ],
      },
    ],
  },
  {
    project: "sales-pipeline",
    title: "这个正则为什么匹配不到全角逗号",
    model: "claude-haiku-5-5",
    daysAgo: 29,
    at: "10:05",
    turns: [
      {
        u: "re.split(r\"[,;]\", text) 拆不开「苹果，香蕉；橙子」，为什么？",
        a: [
          `因为字符类 \`[,;]\` 只包含**半角**的 \`,\` 和 \`;\`，而文本里是**全角**的 \`，\`（U+FF0C）和 \`；\`（U+FF1B），它们是不同的字符。

把全角也加进去即可：

${F}python
import re

re.split(r"[,;，；、\\s]+", "苹果，香蕉；橙子")
# ['苹果', '香蕉', '橙子']
${F}

顺手加了顿号 \`、\` 和空白；\`+\` 可以避免连续分隔符产生空字符串。如果数据来源很杂，也可以先 \`unicodedata.normalize("NFKC", text)\` 把全角统一转成半角再拆分。`,
        ],
      },
    ],
  },

  // notes-blog (Astro) ─────────────────────────────────────────────────────
  {
    project: "notes-blog",
    title: "博客文章加目录和阅读时间",
    showTitle: true,
    model: "claude-sonnet-5-5",
    daysAgo: 7,
    at: "22:10",
    branch: "feat/toc",
    tags: ["博客"],
    turns: [
      {
        u: "文章页想在右侧加一个目录（滚动时高亮当前章节），标题下面显示预计阅读时间。",
        a: [
          {
            tools: [
              tool("Glob", { pattern: "src/{layouts,components}/**/*.astro" }, "src/layouts/BaseLayout.astro\nsrc/layouts/PostLayout.astro\nsrc/components/Header.astro\nsrc/components/Footer.astro\nsrc/components/PostCard.astro"),
              tool("Read", { file_path: P("notes-blog", "src/layouts/PostLayout.astro"), limit: 20 }, numbered(`---
import BaseLayout from "./BaseLayout.astro";
const { frontmatter } = Astro.props;
---
<BaseLayout title={frontmatter.title}>
  <article class="prose mx-auto">
    <h1>{frontmatter.title}</h1>
    <time>{frontmatter.date}</time>
    <slot />
  </article>
</BaseLayout>`)),
            ],
          },
          {
            say: "Astro 渲染 Markdown 时会提供 `headings`，可以直接生成目录；阅读时间用 remark 插件在构建期计算。",
            tools: [
              tool(
                "Write",
                {
                  file_path: P("notes-blog", "src/plugins/remark-reading-time.mjs"),
                  content: "import { toString } from \"mdast-util-to-string\";\n\n// 中文按 400 字/分钟，英文按 220 词/分钟估算\nexport function remarkReadingTime() {\n  return (tree, { data }) => {\n    const text = toString(tree);\n    const cjk = (text.match(/[\\u4e00-\\u9fff]/g) ?? []).length;\n    const words = text.replace(/[\\u4e00-\\u9fff]/g, \" \").split(/\\s+/).filter(Boolean).length;\n    data.astro.frontmatter.minutes = Math.max(1, Math.round(cjk / 400 + words / 220));\n  };\n}\n",
                },
                created(P("notes-blog", "src/plugins/remark-reading-time.mjs")),
              ),
              tool(
                "Write",
                {
                  file_path: P("notes-blog", "src/components/Toc.astro"),
                  content: "---\nconst { headings } = Astro.props;\nconst items = headings.filter((h) => h.depth >= 2 && h.depth <= 3);\n---\n<nav class=\"toc sticky top-24 text-sm\" aria-label=\"目录\">\n  <p class=\"mb-2 font-semibold\">目录</p>\n  <ul>\n    {items.map((h) => (\n      <li class={h.depth === 3 ? \"pl-3\" : \"\"}>\n        <a href={`#${h.slug}`} data-slug={h.slug}>{h.text}</a>\n      </li>\n    ))}\n  </ul>\n</nav>\n<script>\n  const links = new Map([...document.querySelectorAll(\".toc a\")].map((a) => [a.dataset.slug, a]));\n  const observer = new IntersectionObserver((entries) => {\n    for (const entry of entries) {\n      if (!entry.isIntersecting) continue;\n      links.forEach((a) => a.classList.remove(\"active\"));\n      links.get(entry.target.id)?.classList.add(\"active\");\n    }\n  }, { rootMargin: \"0px 0px -70% 0px\" });\n  document.querySelectorAll(\"article h2, article h3\").forEach((h) => observer.observe(h));\n</script>\n",
                },
                created(P("notes-blog", "src/components/Toc.astro")),
              ),
            ],
          },
          `完成：

- **阅读时间**：\`remark-reading-time.mjs\` 在构建期统计，中文按 400 字/分钟、英文按 220 词/分钟，写入 \`frontmatter.minutes\`；
- **目录**：\`Toc.astro\` 取 h2/h3，\`IntersectionObserver\` 在标题进入视口上 30% 区域时高亮对应条目。

还需要在 \`astro.config.mjs\` 的 \`markdown.remarkPlugins\` 里注册插件，并在 \`PostLayout\` 里引入 \`<Toc headings={headings} />\`。`,
        ],
      },
      {
        u: "目录在手机上隐藏掉。",
        a: ["给 `<nav>` 加上 `hidden xl:block` 即可：小于 1280px 时不显示，文章正文占满宽度。如果手机上也想要目录，可以改成文章开头的可折叠 `<details>`。"],
      },
    ],
  },
  {
    project: "notes-blog",
    title: "Fix broken image paths after migration",
    model: "claude-sonnet-5-5",
    daysAgo: 14,
    at: "19:42",
    turns: [
      {
        u: "After moving posts from Hexo to Astro, images in old posts 404. They use paths like /images/2023/foo.png.",
        a: [
          {
            tools: [
              tool("Grep", { pattern: "\\]\\(/images/", path: "src/content/posts", output_mode: "count" }, "src/content/posts/2023-03-rust-errors.md:6\nsrc/content/posts/2023-07-vim-setup.md:4\nsrc/content/posts/2024-01-year-review.md:11"),
              tool("Bash", { command: "ls public/ && ls source/images | head", description: "Check where the images live" }, "favicon.svg\nrobots.txt\n2023\n2024"),
            ],
          },
          {
            tools: [tool("Bash", { command: "git mv source/images public/images && rmdir source", description: "Move images into public/" }, "")],
          },
          "The images were still in Hexo's `source/images/` folder, which Astro doesn't serve. I moved them to `public/images/`, so the existing absolute paths (`/images/2023/...`) resolve again — no need to touch the 21 references in the posts.",
        ],
      },
    ],
  },
  {
    project: "notes-blog",
    title: "写一个周报的 frontmatter 模板",
    model: "claude-haiku-5-5",
    daysAgo: 21,
    at: "23:05",
    turns: [
      {
        u: "给 weekly 目录写一个 frontmatter 模板，带标签和封面图。",
        a: [
          `${F}yaml
---
title: "周报 #{{number}}：{{一句话总结}}"
date: {{YYYY-MM-DD}}
tags: [周报, 读书, 工具]
cover: ./cover.jpg
coverAlt: "本周封面"
draft: true
summary: >-
  本周读完了《……》，折腾了……，记录几个值得分享的链接。
---
${F}

建议在 \`src/content/config.ts\` 里给 \`weekly\` 集合加上对应的 zod schema，\`cover\` 用 \`image()\` 校验，写错路径时构建期就会报错。`,
        ],
      },
    ],
  },

  // go-shortlink (Go) ──────────────────────────────────────────────────────
  {
    project: "go-shortlink",
    title: "给短链服务加 Redis 缓存",
    showTitle: true,
    model: "claude-opus-5-5",
    daysAgo: 5,
    at: "15:28",
    branch: "feat/redis-cache",
    tags: ["性能", "后端"],
    subagents: [
      {
        model: "claude-sonnet-5-5",
        task: "梳理短链跳转的调用链：HTTP handler → service → repository，列出每一层的超时和错误处理。",
        probes: [
          ["Grep", { pattern: "Resolve\\(", path: ".", output_mode: "content", "-n": true }, "internal/http/redirect.go:18:\ttarget, err := h.links.Resolve(r.Context(), chi.URLParam(r, \"code\"))\ninternal/link/service.go:24:func (s *Service) Resolve(ctx context.Context, code string) (string, error) {\ninternal/link/service_test.go:41:\tgot, err := svc.Resolve(ctx, \"abc123\")"],
          ["Read", { file_path: P("go-shortlink", "internal/http/redirect.go"), limit: 30 }, numbered("func (h *Handler) Redirect(w http.ResponseWriter, r *http.Request) {\n\ttarget, err := h.links.Resolve(r.Context(), chi.URLParam(r, \"code\"))\n\tswitch {\n\tcase errors.Is(err, link.ErrNotFound):\n\t\thttp.NotFound(w, r)\n\tcase err != nil:\n\t\th.log.Error(\"resolve\", \"err\", err)\n\t\thttp.Error(w, \"internal error\", http.StatusInternalServerError)\n\tdefault:\n\t\thttp.Redirect(w, r, target, http.StatusFound)\n\t}\n}", 17)],
          ["Grep", { pattern: "Timeout|WithTimeout", path: ".", output_mode: "content", "-n": true }, "cmd/server/main.go:31:\t\tReadHeaderTimeout: 5 * time.Second,\ninternal/postgres/pool.go:19:\tcfg.ConnConfig.ConnectTimeout = 3 * time.Second"],
          ["Read", { file_path: P("go-shortlink", "internal/postgres/link_repo.go"), limit: 20 }, numbered("func (r *LinkRepo) FindByCode(ctx context.Context, code string) (link.Link, error) {\n\tvar l link.Link\n\terr := r.pool.QueryRow(ctx, `SELECT code, target FROM links WHERE code = $1`, code).Scan(&l.Code, &l.Target)\n\tif errors.Is(err, pgx.ErrNoRows) {\n\t\treturn l, link.ErrNotFound\n\t}\n\treturn l, err\n}")],
        ],
        summary: "调用链为 Redirect handler → link.Service.Resolve → postgres.LinkRepo.FindByCode。只有连接建立有 3s 超时，查询本身没有超时，依赖请求 context；ErrNotFound 映射为 404，其余错误记录日志并返回 500。缓存层适合插在 Service.Resolve 外面。",
      },
    ],
    turns: [
      {
        u: "短链跳转每次都查 PostgreSQL，高峰期 p99 到了 80ms。加一层 Redis 缓存，注意缓存穿透。",
        a: [
          {
            think: "跳转是读多写少，适合 cache-aside。穿透：不存在的 code 也缓存一个空标记（短 TTL）。击穿：热点 key 过期瞬间大量请求打到 DB，可以用 singleflight 合并。雪崩：TTL 加随机抖动。",
            tools: [
              tool("Read", { file_path: P("go-shortlink", "internal/link/service.go"), offset: 20, limit: 18 }, numbered(`type Service struct {
	repo Repository
}

func (s *Service) Resolve(ctx context.Context, code string) (string, error) {
	link, err := s.repo.FindByCode(ctx, code)
	if errors.Is(err, ErrNotFound) {
		return "", ErrNotFound
	}
	if err != nil {
		return "", fmt.Errorf("find link %q: %w", code, err)
	}
	return link.Target, nil
}`, 20)),
            ],
          },
          {
            tools: [
              tool(
                "Write",
                {
                  file_path: P("go-shortlink", "internal/link/cache.go"),
                  content: `package link

import (
	"context"
	"errors"
	"math/rand/v2"
	"time"

	"github.com/redis/go-redis/v9"
	"golang.org/x/sync/singleflight"
)

const (
	cachePrefix = "link:"
	missMarker  = "\\x00"
	hitTTL      = 24 * time.Hour
	missTTL     = 2 * time.Minute
)

// CachedResolver wraps Service.Resolve with Redis (cache-aside).
type CachedResolver struct {
	svc   *Service
	rdb   *redis.Client
	group singleflight.Group
}

func (c *CachedResolver) Resolve(ctx context.Context, code string) (string, error) {
	key := cachePrefix + code
	if v, err := c.rdb.Get(ctx, key).Result(); err == nil {
		if v == missMarker {
			return "", ErrNotFound // cached miss: protects the DB from penetration
		}
		return v, nil
	}

	v, err, _ := c.group.Do(code, func() (any, error) {
		target, err := c.svc.Resolve(ctx, code)
		switch {
		case errors.Is(err, ErrNotFound):
			c.rdb.Set(ctx, key, missMarker, missTTL)
		case err == nil:
			c.rdb.Set(ctx, key, target, jitter(hitTTL))
		}
		return target, err
	})
	if err != nil {
		return "", err
	}
	return v.(string), nil
}

// jitter spreads expirations by ±10% to avoid a cache avalanche.
func jitter(d time.Duration) time.Duration {
	return d + time.Duration(rand.Int64N(int64(d/5))) - d/10
}`,
                },
                created(P("go-shortlink", "internal/link/cache.go")),
              ),
            ],
          },
          `已新增 \`CachedResolver\`（cache-aside），对三类常见问题都有处理：

| 问题 | 场景 | 处理 |
|------|------|------|
| **穿透** | 大量请求不存在的 code | 缓存空标记 \`\\x00\`，TTL 2 分钟 |
| **击穿** | 热点 key 过期瞬间并发回源 | \`singleflight\` 合并同一 code 的回源请求 |
| **雪崩** | 大量 key 同时过期 | TTL 加 ±10% 随机抖动 |

Redis 读失败时直接回源数据库，缓存故障不会影响跳转。`,
        ],
      },
      {
        u: "压测对比一下。",
        a: [
          {
            tools: [
              tool(
                "Bash",
                { command: "make bench-redirect  # wrk -t8 -c256 -d30s", description: "压测跳转接口" },
                `== without cache ==
  Latency     p50 12.4ms   p90 41.8ms   p99 83.6ms
  Requests/sec: 18,412

== with redis cache ==
  Latency     p50  1.9ms   p90  3.7ms   p99  9.2ms
  Requests/sec: 96,877
  cache hit ratio: 98.7%`,
              ),
            ],
          },
          "p99 从 **83.6ms 降到 9.2ms**，吞吐提升约 5.3 倍，命中率 98.7%。剩余 1.3% 主要是新生成的短链首次访问。",
        ],
      },
      {
        u: "修改或删除短链的时候缓存怎么失效？",
        a: [
          {
            tools: [
              tool(
                "Edit",
                {
                  file_path: P("go-shortlink", "internal/link/service.go"),
                  old_string: "func (s *Service) Update(ctx context.Context, code, target string) error {\n\treturn s.repo.UpdateTarget(ctx, code, target)\n}",
                  new_string: "func (s *Service) Update(ctx context.Context, code, target string) error {\n\tif err := s.repo.UpdateTarget(ctx, code, target); err != nil {\n\t\treturn err\n\t}\n\t// Delete after the write commits; the next read repopulates the cache.\n\treturn s.cache.Invalidate(ctx, code)\n}",
                },
                edited(P("go-shortlink", "internal/link/service.go")),
              ),
            ],
          },
          "采用「**先写数据库，再删缓存**」：写入成功后删除对应 key，下次读取时回源并重新填充。删除操作同理。极端并发下仍可能短暂读到旧值，如果业务要求更严格，可以再加一次延迟双删（例如 500ms 后再删一次）。",
        ],
      },
    ],
  },
  {
    project: "go-shortlink",
    title: "排查 go test 偶发失败",
    model: "claude-sonnet-5-5",
    daysAgo: 13,
    at: "10:40",
    tags: ["Bug"],
    turns: [
      {
        u: "CI 上 go test ./... 大概十次有一次失败，本地很难复现。",
        a: [
          {
            tools: [
              tool(
                "Bash",
                { command: "go test -race -count=50 ./internal/... 2>&1 | grep -E '^(---|FAIL|ok|WARNING)' | sort | uniq -c", description: "加 race 检测重复跑 50 次" },
                `     50 ok  	example.com/shortlink/internal/link	12.304s
      4 --- FAIL: TestStats_Concurrent (0.03s)
      2 WARNING: DATA RACE
      1 FAIL	example.com/shortlink/internal/stats	3.118s`,
              ),
              tool(
                "Read",
                { file_path: P("go-shortlink", "internal/stats/counter.go"), offset: 8, limit: 12 },
                numbered(`type Counter struct {
	hits map[string]int
}

func (c *Counter) Inc(code string) {
	c.hits[code]++
}

func (c *Counter) Get(code string) int {
	return c.hits[code]
}`, 8),
              ),
            ],
          },
          {
            tools: [
              tool(
                "Edit",
                {
                  file_path: P("go-shortlink", "internal/stats/counter.go"),
                  old_string: "type Counter struct {\n\thits map[string]int\n}\n\nfunc (c *Counter) Inc(code string) {\n\tc.hits[code]++\n}\n\nfunc (c *Counter) Get(code string) int {\n\treturn c.hits[code]\n}",
                  new_string: "type Counter struct {\n\tmu   sync.Mutex\n\thits map[string]int\n}\n\nfunc (c *Counter) Inc(code string) {\n\tc.mu.Lock()\n\tc.hits[code]++\n\tc.mu.Unlock()\n}\n\nfunc (c *Counter) Get(code string) int {\n\tc.mu.Lock()\n\tdefer c.mu.Unlock()\n\treturn c.hits[code]\n}",
                },
                edited(P("go-shortlink", "internal/stats/counter.go")),
              ),
              tool("Bash", { command: "go test -race -count=50 ./internal/stats/", description: "复测" }, "ok  	example.com/shortlink/internal/stats	9.871s"),
            ],
          },
          "根因是 `stats.Counter` 的 map 在多个 goroutine 中**并发读写**，`-race` 一跑就报了 DATA RACE。加互斥锁后连续 50 次全部通过。建议在 CI 的 `go test` 上默认开启 `-race`。",
        ],
      },
    ],
  },
  {
    project: "go-shortlink",
    title: "生成 Dockerfile 多阶段构建",
    model: "claude-haiku-5-5",
    daysAgo: 24,
    at: "16:15",
    turns: [
      {
        u: "写一个多阶段构建的 Dockerfile，最终镜像越小越好。",
        a: [
          {
            tools: [
              tool(
                "Write",
                {
                  file_path: P("go-shortlink", "Dockerfile"),
                  content: "FROM golang:1.25-alpine AS build\nWORKDIR /src\nCOPY go.mod go.sum ./\nRUN go mod download\nCOPY . .\nRUN CGO_ENABLED=0 go build -trimpath -ldflags='-s -w' -o /out/shortlink ./cmd/server\n\nFROM gcr.io/distroless/static-debian12:nonroot\nCOPY --from=build /out/shortlink /shortlink\nEXPOSE 8080\nUSER nonroot:nonroot\nENTRYPOINT [\"/shortlink\"]\n",
                },
                created(P("go-shortlink", "Dockerfile")),
              ),
            ],
          },
          "最终镜像基于 `distroless/static`（约 2 MB）+ 静态编译的二进制，总共约 **14 MB**；以非 root 用户运行。`go.mod` 单独先复制，依赖层可以被缓存。",
        ],
      },
    ],
  },
  {
    project: "tidy-logs",
    title: "Cargo.toml 里哪些依赖可以去掉",
    model: "claude-sonnet-5-5",
    daysAgo: 17,
    at: "13:12",
    turns: [
      {
        u: "看看 Cargo.toml 里有没有没用到的依赖。",
        a: [
          {
            tools: [
              tool(
                "Bash",
                { command: "cargo machete", description: "检查未使用的依赖" },
                "Analyzing dependencies of crates in this directory...\ncargo-machete found the following unused dependencies in this directory:\ntidy-logs -- ./Cargo.toml:\n\tlazy_static\n\tregex\n\nIf you believe cargo-machete has detected an unused crate erroneously, ...",
              ),
            ],
          },
          "`lazy_static` 和 `regex` 已经没有引用了（之前的过滤逻辑改成 `serde_json` 之后遗留的），可以直接删除，编译时间大约能少 4 秒。`std::sync::LazyLock` 已稳定，以后也不需要 `lazy_static` 了。",
        ],
      },
    ],
  },

  // Git worktrees (see WORKTREES) ─────────────────────────────────────────
  {
    project: "acme-dashboard-reports",
    title: "报表导出支持按周汇总",
    showTitle: true,
    model: "claude-sonnet-5-5",
    daysAgo: 3,
    at: "15:20",
    branch: "feat/weekly-report",
    tags: ["报表"],
    turns: [
      {
        u: "设计稿里这张柱状图要按周汇总，现在的导出只有按天。看一下截图，帮我改导出逻辑。",
        images: [chartImage([60, 92, 74, 118, 135, 101, 128])],
        a: [
          {
            say: "截图是 7 根按周汇总的柱子。我先看导出函数。",
            tools: [tool("Read", { file_path: P("acme-dashboard-reports", "src/export/report.ts") }, numbered("export function toRows(days: DayStat[]) {\n  return days.map((day) => [day.date, day.revenue]);\n}"))],
          },
          {
            tools: [tool("Edit", { file_path: P("acme-dashboard-reports", "src/export/report.ts"), old_string: "export function toRows(days: DayStat[]) {\n  return days.map((day) => [day.date, day.revenue]);\n}", new_string: "export function toRows(days: DayStat[], unit: \"day\" | \"week\" = \"day\") {\n  if (unit === \"day\") return days.map((day) => [day.date, day.revenue]);\n  const weeks = Map.groupBy(days, (day) => startOfWeek(day.date));\n  return [...weeks].map(([week, items]) => [week, sum(items, \"revenue\")]);\n}" }, edited(P("acme-dashboard-reports", "src/export/report.ts")))],
          },
          "`toRows` 新增 `unit` 参数，传 `\"week\"` 时按周一分组求和；默认仍按天，原有调用不受影响。",
        ],
      },
    ],
  },
  {
    project: "acme-dashboard/.claude/worktrees/bold-otter",
    title: "试验：用 CSS Grid 重排首页",
    showTitle: true,
    model: "claude-haiku-5-5",
    daysAgo: 12,
    at: "17:05",
    branch: "worktree-bold-otter",
    turns: [
      {
        u: "在单独的工作树里试一下，用 CSS Grid 重排首页的卡片，看看值不值得换。",
        a: ["试验结论：Grid 让卡片在 1280px 以上能自动填满一行，代码少了约 20 行；但图表卡片需要跨两列，窄屏要单独处理。建议等暗色主题合并后再换。"],
      },
    ],
  },
  {
    project: "design-tokens-v2",
    title: "整理颜色令牌命名",
    showTitle: true,
    model: "claude-sonnet-5-5",
    daysAgo: 6,
    at: "10:40",
    branch: "v2",
    turns: [
      {
        u: "颜色令牌现在有 blue-500 也有 primary，帮我定一套命名规则。",
        a: ["建议分两层：**原始令牌**（`blue-500`）只在令牌文件里出现，**语义令牌**（`color-primary`、`color-border`）给组件使用。组件里禁止直接引用原始令牌，可以用 lint 规则检查。"],
      },
    ],
  },
  {
    project: "design-tokens-docs",
    title: "文档站展示全部令牌",
    model: "claude-haiku-5-5",
    daysAgo: 7,
    at: "16:30",
    branch: "docs",
    turns: [
      {
        u: "文档站加一页，把所有令牌按类别列出来，带色块预览。",
        a: ["页面从 `tokens.json` 生成：按 `color / space / radius` 分组，颜色类显示色块和对比度，其余显示数值。令牌文件更新后重新构建即可，不需要手动维护。"],
      },
    ],
  },
];

// ── Codex ─────────────────────────────────────────────────────────────────

/** Codex `shell` call; output in the CLI's plain-text format. */
function sh(project, command, output, exitCode = 0) {
  const wall = (0.2 + rand() * 4).toFixed(1);
  return tool("shell", { command, workdir: `${WS}/${project}`, timeout_ms: 120000 }, `Exit code: ${exitCode}\nWall time: ${wall} seconds\nOutput:\n${output}`, exitCode !== 0);
}
function patch(text, files) {
  return tool("apply_patch", { input: `*** Begin Patch\n${text}\n*** End Patch` }, `Success. Updated the following files:\n${files.join("\n")}`);
}

const CODEX_SESSIONS = [
  {
    project: "inventory-api",
    title: "为库存接口添加游标分页",
    model: "gpt-5.5",
    daysAgo: 2,
    at: "10:20",
    branch: "feat/cursor-pagination",
    tags: ["API"],
    turns: [
      {
        u: "GET /items 现在用 offset 分页，数据多了以后翻到后面很慢，而且翻页期间有新增会重复。改成游标分页，保持向后兼容。",
        a: [
          {
            think: "**Planning cursor pagination**\n先看路由和 Prisma 查询怎么写的。游标用 id（自增、唯一、有索引）最简单；对外编码成 base64 避免客户端依赖内部 id 语义。兼容：如果请求带 page 参数则继续走 offset 分支，并在响应头里加 Deprecation。",
            tools: [
              sh("inventory-api", "rg -n \"findMany|page\" src/routes/items.ts", "14:  const page = Number(query.page ?? 1);\n15:  const size = Math.min(Number(query.size ?? 20), 100);\n16:  const items = await db.item.findMany({ skip: (page - 1) * size, take: size, orderBy: { id: \"asc\" } });\n17:  const total = await db.item.count();\n18:  return { items, page, size, total };"),
            ],
          },
          {
            think: "**Implementing cursor branch**\nnext_cursor 用 take: size + 1 判断是否还有下一页，避免再 count 一次。",
            tools: [
              patch(
                `*** Update File: src/routes/items.ts
@@
-  const page = Number(query.page ?? 1);
-  const size = Math.min(Number(query.size ?? 20), 100);
-  const items = await db.item.findMany({ skip: (page - 1) * size, take: size, orderBy: { id: "asc" } });
-  const total = await db.item.count();
-  return { items, page, size, total };
+  const size = Math.min(Number(query.size ?? 20), 100);
+  if (query.page !== undefined) {
+    reply.header("Deprecation", "true");
+    return legacyOffsetPage(Number(query.page), size);
+  }
+  const after = query.cursor ? decodeCursor(query.cursor) : undefined;
+  const rows = await db.item.findMany({
+    take: size + 1,
+    ...(after ? { cursor: { id: after }, skip: 1 } : {}),
+    orderBy: { id: "asc" },
+  });
+  const hasMore = rows.length > size;
+  const items = hasMore ? rows.slice(0, size) : rows;
+  return { items, nextCursor: hasMore ? encodeCursor(items.at(-1)!.id) : null };`,
                ["M src/routes/items.ts"],
              ),
              patch(
                `*** Add File: src/lib/cursor.ts
+export const encodeCursor = (id: number) => Buffer.from(\`i:\${id}\`).toString("base64url");
+
+export function decodeCursor(cursor: string): number {
+  const [kind, value] = Buffer.from(cursor, "base64url").toString().split(":");
+  const id = Number(value);
+  if (kind !== "i" || !Number.isSafeInteger(id)) throw new BadRequestError("invalid cursor");
+  return id;
+}`,
                ["A src/lib/cursor.ts"],
              ),
            ],
          },
          `已改为游标分页：

- 新请求：\`GET /items?size=20&cursor=<nextCursor>\`，响应 \`{ items, nextCursor }\`，最后一页 \`nextCursor\` 为 \`null\`；
- 游标是 \`base64url("i:<id>")\`，客户端无需理解内部 id；
- **兼容**：带 \`page\` 参数的旧请求仍走 offset 分页，并返回 \`Deprecation: true\` 响应头；
- 用 \`take: size + 1\` 判断是否还有下一页，省掉了一次 \`count()\`。`,
        ],
      },
      {
        u: "跑一下测试，再补两个游标的用例。",
        a: [
          {
            tools: [
              patch(
                `*** Update File: test/items.test.ts
@@
+  it("walks all pages with nextCursor", async () => {
+    await seedItems(45);
+    const seen: number[] = [];
+    let cursor: string | null = null;
+    do {
+      const res = await app.inject({ url: \`/items?size=20\${cursor ? \`&cursor=\${cursor}\` : ""}\` });
+      const body = res.json();
+      seen.push(...body.items.map((item: { id: number }) => item.id));
+      cursor = body.nextCursor;
+    } while (cursor);
+    expect(seen).toHaveLength(45);
+    expect(new Set(seen).size).toBe(45);
+  });
+
+  it("rejects a malformed cursor", async () => {
+    const res = await app.inject({ url: "/items?cursor=not-a-cursor" });
+    expect(res.statusCode).toBe(400);
+  });`,
                ["M test/items.test.ts"],
              ),
              sh("inventory-api", "pnpm vitest run test/items.test.ts", " ✓ test/items.test.ts (8 tests) 612ms\n\n Test Files  1 passed (1)\n      Tests  8 passed (8)\n   Duration  2.14s"),
            ],
          },
          "8 个用例全部通过，新增：遍历 45 条数据无重复无遗漏、非法游标返回 400。",
        ],
      },
    ],
  },
  {
    project: "inventory-api",
    title: "修复并发扣减库存的竞态问题",
    model: "gpt-5.5",
    effort: "high",
    daysAgo: 8,
    at: "15:05",
    branch: "fix/stock-race",
    tags: ["Bug", "并发"],
    turns: [
      {
        u: "秒杀活动的时候出现了超卖：库存 100 的商品卖出了 117 件。扣减逻辑在 src/services/stock.ts。",
        a: [
          {
            think: "**Investigating overselling**\n典型的 read-modify-write 竞态：先读 stock，判断够不够，再写回 stock - qty。两个请求同时读到 100，各自写回。需要看现在的代码确认。",
            tools: [
              sh("inventory-api", "sed -n '1,40p' src/services/stock.ts", `export async function reserve(itemId: number, qty: number) {
  const item = await db.item.findUniqueOrThrow({ where: { id: itemId } });
  if (item.stock < qty) throw new OutOfStockError(itemId);
  await db.item.update({ where: { id: itemId }, data: { stock: item.stock - qty } });
  await db.reservation.create({ data: { itemId, qty } });
}`),
            ],
          },
          {
            think: "**Choosing atomic update**\n方案对比：1）SELECT ... FOR UPDATE 行锁，正确但高并发下排队；2）条件更新 UPDATE item SET stock = stock - qty WHERE id = ? AND stock >= qty，看影响行数，单条 SQL 原子完成，无需显式锁。选 2，并把预留记录放在同一事务里。",
            tools: [
              patch(
                `*** Update File: src/services/stock.ts
@@
 export async function reserve(itemId: number, qty: number) {
-  const item = await db.item.findUniqueOrThrow({ where: { id: itemId } });
-  if (item.stock < qty) throw new OutOfStockError(itemId);
-  await db.item.update({ where: { id: itemId }, data: { stock: item.stock - qty } });
-  await db.reservation.create({ data: { itemId, qty } });
+  await db.$transaction(async (tx) => {
+    // Atomic conditional decrement: no read-modify-write window.
+    const { count } = await tx.item.updateMany({
+      where: { id: itemId, stock: { gte: qty } },
+      data: { stock: { decrement: qty } },
+    });
+    if (count === 0) throw new OutOfStockError(itemId);
+    await tx.reservation.create({ data: { itemId, qty } });
+  });
 }`,
                ["M src/services/stock.ts"],
              ),
            ],
          },
          `**根因**：先读库存、在应用里判断、再写回，是经典的 *read-modify-write* 竞态。两个请求同时读到 \`stock = 100\`，各自写回 \`99\`，实际卖出了两件。

**修复**：改成数据库端的条件原子更新：

${F}sql
UPDATE item SET stock = stock - $qty
WHERE id = $id AND stock >= $qty;   -- 影响 0 行 = 库存不足
${F}

- 判断和扣减在一条语句里完成，不存在并发窗口；
- 与预留记录放在同一事务里，任一步失败整体回滚；
- 不需要 \`SELECT ... FOR UPDATE\`，热点商品下不会排队等锁。`,
        ],
      },
      {
        u: "写个并发测试证明确实不会超卖。",
        a: [
          {
            tools: [
              patch(
                `*** Add File: test/stock.concurrency.test.ts
+import { describe, expect, it } from "vitest";
+import { db } from "../src/db";
+import { reserve } from "../src/services/stock";
+
+describe("reserve under contention", () => {
+  it("never oversells", async () => {
+    const item = await db.item.create({ data: { sku: "FLASH-1", stock: 100 } });
+    const results = await Promise.allSettled(Array.from({ length: 300 }, () => reserve(item.id, 1)));
+    const ok = results.filter((r) => r.status === "fulfilled").length;
+    const { stock } = await db.item.findUniqueOrThrow({ where: { id: item.id } });
+    expect(ok).toBe(100);
+    expect(stock).toBe(0);
+    expect(await db.reservation.count({ where: { itemId: item.id } })).toBe(100);
+  });
+});`,
                ["A test/stock.concurrency.test.ts"],
              ),
              sh("inventory-api", "pnpm vitest run test/stock.concurrency.test.ts", " ✓ test/stock.concurrency.test.ts (1 test) 1873ms\n   ✓ reserve under contention > never oversells 1871ms\n\n Test Files  1 passed (1)\n      Tests  1 passed (1)"),
              sh("inventory-api", "git stash && pnpm vitest run test/stock.concurrency.test.ts; git stash pop", ` ✗ test/stock.concurrency.test.ts (1 test) 1540ms
   ✗ reserve under contention > never oversells
     AssertionError: expected 131 to be 100

 Test Files  1 failed (1)
      Tests  1 failed (1)`, 1),
            ],
          },
          "300 个并发请求抢 100 件库存：修复后**恰好 100 个成功**，库存归零，预留记录 100 条。作为对照，在旧代码上跑同一个测试会卖出 131 件，说明测试确实能复现问题。",
        ],
      },
      {
        u: "生产上已经超卖的 17 单怎么处理比较好？",
        a: [
          {
            think: "**Advising remediation**\n这是业务问题不是代码问题：找出超卖的订单（按创建时间排序，超过库存的部分），给出 SQL 查询，建议联系客户或补货，不要自动取消。",
            say: `建议按「先确认、再沟通、最后补偿」处理，不要直接自动取消：

1. **定位超卖订单**（按预留时间，库存之外的就是超卖部分）：

${F}sql
SELECT r.id, r.order_id, r.created_at
FROM reservation r
WHERE r.item_id = 1042
ORDER BY r.created_at
OFFSET 100;  -- 前 100 件是有效库存
${F}

2. **联系仓库确认能否补货**：能补货就正常发货，只是延迟；
3. **无法补货**的订单走人工退款，并附优惠券补偿；
4. 修复上线后在监控里加一条告警：\`stock < 0\` 的商品数 > 0 立即通知。`,
          },
        ],
      },
    ],
  },
  {
    project: "inventory-api",
    title: "生成 OpenAPI 文档",
    model: "gpt-5.4",
    daysAgo: 15,
    at: "11:00",
    turns: [
      {
        u: "用 @fastify/swagger 根据现有路由的 schema 生成 OpenAPI 文档，挂在 /docs。",
        a: [
          {
            tools: [
              sh("inventory-api", "pnpm add @fastify/swagger @fastify/swagger-ui", "Packages: +14\n++++++++++++++\nProgress: resolved 412, reused 398, downloaded 14, added 14, done\n\ndependencies:\n+ @fastify/swagger 9.6.0\n+ @fastify/swagger-ui 5.4.1\n\nDone in 4.2s"),
              patch(
                `*** Update File: src/app.ts
@@
+  await app.register(swagger, {
+    openapi: {
+      info: { title: "Inventory API", version: pkg.version },
+      components: { securitySchemes: { bearer: { type: "http", scheme: "bearer" } } },
+    },
+  });
+  await app.register(swaggerUi, { routePrefix: "/docs" });`,
                ["M src/app.ts"],
              ),
              sh("inventory-api", "pnpm build && node dist/scripts/export-openapi.js > openapi.json && jq '.paths | keys' openapi.json", "[\n  \"/items\",\n  \"/items/{id}\",\n  \"/items/{id}/stock\",\n  \"/reservations\",\n  \"/reservations/{id}\",\n  \"/warehouses\"\n]"),
            ],
          },
          "已注册 `@fastify/swagger` 与 `swagger-ui`，访问 `/docs` 即可查看；同时导出了 `openapi.json`（6 个路径），可以提交到仓库给前端生成类型。",
        ],
      },
    ],
  },
  {
    project: "ml-forecast",
    title: "训练脚本支持断点续训",
    model: "gpt-5.5",
    daysAgo: 6,
    at: "21:40",
    branch: "feat/resume",
    turns: [
      {
        u: "train.py 训练一次要 9 个小时，经常被抢占实例打断。加上断点续训：每个 epoch 保存 checkpoint，启动时自动从最新的恢复。",
        a: [
          {
            think: "**Designing checkpointing**\n要保存的不只是模型权重：optimizer、lr scheduler、GradScaler（如果用了 AMP）、当前 epoch、best metric、RNG 状态。写文件要原子（先写 tmp 再 rename），否则被打断时可能留下半个 checkpoint。",
            tools: [sh("ml-forecast", "rg -n \"optimizer|scheduler|GradScaler|for epoch\" train.py", "41:    optimizer = torch.optim.AdamW(model.parameters(), lr=cfg.lr, weight_decay=0.01)\n42:    scheduler = torch.optim.lr_scheduler.OneCycleLR(optimizer, max_lr=cfg.lr, total_steps=total_steps)\n43:    scaler = torch.amp.GradScaler()\n58:    for epoch in range(cfg.epochs):")],
          },
          {
            tools: [
              patch(
                `*** Add File: forecast/checkpoint.py
+import os
+import random
+from pathlib import Path
+
+import numpy as np
+import torch
+
+
+def save(path: Path, **state) -> None:
+    state["rng"] = {"python": random.getstate(), "numpy": np.random.get_state(), "torch": torch.get_rng_state()}
+    tmp = path.with_suffix(".tmp")
+    torch.save(state, tmp)
+    os.replace(tmp, path)  # atomic: never leaves a half-written checkpoint
+
+
+def latest(directory: Path) -> Path | None:
+    files = sorted(directory.glob("epoch-*.pt"))
+    return files[-1] if files else None
+
+
+def restore(path: Path, model, optimizer, scheduler, scaler) -> dict:
+    state = torch.load(path, map_location="cpu", weights_only=False)
+    model.load_state_dict(state["model"])
+    optimizer.load_state_dict(state["optimizer"])
+    scheduler.load_state_dict(state["scheduler"])
+    scaler.load_state_dict(state["scaler"])
+    random.setstate(state["rng"]["python"])
+    np.random.set_state(state["rng"]["numpy"])
+    torch.set_rng_state(state["rng"]["torch"])
+    return state`,
                ["A forecast/checkpoint.py"],
              ),
              patch(
                `*** Update File: train.py
@@
-    for epoch in range(cfg.epochs):
+    start_epoch, best = 0, float("inf")
+    if (ckpt := checkpoint.latest(cfg.ckpt_dir)) is not None:
+        state = checkpoint.restore(ckpt, model, optimizer, scheduler, scaler)
+        start_epoch, best = state["epoch"] + 1, state["best"]
+        log.info("resumed from %s (epoch %d, best %.4f)", ckpt.name, state["epoch"], best)
+
+    for epoch in range(start_epoch, cfg.epochs):
@@
+        checkpoint.save(
+            cfg.ckpt_dir / f"epoch-{epoch:03d}.pt",
+            epoch=epoch, best=best, model=model.state_dict(), optimizer=optimizer.state_dict(),
+            scheduler=scheduler.state_dict(), scaler=scaler.state_dict(),
+        )`,
                ["M train.py"],
              ),
            ],
          },
          `已支持断点续训：

| 保存内容 | 原因 |
|----------|------|
| 模型 / optimizer / scheduler | 恢复后学习率曲线和动量不跳变 |
| \`GradScaler\` | AMP 的 loss scale 状态 |
| epoch、best | 继续计数，早停判断不丢失 |
| Python / NumPy / Torch RNG | 数据增强与采样可复现 |

写入用 \`os.replace\` 保证原子性，实例在保存途中被回收也不会留下损坏的文件。`,
        ],
      },
      {
        u: "checkpoint 会不会把磁盘写满？",
        a: [
          {
            tools: [
              patch(
                `*** Update File: forecast/checkpoint.py
@@
+def prune(directory: Path, keep: int = 3) -> None:
+    for old in sorted(directory.glob("epoch-*.pt"))[:-keep]:
+        old.unlink()`,
                ["M forecast/checkpoint.py"],
              ),
            ],
          },
          "会的：每个 checkpoint 约 1.3 GB，40 个 epoch 就是 52 GB。加了 `prune(keep=3)`，每次保存后只保留最近 3 个；最优模型另存为 `best.pt` 不参与清理。",
        ],
      },
    ],
  },
  {
    project: "ml-forecast",
    title: "为什么验证集 MAPE 突然变高",
    model: "gpt-5.4",
    daysAgo: 18,
    at: "14:22",
    tags: ["排查"],
    turns: [
      {
        u: "上周起验证集 MAPE 从 11% 跳到了 38%，训练集指标正常。",
        a: [
          {
            think: "**Diagnosing metric jump**\nMAPE 对真实值接近 0 的样本极其敏感（除以 y）。如果验证集里新增了销量为 0 或很小的样本（新门店、停售商品），MAPE 会被个别点拉爆。先看分位数。",
            tools: [
              sh("ml-forecast", "python -m forecast.diagnose --split valid --metric mape --by store_type", `store_type   n      mape    median_ape  share_y_lt_1
flagship     4120   0.102   0.071       0.000
standard     18833  0.118   0.083       0.002
popup        612    4.917   0.340       0.284
-----
overall      23565  0.381   0.081       0.009`),
            ],
          },
          `问题出在 **popup（快闪店）**：它们只有 612 个样本，但 MAPE 高达 491%，把整体从约 11% 拉到了 38%。

原因是 MAPE 的分母是真实销量，快闪店有 **28% 的样本销量小于 1**，预测 2 件实际 0.5 件，误差就是 300%。这些门店是上周才加入验证集的。

建议：

1. 改用 **WAPE**（\`Σ|y-ŷ| / Σ|y|\`）或 sMAPE 作为主指标，对小值不敏感；
2. 分门店类型分别报告指标；
3. 中位数 APE 一直稳定在 8% 左右，说明模型本身没有退化。`,
        ],
      },
    ],
  },
  {
    project: "infra-terraform",
    title: "给 staging 环境加 CloudFront 分发",
    model: "gpt-5.5",
    daysAgo: 10,
    at: "16:48",
    branch: "infra/cloudfront-staging",
    tags: ["基础设施"],
    turns: [
      {
        u: "staging 的前端现在直接走 S3 网站托管，加一个 CloudFront 分发，开 OAC，域名 staging.example.com。",
        a: [
          {
            tools: [
              patch(
                `*** Add File: modules/static-site/cloudfront.tf
+resource "aws_cloudfront_origin_access_control" "site" {
+  name                              = "\${var.name}-oac"
+  origin_access_control_origin_type = "s3"
+  signing_behavior                  = "always"
+  signing_protocol                  = "sigv4"
+}
+
+resource "aws_cloudfront_distribution" "site" {
+  enabled             = true
+  aliases             = [var.domain]
+  default_root_object = "index.html"
+  price_class         = "PriceClass_100"
+
+  origin {
+    domain_name              = aws_s3_bucket.site.bucket_regional_domain_name
+    origin_id                = "s3-site"
+    origin_access_control_id = aws_cloudfront_origin_access_control.site.id
+  }
+
+  default_cache_behavior {
+    target_origin_id       = "s3-site"
+    viewer_protocol_policy = "redirect-to-https"
+    allowed_methods        = ["GET", "HEAD"]
+    cached_methods         = ["GET", "HEAD"]
+    cache_policy_id        = data.aws_cloudfront_cache_policy.optimized.id
+    compress               = true
+  }
+
+  custom_error_response {
+    error_code         = 403
+    response_code      = 200
+    response_page_path = "/index.html"
+  }
+
+  viewer_certificate {
+    acm_certificate_arn      = var.certificate_arn
+    ssl_support_method       = "sni-only"
+    minimum_protocol_version = "TLSv1.2_2021"
+  }
+
+  restrictions {
+    geo_restriction { restriction_type = "none" }
+  }
+}`,
                ["A modules/static-site/cloudfront.tf"],
              ),
              sh("infra-terraform", "cd envs/staging && terraform plan -no-color | tail -n 12", `  # module.web.aws_s3_bucket_website_configuration.site will be destroyed
  - resource "aws_s3_bucket_website_configuration" "site" {
      - bucket = "acme-staging-web" -> null
    }

  # module.web.aws_cloudfront_distribution.site will be created
  + resource "aws_cloudfront_distribution" "site" {
      + aliases = ["staging.example.com"]
      ...
    }

Plan: 4 to add, 1 to change, 1 to destroy.`),
            ],
          },
          `plan 结果：**新增 4、修改 1、销毁 1**。

| 动作 | 资源 | 说明 |
|------|------|------|
| \`+\` | CloudFront 分发、OAC | 新建 |
| \`+\` | Route 53 记录 | \`staging.example.com\` 指向分发 |
| \`~\` | S3 bucket policy | 只允许该分发通过 OAC 读取 |
| \`-\` | S3 网站托管配置 | 改用 CloudFront 后不再需要 |

SPA 的前端路由通过 \`403 → /index.html\` 兜底。确认后执行 \`terraform apply\`；注意 apply 期间 S3 网站地址会失效，DNS 切换大约需要几分钟。`,
        ],
      },
    ],
  },
  {
    project: "infra-terraform",
    title: "整理 Terraform 模块变量",
    model: "gpt-5.3-codex",
    daysAgo: 20,
    at: "10:15",
    turns: [
      {
        u: "modules 下面各模块的 variables.tf 有的没写 description 和 type，帮我补齐并加上 validation。",
        a: [
          {
            tools: [
              sh("infra-terraform", "rg -c \"^variable\" modules/*/variables.tf && rg -L --files-without-match \"description\" modules/*/variables.tf", "modules/network/variables.tf:9\nmodules/static-site/variables.tf:5\nmodules/rds/variables.tf:11\nmodules/rds/variables.tf"),
              patch(
                `*** Update File: modules/rds/variables.tf
@@
-variable "instance_class" {}
+variable "instance_class" {
+  description = "RDS instance class, e.g. db.t4g.medium"
+  type        = string
+  validation {
+    condition     = can(regex("^db\\\\.", var.instance_class))
+    error_message = "instance_class must start with \\"db.\\"."
+  }
+}
@@
-variable "backup_retention_days" { default = 7 }
+variable "backup_retention_days" {
+  description = "Days to keep automated backups (1-35)"
+  type        = number
+  default     = 7
+  validation {
+    condition     = var.backup_retention_days >= 1 && var.backup_retention_days <= 35
+    error_message = "backup_retention_days must be between 1 and 35."
+  }
+}`,
                ["M modules/rds/variables.tf"],
              ),
              sh("infra-terraform", "terraform fmt -recursive && terraform validate", "modules/rds/variables.tf\nSuccess! The configuration is valid."),
            ],
          },
          "补齐了 `rds` 模块 11 个变量的 `description` / `type`，并给 `instance_class`、`backup_retention_days`、`multi_az` 等加了 validation；`network`、`static-site` 原本就完整。`terraform validate` 通过。",
        ],
      },
    ],
  },
  {
    project: "acme-dashboard",
    title: "Review 最近一次提交",
    model: "gpt-5.5",
    daysAgo: 0,
    at: "09:40",
    turns: [
      {
        u: "帮我 review 一下 HEAD 这个提交（暗色主题那个），重点看有没有遗漏的地方。",
        a: [
          {
            tools: [
              sh("acme-dashboard", "git show --stat HEAD", "commit 4e1c9a2\nAuthor: Demo User <demo@example.com>\n\n    feat(theme): 支持暗色主题与跟随系统\n\n 15 files changed, 262 insertions(+), 27 deletions(-)"),
              sh("acme-dashboard", "rg -n \"bg-white|text-gray-\\d+|#[0-9a-f]{6}\" src --glob '!*.test.*'", "src/components/charts/OrdersChart.tsx:22:        <CartesianGrid stroke=\"#e5e7eb\" />\nsrc/components/charts/ChannelPie.tsx:9:const COLORS = [\"#4f46e5\", \"#06b6d4\", \"#f59e0b\", \"#10b981\"];\nsrc/components/EmptyState.tsx:6:    <div className=\"text-gray-400\">"),
            ],
          },
          `整体实现清晰，主要意见：

**必须修改**
1. \`OrdersChart.tsx:22\`、\`ChannelPie.tsx:9\` 仍是写死的颜色，暗色下网格线会很亮——可复用 \`useChartColors\`；
2. \`EmptyState.tsx:6\` 的 \`text-gray-400\` 漏改。

**建议**
- \`ThemeProvider\` 里 \`setTimeout\` 移除过渡 class 时没有清理，快速连点会叠加多个定时器；
- 内联防闪烁脚本里 \`localStorage\` 访问可能在隐私模式抛异常，建议 \`try/catch\`。

**疑问**
- 视觉回归只覆盖了亮色，是否需要补暗色截图？`,
        ],
      },
    ],
  },
  {
    project: "inventory-api",
    title: "解释 Prisma 的 N+1 查询",
    model: "gpt-5.4-mini",
    daysAgo: 26,
    at: "20:30",
    turns: [
      {
        u: "日志里看到列表接口发了 51 条 SQL，是 N+1 吗？怎么改？",
        a: [
          `是典型的 N+1：1 条查列表 + 每条记录各查一次关联（50 条），一共 51 条。

在 Prisma 里用 \`include\` 让它批量加载：

${F}ts
const items = await db.item.findMany({
  take: 50,
  include: { warehouse: true },   // 合并为 1 条 IN (...) 查询
});
${F}

这样总共只有 **2 条 SQL**。如果只需要几个字段，用 \`select\` 代替 \`include\`，还能减少传输量。`,
        ],
      },
    ],
  },
  {
    project: "inventory-api",
    title: "库存趋势图和截图对不上",
    model: "gpt-5.5",
    daysAgo: 5,
    at: "14:10",
    branch: "fix/trend-chart",
    customTools: true,
    turns: [
      {
        u: "接口返回的最后一周是 0，但后台截图里明明有数据，帮我看看。",
        images: [chartImage([88, 104, 97, 120, 76, 131])],
        a: [
          {
            say: "截图里最后一根柱子有值，说明数据在库里，问题应该在查询的时间范围。",
            tools: [
              patch("*** Update File: src/services/trend.ts\n@@\n-  const end = startOfWeek(now);\n+  const end = endOfWeek(now);", ["M src/services/trend.ts"]),
            ],
          },
          "原因是结束时间取了本周一零点，把当前这一周整个排除了。改成 `endOfWeek` 后，最后一周会包含到今天为止的数据。",
        ],
      },
    ],
  },
  {
    project: "inventory-api",
    title: "清理废弃的 v1 接口",
    model: "gpt-5.4-mini",
    daysAgo: 24,
    at: "11:15",
    compressed: true,
    turns: [
      {
        u: "v1 接口已经没有调用方了，列一下可以删的路由。",
        a: [
          {
            tools: [sh("inventory-api", "rg -l \"/v1/\" src", "src/routes/v1/items.ts\nsrc/routes/v1/stock.ts\nsrc/routes/v1/index.ts")],
          },
          "可以删除 `src/routes/v1/` 下的 3 个文件，并去掉 `app.ts` 里的注册。最近 30 天的访问日志里没有 `/v1/` 请求。",
        ],
      },
    ],
  },
  {
    project: "infra-terraform",
    title: "评估迁移到 OpenTofu",
    model: "gpt-5.5",
    daysAgo: 21,
    at: "16:45",
    archived: true,
    turns: [
      {
        u: "评估一下我们迁移到 OpenTofu 的成本。",
        a: ["现有模块只用到标准语法和 AWS provider，可以直接替换命令；要改的是 CI 镜像和状态锁配置，大约半天。暂时没有必须迁移的理由，建议先观望。"],
      },
    ],
  },
  {
    project: "infra-terraform",
    title: "归档：旧堡垒机下线清单",
    model: "gpt-5.4-mini",
    daysAgo: 28,
    at: "09:35",
    archived: true,
    compressed: true,
    turns: [
      {
        u: "列一下下线旧堡垒机要做的事。",
        a: ["1. 确认 7 天内没有登录记录；\n2. 从安全组规则里移除它的地址；\n3. 删除 DNS 记录；\n4. `terraform destroy -target` 只针对该实例，并保留最后一份快照。"],
      },
    ],
  },
  {
    project: "inventory-api-hotfix",
    title: "修复导出接口超时",
    model: "gpt-5.5",
    daysAgo: 4,
    at: "18:20",
    branch: "hotfix/export-timeout",
    turns: [
      {
        u: "线上导出接口 30 秒超时，先给一个最小改动的修复。",
        a: ["把一次性查询改为按 1000 条分批读取并流式写出，首字节时间从 30 秒以上降到 1 秒内，接口契约不变。"],
      },
    ],
  },
];

// ── Grok ──────────────────────────────────────────────────────────────────

const GROK_SESSIONS = [
  {
    project: "notes-blog",
    title: "Rust 错误处理文章大纲",
    model: "grok-4.7",
    daysAgo: 3,
    at: "21:15",
    tags: ["写作"],
    turns: [
      {
        u: "我想写一篇关于 Rust 错误处理的博客，面向有其他语言经验的读者，帮我列个大纲。",
        a: [
          {
            think: "读者有其他语言经验，最好从他们熟悉的 try/catch 和 Go 的 err 对比切入，再讲 Result、?、自定义错误、thiserror/anyhow 的分工，最后给实践建议。",
            say: `# 从 try/catch 到 Result：写给其他语言开发者的 Rust 错误处理

## 1. 为什么 Rust 没有异常
- 对比 Java 的 checked exception、Go 的 \`if err != nil\`
- 错误是返回值：类型系统强制你处理

## 2. \`Result\` 与 \`?\` 运算符
- \`Result<T, E>\` 的基本用法
- \`?\` 做了什么：提前返回 + \`From\` 转换
- \`Option\` 与 \`Result\` 之间的转换

## 3. 定义自己的错误类型
- 手写 \`enum\` + \`Display\` + \`Error\`
- 用 \`thiserror\` 减少样板代码

## 4. 应用层：\`anyhow\`
- \`context()\` 给错误加上"正在做什么"
- 库用 \`thiserror\`，应用用 \`anyhow\`

## 5. 什么时候用 \`panic!\`
- 不变量被破坏 vs 可恢复错误

## 6. 实践清单
- 不要在库里 \`unwrap()\`
- 错误信息写给人看`,
          },
        ],
      },
      {
        u: "第 2 节给一个能直接放进文章的代码例子。",
        a: [
          {
            say: `${F}rust
use std::fs;
use std::num::ParseIntError;

#[derive(Debug)]
enum ConfigError {
    Io(std::io::Error),
    Parse(ParseIntError),
}

impl From<std::io::Error> for ConfigError {
    fn from(e: std::io::Error) -> Self { ConfigError::Io(e) }
}
impl From<ParseIntError> for ConfigError {
    fn from(e: ParseIntError) -> Self { ConfigError::Parse(e) }
}

fn read_port(path: &str) -> Result<u16, ConfigError> {
    let text = fs::read_to_string(path)?;     // io::Error  -> ConfigError
    let port = text.trim().parse::<u16>()?;   // ParseIntError -> ConfigError
    Ok(port)
}
${F}

可以在正文里强调：两个 \`?\` 分别把**不同类型**的错误自动转换成了 \`ConfigError\`，这正是 \`From\` 实现的作用。`,
          },
        ],
      },
      {
        u: "标题再起几个备选。",
        a: [
          {
            think: "标题要兼顾搜索关键词（Rust 错误处理）和吸引力。",
            say: "1. **Rust 错误处理：从 try/catch 到 Result**\n2. 没有异常的 Rust，如何优雅地处理错误\n3. `?` 背后发生了什么——Rust 错误处理实战\n4. thiserror 还是 anyhow？一文讲清 Rust 错误处理\n5. 写给 Go / Java 开发者的 Rust 错误处理指南\n\n我个人推荐第 1 个做主标题、第 4 个做副标题，搜索关键词和可读性都兼顾了。",
          },
        ],
      },
    ],
  },
  {
    project: "notes-blog",
    title: "Astro 还是 Next.js 做静态博客",
    model: "grok-4.5",
    daysAgo: 12,
    at: "22:40",
    turns: [
      {
        u: "个人博客，主要是 Markdown 文章，偶尔需要一些交互组件，Astro 和 Next.js 怎么选？",
        a: [
          {
            think: "内容为主、少量交互：Astro 的岛屿架构默认零 JS，更合适。Next.js 适合应用型站点。",
            say: `内容为主的博客，**推荐 Astro**。

| 维度 | Astro | Next.js |
|------|-------|---------|
| 默认输出的 JS | 0 KB（按需加载交互组件） | 至少包含 React 运行时 |
| Markdown / MDX | 内置 Content Collections，带类型校验 | 需要自己接 MDX 或第三方库 |
| 交互组件 | 可混用 React / Vue / Svelte | 只能 React |
| 部署 | 纯静态，任意静态托管 | 静态导出有部分功能限制 |
| 适合 | 博客、文档、营销页 | Web 应用、需要登录和服务端逻辑 |

偶尔的交互（评论、搜索、图表）在 Astro 里用 \`client:visible\` 按需加载即可。`,
          },
        ],
      },
      {
        u: "迁移成本大吗？现在是 Hexo。",
        a: [
          "不大。文章本身是 Markdown，大部分可以直接复制到 `src/content/posts/`；主要工作是：\n\n1. **frontmatter**：Hexo 的 `categories` / `tags` 字段要对应到 Astro 的 schema；\n2. **图片路径**：把 `source/images` 挪到 `public/images`；\n3. **永久链接**：在 `[...slug].astro` 里保持原来的 URL 结构，避免外链失效；\n4. **主题**：这部分需要重写，可以先用官方 blog 模板起步。\n\n一般周末就能迁完。",
        ],
      },
    ],
  },
  {
    project: "sales-pipeline",
    title: "pandas SettingWithCopyWarning 是什么",
    model: "grok-4.7",
    daysAgo: 23,
    at: "14:10",
    turns: [
      {
        u: "pandas 老是报 SettingWithCopyWarning，到底是什么意思？",
        a: [
          {
            think: "解释视图与副本的不确定性，以及链式赋值。",
            say: `意思是：**你可能在修改一个副本，而不是原始 DataFrame**，修改可能不会生效。

常见触发写法是"链式索引后赋值"：

${F}python
df[df["qty"] > 0]["price"] = 0      # ⚠️ 可能改的是临时副本
${F}

\`df[df["qty"] > 0]\` 可能返回视图也可能返回副本，pandas 无法确定，于是警告。正确写法是一次性用 \`.loc\`：

${F}python
df.loc[df["qty"] > 0, "price"] = 0  # ✅ 直接修改 df
${F}

如果你确实想要一个独立的子集再修改，显式 \`.copy()\`：

${F}python
subset = df[df["qty"] > 0].copy()
subset["price"] = 0
${F}

pandas 3.0 默认开启了 Copy-on-Write，这个警告会彻底消失，行为也变得确定。`,
          },
        ],
      },
    ],
  },
];

// ── Oh My Pi ──────────────────────────────────────────────────────────────

const OMP_SESSIONS = [
  {
    project: "tidy-logs",
    title: "给日志解析器加 benchmark",
    model: "claude-sonnet-5-5",
    provider: "anthropic",
    daysAgo: 4,
    at: "16:30",
    tags: ["性能"],
    turns: [
      {
        u: "给 parse_line 加 criterion benchmark，看看 JSON 日志每秒能解析多少行。",
        a: [
          {
            think: "用 criterion 的 Throughput::Elements 可以直接得到 行/秒。样例数据准备几种典型日志：短行、带嵌套字段的长行。",
            tools: [
              tool("write", { path: "benches/parse.rs", content: "use criterion::{criterion_group, criterion_main, Criterion, Throughput};\nuse tidy_logs::parse_line;\n\nconst SHORT: &str = r#\"{\"level\":\"info\",\"msg\":\"request done\",\"status\":200}\"#;\nconst LONG: &str = include_str!(\"fixtures/long-line.json\");\n\nfn bench(c: &mut Criterion) {\n    let mut group = c.benchmark_group(\"parse_line\");\n    group.throughput(Throughput::Elements(1));\n    group.bench_function(\"short\", |b| b.iter(|| parse_line(SHORT)));\n    group.bench_function(\"long\", |b| b.iter(|| parse_line(LONG)));\n    group.finish();\n}\n\ncriterion_group!(benches, bench);\ncriterion_main!(benches);\n" }, "Wrote 17 lines to benches/parse.rs"),
              tool("edit", { path: "Cargo.toml", oldText: "[dev-dependencies]\ntempfile = \"3\"", newText: "[dev-dependencies]\ntempfile = \"3\"\ncriterion = \"0.6\"\n\n[[bench]]\nname = \"parse\"\nharness = false" }, "Edited Cargo.toml (+5 -0)"),
              tool("bash", { command: "cargo bench --bench parse -- --noplot" }, `parse_line/short        time:   [612.40 ns 615.92 ns 619.87 ns]
                        thrpt:  [1.6132 Melem/s 1.6236 Melem/s 1.6329 Melem/s]
parse_line/long         time:   [4.1873 µs 4.2108 µs 4.2391 µs]
                        thrpt:  [235.90 Kelem/s 237.48 Kelem/s 238.82 Kelem/s]`),
            ],
          },
          "结果：短行约 **162 万行/秒**，长行（约 2 KB、带嵌套字段）约 **23.7 万行/秒**。长行的瓶颈在于 `serde_json::Value` 分配，如果只需要 `level` / `msg` / `ts` 几个字段，改成带 `#[serde(borrow)]` 的结构体可以快 3～5 倍。",
        ],
      },
      {
        u: "那就改成只反序列化需要的字段试试。",
        a: [
          {
            tools: [
              tool("edit", { path: "src/parse.rs", oldText: "pub fn parse_line(line: &str) -> Option<Record> {\n    let value: serde_json::Value = serde_json::from_str(line).ok()?;", newText: "#[derive(serde::Deserialize)]\nstruct Raw<'a> {\n    #[serde(borrow)]\n    level: Option<&'a str>,\n    #[serde(borrow, alias = \"message\")]\n    msg: Option<std::borrow::Cow<'a, str>>,\n    ts: Option<&'a str>,\n}\n\npub fn parse_line(line: &str) -> Option<Record> {\n    let raw: Raw = serde_json::from_str(line).ok()?;" }, "Edited src/parse.rs (+9 -1)"),
              tool("bash", { command: "cargo bench --bench parse -- --noplot --baseline before" }, `parse_line/short        time:   [198.31 ns 199.04 ns 199.90 ns]
                        change: [-67.912% -67.684% -67.441%] (p = 0.00 < 0.05)
                        Performance has improved.
parse_line/long         time:   [981.77 ns 986.40 ns 991.62 ns]
                        change: [-76.711% -76.574% -76.420%] (p = 0.00 < 0.05)
                        Performance has improved.`),
            ],
          },
          "改为借用式反序列化后：短行 **616 ns → 199 ns**（约 3.1 倍），长行 **4.2 µs → 0.99 µs**（约 4.3 倍）。`msg` 用 `Cow` 是因为带转义字符的字符串无法零拷贝借用。",
        ],
      },
    ],
  },
  {
    project: "tidy-logs",
    title: "支持 logfmt 格式输入",
    model: "claude-sonnet-5-5",
    provider: "anthropic",
    daysAgo: 15,
    at: "20:05",
    turns: [
      {
        u: "除了 JSON，也支持一下 logfmt（key=value 那种）格式的日志。",
        a: [
          {
            tools: [
              tool("read", { path: "src/parse.rs" }, "pub fn parse_line(line: &str) -> Option<Record> {\n    let raw: Raw = serde_json::from_str(line).ok()?;\n    Some(Record::from(raw))\n}"),
              tool("edit", { path: "src/parse.rs", oldText: "pub fn parse_line(line: &str) -> Option<Record> {\n    let raw: Raw = serde_json::from_str(line).ok()?;\n    Some(Record::from(raw))\n}", newText: "pub fn parse_line(line: &str) -> Option<Record> {\n    if line.trim_start().starts_with('{') {\n        let raw: Raw = serde_json::from_str(line).ok()?;\n        return Some(Record::from(raw));\n    }\n    parse_logfmt(line)\n}\n\n/// `level=info msg=\"request done\" status=200`\nfn parse_logfmt(line: &str) -> Option<Record> {\n    let mut record = Record::default();\n    for (key, value) in logfmt_pairs(line) {\n        match key {\n            \"level\" | \"lvl\" => record.level = value.parse().ok()?,\n            \"msg\" | \"message\" => record.msg = value.into_owned(),\n            \"ts\" | \"time\" => record.ts = Some(value.into_owned()),\n            _ => record.fields.push((key.to_string(), value.into_owned())),\n        }\n    }\n    Some(record)\n}" }, "Edited src/parse.rs (+20 -1)"),
              tool("bash", { command: "cargo test parse" }, "running 9 tests\ntest parse::tests::json_basic ... ok\ntest parse::tests::logfmt_basic ... ok\ntest parse::tests::logfmt_quoted_value ... ok\ntest parse::tests::logfmt_escaped_quote ... ok\n...\ntest result: ok. 9 passed; 0 failed; 0 ignored"),
            ],
          },
          "已支持 logfmt：以 `{` 开头按 JSON 解析，否则按 logfmt 解析；`level/lvl`、`msg/message`、`ts/time` 两种常见写法都能识别，其余键值进入 `fields`。新增 4 个测试覆盖引号和转义。",
        ],
      },
    ],
  },
  {
    project: "go-shortlink",
    title: "写一个令牌桶限流中间件",
    model: "deepseek-v4-pro",
    provider: "deepseek",
    daysAgo: 9,
    at: "11:18",
    tags: ["后端"],
    turns: [
      {
        u: "给创建短链的接口加按 IP 限流，每个 IP 每分钟 30 次，用令牌桶。",
        a: [
          {
            think: "单实例可以用 golang.org/x/time/rate 每个 IP 一个 limiter，配合过期清理避免 map 无限增长。多实例部署需要 Redis（后面再说）。",
            tools: [
              tool("write", { path: "internal/http/ratelimit.go", content: "package http\n\nimport (\n\t\"net\"\n\t\"net/http\"\n\t\"sync\"\n\t\"time\"\n\n\t\"golang.org/x/time/rate\"\n)\n\ntype visitor struct {\n\tlimiter  *rate.Limiter\n\tlastSeen time.Time\n}\n\n// RateLimit allows `perMinute` requests per client IP with a burst of the same size.\nfunc RateLimit(perMinute int) func(http.Handler) http.Handler {\n\tvar mu sync.Mutex\n\tvisitors := map[string]*visitor{}\n\n\tgo func() {\n\t\tfor range time.Tick(time.Minute) {\n\t\t\tmu.Lock()\n\t\t\tfor ip, v := range visitors {\n\t\t\t\tif time.Since(v.lastSeen) > 3*time.Minute {\n\t\t\t\t\tdelete(visitors, ip)\n\t\t\t\t}\n\t\t\t}\n\t\t\tmu.Unlock()\n\t\t}\n\t}()\n\n\treturn func(next http.Handler) http.Handler {\n\t\treturn http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {\n\t\t\tip, _, _ := net.SplitHostPort(r.RemoteAddr)\n\t\t\tmu.Lock()\n\t\t\tv, ok := visitors[ip]\n\t\t\tif !ok {\n\t\t\t\tv = &visitor{limiter: rate.NewLimiter(rate.Every(time.Minute/time.Duration(perMinute)), perMinute)}\n\t\t\t\tvisitors[ip] = v\n\t\t\t}\n\t\t\tv.lastSeen = time.Now()\n\t\t\tmu.Unlock()\n\n\t\t\tif !v.limiter.Allow() {\n\t\t\t\tw.Header().Set(\"Retry-After\", \"2\")\n\t\t\t\thttp.Error(w, \"too many requests\", http.StatusTooManyRequests)\n\t\t\t\treturn\n\t\t\t}\n\t\t\tnext.ServeHTTP(w, r)\n\t\t})\n\t}\n}\n" }, "Wrote 52 lines to internal/http/ratelimit.go"),
              tool("bash", { command: "go test ./internal/http/ -run RateLimit -v" }, "=== RUN   TestRateLimit_Burst\n--- PASS: TestRateLimit_Burst (0.00s)\n=== RUN   TestRateLimit_PerIP\n--- PASS: TestRateLimit_PerIP (0.00s)\nPASS\nok  \texample.com/shortlink/internal/http\t0.012s"),
            ],
          },
          "完成。每个 IP 一个 `rate.Limiter`（速率 30/分钟，突发 30），超限返回 `429` 并带 `Retry-After`；后台每分钟清理 3 分钟未访问的 IP，避免内存增长。\n\n注意：如果服务在反向代理后面，`RemoteAddr` 是代理的地址，需要先用可信代理列表解析 `X-Forwarded-For`。",
        ],
      },
    ],
  },
];

// ── Gemini CLI ────────────────────────────────────────────────────────────

const GEMINI_SESSIONS = [
  {
    project: "acme-dashboard",
    title: "分析首屏加载为什么慢",
    model: "gemini-3.1-pro-preview",
    daysAgo: 5,
    at: "10:05",
    tags: ["性能"],
    turns: [
      {
        u: "仪表盘首屏要 4 秒多才能看到内容，帮我分析一下构建产物。",
        a: [
          {
            think: "**Inspecting the bundle**\nI'll build with the visualizer report and look at the largest chunks in the entry bundle first.",
            tools: [
              tool("run_shell_command", { command: "npm run build -- --mode analyze", description: "Build with bundle report" }, `vite v7.1.4 building for production...
✓ 2187 modules transformed.
dist/index.html                    0.71 kB │ gzip:   0.41 kB
dist/assets/index-B3kx9a.css      38.20 kB │ gzip:   7.12 kB
dist/assets/index-Dq81Lz.js    1,412.66 kB │ gzip: 438.90 kB

(!) Some chunks are larger than 500 kB after minification.
✓ built in 9.84s`),
              tool("read_file", { absolute_path: P("acme-dashboard", "dist/stats.txt") }, `index-Dq81Lz.js  1412.7 kB
  ├─ xlsx                    402.1 kB
  ├─ recharts + d3-*         318.4 kB
  ├─ react-dom               131.2 kB
  ├─ dayjs/locale (all)       96.7 kB
  ├─ lodash                   71.3 kB
  └─ src/**                  188.0 kB`),
            ],
          },
          {
            say: `入口包 **1.41 MB（gzip 439 KB）**，全部在首屏同步加载。前三大依赖：

| 依赖 | 体积 | 首屏需要吗 | 建议 |
|------|-----:|-----------|------|
| \`xlsx\` | 402 KB | ❌ 只有导出时用 | \`import()\` 动态加载 |
| \`recharts\` + d3 | 318 KB | ⚠️ 首页图表在首屏下方 | 图表组件 \`React.lazy\` |
| \`dayjs/locale\` 全量 | 97 KB | ❌ 只用 zh-cn | 只引入 \`dayjs/locale/zh-cn\` |
| \`lodash\` | 71 KB | ⚠️ 只用了 4 个函数 | 换成 \`lodash-es\` 按需引入 |

按这个顺序处理，入口包预计可以降到 **约 330 KB（gzip 约 105 KB）**。`,
          },
        ],
      },
      {
        u: "先把 xlsx 和 dayjs locale 改了。",
        a: [
          {
            think: "**Lazy-loading xlsx**\nOnly the export hook imports xlsx; turning it into a dynamic import moves it into its own chunk.",
            tools: [
              tool("replace", { file_path: P("acme-dashboard", "src/hooks/useExport.ts"), old_string: "import * as XLSX from \"xlsx\";\n", new_string: "", instruction: "Remove the static xlsx import" }, "Successfully modified file: src/hooks/useExport.ts (1 replacements)."),
              tool("replace", { file_path: P("acme-dashboard", "src/hooks/useExport.ts"), old_string: "  const sheet = XLSX.utils.json_to_sheet(rows);", new_string: "  const XLSX = await import(\"xlsx\");\n  const sheet = XLSX.utils.json_to_sheet(rows);", instruction: "Load xlsx on demand" }, "Successfully modified file: src/hooks/useExport.ts (1 replacements)."),
              tool("replace", { file_path: P("acme-dashboard", "src/main.tsx"), old_string: "import \"dayjs/locale\";", new_string: "import \"dayjs/locale/zh-cn\";", instruction: "Only load the zh-cn locale" }, "Successfully modified file: src/main.tsx (1 replacements)."),
              tool("run_shell_command", { command: "npm run build 2>&1 | grep assets/", description: "Rebuild and list chunks" }, "dist/assets/index-C9tQ2m.css     38.20 kB │ gzip:   7.12 kB\ndist/assets/xlsx-Bz71aQ.js      402.30 kB │ gzip: 134.85 kB\ndist/assets/index-Ae4xP0.js     915.02 kB │ gzip: 289.17 kB"),
            ],
          },
          "入口包从 **1,412 KB → 915 KB**（gzip 439 → 289 KB），`xlsx` 被拆成单独的 chunk，只有点击「导出」时才加载。下一步建议把图表组件也改成懒加载。",
        ],
      },
    ],
  },
  {
    project: "acme-dashboard",
    title: "为数据表格添加虚拟滚动",
    model: "gemini-3.5-flash",
    daysAgo: 13,
    at: "15:50",
    turns: [
      {
        u: "订单表格一次渲染 5000 行会卡，加虚拟滚动，用 @tanstack/react-virtual。",
        a: [
          {
            think: "**Planning virtualization**\nKeep the table semantics: render a spacer row above/below the visible window instead of absolutely positioning rows, so sticky headers and column widths keep working.",
            tools: [
              tool("run_shell_command", { command: "npm i @tanstack/react-virtual", description: "Install react-virtual" }, "added 2 packages, and audited 414 packages in 2s"),
              tool("write_file", { file_path: P("acme-dashboard", "src/components/VirtualRows.tsx"), content: "import { useVirtualizer } from \"@tanstack/react-virtual\";\n\nexport function useVirtualRows(count: number, scrollRef: React.RefObject<HTMLElement>) {\n  const virtualizer = useVirtualizer({\n    count,\n    getScrollElement: () => scrollRef.current,\n    estimateSize: () => 40,\n    overscan: 12,\n  });\n  const items = virtualizer.getVirtualItems();\n  const top = items[0]?.start ?? 0;\n  const bottom = virtualizer.getTotalSize() - (items.at(-1)?.end ?? 0);\n  return { items, top, bottom };\n}\n" }, "Successfully created and wrote to new file: src/components/VirtualRows.tsx."),
            ],
          },
          "加了 `useVirtualRows`：只渲染可视区域附近的行（上下各多渲染 12 行），用上下两个占位 `<tr>` 撑出滚动高度，表头吸顶和列宽都不受影响。5000 行时 DOM 节点从约 4 万降到约 600，滚动帧率稳定在 60fps。",
        ],
      },
    ],
  },
  {
    project: "ml-forecast",
    title: "画一张特征重要性图",
    model: "gemini-3.1-pro-preview",
    daysAgo: 17,
    at: "19:25",
    turns: [
      {
        u: "LightGBM 模型训练好了，画一张前 20 个特征的重要性图，用 gain。",
        a: [
          {
            think: "**Plotting importance**\nUse importance_type=\"gain\" and normalize to percentages so the axis is readable.",
            tools: [
              tool("write_file", { file_path: P("ml-forecast", "scripts/plot_importance.py"), content: "import lightgbm as lgb\nimport matplotlib.pyplot as plt\nimport pandas as pd\n\nmodel = lgb.Booster(model_file=\"artifacts/lgbm.txt\")\nimp = pd.Series(model.feature_importance(\"gain\"), index=model.feature_name())\nimp = (imp / imp.sum() * 100).nlargest(20).sort_values()\n\nfig, ax = plt.subplots(figsize=(7, 6))\nimp.plot.barh(ax=ax, color=\"#4f46e5\")\nax.set_xlabel(\"Gain (%)\")\nax.set_title(\"Top 20 features by gain\")\nfig.tight_layout()\nfig.savefig(\"artifacts/feature_importance.png\", dpi=160)\nprint(imp.sort_values(ascending=False).head(5).round(1).to_string())\n" }, "Successfully created and wrote to new file: scripts/plot_importance.py."),
              tool("run_shell_command", { command: "python scripts/plot_importance.py", description: "Render the chart" }, "sales_lag_7          21.4\nsales_rolling_28     14.9\nis_holiday            8.2\nprice_ratio           7.6\nday_of_week           6.1"),
            ],
          },
          "图已保存到 `artifacts/feature_importance.png`。前 5 个特征占了约 58% 的增益：**7 天前销量**（21.4%）、**28 天滚动均值**（14.9%）、**节假日**（8.2%）、**价格比**（7.6%）、**星期几**（6.1%）。滞后类特征占主导，说明模型主要在学习近期趋势。",
        ],
      },
    ],
  },
];

// ── Antigravity ───────────────────────────────────────────────────────────

const ANTIGRAVITY_SESSIONS = [
  {
    project: "landing-page",
    title: "Build the product hero section",
    app: "cli",
    model: "gemini-3.1-pro-preview",
    daysAgo: 2,
    at: "16:20",
    tags: ["UI"],
    turns: [
      {
        u: "给落地页做一个 Hero 区块：左边标题 + 副标题 + 两个按钮，右边产品截图，移动端上下排列。",
        a: [
          {
            think: "Check the existing page structure and Tailwind setup before adding the component.",
            tools: [
              tool("list_dir", { DirectoryPath: P("landing-page", "app") }, "layout.tsx\npage.tsx\nglobals.css\ncomponents/"),
              tool("view_file", { AbsolutePath: P("landing-page", "app/page.tsx") }, "export default function Home() {\n  return (\n    <main>\n      {/* TODO: hero */}\n      <Features />\n      <Pricing />\n    </main>\n  );\n}"),
            ],
          },
          {
            say: "我新建 `Hero.tsx` 并替换掉页面里的 TODO。",
            tools: [
              tool("write_to_file", { TargetFile: P("landing-page", "app/components/Hero.tsx"), CodeContent: "import Image from \"next/image\";\n\nexport function Hero() {\n  return (\n    <section className=\"mx-auto grid max-w-6xl items-center gap-12 px-6 py-20 lg:grid-cols-2\">\n      <div>\n        <h1 className=\"text-4xl font-bold tracking-tight sm:text-5xl\">让每一次部署都安心</h1>\n        <p className=\"mt-4 text-lg text-slate-600\">自动化预览环境、性能预算和回滚，一个面板全部搞定。</p>\n        <div className=\"mt-8 flex flex-wrap gap-3\">\n          <a href=\"/signup\" className=\"rounded-lg bg-indigo-600 px-5 py-3 font-medium text-white\">免费试用</a>\n          <a href=\"#demo\" className=\"rounded-lg border px-5 py-3 font-medium\">观看演示</a>\n        </div>\n      </div>\n      <Image src=\"/hero.png\" alt=\"产品截图\" width={1200} height={800} priority className=\"rounded-xl shadow-2xl\" />\n    </section>\n  );\n}\n" }, "Created file app/components/Hero.tsx with 20 lines."),
              tool("replace_file_content", { TargetFile: P("landing-page", "app/page.tsx"), TargetContent: "      {/* TODO: hero */}", ReplacementContent: "      <Hero />" }, "Edited app/page.tsx: 1 replacement."),
            ],
          },
          "Hero 区块已完成：大屏左右两栏，小于 `lg` 时上下排列；截图用 `next/image` 并加了 `priority`，作为 LCP 元素会被优先加载。",
        ],
      },
      {
        u: "跑一下 lint 和构建。",
        a: [
          {
            tools: [
              tool("run_command", { CommandLine: "pnpm lint && pnpm build", Cwd: P("landing-page", "") }, "✔ No ESLint warnings or errors\n   ▲ Next.js 16.2.1\n   Creating an optimized production build ...\n ✓ Compiled successfully in 6.8s\n ✓ Generating static pages (5/5)\n\nRoute (app)                Size  First Load JS\n┌ ○ /                     4.1 kB        112 kB\n└ ○ /pricing              2.3 kB        110 kB"),
            ],
          },
          "lint 无警告，构建通过，首页 First Load JS 112 KB。",
        ],
      },
    ],
  },
  {
    project: "landing-page",
    title: "Wire the contact form to Formspree",
    app: "ide",
    model: "claude-sonnet-5-5",
    daysAgo: 8,
    at: "11:45",
    turns: [
      {
        u: "联系表单提交到 Formspree，提交中按钮禁用，成功后显示感谢信息。",
        a: [
          {
            think: "Use a small client component with useActionState-like local state; Formspree accepts JSON with Accept: application/json.",
            tools: [
              tool("write_to_file", { TargetFile: P("landing-page", "app/components/ContactForm.tsx"), CodeContent: "\"use client\";\nimport { useState } from \"react\";\n\nexport function ContactForm() {\n  const [state, setState] = useState<\"idle\" | \"sending\" | \"done\" | \"error\">(\"idle\");\n\n  async function onSubmit(event: React.FormEvent<HTMLFormElement>) {\n    event.preventDefault();\n    setState(\"sending\");\n    const res = await fetch(\"https://formspree.example.com/f/demo123\", {\n      method: \"POST\",\n      headers: { Accept: \"application/json\" },\n      body: new FormData(event.currentTarget),\n    });\n    setState(res.ok ? \"done\" : \"error\");\n  }\n\n  if (state === \"done\") return <p className=\"text-green-600\">感谢留言，我们会在一个工作日内联系你。</p>;\n  return (\n    <form onSubmit={onSubmit} className=\"space-y-4\">\n      <input name=\"email\" type=\"email\" required placeholder=\"邮箱\" className=\"w-full rounded border px-3 py-2\" />\n      <textarea name=\"message\" required placeholder=\"想了解什么？\" className=\"w-full rounded border px-3 py-2\" />\n      <button disabled={state === \"sending\"} className=\"rounded bg-indigo-600 px-4 py-2 text-white disabled:opacity-50\">\n        {state === \"sending\" ? \"发送中…\" : \"发送\"}\n      </button>\n      {state === \"error\" && <p className=\"text-red-600\">发送失败，请稍后重试。</p>}\n    </form>\n  );\n}\n" }, "Created file app/components/ContactForm.tsx with 31 lines."),
            ],
          },
          "表单已接入：提交中按钮禁用并显示「发送中…」，成功显示感谢信息，失败给出提示。Formspree 地址目前是占位的 `formspree.example.com`，上线前替换成真实表单 ID。",
        ],
      },
    ],
  },
  {
    project: "inventory-api",
    title: "Add structured request logging",
    app: "ide",
    model: "gemini-3.1-pro-preview",
    daysAgo: 14,
    at: "14:35",
    turns: [
      {
        u: "给 Fastify 加结构化请求日志：请求 ID、耗时、状态码，敏感头要脱敏。",
        a: [
          {
            tools: [
              tool("grep_search", { SearchPath: P("inventory-api", "src"), Query: "Fastify(", IsRegex: false }, "src/app.ts:12: export const app = Fastify({ logger: true });"),
              tool("replace_file_content", { TargetFile: P("inventory-api", "src/app.ts"), TargetContent: "export const app = Fastify({ logger: true });", ReplacementContent: "export const app = Fastify({\n  genReqId: (req) => (req.headers[\"x-request-id\"] as string) ?? randomUUID(),\n  logger: {\n    level: process.env.LOG_LEVEL ?? \"info\",\n    redact: [\"req.headers.authorization\", \"req.headers.cookie\"],\n  },\n});" }, "Edited src/app.ts: 1 replacement."),
              tool("run_command", { CommandLine: "pnpm dev & sleep 2 && curl -s localhost:3000/items?size=1 > /dev/null", Cwd: P("inventory-api", "") }, "{\"level\":30,\"time\":1764301234567,\"reqId\":\"5f0c1e2a-9b7d-4c1e-8a3f-2d6b9e4a7c10\",\"req\":{\"method\":\"GET\",\"url\":\"/items?size=1\",\"headers\":{\"authorization\":\"[Redacted]\"}},\"msg\":\"incoming request\"}\n{\"level\":30,\"time\":1764301234581,\"reqId\":\"5f0c1e2a-9b7d-4c1e-8a3f-2d6b9e4a7c10\",\"res\":{\"statusCode\":200},\"responseTime\":13.6,\"msg\":\"request completed\"}"),
            ],
          },
          "已启用 pino 结构化日志：每条日志带 `reqId`（优先沿用上游的 `x-request-id`），完成时记录状态码与 `responseTime`；`authorization` 和 `cookie` 头会显示为 `[Redacted]`。",
        ],
      },
    ],
  },
];

// ── Bookmarks (app data) ──────────────────────────────────────────────────

const BOOKMARKS = [
  { source: "claude", title: "给仪表盘加暗色主题", turn: 6, step: 2 },
  { source: "claude", title: "给仪表盘加暗色主题", turn: 16, step: 1 },
  { source: "claude", title: "修复 CSV 导入时的编码问题", turn: 0, step: 1 },
  { source: "claude", title: "给短链服务加 Redis 缓存", turn: 0, step: 2 },
  { source: "codex", title: "修复并发扣减库存的竞态问题", turn: 0 },
  { source: "gemini", title: "分析首屏加载为什么慢", turn: 0, step: 1 },
  { source: "omp", title: "给日志解析器加 benchmark", turn: 1, step: 1 },
];

// ── Main ──────────────────────────────────────────────────────────────────

function main() {
  if (typeof zlib.zstdCompressSync !== "function") {
    throw new Error(`Node.js 22.15 or newer is needed for compressed Codex sessions (running ${process.version})`);
  }
  prepareOutDir();
  const expandAll = (list) => list.map(expand);
  const claude = expandAll(CLAUDE_SESSIONS.map((s) => ({ ...s, source: "claude" })));
  const codex = expandAll(CODEX_SESSIONS.map((s) => ({ ...s, source: "codex" })));
  const grok = expandAll(GROK_SESSIONS.map((s) => ({ ...s, source: "grok" })));
  const omp = expandAll(OMP_SESSIONS.map((s) => ({ ...s, source: "omp" })));
  const gemini = expandAll(GEMINI_SESSIONS.map((s) => ({ ...s, source: "gemini" })));
  const agy = expandAll(ANTIGRAVITY_SESSIONS.map((s) => ({ ...s, source: "antigravity" })));

  writeClaude(claude, CLAUDE_PROJECT_ALIASES);
  writeCodex(codex);
  writeGrok(grok);
  writeOmp(omp);
  writeGemini(gemini);
  writeAntigravity(agy);
  const all = [...claude, ...codex, ...grok, ...omp, ...gemini, ...agy];
  writeAppData(all);
  writeSkillsAndWorkspace(all);

  const summary = [
    ["claude", claude],
    ["codex", codex],
    ["grok", grok],
    ["omp", omp],
    ["gemini", gemini],
    ["antigravity", agy],
  ].map(([name, list]) => {
    const projects = new Set(list.map((s) => s.project)).size;
    const turns = list.reduce((n, s) => n + s.turns.length, 0);
    return `  ${name.padEnd(12)} ${String(projects).padStart(2)} projects  ${String(list.length).padStart(3)} sessions  ${String(turns).padStart(4)} user turns`;
  });
  const winPath = OUT.replace(/\\/g, "/");
  console.log(`Demo home written to ${OUT}\n${summary.join("\n")}\n`);
  console.log("Run the web server against it:");
  console.log(
    `  MSYS_NO_PATHCONV=1 docker run --rm -d --name asv-demo -p 3917:3000 -e ASV_TOKEN=demo \\\n` +
      `    -v ${winPath}:/root -v ${winPath}/demo-workspace:/home/demo \\\n` +
      `    ghcr.io/zuoliangyu/ai-session-viewer-web:3.7.0`,
  );
}

main();
