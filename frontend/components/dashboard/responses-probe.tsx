"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { shareSetupOrigin } from "@/lib/share-onboarding";

type Mode = "upgrade" | "warm" | "delta";

// Keep credentials outside the generated script, clipboard and command history.
// Only the two-turn probe contains real creates. Never retry a failed turn.
function probeCommand(origin: string, model: string | undefined, mode: Mode) {
  const setup = [
    "python3 - <<'PY'",
    "import json, os, time",
    "from websockets.sync.client import connect",
    ...(mode === "upgrade" ? [] : [
      `model = os.getenv("TOKENSWITCH_MODEL") or ${JSON.stringify(model && /^[a-zA-Z0-9_./:-]{1,128}$/.test(model) ? model : "")}`,
      'if not model: raise SystemExit("Set TOKENSWITCH_MODEL first")',
    ]),
    ...(mode !== "delta" ? [] : [
      'if os.getenv("TOKENSWITCH_CONFIRM_PAID") != "yes": raise SystemExit("Two billable requests. Set TOKENSWITCH_CONFIRM_PAID=yes to confirm.")',
    ]),
    'headers = {"Authorization": "Bearer " + os.environ["TOKENSWITCH_API_KEY"]}',
    "start = time.monotonic()",
    `with connect("${origin.replace(/^https:/, "wss:")}/v1/responses", additional_headers=headers, compression=None, open_timeout=10) as ws:`,
    '    print("HTTP 101", round((time.monotonic()-start)*1000), "ms")',
  ];
  if (mode !== "upgrade") {
    setup.push(
      "    parent = None",
      `    for n in range(${mode === "delta" ? 2 : 1}):`,
      '        request = {"type":"response.create","model":model,"input":[]}',
      ...(mode === "warm" ? ['        request["generate"] = False'] : [
        '        request["input"] = [{"role":"user","content":"Reply with OK."}]',
        '        if n: request["previous_response_id"] = parent',
      ]),
      "        start = time.monotonic()",
      "        ws.send(json.dumps(request))",
      "        while True:",
      "            event = json.loads(ws.recv(timeout=90))",
      '            kind = event.get("type")',
      '            if kind in ("response.created", "response.completed"):',
      '                print(n + 1, kind, round((time.monotonic()-start)*1000), "ms")',
      '            if kind == "response.completed":',
      '                parent = event["response"]["id"]',
      '                if not parent: raise SystemExit("Missing response id")',
      "                break",
      '            if kind in ("error","response.failed","response.incomplete","response.cancelled","response.canceled"):',
      '                raise SystemExit(event.get("error", {}).get("code") or kind)',
    );
  }
  return [...setup, "PY"].join("\n");
}

export function ResponsesProbe({ baseUrl, model }: { baseUrl: string; model?: string }) {
  const zh = useLocaleText().locale.startsWith("zh");
  const [mode, setMode] = React.useState<Mode>("upgrade");
  const [copied, setCopied] = React.useState("");
  const origin = shareSetupOrigin(baseUrl);
  if (!origin) return null;
  const command = probeCommand(origin, model, mode);
  return <details className="grid min-w-0 gap-2 text-xs leading-5 text-slate-700">
    <summary className="cursor-pointer py-2 font-medium">{zh ? "在本机验证 Responses WebSocket" : "Check Responses WebSocket locally"}</summary>
    <div className="flex flex-wrap gap-1">
      {(["upgrade", "warm", "delta"] as const).map((id, index) =>
        <Button key={id} size="sm" variant={mode === id ? "primary" : "outline"} aria-pressed={mode === id} onPress={() => setMode(id)}>
          {(zh ? ["仅握手", "本地预热", "真实两轮"] : ["Handshake", "Local warmup", "Two live turns"])[index]}
        </Button>)}
    </div>
    <p className="my-2">{zh ? "在终端运行，需 Python 3、websockets 14+ 和 TOKENSWITCH_API_KEY。可用 TOKENSWITCH_MODEL 指定模型。" : "Run in a terminal with Python 3, websockets 14+ and TOKENSWITCH_API_KEY. Override the model with TOKENSWITCH_MODEL."}</p>
    {mode === "delta"
      ? <p className="mb-2 text-amber-800">{zh ? "会发送两次真实生成，可能扣费。确认后在终端设置 TOKENSWITCH_CONFIRM_PAID=yes。请在 Share 请求记录核对是否增量续接。" : "This sends two potentially billable requests. Set TOKENSWITCH_CONFIRM_PAID=yes to confirm. Check the Share logs for delta reuse."}</p>
      : <p className="mb-2">{zh ? "仅验证到 Router 的连接，不调用上游模型。" : "Checks the Router connection only. No upstream generation."}</p>}
    <Button size="sm" variant="outline" onPress={() => void navigator.clipboard.writeText(command).then(() => setCopied(command)).catch(() => setCopied(""))}>
      {copied === command ? (zh ? "已复制" : "Copied") : (zh ? "复制验证命令" : "Copy command")}
    </Button>
    <pre className="mt-2 max-h-44 overflow-auto rounded bg-slate-50 p-2 text-[11px]">{command}</pre>
  </details>;
}
