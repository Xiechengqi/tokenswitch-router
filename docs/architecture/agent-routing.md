# 网关 Agent 专门路由

当前规则集为 `2026-12-18.1`。原六款客户端的规则来源见[归档方案 §3](../history/model-hub-agent-routing-plan.md)。本页记录后续版本与指纹变更。

## 接入和选路

在网关选择 CodeBuddy 或 WorkBuddy，在对应层设置模型和目标 Share。两款客户端使用 OpenAI Chat Completions，对应内部协议 `codex`。可以复制 CodeBuddy CLI 环境变量或 WorkBuddy 的 Base URL，填入自己的网关密钥和模型名。

| 客户端 | 网关域名后的 Base URL 路径 | 可选声明头 `x-tokenswitch-agent` |
| --- | --- | --- |
| CodeBuddy | `/agent/codebuddy/v1` | `codebuddy` |
| WorkBuddy | `/agent/workbuddy/v1` | `workbuddy` |
| FreeHand | `/agent/freehand/v1` | `freehand`（FreeHand 不能自定义请求头，只能用路径） |

1. 专用路径优先于声明头。两者均未提供时，`route` 模式使用指纹，`observe` 仅记录指纹，`off` 跳过指纹。多种产品指纹冲突时走默认层。显式声明在三种模式下都有效。
2. 空层继承默认规则。已有专门规则时优先精确模型，再匹配该层的 `*`。未匹配时不会跨层回退。可用网关的测试按钮验证命中结果。
3. 转发前剥离专用路径前缀和声明头。声明和指纹均可由调用者设置，仅用于选路。原有身份验证、Share 权限和计费继续生效。直接调用 Share 域名时，日志中的客户端分类不触发网关选路。

## 指纹版本表

| 客户端版本 | Chat 实测 User-Agent 结构 | 证据 |
| --- | --- | --- |
| CodeBuddy CLI 2.191.1、2.191.2、2.191.3 | `CLI/<版本> CodeBuddy/<版本>` | Router 请求记录 |
| WorkBuddy 5.11.3、5.12.3、5.13.1 | `WorkBuddy/<版本>` 出现一次或两次，另有 `CLI/<内置版本>` | Router 请求记录，内置版本依次为 2.176.0、2.181.0、2.185.0 |
| WorkBuddy 5.11.3 内置 CLI 单独启动 | `CLI/2.176.0 WorkBuddy/2.176.0` | 隔离环境本地模拟接口 |

两款闭源客户端的自动识别仅适用于 `codex` 的 `/v1/chat/completions` 和 `/v1/models`。要求注释前同时有独立的 CLI 与产品标识，各自带三段数字版本，顺序不限。单独的产品名、只有 CLI、通用 SDK 和其他协议不会触发这两条规则。模型目录使用与 Chat 相同的识别规则，已用构造请求验证，尚未观测到上述 CLI 主动发现模型。回归样本见 `tests/fixtures/agent_detect/buddy.json`。

本轮同步的其他来源如下，原六款客户端的识别规则未变。

| 来源 | 提交 | 标签 |
| --- | --- | --- |
| grok | `2bdd1d6a6369` | — |
| claude-code | `6db6a63d593b` | v2.1.348 |
| codex | `1d81b7db0f9f` | rust-v0.178.0 |
| agy | `d7df0f306eff` | 1.5.32 |
| opencode | `bd7edc7f0b6d` | v2.5.1 |
| pi | `ad224e730343` | v1.10.0 |

## FreeHand

FreeHand（`microsoft/FreeHand`，MIT）层只开放内部协议 `codex`。接入时在 `~/.freehand/config.json` 的 `gateway.api_base` 填 `/agent/freehand/v1`，`api_key_env` 指向保存网关密钥的环境变量。不加前缀时，以下 OpenAI 兼容请求也会被自动识别。

| FreeHand 调用 | 路径 | 请求头特征 | 来源（`clients/freehand@f0e2395f46d0`） |
| --- | --- | --- | --- |
| Responses（默认） | `POST /v1/responses` | 整个 UA 为 `freehand/<版本>`；默认带 `session_id`，配置 `prompt_cache_key: false` 时不带 | `src/freehand/runtime/providers.py:328-339,694-697`、`runtime/agent.py:75,715` |
| Chat Completions（模型名含 `gemini-`） | `POST /v1/chat/completions` | 同上，不带会话头 | `runtime/providers.py:1038-1047`、`session.py:205-218` |
| 模型列表 | `GET /v1/models` | UA 为 `freehand/<版本>` 或不带版本的 `freehand`，`Accept: application/json` | `session.py:441-442`、`runtime/auth.py:36-40,122-123` |

规则要求协议为 `codex` 且没有任何 `x-stainless-*` 头。`session_id` 只作附加信号，不是必要条件。名称含 `claude-` 的模型走 Messages 接口，经 Anthropic Python SDK 发出，请求头与普通 SDK 调用方相同，因此不自动识别：未加前缀时按默认层选路；加前缀时识别为 FreeHand，但该层没有 `claude` 规则，同样沿用默认层。回归样本见 `tests/fixtures/agent_detect/freehand/0.1.5.json`。

请求记录优先显示 Client 上报的客户端；Client 未上报或上报为 `other` 时，显示 Router 识别的 Agent。Client 侧同样按 `freehand/<版本>` 记录客户端 `freehand`。

## 升级与配置保存

迁移 0167 扩展 Agent 键的约束，加入 CodeBuddy 和 WorkBuddy；迁移 0174 用同样方式加入 FreeHand。两次迁移都保留原路由、候选 Share、审计签名及关联用户。页面根据服务端返回的层决定是否显示和提交这些新键。保存时顶层规则仍替换默认层。

| 请求中的 `agentLayers` | 专门层的处理 |
| --- | --- |
| 省略 | 保留所有专门层 |
| 空数组或只含原六个键的子集 | 按旧约定替换原六层，保留后加的层 |
| 包含任一新键 | 仅替换列出的层，传入 `routes: []` 可清空指定层 |

规则总数限制包含本次未替换的层。
