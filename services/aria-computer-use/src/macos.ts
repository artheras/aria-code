import { execFileSync, spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export type BridgeExec = (binary: string, args: string[]) => string;

export function findMacosBridgeBinary(
  platform: NodeJS.Platform = process.platform,
  env: NodeJS.ProcessEnv = process.env,
): string | null {
  if (platform !== "darwin") return null;
  const configured = (env.ARIA_MACOS_BRIDGE ?? "").trim();
  if (configured && fs.existsSync(configured)) {
    return configured;
  }
  const here = path.dirname(fileURLToPath(import.meta.url));
  const candidates = [
    path.resolve(here, "..", "macos", ".build", "release", "aria-macos-bridge"),
    path.resolve(here, "..", "macos", ".build", "debug", "aria-macos-bridge"),
  ];
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) {
      return candidate;
    }
  }
  return null;
}

function defaultBridgeExec(binary: string, args: string[]): string {
  return execFileSync(binary, args, {
    encoding: "utf8",
    timeout: 15_000,
    stdio: ["ignore", "pipe", "pipe"],
  });
}

export function runMacosBridge(
  subcommand: string,
  args: string[] = [],
  options: { binary?: string | null; exec?: BridgeExec } = {},
): Record<string, unknown> {
  const binary = options.binary ?? findMacosBridgeBinary();
  if (!binary) {
    throw new Error(
      "macOS desktop bridge unavailable (build services/aria-computer-use/macos or set ARIA_MACOS_BRIDGE on macOS)",
    );
  }
  const execFn = options.exec ?? defaultBridgeExec;
  const raw = execFn(binary, [subcommand, ...args]);
  const parsed = JSON.parse(raw) as Record<string, unknown>;
  if (parsed.ok === false) {
    throw new Error(String(parsed.error ?? "macOS bridge command failed"));
  }
  return parsed;
}

export type HudSpawn = (binary: string, args: string[]) => ChildProcessWithoutNullStreams;

export class NotchHudClient {
  private child: ChildProcessWithoutNullStreams | null = null;
  private buffer = "";
  private seq = 0;
  private readonly pendingConfirms = new Map<
    string,
    { resolve: (approved: boolean) => void; timer: ReturnType<typeof setTimeout> }
  >();
  public aborted = false;

  constructor(
    private readonly binary: string | null = findMacosBridgeBinary(),
    private readonly spawnFn: HudSpawn = (bin, args) =>
      spawn(bin, args, { stdio: ["pipe", "pipe", "pipe"] }),
  ) {}

  isRunning(): boolean {
    return Boolean(this.child && this.child.stdin.writable && !this.aborted);
  }

  private settleAll(approved: boolean): void {
    for (const [id, pending] of this.pendingConfirms) {
      clearTimeout(pending.timer);
      pending.resolve(approved);
      this.pendingConfirms.delete(id);
    }
  }

  private handleLine(line: string): void {
    try {
      const event = JSON.parse(line) as Record<string, unknown>;
      if (event.event === "kill_switch") {
        this.aborted = true;
        this.settleAll(false);
      } else if (event.event === "confirm_decision" && typeof event.id === "string") {
        const pending = this.pendingConfirms.get(event.id);
        if (pending) {
          clearTimeout(pending.timer);
          this.pendingConfirms.delete(event.id);
          pending.resolve(event.approved === true);
        }
      }
    } catch {
      // Ignore malformed stdout lines from HUD helper.
    }
  }

  start(): boolean {
    if (!this.binary || this.child) return Boolean(this.child);
    this.aborted = false;
    const child = this.spawnFn(this.binary, ["hud"]);
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk: string) => {
      this.buffer += chunk;
      let idx = this.buffer.indexOf("\n");
      while (idx !== -1) {
        const line = this.buffer.slice(0, idx).trim();
        this.buffer = this.buffer.slice(idx + 1);
        if (line) this.handleLine(line);
        idx = this.buffer.indexOf("\n");
      }
    });
    child.on("exit", () => {
      this.child = null;
      this.settleAll(false);
    });
    this.child = child;
    return true;
  }

  confirmAction(prompt: string, timeoutMs = 20_000): Promise<boolean> {
    if (!this.child || !this.child.stdin.writable || this.aborted) {
      return Promise.resolve(false);
    }
    const id = `hud-${++this.seq}`;
    return new Promise((resolve) => {
      const timer = setTimeout(() => {
        this.pendingConfirms.delete(id);
        resolve(false);
      }, timeoutMs);
      this.pendingConfirms.set(id, { resolve, timer });
      this.child!.stdin.write(
        `${JSON.stringify({ op: "confirm", id, prompt: prompt.slice(0, 120) })}\n`,
      );
    });
  }

  updateStatus(title: string, detail: string, state = "running"): void {
    if (!this.child || !this.child.stdin.writable) return;
    this.child.stdin.write(`${JSON.stringify({ op: "status", title, detail, state })}\n`);
  }

  hide(): void {
    if (!this.child || !this.child.stdin.writable) return;
    this.child.stdin.write(`${JSON.stringify({ op: "hide" })}\n`);
  }

  close(): void {
    this.settleAll(false);
    if (!this.child) return;
    try {
      if (this.child.stdin.writable) {
        this.child.stdin.write(`${JSON.stringify({ op: "quit" })}\n`);
      }
      this.child.kill();
    } finally {
      this.child = null;
    }
  }
}

export interface MacosToolContext {
  binary?: string | null;
  exec?: BridgeExec;
  approve?: (action: string, target: string) => Promise<void>;
  hud?: NotchHudClient | null;
}

export async function callMacosTool(
  name: string,
  args: Record<string, unknown>,
  ctx: MacosToolContext = {},
): Promise<Record<string, unknown>> {
  const opts = { binary: ctx.binary, exec: ctx.exec };
  const approve = ctx.approve;
  ctx.hud?.updateStatus("Aria Computer Use", name, "running");

  switch (name) {
    case "macos_permissions":
      return runMacosBridge("permissions", [], opts);
    case "macos_windows":
      return runMacosBridge("windows", [], opts);
    case "macos_observe": {
      const cliArgs: string[] = [];
      if (typeof args.pid === "number" && Number.isInteger(args.pid)) {
        cliArgs.push("--pid", String(args.pid));
      }
      return runMacosBridge("observe", cliArgs, opts);
    }
    case "macos_screenshot": {
      const cliArgs: string[] = [];
      if (typeof args.window_id === "number" && Number.isInteger(args.window_id)) {
        cliArgs.push("--window-id", String(args.window_id));
      }
      const res = runMacosBridge("screenshot", cliArgs, opts);
      const image = typeof res.image_base64 === "string" ? res.image_base64 : undefined;
      delete res.image_base64;
      return image ? { ...res, _image: image } : res;
    }
    case "macos_activate": {
      const bundleId = String(args.bundle_id ?? "").trim();
      if (!bundleId) throw new Error("bundle_id is required");
      if (approve) await approve("activate macOS app", bundleId);
      return runMacosBridge("activate", ["--bundle-id", bundleId], opts);
    }
    case "macos_click": {
      if (typeof args.x !== "number" || typeof args.y !== "number") {
        throw new Error("x and y numeric coordinates are required");
      }
      const button = args.button === "right" ? "right" : "left";
      if (approve) await approve(`macOS ${button} click`, `(${args.x}, ${args.y})`);
      return runMacosBridge(
        "click",
        ["--x", String(args.x), "--y", String(args.y), "--button", button],
        opts,
      );
    }
    case "macos_type": {
      const text = typeof args.text === "string" ? args.text : "";
      if (!text) throw new Error("text is required");
      if (approve) await approve("macOS type text", `${text.length} chars`);
      return runMacosBridge("type", ["--text", text], opts);
    }
    case "macos_press": {
      const key = String(args.key ?? "").trim();
      if (!key) throw new Error("key is required");
      const cliArgs = ["--key", key];
      if (Array.isArray(args.modifiers) && args.modifiers.length > 0) {
        cliArgs.push("--modifiers", args.modifiers.map((m) => String(m)).join(","));
      }
      if (approve) await approve("macOS key press", key);
      return runMacosBridge("press", cliArgs, opts);
    }
    case "macos_scroll": {
      const dx = typeof args.dx === "number" ? Math.trunc(args.dx) : 0;
      const dy = typeof args.dy === "number" ? Math.trunc(args.dy) : 0;
      const cliArgs = ["--dx", String(dx), "--dy", String(dy)];
      if (typeof args.x === "number" && typeof args.y === "number") {
        cliArgs.push("--x", String(args.x), "--y", String(args.y));
      }
      return runMacosBridge("scroll", cliArgs, opts);
    }
    case "macos_drag": {
      if (
        typeof args.from_x !== "number" ||
        typeof args.from_y !== "number" ||
        typeof args.to_x !== "number" ||
        typeof args.to_y !== "number"
      ) {
        throw new Error("from_x, from_y, to_x, and to_y numeric coordinates are required");
      }
      const cliArgs = [
        "--from-x",
        String(args.from_x),
        "--from-y",
        String(args.from_y),
        "--to-x",
        String(args.to_x),
        "--to-y",
        String(args.to_y),
      ];
      if (typeof args.steps === "number" && Number.isInteger(args.steps)) {
        cliArgs.push("--steps", String(args.steps));
      }
      if (approve) {
        await approve("macOS drag", `(${args.from_x}, ${args.from_y}) -> (${args.to_x}, ${args.to_y})`);
      }
      return runMacosBridge("drag", cliArgs, opts);
    }
    case "macos_clipboard": {
      const action = args.action === "write" ? "write" : "read";
      const cliArgs = ["--action", action];
      if (action === "write") {
        const text = typeof args.text === "string" ? args.text : "";
        if (!text) throw new Error("text is required for clipboard write");
        if (approve) await approve("macOS clipboard write", `${text.length} chars`);
        cliArgs.push("--text", text);
      } else if (approve) {
        await approve("macOS clipboard read", "system pasteboard");
      }
      return runMacosBridge("clipboard", cliArgs, opts);
    }
    default:
      throw new Error(`Unknown macOS tool: ${name}`);
  }
}
