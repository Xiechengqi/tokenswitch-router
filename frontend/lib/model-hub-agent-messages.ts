// Model Hub Agent layers (plan §7): layer tabs, toolbar, inheritance, access
// snippets, dry run, traffic Agent column and Router error codes. Spread into lib/i18n.ts.
export const modelHubAgentMessagesEn = {
  "modelHub.agent.test.curlHint": "A plain curl request is not recognized as a tool, so it follows the default rules.",

  "modelHub.agent.detection.observe": "Tool recognition only observes for now. Requests still use the default rules.",
  "modelHub.agent.detection.off": "Tool recognition is off. Requests use the default rules.",

  "modelHub.agent.access.note.buddyChat": "Use OpenAI Chat Completions with your gateway API key and a model from this layer. Enter the base URL including /v1.",
  "modelHub.agent.access.note.freehandGateway": "Keep /v1. FreeHand supports detection for Responses and Chat Completions. Messages calls use the default layer.",
  "modelHub.agent.access.note.noVersion": "Do not add /v1: this CLI appends the version path itself.",
  "modelHub.agent.access.note.noVersionPi": "Do not add /v1: pi's anthropic-messages API appends /v1/messages itself, so a base ending in /v1 fails.",
  "modelHub.agent.access.note.v1beta": "The Gemini protocol uses /v1beta, not /v1.",
  "modelHub.agent.access.note.httpsOnly": "The gateway URL must use HTTPS unless it points at localhost.",

  "modelHub.agent.validation.tooManyTotal": "At most 500 rules are allowed in total.",
  "modelHub.agent.validation.inLayer": "{layer}: {message}",
  "modelHub.command.too_many_total_routes": "At most 500 rules are allowed across all layers; no changes were made.",
  "modelHub.agent.resolve.unmatched": "No rule matches. The request would return 404.",
  "modelHub.agent.resolve.candidates": "Share order",
  "modelHub.agent.resolve.first": "tried first",
  "modelHub.agent.resolve.status.eligible": "Available",
  "modelHub.agent.resolve.status.offline": "Skipped: offline",
  "modelHub.agent.resolve.status.circuit_open": "Skipped: paused after failures",
  "modelHub.agent.resolve.status.missing": "Skipped: no longer exists",
  "modelHub.agent.resolve.status.app_unavailable": "Skipped: does not serve this API",
  "modelHub.agent.resolve.status.unauthorized": "Skipped: access removed",

  "modelHub.agent.traffic.conflict": "Detection conflict",
  "modelHub.agent.capture.notice": "A Router admin is capturing request header traits to improve Agent detection. Credentials and request content are not included. Ends {time}.",

  "modelHub.agent.error.layerNotConfigured": "This tool has its own rules, but none of them match. The default rules are not used.",
  "modelHub.agent.error.agentInvalid": "The Router does not recognize the tool “{agent}”. Reload and try again.",
  "modelHub.agent.error.layerLimit": "{agent} can hold at most {limit} rules.",
} as const;

export const modelHubAgentMessagesZh = {
  "modelHub.agent.test.curlHint": "普通 curl 请求不会被认成某个工具，走的是默认规则。",

  "modelHub.agent.detection.observe": "自动识别目前只观察，请求仍用默认规则。",
  "modelHub.agent.detection.off": "自动识别已关闭，请求都用默认规则。",

  "modelHub.agent.access.note.buddyChat": "选择 OpenAI Chat Completions，填写网关 API Key 和本层模型名。自定义模型的基础地址需保留 /v1。",
  "modelHub.agent.access.note.freehandGateway": "地址需以 /v1 结尾。可自动识别 Responses 和 Chat Completions，Messages 请求走默认层。",
  "modelHub.agent.access.note.noVersion": "不要加 /v1：该 CLI 会自行拼接版本路径。",
  "modelHub.agent.access.note.noVersionPi": "不要加 /v1：pi 的 anthropic-messages 会自行拼接 /v1/messages，base 以 /v1 结尾会出错。",
  "modelHub.agent.access.note.v1beta": "Gemini 协议使用 /v1beta，不是 /v1。",
  "modelHub.agent.access.note.httpsOnly": "网关地址除 localhost 外必须使用 HTTPS。",

  "modelHub.agent.validation.tooManyTotal": "所有规则加起来最多 500 条。",
  "modelHub.agent.validation.inLayer": "{layer}：{message}",
  "modelHub.command.too_many_total_routes": "所有层合计最多 500 条规则，未作修改。",
  "modelHub.agent.resolve.unmatched": "没有匹配的规则，请求会返回 404。",
  "modelHub.agent.resolve.candidates": "Share 顺序",
  "modelHub.agent.resolve.first": "首先尝试",
  "modelHub.agent.resolve.status.eligible": "可用",
  "modelHub.agent.resolve.status.offline": "跳过：离线",
  "modelHub.agent.resolve.status.circuit_open": "跳过：冷却中",
  "modelHub.agent.resolve.status.missing": "跳过：已不存在",
  "modelHub.agent.resolve.status.app_unavailable": "跳过：不支持这个接口",
  "modelHub.agent.resolve.status.unauthorized": "跳过：访问权限已撤销",

  "modelHub.agent.traffic.conflict": "识别冲突",
  "modelHub.agent.capture.notice": "Router 管理员正在采集请求头特征，用于改进 Agent 识别，不包含凭据和请求内容，{time} 结束",

  "modelHub.agent.error.layerNotConfigured": "这个工具单独设置了规则，但没有一条匹配，也不会再用默认规则。",
  "modelHub.agent.error.agentInvalid": "Router 不认识工具“{agent}”，请重新加载后再试。",
  "modelHub.agent.error.layerLimit": "{agent} 最多 {limit} 条规则。",
} as const satisfies Record<keyof typeof modelHubAgentMessagesEn, string>;
