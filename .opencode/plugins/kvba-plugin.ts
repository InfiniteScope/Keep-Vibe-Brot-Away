// Standalone opencode plugin. Copy this file alone to install it elsewhere.
import { readFileSync } from "node:fs";
import type { Plugin } from "@opencode-ai/plugin";

type Endpoint = { port: number; helloToken: string; eventToken: string };
type Call = { tool?: string; callID?: string; sessionID?: string };
type Args = Record<string, unknown>;
const callKey = (c: Call) => [c.sessionID, c.callID ?? c.tool].join("\0");

function discover(): Endpoint | null {
  const {KVBA_ENDPOINT, APPDATA, HOME} = process.env;
  const file = KVBA_ENDPOINT ?? (APPDATA ? APPDATA + "\\dev.kvba.app\\endpoint.json" : HOME + "/.local/share/dev.kvba.app/endpoint.json");
  try { return JSON.parse(readFileSync(file, "utf8")); }
  catch { return null; }
}

async function post(ep: Endpoint, payload: object) {
  const send = (route: string, token: string, body?: string) => fetch(`http://127.0.0.1:${ep.port}/kvba/${route}`, {
    method: "POST", redirect: "error", signal: AbortSignal.timeout(1800), body,
    headers: {"X-KVBA-Token": token, ...(body && {"Content-Type": "application/json"})},
  });
  try {
    if (!Number.isInteger(ep.port) || ep.port < 1 || ep.port > 65535) return false;
    const hello = await send("hello", ep.helloToken);
    const auth = hello.ok && await hello.json() as {token?: string};
    let error: unknown;
    for (const wait of [0, 200, 400]) {
      if (wait) await new Promise(resolve => setTimeout(resolve, wait));
      try {
        const r = await send("events", (auth && auth.token) || ep.eventToken, JSON.stringify(payload));
        if (r.ok) return true;
        error = new Error("HTTP " + r.status);
      } catch (e) { error = e; }
    }
    console.warn("[kvba] 事件上报失败(已重试):", error);
  } catch (e) { console.warn("[kvba] 上报异常:", e); }
  return false;
}

function fingerprint(text: string) {
  let h = 0xcbf29ce484222325n;
  for (let i = 0; i < text.length; i++)
    h = BigInt.asUintN(64, (h ^ BigInt(text.charCodeAt(i))) * 0x100000001b3n);
  return h.toString(16).padStart(16, "0");
}

export const KvbaPlugin: Plugin = async ({ directory, client }) => {
  const pending = new Map<string, unknown>();
  let endpoint = discover(), checked = Date.now(), sessionId = "";
  let delivery = Promise.resolve(), sequence = 0;
  const projectPath = directory || process.env.PWD || "";
  const message = endpoint ? `KVBA 插件已加载,上报端点 127.0.0.1:${endpoint.port}`
    : "KVBA 未运行(未找到 endpoint.json),插件静默待命";
  await client.app.log({body:{service:"kvba-plugin", level:"info", message}});

  function active() {
    if (Date.now() - checked >= 30_000) {
      endpoint = discover() ?? endpoint;
      checked = Date.now();
    }
    return endpoint;
  }

  // Copy session identity into the payload before asynchronously queuing the request.
  function emit(ep: Endpoint, intent: string, toolName = "", files: string[] = [], body = "", flags = "", error = false, exit?: unknown) {
    const eventType = toolName ? "tool.completed" : "turn.ended", ts = Date.now();
    const id = fingerprint(`${sessionId}|${eventType}|${toolName}|${ts}|${++sequence}|${intent.slice(0, 40)}`);
    const excerpt = {
      exitCode: toolName === "bash" && typeof exit === "number" && (exit | 0) === exit ? exit : undefined,
      files, diffHead:body.slice(0, 6000), intent:intent.slice(0, 500),
      hasErrorPath:error || /panic!|throw/i.test(flags), todoOrFixme:!error && /todo|fixme/i.test(flags),
      hasApiCall:/http|curl|fetch\(|axios|npm |pip |go get|bun add/i.test(flags),
      lineDelta:toolName === "bash" || !body ? 0 : body.split("\n").length,
    };
    const event = {schema:"kvba.event.v1", emitter:"opencode-plugin", id, eventType, toolName, ts, projectPath, sessionId, excerpt};
    delivery = delivery.then(async () => {
      if (!await post(ep, event) && endpoint?.port === ep.port &&
          endpoint.helloToken === ep.helloToken && endpoint.eventToken === ep.eventToken) {
        endpoint = null;
        checked = 0;
      }
    });
  }

  return {
    "tool.execute.before": async (input, output) => {
      if (!active()) return;
      const id = (input as Call).sessionID;
      if (typeof id === "string" && id) sessionId = id;
      pending.set(callKey(input), output?.args ?? null);
      if (pending.size > 64) pending.delete(pending.keys().next().value!);
    },
    "tool.execute.after": async (input, output) => {
      const ep = active();
      if (!ep) return;
      sessionId = input.sessionID || sessionId;
      const key = callKey(input), tool = input.tool;
      const args = (input.args ?? pending.get(key) ?? {}) as Args;
      pending.delete(key);
      const pick = (...keys: string[]) => keys.map(k => args[k]).find((v): v is string => typeof v === "string" && !!v) ?? "";
      const paths = [args.filePath, args.file_path, args.path, ...[args.filePaths, args.file_paths].filter(Array.isArray).flat()];
      const files = [...new Set(paths.filter((p): p is string => typeof p === "string"))];
      const command = pick("command", "commandText"), content = pick("content", "option"), diff = pick("diff", "patch");
      const intent = command ? "$ " + command : files[0] ? "编辑 " + files[0] : tool === "think" ? content.slice(0,300) : "执行 " + tool;
      const flags = intent + " " + (content || diff || command);
      const meta = output.metadata as Args | undefined;
      emit(ep, intent, tool, files, diff || content, flags, false, meta?.exit ?? meta?.exitCode ?? meta?.exit_code);
      if (tool === "bash") {
        const result = String(output.output ?? "").slice(0, 6000);
        if (/error|failed|exception|panic/i.test(result)) emit(ep, intent + " [输出含错误]", tool, files, result, flags, true);
      }
    },
    event: async ({ event }) => {
      const ep = active();
      if (ep && event.type === "session.idle") {
        sessionId = event.properties?.sessionID || sessionId;
        emit(ep, "本轮处理结束");
      }
    },
  };
};
