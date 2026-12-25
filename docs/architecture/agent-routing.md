# 网关 Agent 专门路由

当前规则集为 `2026-12-25.1`。原六款客户端的规则来源见[归档方案 §3](../history/model-hub-agent-routing-plan.md)。本页记录后续版本与指纹变更。

## 接入和选路

统一网关只根据客户端原生请求指纹识别 Agent。所有客户端共用网关入口，按各自 SDK 的要求保留版本后缀。Claude Code 使用网关根地址，Codex、CodeBuddy、WorkBuddy 和 FreeHand 使用 `/v1`。其他协议的版本后缀以接入示例为准。

1. 鉴权后，Router 按协议、标准路径模板和原生请求头匹配指纹。`route` 模式下唯一命中才选用对应的 Agent 层。未识别或多条规则冲突时使用默认层。`observe` 仅记录结果，`off` 跳过检测，两者都使用默认层。
2. 同一协议下，空层继承默认规则。专门层有规则时先匹配精确模型，再匹配本层的 `*`，未匹配时返回 404。
3. 管理界面的规则测试可指定目标层。复制的 curl 使用标准网关入口，普通 curl 请求通常命中默认层。验证客户端识别时使用真实客户端，或在审计中用脱敏样本重放指纹规则。
4. 指纹仅影响当前用户的路由偏好。每次请求都需鉴权，Share 权限、计费和直连 Share 的路由行为保持不变。

## 指纹审计

迁移 0194 移除路径声明和识别来源列。原有签名 ID、人工标注与用户关联保留。新签名使用 `agent-capture-v2`，只包含协议、方法、路径模板、查询参数名和脱敏请求头。相同请求在升级前后的签名可能不同。当前检测结果包含 Agent、变体、信号与冲突状态。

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
