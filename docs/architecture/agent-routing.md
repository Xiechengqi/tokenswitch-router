# 网关 Agent 专门路由

当前规则集为 `2026-12-29.1`。最早六款客户端的资料见[归档方案 §3](../history/model-hub-agent-routing-plan.md)。OpenCode 和 pi 的识别条件以本页的实测记录为准。

## 2026-12-29 识别变更

网关现在能识别 OpenCode 1.x 和 pi 的 Gemini 请求。没有为工具单独配置规则时，请求继续使用默认规则。

如果你为工具单独配过规则，请检查同一接口下用到的所有模型，包括生成标题的小模型。网关只用这组规则，里面没有匹配的模型或 `*` 时会记录 404，即使默认规则能匹配。请在统一网关补上缺少的模型，或让该工具沿用默认规则。有可用 Share 时，提示中的 `/gateway/?protocol=claude` 等链接定位到对应接口，只有单独规则未覆盖模型时才附加 `tool`，这两个参数仅供网关页面定位，不参与 API 选路。

## 接入和选路

统一网关只根据客户端原生请求指纹识别 Agent。所有客户端共用网关入口，按各自 SDK 的要求保留版本后缀。Claude Code 使用网关根地址，Codex、CodeBuddy、WorkBuddy 和 FreeHand 使用 `/v1`。其他协议的版本后缀以接入示例为准。

在电脑上打开 Claude Code 或 Codex 的「接入」，取得完整 Key 后可导入 CC&nbsp;Switch。Gemini CLI 从默认规则的 Gemini 协议进入。导入沿用统一网关地址，保留手动配置步骤，不添加工具标识，也不修改网关规则。

1. 鉴权后，Router 按协议、标准路径模板和原生请求头匹配指纹。`route` 模式下唯一命中才选用对应的 Agent 层。未识别或多条规则冲突时使用默认层。`observe` 仅记录结果，`off` 跳过检测，两者都使用默认层。
2. 同一协议下，空层继承默认规则。专门层有规则时先匹配精确模型，再匹配本层的 `*`，未匹配时返回 404（唯一识别为 Claude Code 的 `POST /v1/messages` 对外返回 403 以显示原提示）。
3. 管理界面的规则测试可指定目标层。复制的 curl 使用标准网关入口，普通 curl 请求通常命中默认层。验证客户端识别时使用真实客户端，或在审计中用脱敏样本重放指纹规则。
4. 指纹仅影响当前用户的路由偏好。每次请求都需鉴权，Share 权限、计费和直连 Share 的路由行为保持不变。

## 指纹审计

迁移 0194 移除路径声明和识别来源列。原有签名 ID、人工标注与用户关联保留。新签名使用 `agent-capture-v2`，只包含协议、方法、路径模板、查询参数名和脱敏请求头。相同请求在升级前后的签名可能不同。当前检测结果包含 Agent、变体、信号与冲突状态。

## 指纹版本表

### OpenCode

2026-12-29 用官方发布包在本机实测。每个版本都测了 `@ai-sdk/anthropic`、`@ai-sdk/openai`、`@ai-sdk/google` 和 `@ai-sdk/openai-compatible`，分别调用 Messages、Responses、Gemini 和 Chat Completions。子会话用 Chat Completions 验证。

| 版本 | User-Agent 首段 | 会话头 | 子会话额外携带 |
| --- | --- | --- | --- |
| 1.4.0、1.14.34 | `opencode/<版本>` | `x-session-affinity` | `x-parent-session-id` |
| 1.17.15、1.18.30 | `opencode/<版本>` | 上一行加 `x-session-id` | `x-parent-session-id` |
| 1.19.6 | `opencode/1.19.6` | 上一行加 `x-opencode-session-id` | `x-parent-session-id`、`x-opencode-parent-session-id` |
| 2.7.0 | `opencode/latest/2.7.0/cli` | 上一行加 `x-opencode-project`、`x-opencode-session`、`x-opencode-client` | 同 1.19.6 |

1.x 的 UA 按空白分段，首段必须是 `opencode/` 后接三段数字版本，可以带 `-beta.1` 这样的后缀，首段里不能再有斜杠。实测后面还有 `ai-sdk/provider-utils/<版本> runtime/bun/<版本>`，识别时不要求这两段。旧样本把 1.19.6 的 UA 写成了带渠道和客户端的形式，现已按实测更正。

两种 UA 都要求有 `x-opencode-session-id` 或 `x-session-affinity`，只检查头是否存在。1.x 主会话的 `variant` 为空，出现任一父会话头时记为 `subagent`。2.x 继续从 `opencode/<渠道>/<版本>/<客户端>` 取客户端名，只有 `x-opencode-parent-session-id` 会让变体加上 `+subagent`。样本见 `tests/fixtures/agent_detect/opencode/`。

### pi

2026-12-29 用 pi 1.7.0 官方发布包在本机实测。四种接口的 UA 都是 `pi/1.7.0 (linux; bun/1.4.4; x64)`，变体都取 UA 中的运行环境名 `bun`。

| 接口 | 实测 SDK 请求头 |
| --- | --- |
| Anthropic Messages | `x-stainless-lang: js`、`x-stainless-runtime: node`，SDK 0.129.0 |
| OpenAI Responses、Chat Completions | `x-stainless-lang: js`、`x-stainless-runtime: node`，SDK 7.59.0 |
| Gemini（`google-generative-ai`） | `x-goog-api-client: google-genai-sdk/3.6.1 gl-node/v26.3.0`，没有 `x-stainless-*` 头 |

所有接口都要求完整 UA，包含版本、平台、运行环境和架构。只有 `gemini` 协议使用 Google SDK 的判断，要求 `x-goog-api-client` 以 `google-genai-sdk/` 开头，且没有任何 `x-stainless-*` 头。其他协议仍要求 Stainless 的语言为 `js`，Node 环境的运行时头为 `node`，Bun 环境可以是 `node` 或 `unknown`。样本见 `tests/fixtures/agent_detect/pi/1.7.0.json`，两款工具的反例见 `tests/fixtures/agent_detect/negative/2026-12-29.json`。

### CodeBuddy 和 WorkBuddy

| 客户端版本 | Chat 实测 User-Agent 结构 | 证据 |
| --- | --- | --- |
| CodeBuddy CLI 2.191.1、2.191.2、2.191.3 | `CLI/<版本> CodeBuddy/<版本>` | Router 请求记录 |
| WorkBuddy 5.11.3、5.12.3、5.13.1 | `WorkBuddy/<版本>` 出现一次或两次，另有 `CLI/<内置版本>` | Router 请求记录，内置版本依次为 2.176.0、2.181.0、2.185.0 |
| WorkBuddy 5.11.3 内置 CLI 单独启动 | `CLI/2.176.0 WorkBuddy/2.176.0` | 隔离环境本地模拟接口 |

两款闭源客户端的自动识别仅适用于 `codex` 的 `/v1/chat/completions` 和 `/v1/models`。要求注释前同时有独立的 CLI 与产品标识，各自带三段数字版本，顺序不限。单独的产品名、只有 CLI、通用 SDK 和其他协议不会触发这两条规则。模型目录使用与 Chat 相同的识别规则，已用构造请求验证，尚未观测到上述 CLI 主动发现模型。回归样本见 `tests/fixtures/agent_detect/buddy.json`。

### 上游源码

下表记录各客户端最近一次核对的源码。2026-12-29 同步了 OpenCode 和 pi。源码仓库的最新标签与实测发布包版本可能不同。

| 来源 | 提交 | 标签 |
| --- | --- | --- |
| grok | `2bdd1d6a6369` | — |
| claude-code | `6db6a63d593b` | v2.1.348 |
| codex | `1d81b7db0f9f` | rust-v0.178.0 |
| agy | `d7df0f306eff` | 1.5.32 |
| opencode | `294b36055567` | v2.7.0 |
| pi | `c5896f350e57` | v1.12.0 |

## FreeHand

FreeHand（`microsoft/FreeHand`，MIT）层只开放内部协议 `codex`。接入时在 `~/.freehand/config.json` 的 `gateway.api_base` 填 `/v1`，`api_key_env` 指向保存网关密钥的环境变量。以下 OpenAI 兼容请求可自动识别。

| FreeHand 调用 | 路径 | 请求头特征 | 来源（`clients/freehand@f0e2395f46d0`） |
| --- | --- | --- | --- |
| Responses（默认） | `POST /v1/responses` | 整个 UA 为 `freehand/<版本>`；默认带 `session_id`，配置 `prompt_cache_key: false` 时不带 | `src/freehand/runtime/providers.py:328-339,694-697`、`runtime/agent.py:75,715` |
| Chat Completions（模型名含 `gemini-`） | `POST /v1/chat/completions` | 同上，不带会话头 | `runtime/providers.py:1038-1047`、`session.py:205-218` |
| 模型列表 | `GET /v1/models` | UA 为 `freehand/<版本>` 或不带版本的 `freehand`，`Accept: application/json` | `session.py:441-442`、`runtime/auth.py:36-40,122-123` |

规则要求协议为 `codex` 且没有任何 `x-stainless-*` 头。`session_id` 只作附加信号，不是必要条件。名称含 `claude-` 的模型走 Messages 接口，经 Anthropic Python SDK 发出，请求头与普通 SDK 调用方相同，因此无法自动识别，使用默认层。回归样本见 `tests/fixtures/agent_detect/freehand/0.1.5.json`。

请求记录优先显示 Client 上报的客户端；Client 未上报或上报为 `other` 时，显示 Router 识别的 Agent。Client 侧同样按 `freehand/<版本>` 记录客户端 `freehand`。

## 升级与配置保存

迁移 0167 扩展 Agent 键的约束，加入 CodeBuddy 和 WorkBuddy；迁移 0174 用同样方式加入 FreeHand。两次迁移都保留原路由、候选 Share、审计签名及关联用户。页面根据服务端返回的层决定是否显示和提交这些新键。保存时顶层规则仍替换默认层。

| 请求中的 `agentLayers` | 专门层的处理 |
| --- | --- |
| 省略 | 保留所有专门层 |
| 空数组或只含原六个键的子集 | 按旧约定替换原六层，保留后加的层 |
| 包含任一新键 | 仅替换列出的层，传入 `routes: []` 可清空指定层 |

规则总数限制包含本次未替换的层。
