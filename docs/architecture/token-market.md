# 站内 Token 市场

适用单个 Router 与其直接绑定的 Client。买家按模型消费，卖家授权 Share 的闲置容量。独立市场集成已退役，旧路径保持 410。代码入口在 `src/token_market/`、`schema/0179_token_market.sql`、`schema/0180_token_market_key_secrets.sql`、`schema/0181_token_market_scheduling.sql`、`schema/0184_token_market_reviews.sql` 至 `schema/0190_token_market_listing_edits.sql` 和 Client 的 `src/state/token_market.rs`。

用户指南可按任务查阅[选模型与付费体验](https://docs.tokenswitch.org/token-market/quickstart/)、[API 接入](https://docs.tokenswitch.org/token-market/api/)、[挂售与时段](https://docs.tokenswitch.org/token-market/selling/)、[接收规则与核验](https://docs.tokenswitch.org/token-market/admission/)及[计费与争议](https://docs.tokenswitch.org/token-market/billing/)。

## 首次开放

1. 备份 Router 数据库及密钥。检查规范域名和 DNS，确认 `token.<域名>` 的证书、请求体限制、SSE 不缓冲和长连接超时。关闭反向代理对付费 POST 的自动重试。检查访问日志脱敏，禁止记录请求正文或 Authorization。
2. 先升级 Router。迁移 0179 默认关闭接单。确认 `token` 没有历史主机占用，`token@<域名>` 没有真人、管理员、钱包收款账号或旧授权冲突。域名来自 Router 配置，去掉协议、路径、端口和尾点并转小写。发现冲突须人工核对，不能把普通授权批量改为出售授权。
3. 再升级 Client。检查双方已协商 `tokenMarketV2`、`tokenMarketSourceV1`、`tokenMarketListingV1`、`tokenMarketExecutionV1` 与 `shareGrantCapabilitiesV1`。Share 仍使用 v16，静态来源版本为 2，市场执行版本为 3。不能证明挂售操作的旧 Client 无法接新单。
4. Router Owner 在「Token 市场 → 管理 → 设置」添加供应商并设置售价折扣（新供应商默认 1 折，即官方价的 10%），再添加模型、定价键和允许的供应商。模型默认跟随供应商折扣，也可以在某个供应商下单独设置。对话框会显示买卖双方单价和供给数量。折扣与模型的修改先暂存，核对后一次保存，只需确认一次密码。密码确认与登录共用每 15 分钟 10 次的限额。「停止接单」立即生效。先存为不开放。标准档的输入、输出、缓存读都须有正价格，有长上下文档的模型也须满足。目录中的零值可能来自缺价，当前不能据此推断免费。实际核实每种来源允许付费转售，核对服务费、供应商许可及数据处理约定后再开通。健康成功或 OAuth 登录不代表获准转售。许可复核和财务写入使用 Owner 身份，保留审计记录。
5. 用一款有许可的模型和受控卖家小范围开放。验证从外网查模型、创建及撤销专用 Key、首个小额请求、三方账本一致和下架生效。观察无异常后再增加来源。站内钱包承担结算，无外部提现。

升级前读取 `schema_migrations` 并核对已经执行的每个 SQL 文件。0178 可保留已有钱包凭证升级到 0179。已运行 0179 的环境要求其校验值与 `schema/0179_token_market.sql` 一致。遇到旧草稿的校验值不符，停止更新并保存数据库、密钥和当时的迁移文件，在隔离副本上核对结构、订单与凭证，准备专用的兼容升级。禁止改写历史 SQL、替换已记录的校验值或重建现有数据库。

迁移 0181 在原表上增加可选倍率上限、已交付的会话版本和调度记录，并建立短期容量表与建单前的匿名拒绝计数。旧 Key 维持原价规则。旧订单不补造调度证据，旧会话没有交付版本，下一次请求会重新建立绑定。升级不修改历史单价、钱包和收益。

迁移 0184 给既有冻结标记独立的历史原因，禁止自动解冻。对已到账或已退款但仍有未决申诉的订单，后台先核对原始凭证和价目，再以历史原因关闭。0185 为新单保存合同与用量证据，0186 增加停单、清理任务、停止意图与派单许可。历史订单不补造回执，也不套用新停止费率。

## 添加供应商

供应商默认折扣、模型单独折扣、自定义来源、「从在线 Share 添加」和 Key 的「最高价格」使用相同单位。中文填折数，范围为 0.00001 到 1000 折，最多五位小数。英文填官方价的百分比，范围为 0.0001% 到 10000%，最多四位小数。中文填 `1.5` 或 `1。5` 与英文填 `15` 都是官方价的 15%，接口值为 150000 ppm。切换语言只换算显示值，未通过校验的输入仍须修改。输入时可核对折扣，有对应价目时还会显示每百万 Token 的单价。

站长可用「从在线 Share 添加」批量建草稿。`GET /v1/admin/token-market/suggestions` 仅供 Router Owner 读取。它按当前在线路由、Share 状态、签名执行能力和模型策略聚合供应商、API、模型及去重的 Share 和卖家数，不要求卖家已经授权或挂售，不返回邮箱、Share 名或 ID。固定策略只取上游模型，透传只读当前绑定的有效签名目录，应用请求过滤和模型封禁。目录未到计入 `pendingCatalogs`，自定义来源计入 `custom`，其余排除原因见 `skipped`。同名标准档费率不完整时 `price` 为 `null`。每个供应商先列有价模型，同类按 Share 数降序、模型 ID 升序，最多 300 个，超出标记 `truncated`。选择结果沿用设置版本 `revision` 和原有预览、价格戳与确认流程。开放接单前须已保存至少一个启用且有接收 API 的模型，停单不受此限。

「管理 → 设置 → 添加供应商」使用 Client 的可创建供应商目录。可以搜索名称、品牌或 API，已添加的条目自动隐藏。同一品牌的订阅、API Key 和地区版本分别定价。历史兼容条目仍能显示在订单中。

每项直接显示买家可用的 API。Claude OAuth 可选择 Messages。OpenAI OAuth、Devin OAuth、CodeBuddy OAuth 和 WorkBuddy OAuth 可分别配置 Messages、Responses、Chat Completions。Muse OAuth 还可配置 Gemini。Muse Web 仅提供固定网页对话，不支持工具。它的上游不返回 Token 用量，由 Router 按收到和转发的文字自行计量。自定义来源仅接受逐张核验过的 Share、API 和指定模型。

- `providerTypes` 给出 Client 目录，`apiCapabilities` 给出各 API 的模型策略上限，`apiBlocks` 解释暂停原因。当前目录包括 38 类供应商，其中 37 类有可配置入口。实际供给还取决于绑定、授权和在线状态。
- Client 的 `assets/contract/token-market-capabilities.json` 为 Provider Registry 的执行能力附表，固定驱动版本、上游协议、买家 API 和最后发送路径。生成脚本检查可创建 Profile、驱动转发支持、兼容类型及模型策略。新增或升级驱动时先检查实际出站路径、单次执行、实测回执和失败行为，再更新声明。未评审的组合默认拒绝。
- `tokenMarketExecutionV1` 在每个 App 的签名来源中增加 `execution.revision` 和 `execution.apis`。没有执行声明的来源不能派单，Client 的驱动版本须不低于 Router 目录的要求。新增能力不改变现有商品、核验或授权范围。若启用新入口，需在管理端发布并由卖家勾选。Router 不做协议转换，继续复用 Client 原有适配。

Client 供应商变动后，将 `TOKENSWITCH_CLIENT_ROOT` 设为 Client 仓库的绝对路径。先同步供应商展示资产，再在 Router 仓库运行以下命令。生成的目录由前后端共用，日常构建无需 Client 源码。

```bash
node scripts/ops/sync-token-market-suppliers.mjs
node scripts/ops/sync-token-market-suppliers.mjs --check
npm --prefix frontend run test:token-market
```

## 接收规则与来源核验

迁移 0189 新增 `token_market_api_rules` 和 `token_market_listings`。旧订单按 Responses 保留，旧核验归档，历史授权不会导入新挂售。升级后由卖家自行确认，禁止用脚本批量替卖家挂售。

迁移 0190 让新挂售与生效中的挂售并存。Client 确认后替换旧挂售，拒绝时旧挂售恢复接单。每次结束都记录原因，挂售页据此提示卖家。

迁移 0191 把每个供应商的接收规则从「API 加模型策略」改成 API 列表（`{"codex_oauth":["responses","chat"]}`）。原来的仅固定、仅透传都转为接收该 API，因此原先被挡住的 Share 会恢复匹配。

1. 在「管理 → 设置」为供应商勾选接收的买家 API。模型默认跟随供应商，也可单独选择其中一部分。模型策略不是站点设置：固定模型的 Share 只匹配逐字相同的模型，透传的 Share 匹配过滤器允许的全部商品（`supply::allowed`）。界面按供应商编辑商品，状态与计价模型由各供应商共用，折扣和 API 各自保存。关闭最后一个 API 会暂停对应交易，价格记录保留。
2. `POST /v1/admin/token-market/preview` 按来源、模型和 API 计算增减与可用池。`PUT /v1/admin/token-market/settings` 保存设置和核验草稿。除单独开关市场外，必须携带对应预览的 `priceStamp`。已开放来源失去最后一个 API 时还需要显式传入 `confirmPause: true`。发布新组合不会替任何卖家授权。不同 API 的可用池可能重合，不可相加。
3. 自定义来源只通过 `router_verified` 出售，在设置的「自定义来源」单独管理，不出现在供应商选择器。`GET /v1/admin/token-market/verifications` 按 Share 返回最近一次核验及挂售状态，失效后保留 30 天便于续期。核验时输入准确 Share ID 或本站 Share 卡片链接，按 ID 查询 `GET /v1/admin/token-market/verifications/{id}`，核对已安装的驱动、API、模型、许可和证据。尚未定价的模型可在同一草稿中填写折扣。填写公开说明和最多 90 天有效期。内部依据仅 Owner 可见。生效后仍需卖家挂售。撤销、核验到期，以及 Share、安装、所有者、容量池、上游或模型映射变化会使核验失效，重新授权不能恢复旧核验。授权到期、下架和重新挂售不影响核验。Client 升级、代理和过滤设置不改变来源身份。
4. Key 仍按供应商、模型及最高价格约束。允许全部来源会覆盖未来合规来源，指定清单不会自动加入新供应商。订单、重试、模型级冷却与回执按 API 区分。共享账号在途与并发始终按真实池计数。
5. `scripts/ops/token-market-audit.py` 的 `sourcePermit` 核对历史来源与授权快照，`listingPermit` 另验签发时的卖家操作、绑定、范围、API、模型和核验资料。检查使用订单当时的记录，保留下架后对账能力。可选 `--market-domain example.org` 汇总该 Router 已确认且未过期的挂售目标，不能据此推断实时可售状态。

## 卖家

Share Owner 进入「Token 市场 → 挂售」核对来源、API、精确模型和预计到手价。普通 Share 授权表只提供前往挂售的链接，服务端拒绝通过本地创建、批量编辑、手动录入本站保留邮箱、通用补丁或同步角色建立挂售。其他域名的普通用户不受影响。

到手价已扣除服务费。买家按 1 折付费，服务费为 10% 时，卖家到手 0.9 折，英文显示 `9% of list`。各模型到手价相同只显示一次，有差异时合并为 `0.9–1.8 折`（`9–18% of list`）。跨过原价时分别写出两端，如 `9 折至溢价 25%`。

卖家可以勾选部分商品。默认范围只覆盖本次明确确认的组合。选中跟随后，同一安装、账号池、供应商、绑定和 API 后续符合条件的模型才可自动参与。新 API 始终需要另行确认。所有选择共用同一份 Token 或美元等值额度、并发、周期、期限和接单时段。额度单位切换仍需要已有账本的转换或初始化凭据。

`token_market` 仅用于内部授权和计量。Router 事务中重验卖家、商品、API、报价和 Share 版本，再与 Client 的实际授权回执核对。Client 保存所选目标和本次操作的唯一生命周期。单独同步市场角色、旧回执和重复操作均不能恢复已撤销的许可。配置不匹配时停止对应组合，卖家仍可下架。

下架使用 `DELETE /v1/token-market/me/supply/{share}`，携带 `operationId`、`configRevision` 和 `grantRevision`。响应中的 `acceptingNewOrders=false` 表示已停单。授权移除进度见 `syncState`。失败会重试，遇到授权版本变化则暂停清理，需卖家确认移除当前授权。移除后，卖家只能从市场重新挂售，收到匹配本次操作的 Client 确认才解除停单。仅在 Client 本地恢复授权、心跳同步和旧回执都不能解除 Router 停单。

Share 所有者须在本站注册并验证邮箱，收款身份与 Share 所有者记录一致。不满足时不进入供给，挂售页以 `owner_missing` 或 `seller_identity` 说明原因。派单时发现不一致会改用下一个卖家，不影响买家。

检查各 App 的真实绑定和运行计划、供应商与 Share 开关、授权范围、配额、隧道和 65 分钟健康证据。排除 Free Share、开放拼车挂牌、未释放的拼车义务、整机租赁和整租（同账号任一 Share）。Share 市场的每日额度不排除，两边可同时挂售。目录明确拒绝时不派单。新增驱动和新增 API 的透传模型都需要目录证据，自定义来源目录未知时可由 Owner 提供逐模型的人工依据。标准 Responses 保留原有的受限探测逻辑。

### 自定义来源核验申请

自填上游地址的 Share 未通过 Owner 核验前不能接单。卖家在挂售页使用「申请核验」提交 `POST /v1/token-market/me/supply/{share}/review`：正文为 1–20 个当前绑定可提供的模型和可选说明，说明最多 300 字，必须是纯文本；疑似 `sk-…` 或 `Bearer …` 密钥的文本会被拒绝。接口要求有效卖家会话和 Share 所有权。每个 Share 同时最多一条未结申请，重复提交返回原申请；每个卖家最多 5 条未结申请。`DELETE` 同一路径用于撤回。

申请记录保存在 `token_source_requests`，并快照申请时的来源 `identity`。被拒绝后同一身份需等待 24 小时；来源身份变化后可立即重新申请，旧申请关闭为 `stale`。`GET /v1/token-market/me/supply` 在对应行返回 `review`：`open` 含提交时间，`declined` 含原因和 `retryMs`。申请本身不改变核验徽章、路由或供给资格。

Owner 在「自定义来源」顶部看到 `GET /v1/admin/token-market/verifications` 返回的 `requests` 队列（最多 100 条，旧的在前；身份已变化的行在同一读取中关闭为 `stale`）。「核验」仍进入原有设置草稿和保存事务，批准提交时同一事务把该 Share 的未结申请关闭为 `approved`；「不通过」调用 `POST /v1/admin/token-market/verifications/requests/{id}/decline`，填写 1–300 字原因并写入审计。新申请只给 Owner 发一次 `token_source_review_requested` 信号；批准和拒绝分别给卖家发送可按请求 ID 去重的 `token_source_verified`、`token_source_declined`。没有申请的核验不发送卖家通知。卖家说明不进入给 Owner 的邮件正文，页面始终按纯文本显示。

### 卖家看到的请求数

`GET /v1/token-market/me/supply` 的每个模型与 API 组合都有 `requests7d`，统计最近 7 天全市场的成功请求。不同 API 分开计数。挂售弹窗在各 API 内按次数从多到少展示，价格仍是扣除服务费后的到手价。「可挂售」按每个 Share 可售组合的请求总数排序。

需求和速度共用每分钟一次的分页读取。只计成功订单最终选中的那次尝试，按它的开始时间从快照时刻往前分成 7 个连续的 24 小时段。失败和重试不重复计数。没有首字时间也计入需求，需求不受速度统计的样本数限制。没有快照或快照已满两分钟时，接口省略需求字段。

已确认挂售的 `schedules[shareId]` 包含 `dailyListed` 和 `demand`。`dailyListed` 沿用 Share 市场的出租占用判断。`demand` 只汇总这个 Share 当前勾选的模型与 API，包含自动跟随的模型。

- `days` 是截至快照时连续挂售的整天数，最多 7 天。从设置生效时算起，到期前确认的连续修改沿用原起点。下架、过期后重新挂售从新确认时算起。不满一天时为 0，各计数为 0，页面改用所选组合的 `requests7d` 介绍市场需求。
- `requests` 是这几天的全市场总数。`mine` 只计当前卖家的这个 Share。同一来源的其他 Share 价格总是一样，接到的请求一律计入 `same`，站长调过价也不变。别的来源按下单时的 `decision_json.coefficientPpm` 与这个 Share 对应组合当前的买家价比较。较低计入 `lower`，相同计入 `same`，较高或价格不明计入 `other`。四项之和等于 `requests`。
- `topLower` 给出低价请求最多的来源 `supplier`、其中最常见的成交系数 `coefficientPpm` 和该来源按这个价格接到的 `requests`。没有低价请求时为 `null`。接口不列出其他卖家的身份、Share 或个人接单数。

行内优先提示如何恢复接单，其次提示全忙时可调高并发。只有接单中、并发已满或等待时段才显示需求提示。自己接到的请求不足总数的五分之一，且低价来源接到其他请求的至少一半时，显示来源和买家价。尚未按天出租时提供 Share 市场的文字链接。否则，自己不足五分之一且有同价请求时说明轮流接单和会话保留规则。这些统计不参与分单。

### 停止接单与恢复通知

卖家在挂售页查看每个 Share 的接单状态。`GET /v1/token-market/me/supply` 用以下 `reason` 区分平台侧的三种暂停。不会向卖家返回站长填写的备注。

| 原因 | 挂售页说明 |
| --- | --- |
| `finance_review` | 平台正在核对账目。页面中性显示，核对完自动恢复，卖家无需操作。 |
| `usage_rejected` | 上报用量越界，该单未向买家收费。若可核实对应卖家、Share 和订单，`usageRejected` 提供审计时间 `atMs`、模型 `model`、上报输出 `output` 和该单上限 `outputCap`，后两项为十进制字符串。 |
| `suspended` | 站长手动暂停。`blockScope` 为 `share` 时影响这个 Share，为 `seller` 时影响卖家的全部 Share。旧响应没有范围时只提示已暂停。 |

Router 开市期间每分钟复用商品可用性采样。按卖家和 Share 合并已确认挂售的模型，任一模型可接单就不会发停止通知。下表中的“立即”指首次采样发现时入队。

| 等待时间 | 原因 |
| --- | --- |
| 立即 | `usage_rejected`、`suspended`、挂售自行失效 `listing_ended`、授权到期 `grant_expired`、时段结束 `schedule_ended` |
| 连续 5 分钟 | `account_refused`：上游以登录失效或封号连续拒绝两单，或 Client 上报账号认证失败。额度用尽不算 |
| 连续 10 分钟 | `provider_unavailable`、`model_denied`、`reconfirm`、`no_selected_offer`、`model_mismatch`、`catalog_required`、`binding_missing`、`inactive`、`verification_expired`、`verification_revoked`、`source_mismatch`、`identity_conflict`、`seller_identity`、`upgrade_required`、累计额度用尽的 `grant_limit` |
| 连续 30 分钟 | 健康检查未通过 `health` |
| 不通知 | 未挂售、卖家主动下架、离线、平台对账、停市、等待时段、并发已满、冷却、同步、账号额度或周期额度用尽、出租中及免费 Share。离线沿用 Client 通知。 |

首次观察时，仅对最近 24 小时有成功订单或新确认的挂售、已观察到可接单的挂售以及上线后新发生的自动结束事件启用提醒。Router 在 `token_market_audit` 中记录 `listing_state` 变化，计时和通知进度随通知一起提交。通过 `listing_notice_cursor` 接续读取 `listing_ended`，即使 Client 已移除授权也能识别。重启后沿用原进度。

同一次停止发送一条 `token_listing_stopped`。从等待核对或健康检查变成需要卖家处理时最多追加一次。停止期间挂售到期或失效，再追加一次，因为这时只有重新挂售才有用。只有已发过停止通知，且至少一个挂售模型重新可接单并保持 10 分钟，才发一次 `token_listing_resumed`；中途并发已满仍算可接单，不足 10 分钟又停止的算同一次停止，不再重复通知。两种通知均可在通知设置中关闭。`account_refused` 要等试用的一单成功才开始算恢复。通知中心、邮件和 Telegram 直达 `/token-market/?view=selling&share=…`。各渠道发送前重新核对当前 Share、原因、范围和状态序号，失效的消息标记过期。

### 按时段挂售

「挂售」中选择接单时段，确认后与授权一起提交。已挂售的 Share 从「挂售设置」调整。未设置过时段时默认全天。Client Web 可从市场授权行直达绑定站点的对应 Share，该链接不会改变授权。

选择「每天 22:00 至次日 08:00，Asia/Shanghai」后，22:00 整开始允许新请求，08:00 整停止。可以关闭网页，接单时需保持 Client 在线。此前已经开始的生成继续，可能在 08:00 后消耗额度。希望提前腾空时可把结束时间提前。临时修改时段对下一次 Router 签发许可生效，已经交给 Client 的许可仍受签发时的截止限制。

- 「按星期」勾选开始日。周五夜间可以延续到周六早上。最多 14 组时段，允许每天多段、周末全天。相邻时段连续接单，重叠或起止相同会被拒绝。一天全部开放请勾选「全天」。
- 「仅一次」保存一对确定时刻，结束后需重新设置或下架。凌晨可选择今晚或从现在到今天 08:00。周期按保存的 IANA 时区解释，夏令时跳过的分钟没有对应时段，重复的分钟按两次计算。仅一次遇到重复时间需选定具体时刻，跳过的时间不能保存。
- 时段预览显示授权与 Share 期限内的有效窗口。各 API 的上游订阅到期、可用性和限额在匹配与派单时独立检查。
- 等待时段时保留授权和拼车互斥关系。时段只约束该 Share 的市场新单，覆盖所有匹配模型、网页体验和 API Key。自用、普通授权、健康检查不变。时段外不占接单池或繁忙池，其他池仍可接单。没有供给时沿用 503 拒绝，不新建扣款订单。模型发现范围与计价不变，可用率采样保留无供给分钟。

### 挂售接口与确认

所有时段写入和预览要求有效卖家会话和 Share 所有权。市场页根据 `GET /v1/token-market/me/supply` 的 `scheduleVersion=1` 启用设置。响应的 `serverNowMs` 是 Router 时间，`schedules[shareId]` 含版本、计划、有效区间、下次切换、异常、进行中的尝试数量及同一卖家的同池提示。公开目录和买家记录不返回这些数据。

| 相对路径，前缀为 `/v1/token-market/me/supply/{share}` | 用途 |
| --- | --- |
| `POST /schedule/preview` | 提交 `plan` 和拟设置的 `expiresAt`，或使用 `useGrant=true` 读取现有授权期限。同时修改 Share 期限时传 `shareExpiresAtMs`，保存时按同一份 Share 补丁重新计算。没有有效窗口时返回空数组 |
| `PUT` 到该 Share | 提交 `operationId`、`configRevision`、`grantRevision`、`revision`、`policy` 和 `selected`。每项含 `api`、`supplier`、`model`、`quote`，可选 `follow`。首次挂售和扩展范围须有生效商品 |
| 同一 `PUT` 调整已有挂售 | 仅改额度时可用 `preserveScope: true` 保留完整原范围，不可附带新选择。可同时提交 `scheduleEdit`、`initialization` 或 `conversion`，共同等待 Client 回执 |
| `PUT /schedule` | 已挂售时只提交 `operationId`、`configRevision`、`grantRevision` 和 `scheduleEdit`。无需等待 Client 上线 |
| `DELETE` 到该 Share | 持久停单并清理授权。保留本身份的时段偏好，重新挂售时核对 |

`scheduleEdit` 的工作日夜间示例如下。

```json
{
  "expectedScheduleRevision": 0,
  "plan": {
    "mode": "weekly",
    "timeZone": "Asia/Shanghai",
    "rules": [{"days": [1, 2, 3, 4, 5], "startMinute": 1320, "endMinute": 480}]
  }
}
```

星期一为 1，星期日为 7。一次性时段为 `{"mode":"once","timeZone":"Asia/Shanghai","startMs":1800000000000,"endMs":1800036000000}`。省略编辑保留当前计划，显式 `{"mode":"always"}` 才解除限制。版本冲突后核对草稿，同一操作重试须保持编号和内容相同。

联合编辑在确认前暂停新单。Client 拒绝后回到原挂售。仅匹配当前安装、市场、Share、所有者、容量池与本次操作的成功回执可启用。身份变化或计划读取失败时需要重新确认。保存失败后可重新提交、填入先前已确认的时段再保存，或停止挂售。下架优先，旧确认不能恢复派单。自然开关不写授权和账本。

## 买家与接口

请求会经过卖家的设备，卖家技术上能看到内容。不要发送密码、密钥或保密资料。模型详情、创建 Key 和接入说明都显示此提示。买家选择[不发送](../market/account-market-ux.md#密钥保护)时，Router 在等待、预留余额和创建订单之前检查，拒绝的请求不收费、不影响熔断。默认提醒模式下，按实际发往各供应商的正文和卖家分别记一次，调度候选或未派出的尝试不计。收到 Token 市场 Key 提醒后，请在「Token 市场 → API Key」停用并更换。

模型广场、模型抽屉、Key 限价、订单、路由面板、审计和设置变更清单使用同一套价格标签。官方价的 10%、100%、125% 分别显示为「1 折」「原价」「溢价 25%」，英文为 `90% off`、`List price`、`25% above list`。账单写「官方价 1 折」或「官方价溢价 25%」。订单详情显示本单最高价格和实际成交价，审计统计「高于最低价成交」的比例。

匿名目录为 `GET /v1/token-market/models`。目录中每个「供应商 × 模型」是一行，各有折扣、供给和可用率。「模型广场」每个模型一张卡，按当前能用的最低价领头，卡上只展开这一家的折扣和 24 小时可用率，底部一行写明另有几家和最低折扣。点开后在右侧抽屉里切换供应商，查看价格、接入方式或直接体验，地址栏的 `offer=供应商/模型` 可分享。可按供应商、API 和关键词筛选，暂不可用的模型排在后面。在「API Key」页创建和管理付费 Key。普通 Share Key、个人网关和外部 Gateway 没有扣款权限。「体验」按相同规则从钱包收费，只使用抽屉里选中的供应商，不占用任何 Key 的额度。第三方卖家的设备会处理正文，可能自行留存，请勿发送凭据或隐私。

模型卡片按当前供应商折后价展示每 100 万 Token 的常规与长上下文输入、输出单价。「每 1 亿 Token」用于比较供应商，点开模型详情可查看估价来源及分项用量、费用。实际结算仍使用每次请求的用量和下单时生效的计费规则。

- **近 7 天真实用量**按同一模型汇总各供应商的订单。请求在窗口内发起，截至采样时已成功结算并有实际用量，且定价键与当前模型相同。包含达到输出上限的正常截断，排除取消、用量超界、退款、争议冻结和仍在申诉的订单。样本须同时满足至少 100 单、1,000 万 Token 和 3 位不同买家。
- 每笔订单按含缓存的总输入和当前阈值划分常规、长上下文两档。按 Token 数汇总普通输入、缓存读、各档缓存写和输出，以最大余数法折算为合计恰好 1 亿 Token。输入缓存命中率以总输入为分母，输出和长上下文占比以全部 Token 为分母。各供应商用自己的当前标准服务价目和折扣重算，写入时长未知时取所在档可用写价中的最高价。金额合计后一次舍入到美分，历史实付、佣金和钱包余额都不影响估价。
- **默认估算**用于样本不足、过期或历史用量无法按现价完整重算时。取常规档普通输入 170 万、缓存读取 9,800 万、缓存写入 0、输出 30 万。以每百万折后输入 $0.20、缓存读取 $0.01、输出 $1.00 为例，合计 `$0.34 + $0.98 + $0.30 = $1.62`。缺少有用量的计费项单价时不把它算作免费，默认估算也无法计价时显示「—」。
- Router 启动后立即采样，此后每 30 分钟刷新。按模型分批读取订单，模型广场只读内存快照。快照满 1 小时或定价键、长上下文分档规则变化后失效。公开目录的 `estimateMix` 仅含采样时间 `asOfMs` 和折算后的 `base`、`long` 两档用量，无合格样本时为 `null`。

**速度**按「模型 × 供应商 × API」统计，来自 7 天内最近 200 次成功的流式请求：

- `speed.firstMsP50`、`firstMsP90` 是从派单到第一段回答（正文或工具参数，不含推理内容）的时间，不含排队。`tokensPerSecP50` 是第一段回答之后的输出速度，不足 50 Token 或短于 500 毫秒的输出不参与。少于 5 个样本时为空，不拿别的来源代替。
- 后台每分钟按索引分页重算，目录只读内存快照。两分钟没有新快照就不显示。目录里只有汇总值，没有买卖双方信息。
- 模型广场可按「价格低」「首字快」排序，买不了的模型始终排在后面。同价时，卡片展示首字更快的供应商。排序不影响请求实际走哪个账号。
- 买家账单的「耗时」从请求到达算起，写明排队、首字和总用时。非流式请求只写总用时。
- 卖家在挂售列表展开后看到自己的首字中位数。同一供应商至少还有 3 个其他卖家时，才显示同来源的中位数。

### API Key

所有 Key 共用 `https://token.<Router 域名>`，路径带不带 `/v1` 都可以。每个账号最多 20 个。在「Token 市场 → API Key」点击「查看」可再次查看、隐藏和复制完整 Key，无需重复登录。复制按钮始终复制完整值。同一弹窗按 Claude Code、Codex、Gemini CLI、curl 给出接入命令，只列所选模型支持的工具，默认选当前有供给的一个。屏幕上隐去 Key，复制的命令带完整 Key。Codex 的 Key 只写入环境变量，不写进 `config.toml`。模型广场「接入」页的命令相同，Key 处为占位符。完整 Key 可以从钱包扣款，请妥善保管。

迁移 0180 保留已有 Key 的 ID、认证摘要、额度、状态和历史订单。旧版只保存摘要，升级后首次使用原 Key 通过市场认证时，Router 会补存加密副本。可用下方的 `GET /v1/models` 完成，无需发出付费请求。未补存且已丢失原文的 Key 可在「管理」中换新，并更新调用方配置。

Key 列表只提供末六位。仅所属买家的有效 Router 登录会话可以调用 `GET /v1/token-market/me/keys/{id}/reveal`。成功响应为 `{id,key}`，尚无加密副本时 `key` 为 `null`。响应禁止缓存，成功查看会记录操作和 Key ID。用量、订单、审计与常规日志都不存明文。撤销或换新时删除旧副本。

新建和换新在同一事务中保存认证摘要与加密副本。独立主密钥默认位于 Router 数据目录的 `token-market-master-key`（权限 0600），可用 `TOKENSWITCH_ROUTER_TOKEN_MARKET_MASTER_KEY` 或带版本的 `TOKENSWITCH_ROUTER_TOKEN_MARKET_MASTER_KEYS` 配置。备份时分别保护数据库和主密钥。已有密文时禁止丢弃对应密钥版本，缺少主密钥文件且未配置替代密钥时 Router 会拒绝启动。

| 规则 | 行为 |
| --- | --- |
| 可用范围 | 全部（含以后新增），或指定供应商和模型。勾选整个供应商包含它以后新增的模型，也可以只选其中几个。存为 `scope`，如 `{"codex_oauth":null,"openrouter":["gpt-6.1-sol"]}`。派单和故障切换都不会超出此范围。`/v1/models` 只列出可用的。越权返回 403 `token_market_model_not_allowed` |
| 最高价格（Price cap） | 留空不限价。高于这个价格的供应商不会被使用，等于限价时仍可用。`rules.maxCoefficientPpm` 为 1 到 100000000 的整数，100000 表示 1 折。创建时省略或设为 `null` 表示不限。编辑时省略保留旧值，显式 `null` 清除。列表、模型发现与派单使用相同的报价规则。所选范围的最低报价超限，或仅剩更贵的来源可用时返回 403 `token_market_price_limit` |
| 额度 | 按实付计算，周期为每天、每月（UTC）或累计。额度是花费上限，不从钱包预留。退款返还额度。界面默认每月 $10 |
| 有效期与暂停 | 返回 403 `token_market_key_expired` 或 `token_market_key_paused`。仍可查询和停止已发出的请求 |
| 换新 | 旧明文立即失效，配置、已用额度和订单不变。修改登录密码后 Key 显示为已失效，换新后恢复 |
| 撤销 | 立即失效，不能恢复，订单保留 |

设置额度后，Key 列表显示用量条。日额度和月额度按 Router 返回的 UTC 账期写明多久后重置，悬停可看本地时刻。累计额度不会重置。有到期日的 Key 在名称下方显示有效期。不限额度时只显示本月用量。创建和管理弹窗把最高价格与有效期收在「更多限制」里，折叠时显示当前值。

### 价格变化与限价提醒

- 403 `token_market_price_limit` 根据 `Accept-Language` 返回中文或英文，写明模型、Key 上限、当前最低折扣和处理网址。`details` 保留 `maxCoefficientPpm`，另带 `lowestCoefficientPpm`、`keysUrl`。上限内的供应商只是忙或冷却时，仍提示稍后重试。
- Key 列表按各自的供应商和模型范围共用供给快照。全部超限，或最近 7 天成功用过的模型全都超限，显示「价格超过上限」和最低价，点「提高上限」直接聚焦原有最高价格，不自动改值。其余部分超限仍显示「可用」。最多列出最近 7 天成功用过的两个受影响模型及剩余数量。失效、过期、暂停、额度用尽优先。站长确认保存时能看到受影响的 Key 数和通知提示。
- 每分钟随余额与额度扫描处理新结算和真实拒绝。`token_price_blocked` 要求这把 Key 最近 7 天成功调用的模型全都超限，且其中有模型刚因这项限价被拒绝。尚未使用的 Key 只在卡片提示。拒绝候选保存在进程内，重启后由下一次拒绝重新触发。
- `token_price_up` 以买家同一模型连续按新折扣结算前 7 天的实付金额加权众数为基准，同额取较高价格。价格涨幅严格超过 20%，且新价连续结算至少 3 笔或实付合计达到 $0.10 时提醒。切换供应商后实际多付也计入。只比较订单条款 `coefficientPpm`，官方价变动不计。买家用量页「按模型汇总」标出近 7 天最近一次折扣变化及起始日期，降价只展示。
- 每个买家同轮的模型与 Key 合并，24 小时最多一条。同一模型 7 天内只有涨到更高价格才再提醒，以通知表中的记录为准。各渠道发送前复核价格、Key 和限价，条件已解除的通知撤回。站内、邮件、Telegram 及偏好设置与 Key 额度通知一致。普通 Key 链接直达最高价格，订阅的「按量继续」链接直达对应订阅。

### 额度与请求

每次派单先选定实际可用的供应商，再在同一事务中检查「本周期已结算 + 其他在途预留 + 本次预留 ≤ 额度」。Key 预留取 $0.10 与该供应商未缓存输入估价中较高者。换池时替换本单的旧预留，其他订单的预留跨周期仍计入。已结算金额加本次预留超限返回 402 `token_market_key_limit`，`details.resetsAtMs` 为重置时间。初次准入的余额 402 `token_market_balance_low` 与 Key 额度 402 会在错误正文和 `details.topupUrl` / `details.manageUrl` 中给出恢复入口；状态、错误码和原有 details 不变。仅因其他在途预留不足返回 429。初次准入被拒不建单。换池被拒时保留前一次尝试记录，免单并释放冻结。最终输出量无法预知，按实结算时最后几个请求仍可能超出 Key 额度。已用额度来自可重建的 `token_market_daily`（`audience='key'`），只用于准入，不参与结算。

每把 Key 只能查询和停止自己的订单，幂等键、上游缓存与会话亲和都按 Key 区分。登录后的网页可以看到账号下全部订单，并按 Key 筛选。创建、修改、换新和撤销需要当前设备的签名。请求体上传结束后和每次换池前再次核对凭证。暂停、过期、换新、撤销和买家风控暂停均会阻止新的派单，已执行的请求照常结算。换池必须同时满足初次授权和当前权限。网页体验的幂等校验包含所选供应商。

```bash
# 把 MARKET_BASE 设为「API Key」页显示的地址，并在末尾加上 /v1。
# TOKEN_MARKET_KEY 由调用方从密钥管理器注入。
curl -fsS "$MARKET_BASE/models" -H "Authorization: Bearer $TOKEN_MARKET_KEY"
request_id="$(uuidgen)"
curl -iN "$MARKET_BASE/responses" \
  -H "Authorization: Bearer $TOKEN_MARKET_KEY" \
  -H "Idempotency-Key: $request_id" \
  -H 'Content-Type: application/json' \
  -d '{"model":"gpt-6.3-astra","input":"Hello","stream":true}'
```

示例为 Responses。其余入口见下表。支持标准档文本、内联图片和调用方执行的本地工具。请求上限与普通代理相同，默认 10 MiB，非流式响应上限 16 MiB，单个 SSE 事件上限 8 MiB。请求必须使用一种凭据，支持 Bearer、`x-api-key` 或 `x-goog-api-key`。URL 中不可携带 Key。

| 买家 API | POST 路径 | Client 绑定 |
| --- | --- | --- |
| `responses` | `/v1/responses` | Codex |
| `chat` | `/v1/chat/completions` | Codex |
| `messages` | `/v1/messages` | Claude |
| `gemini` | `/v1beta/models/{model}:generateContent` 或 `:streamGenerateContent?alt=sse` | Gemini |

`GET /v1/models` 的 `apis` 表示当前 Key 可访问的入口。Router 不转换协议。Client 继续使用既有驱动与适配器。压缩、计数、图片与视频生成、托管工具和其他动作不会因此开放。地址中的 `?beta=true` 等参数不影响结果，携带 Key 时拒绝。四种 API 遵循同一套规则，实现在 `src/token_market/request.rs` 及 `request/` 下按 API 拆分的模块：

- **可选字段**：客户端会不断增加可选字段。已知字段保留，未知的顶层字段去掉后照常执行，响应头 `X-TokenSwitch-Removed-Fields` 列出名称。`metadata`、`user`、`client_metadata`、条目 ID 等可识别买家的内容直接去掉。`service_tier`、`speed` 等加速选项也会去掉，一律按标准档执行。
- **明确拒绝**：去掉后会改变答案的内容返回 400 `token_market_unsupported`，并指出具体字段。包括 `previous_response_id`、`conversation`、后台任务、`mcp_servers`、`container`、`cachedContent`、一次生成多个答案，以及图片或音频输出。调用者须发送完整历史。
- **图片和文件输入**：用户消息和工具结果都可内联发送 base64 图片或 PDF。拒绝链接、文件 ID、其他文件、音频和视频，避免卖家账号访问买家指定的地址。图片支持 PNG、JPEG、GIF 和 WebP，每次最多 100 张，每张预估 1,600 Token。模型是否识图由上游决定。
- **PDF 格式**：Messages 用 `document`，Gemini 用 `inlineData`，媒体类型均为 `application/pdf`。Responses 的 `input_file` 和 Chat 的 `file` 在 `file_data` 中传 PDF data URL。Messages 的 `text` 文档转成文字，`content` 文档展开为文字和图片，按普通内容检查。
- **PDF 派单**：首次派单和换来源都优先从当前能接单且能读 PDF 的来源中选择。Messages 支持 Claude 订阅和 API Key，Responses 和 Chat 仅支持 OpenAI API Key，Gemini 支持 Gemini API。没有合适来源时照常派单。其他来源（包括 ChatGPT 订阅和自定义来源）只收到原位置的未读说明。加密、缺少 `%PDF-` 开头或超过 100 页的文件在所有来源都换成说明，提示模型先提取文字或告知买家。响应头 `X-TokenSwitch-Removed-Files` 给出本次替换数。会话仍按原请求识别，不记录文件名和内容。
- **PDF 用量**：建单前统计普通对象和压缩对象流中的页数，每个请求最多解压 32 MiB。每页预估 4,000 Token，上限 6,000 Token。页数未知时按文件每 50 KiB 向上取整，预估 1 至 100 页，上限按 100 页算。实际转发 PDF 时，订单详情仍显示输入预估，订单不进入 `usage_observations`。全部换成说明时照常比较用量。Share 请求带内联 PDF 时同样不进入 `usage_observations`。结算仍以上游用量为准。
- **工具**：支持由调用方执行的 `function`、`custom`、`local_shell`、`namespace` 和 `execution=client` 的 `tool_search`，Codex、Claude Code 和 Gemini CLI 可直接使用。联网搜索、图片生成、文件检索、代码解释器、远程 MCP 等托管工具会从请求中移除，响应头 `X-TokenSwitch-Removed-Tools` 列出名称。Chat 的 `web_search_options` 仍列在 `X-TokenSwitch-Removed-Fields`。延迟加载的工具改为直接加载。Client 再次核对，含托管工具的订单不执行。
- Token 市场暂不支持**联网搜索**。启用搜索（`web_search*`、Chat 的 `web_search_options`、Gemini 的 `google_search` 等）但没有本地工具，或 `tool_choice` 明确指定托管搜索时，Router 拒绝请求。仍有本地工具且未指定搜索，或显式禁用工具（`tool_choice=none`）时，移除托管工具后照常执行。历史搜索结果不触发拒绝。Codex 接入示例在 `config.toml` 顶层设置 `web_search = "disabled"`。
- **推理内容**：Responses 的加密推理、Messages 的 `thinking` 签名和 Gemini 的 `thoughtSignature` 只能由生成它的上游账号解开。更换供给时，Router 移除或替换先前账号写入的部分，其余历史不变。Messages 使用固定思考预算时，保留当前工具循环中的内容。Chat 的 `reasoning_content` 是明文，原样保留。
- **亲和**：会话标识用于让同一会话留在原 Share，取自请求头 `session_id`、`x-session-id`、`x-claude-code-session-id`，或正文的 `prompt_cache_key` 与 Claude Code 写在 `metadata.user_id` 中的会话部分。原值不会发给卖家。Router 按买家、Key、模型和实际供给生成上游会话与缓存范围。没有会话标识时，不同 Key 的缓存仍相互隔离。
- **隐私**：买家的 IP 只在 Router 内用于黑名单检查与限流，卖家可见国家或地区。市场请求不计入 Share 级客户端封禁。

| 操作 | 结果 |
| --- | --- |
| 以相同幂等键、正文和会话重试 | 返回 202 和原订单状态，不重放答案。内容变化返回 409。新调用更换幂等键 |
| 查询 | 已建单的响应，包括上游拒绝，携带 `X-TokenSwitch-Order-Id`。向专用域名请求 `GET /v1/orders/{id}`，只能查同一 Key 的订单。准入前拒绝不建单 |
| 主动停止 | `POST /v1/orders/{id}/cancel`。返回 `accepted`、`stopState`、计费版本、上限、收费依据、订单状态与实扣。已完成或进入终帧核验的订单不能转成停止单 |
| 首包前查询和停止 | 建单前自行指定唯一的 `Idempotency-Key`。同一 Key 在请求头带原值调用 `POST /v1/intents/lookup` 或 `POST /v1/intents/cancel`。网页登录使用 `/v1/token-market/me/intents/` 下的对应接口。查不到时返回 `unknown`，停止先到则返回 `stopped` 并阻止随后建单。未建单标记保留 7 天，每用户每分钟至多新增 120 个、总计至多 4096 个。新购买使用新标识 |
| 密钥错误 | 401 的 `api_key_missing` 或 `api_key_ambiguous` 表示缺少凭据或同时发送多个凭据。`api_key_wrong_type` 表示误用账户或 Share 密钥。请在 `/token-market/` 获取以 `tm_live_` 开头的密钥。删除后仍能匹配的密钥返回 `api_key_revoked`，换新覆盖旧哈希后旧密钥返回 `api_key_invalid` |
| 查验限流 | 429 `api_key_attempts_limited` 表示同一地址尝试过多不同的无效密钥。按 `Retry-After: 3` 重试。重复同一错误密钥在 60 秒缓存期内仍返回 401，近期成功的密钥照常查验 |
| 联网搜索 | 400 `token_market_search_unavailable`。API 和网页体验都在建单前拒绝，不冻结、不收费、不换账号重试，也不计入缺货统计。请关闭联网搜索，或改用支持搜索的 Share。 |
| 准入失败 | 400 `model_not_found` 表示该入口不销售所请求的模型，调用 `GET /v1/models` 核对。其他 400 检查请求字段。403 Key 已暂停、过期、无权使用该模型或报价超过最高价格，402 余额不足或 Key 额度用尽，429 并发、请求速率或 Key 在途预留受限 |
| 503 `model_temporarily_unavailable` | `details.reason=busy` 表示符合条件的卖家都在忙，`retryAfterSeconds` 和 `Retry-After` 均为 5。`no_supply` 表示没有可用卖家，有明确冷却时间时仍返回重试秒数 |
| 买家、卖家、Owner | 控制域名下的 `/v1/token-market/me/orders`、`/v1/token-market/me/earnings`、`/v1/admin/token-market/orders` 通过同一订单 ID 对账。按 UTC 汇总 |

推理入口产生的错误保留顶层 `message` 和原有的 `code`、`details`、`errorId` 字段，另按请求协议提供 `error.message`。OpenAI 和 Messages 使用 `error.type`，Messages 还带顶层 `type: "error"`。Gemini 使用数字 `error.code` 和 `error.status`。密钥错误头和稳定代码见[协议第 9.3 节](protocol.md#93-错误host-隔离与-cors)。

## 调度与失败

### 选择供给

- 每笔订单最多三个不同账号池，共用一个截止时间和一次钱包冻结。Router 在同一写事务中重读商品、买家、Key、授权、销售身份与配额，批量读取候选的黑名单、冷却、探测和在途计数，再确定实际供应商、预留 Key 额度并占槽。网络请求和短暂等待都在事务外进行。公开目录的三秒缓存不能授权派单。
- 先取原允许范围与最新范围的交集，使用建单时和当前 Key 上限中更低的值。短等前已有的限制同样保留。当前供应商换池沿用其冻结折扣，切换供应商按新供应商当前折扣重算本单预留。官方价目与平台服务费保持原快照。选路、限价和结算使用相同的本单报价。限价约束每种 Token 的单价，实际花费还取决于输入、输出和缓存读写量。
- 已有会话先选原 Share，其次是同一账号的其他 Share，不受价格影响。新会话选择可用的最低价，同价时避开将占用最后一个位置的账号池，依次比较同模型在途数、可选质量标记、池轮次与池内 Share 轮次。一个账号池的多张 Share 共用池轮次。临近满载和质量标记本身不会触发升价。所有低价池都不可用时才考虑更高价，且始终受 Key 上限约束。
- Router 分开核对市场授权上限、Share 总并发和跨模型账号并发。Client 通过[隧道内部响应头](protocol.md)提供账号占用与上限。只聚合同安装、同池、仍匹配当前候选配置版本的观测。上限有效 60 秒，占用压力有效 3 秒。全量占用包括市场请求，用它和市场在途数的较大值估计压力，避免重复计数。缺少上限时保留原有 Share 上限作为保守的池上限，数据冲突时取较低上限并停用该池的压力分档。过期样本自动清理。Client 在真实出站前继续检查并发和权限。
- 上游额度查询须成功且在最近 15 分钟内。仅当实际利用率达到 100%、范围能确定为账号或当前模型族且重置时间在未来时，暂避相应供给。模型族按完整名称或带 `-`、`:` 分隔的后缀匹配。5 小时窗口可暂停接单，挂售默认期限仍取周或月窗口。权益提示、旧观测和不明范围不能证明耗尽。挂售页按模型说明受限原因、最早复查和账号重置时间。

### 每个买家的账号范围

同一买家在每家供应商固定使用 3 个上游账号，24 小时内最多碰 5 个。按买家用户而非 Key 计，按 `capacity_pool_id` 而非 Share 计，因此换 Key 或同一账号挂多个 Share 都不扩大范围。3 个账号按买家与账号的摘要顺序选定，市场增减账号不影响其他买家的分组。已在使用的账号优先留在组内，新上架的账号不会让活跃买家多碰一个。

选择顺序为：会话的原 Share、价格、组内账号，再是组外。组内并发已满时短等一次，仍满才按固定次序借用组外账号。账号冷却或下线时直接借用。达到每日上限后不再派往新账号，按无可用供给返回，候选状态记为 `reach`。每次派单在同一事务中写入 `token_market_sessions`，键为 `reach/{买家}/{账号}`，自最后一次使用起保留 24 小时，因此无需新增表。

高度可疑的买家（见「运行参数与观测」）失去账号后不再补充：只要 24 小时内用过该供应商的任一账号，就只能继续用这些账号。其他买家照常补充。

### 等待与会话

升价、离开原 Share 或借用组外账号前可短等一次，每位买家最多 4 个，全站最多 32 个。已明确被拒后换池仍只短等，保留原冻结并回滚未完成的替换。

首次派单没选到卖家，且至少一名候选仅因并发已满被跳过时，同模型按先来先服务排队。每位买家最多 8 个，Router 最多 128 个，队满直接返回繁忙。至少给回答留 30 秒。高度可疑的买家不排队，冷却、探测、限价和权限限制均不能触发排队。

排队前回滚事务，不留订单、冻结或锁，断连即退出。名额释放时唤醒队首，约每 2 秒复查 Client 侧容量。每次都重新检查权限、幂等、价格、余额和容量，准入完成后才发送响应头。

会话落在哪个 Share 从首次派单起就记下，与 Key 无关，不必等交付确认，卖家修改挂售设置也不会使其失效。每次请求顺延一小时。原 Share 并发已满时先短等一次，仍满则临时借用别的 Share，下一次回到原处。原 Share 冷却、离线、拒绝销售或超出 Key 限价时才搬走，搬走后不再因旧 Share 恢复或出现更低价而返回。同一会话换用原 Share 不提供的模型时，只为该模型另选 Share。首选记录与已确认会话共用 `token_market_sessions`，键以 `home/` 开头。

判断加密推理归属使用另一份已确认会话，按买家、Key、模型和会话标识隔离，有效期一小时。派单只记录本次尝试的目标。新合同在完整交付并通过用量核验后确认绑定，等待时释放执行并发，保留本单钱包冻结和 Key 预留。拒绝、未交付和当场回执冲突不能确认。用尝试序号防止迟到结果覆盖新目标，只保留输入条目数和前缀摘要。换账号、编辑历史或并发分支无法判明来源时，移除无法确认归属的加密推理项。禁止依赖上游保存会话的续写请求。

### 故障与恢复

Router 发送前复核登录或 Key、买卖双方、商品、授权、余额预留与限价。Client 在实际上游发送前复核绑定、运行配置、模型、服务档和用户授权。只有确认未发出、收到可归属的本地执行前拒绝，或上游以 429 状态码加已知限流、容量或额度代码拒绝时才允许换池。Client 只在尚无输出时透传 429。换池仍受每单最多 3 个账号池、买家账号组与每日上限、Key 限价和余额约束。裸 401、402、无已知代码的 429 和其他上游正文不能证明没有执行。HTTP 错误、非流式 JSON 终态和流式失败共用错误分类与重置时间解析。已开始交付、执行结果未知、仅有 403 / 404 / 409 / 429 状态码、一般 5xx 和普通断线均不重放。错误正文不能声明本地准入结果。内存不足等可能出现在执行中途的错误也不重放。可确定恢复下限时，无供给响应通过 `Retry-After` 提示重试。已建单后收到的服务端错误附带 `x-should-retry: false`，提示支持此响应头的 SDK 先查询原订单。调用方仍应使用幂等键。

| 证据 | 暂避范围 | 恢复方式 |
| --- | --- | --- |
| 市场授权并发满、额度耗尽或额度账本暂不可用 | 该 Share 的市场授权版本 | 短暂退避，明确耗尽时参考重置窗口，授权变化后重查 |
| Share 并发满 | 当前 Share | 在途释放后重查，真实拒绝后短暂退避 |
| 账号并发满 | 该账号池 | 短休 15 到 60 秒，不增加故障次数 |
| Client 资源不足或发送前不可达 | 同一安装 | 合并临近故障，短休后重查 |
| 本地供应商过滤模型 | 当前 Share、模型与配置版本 | 重新同步或短休后复查 |
| 无明确账号证据的 429 | 池内当前模型 | 无错误码时只短休或等待明确重置时间，不累计故障，不重放。明确模型限流时按模型降级，并换池重试 |
| 上游明确无模型权限 | 池内该模型 | 更新的正面目录证据或 Owner 审计授权后探测 |
| 模型故障、上游账号失效 | 分别作用于池内模型、整个账号池 | 按代次降级并单次探测 |
| 上游明确封号，包括以 400 返回的 Anthropic 停用语句 | 整个账号池 | 与账号失效相同 |
| 买家参数、内容拒绝、主动停止 | 不惩罚供给 | 按订单终态处理 |

同代失败只计一次。冷却为 1、10、30、60、180、360 分钟；上游以登录失效或封号拒绝账号（`account_refused`）时最长 30 分钟，因为卖家重新登录后 Router 收不到信号。两者都遵守可信的更晚恢复时间。支持秒数与 HTTP 日期的 `Retry-After`、`resets_at`、`resets_in_seconds`、`details.resetsAt`，单次错误提供的窗口上限为 24 小时。每轮冷却后只放一个真实恢复请求，成功清零，中性结果释放探测名额。重新挂售、重启和迟到成功不重置降级。执行结果未知连续三次或在探测中出现时计一次模型故障。

### 运行参数与观测

| Router 进程环境变量 | 默认值 | 行为 |
| --- | --- | --- |
| `TOKENSWITCH_TOKEN_MARKET_SCHEDULER` | `balanced` | `shadow` 沿用原同价轮转，`balanced` 加入跨模型压力，`quality` 再按同类历史轻调。三种策略只实际派单一次 |
| `TOKENSWITCH_TOKEN_MARKET_BALANCE_MODELS` | 未设置 | 逗号分隔的完整模型 ID，仅这些模型启用所选均衡策略，其余使用 `shadow` |
| `TOKENSWITCH_TOKEN_MARKET_BUYER_ACCOUNTS` | 3 | 每个买家在每家供应商固定使用的账号数，0 关闭分组与上限 |
| `TOKENSWITCH_TOKEN_MARKET_BUYER_ACCOUNTS_DAILY` | 5 | 每个买家在每家供应商 24 小时内最多碰的账号数，不低于上一项 |
| `TOKENSWITCH_TOKEN_MARKET_WAIT_MS` | 200 | 单次短等毫秒数，限制为 0 到 500，0 关闭 |
| `TOKENSWITCH_TOKEN_MARKET_QUEUE_MS` | 20000 | 首次派单全忙时最多排队的毫秒数，限制为 0 到 60000，0 关闭 |

质量调节在相同价格、亲和、压力和同模型在途数下才可改变顺序。检查同池同模型最近 32 次尝试中 15 分钟内的可比较样本，区分普通流、推理流和非流式。至少 12 条，模型故障达到四分之一，或至少 12 个有效输出样本中超过一半的首段输出慢于 15 秒时降低优先级。长时间未被选中的池重新参与轮转。未达样本量时保持中性。调度策略回退不关闭价格、授权和重放保护。

公开目录的 `readyMinutes` 表示至少一池可接单的采样分钟。`busyMinutes` 表示有供给但全部繁忙。`availableMinutes` 和旧字段 `hours` 保留含全忙的供给在线口径。模型卡片的「24 小时可用率」为 `readyMinutes / sampleMinutes`，无采样时显示「—」。按 `windows` 分小时展示可接单、全忙、无供给和未采样。详情另列 1,440 分钟中的采样覆盖量。

「管理 → 链路」只供 Owner 只读查看路由，不改变任何调度。接口如下，均为 `GET /v1/admin/token-market/` 下的路径。

| 路径 | 内容 |
| --- | --- |
| `routes/overview?range=quarter\|day\|week` | 请求、成功率、换池救回和未接单的合计，按模型、供应商、Share 汇总的尝试，各模型的 Share 按新会话选择顺序排列的当前状态，以及没有 Share 挂售的模型 |
| `routes?model&supplier&share&account&buyer&session&problem&before` | 每笔请求依次经过的 Share，每页 50 条，最早到 7 天前。`problem=true` 只留非买家原因的失败与中断、换过 Share、超过 30 秒没有响应的订单，以及未接单的请求 |
| `routes/:id` | 一笔请求每次选路时全部候选的价格、并发、冷却和排除原因。`id` 为订单号，未接单时为列表中的 `r{seq}` |
| `routes/affinity?range=quarter\|day\|week` | 会话换 Share 的次数与原因，每个买家用过的账号，每个账号服务过的买家，以及最近 30 天的账号事件 |

订单与尝试来自主库。候选明细和未接单的请求写在观测库 `tokenswitch-router-metrics.db` 的 `token_route_decisions` 表，保留 7 天。同一买家、Key、模型、API 与原因的未接单请求在一分钟内合为一行并计数。写入先进内存队列，每 500 毫秒落盘一次，最多积压 4,096 条，超出时丢弃最早的，因此异常重启或磁盘长时间阻塞会缺少少量明细，不影响下单与结算。未知模型名由调用方任意填写，不予记录。成功率不计买家自己取消、断开或请求有误的订单。

会话标识不落库。每条决策只存 `sha256(scope_secret, 买家, 原始标识)` 的前 24 位，不含 Key 与模型，因此同一会话换 Key 或换模型仍算同一个。没有会话标识的请求单独计入，不参与会话统计。「换 Share 的原因」取自换走那一刻原 Share 在候选中的状态：原 Share 仍为 `ready` 时，记为 `cheaper`（新的更便宜）、`model`、`key` 或 `unpinned`，这四种可以避免。`returned` 表示借用后回到原 Share。其余为 `busy`、`cooldown`、`price`、`failover`（同一请求内被拒后换）、`unsupported`、`unavailable`。

账号以 `capacity_pool_id` 区分，多个 Share 可以共用一个账号。账号事件写在同一观测库的 `token_account_events`，保留 180 天，清空观测数据时不删除。分三类：`banned` 账号被封，`login_lost` 登录失效，`denied` 没有说明原因的 403。来源有三种：订单被上游拒绝时按状态码、固定错误码和 Anthropic 的停用语句识别；每分钟读取一次 Client 上报的 provider health；Owner 手动标记。额度用完、限流、内容拒绝和模型不可用不算。同一账号同类信号间隔不满 24 小时合为一次事件，之后同一 Share 又成功过即视为恢复。`POST /v1/admin/token-market/actions` 的 `mark_account`（`subject` 为账号，`kind` 为类别）与 `dismiss_account_event`（`subject` 为事件号）写入审计。

嫌疑排名比较最近 30 天的事件与账号使用。观测库的 `token_account_use` 按日、买家、账号计次，保留 180 天。账号首次出事前 7 天内用过它的买家都算在场。对每个买家，以同一批供应商的全部账号为总体，用超几何分布计算「随机抽取同样多的账号时，至少碰上这么多出事账号」的概率。至少两个账号出事且概率低于 0.5% 为高度可疑，低于 5% 为可疑，其余为证据不足。`denied` 与误报不计。单个账号出事不会使任何人可疑，用过全部账号的买家也无法区分。结果每分钟重算，标记误报后立即重算。除高度可疑者不再补充新账号外，不停用、不限速、不扣款，是否处理由 Owner 决定。

Owner 在链路页展开「全站调度」时读取 `GET /v1/admin/token-market/scheduling`。统计最近 24 小时带有决策记录的尝试，按已结束订单计算首试和最终成功率，按实际换池的已结束订单计算挽回率。首次输出 P95 仅包括成功且有可见文本或工具输入时刻的尝试。故障按发生时的供应商归类。均衡和质量差异比较同一候选集，不能证明另一条路线的实际成功率。单笔订单显示候选排除数、报价、负载、等待时间、影响范围和可安全换池标记。`waitedMs` 含排队时间，卖家首响从派单尝试开始计算。未建单的 `unavailable` 包含全忙子集 `busy`（`market_busy`），超限价记为 `capped`。派单后的容量拒绝另计为 `capacityRefusals`。调试日志可查看初次准入的等锁时间、事务耗时和候选数。

新挂售并发默认 3，受 Share 自身上限约束。已有设置不变。`me/supply` 的 `busyToday` 按 UTC 当天汇总该 Share 挂售模型在全市场的全忙拒绝，同一模型只算一次。并发为 1 或 2 且有拒绝时，挂售行提示卖家可调高并发。

## 金额与终态

每美元 8,640,000 钱包单位。准入要求至少 864,000 可用单位，每笔暂占同样金额。按请求开始时冻结的价目、长上下文规则、百万分比系数和服务费结算。缓存读写从总输入拆出，避免重复收费。金额按整数计算，小于一个单位的尾差按买家累计，服务费按卖家和费率累计。短收不留欠款。

以基础输入、缓存读、输出每百万 Token 分别为 $8、$0.40、$40 的价目为例，总输入 10,000，缓存读 8,000，输出 1,000，按 1 折计价，数学应收 $0.00592。初始尾差为零时实扣 51,148 单位，同样用量下一笔 51,149 单位。若买家可付 $0.12、应收 $0.18、服务费 10%，则扣 $0.12，短收 $0.06，平台 $0.012，卖家 $0.108。其他订单的冻结保持不变。

| 场景 | 处理 |
| --- | --- |
| 正常交付 | 按截止前可归属的计量事实结算。收到成功终帧后最多继续检查 5 秒，尾部出现矛盾或破损帧时免费。缺用量最多等 300 秒 |
| 达到输出长度上限 | 视为正常交付，`reason=truncated`，按实际用量收费。因内容过滤中断免费 |
| 买家明确停止已执行的请求 | 按输入和停止前已转发的输出收费，最高 $0.10。上游已在流开头给出输入用量时按实测，否则按建单时的输入预估。还没有有效输出、或已知用量自相矛盾时免费。运行中的输出每秒记录一次，停止时取最近一次记录。停止费不推进普通用量尾差，政策减免和钱包短收分开记录 |
| 买家断开连接 | 对已发送完整内容的连接，Router 最多再读 60 秒核实结尾和用量。仍有新内容未交付或未取得有效终帧时免费。24 小时内达到 10 次有输出的免费断线后，仅限制后续准入，并发上限 1，每分钟最多 6 单。查询、停止和申诉不受此限 |
| 用量超出合理范围 | 高于由正文大小和输出上限得出的边界时不收费，`reason=usage_out_of_range`，自动暂停该 Share 并通知 Owner 人工复核 |
| 服务故障、未确认执行、终态冲突 | 免费。仅有 HTTP 499、断开连接或 SSE 取消事件不足以判定买家主动停止 |
| 崩溃恢复 | 每 500 毫秒扫描已交付核验、过期释放、到账与复核任务，按事务处理单笔订单。处理延迟不延长证据窗口。保留失败重试和阻塞原因，不重发结果未知的生成 |
| 到账与争议 | 按实收计算服务费，7 天成熟。到期前买家对每笔实付订单可申诉一次，同时最多 5 笔。独立风控冻结不剥夺申诉资格。申诉同时增加独立的 `claim` 限制，结案前到期也不放款。撤回或驳回后保留原到账时间 |

### 计量核验

新合同按 Router 接收时间判断。用量完整的终帧在交付后 2 秒截止。缺失关键用量、上游没有说明缓存读取，或快速窗口内出现待修订报告时，最多延长到 300 秒，收到 Client 的可用报告即结算。到期仍无人说明缓存读取时，按没有缓存读取计费。Messages 流的用量以最后一次累计值为准，转换得到的流可以在开头报 0，累计值变小才算矛盾。实际模型名允许比商品名多一个日期后缀。恰好到达截止时间的记录算迟到。Client 普通日志覆盖前，后台按尝试、来源、用量修订和规范化计费字段追加证据。相同事实去重，有矛盾时免收并复查。用量来源包括终帧、Client 回执和两者合并。双源核对不能独立证明卖家的上游执行真实。

新增执行组合在首次核验通过前，同一账号池、模型和 API 同时只接受一次尝试。回执缺失或冲突导致无法计费时，按该模型和 API 单独冷却，连续失败按 1、10、30、60、180、360 分钟递增，不影响其他入口。

Router 会将签名能力与 `requireReceipt` 固化到派单许可。适配产生的终帧可能包含默认值，正常结算还要取得最新的 Client 回执，核对实际模型、成功状态、非估算的输入和输出。快速窗口内没有收到回执时等到 300 秒截止。待修订、缺失、估算或互相矛盾的证据不能单凭终帧收费。Muse Web 等上游不返回用量的来源在许可中记录 `metered`，按 Router 自己的输入预估和已转发输出计费，不采用卖家报告的数字。离线对账用 `executionPermit` 和 `executionReceipt` 检查当次许可和回执，无需读取当前驱动目录。

Router 重启时，上一进程仍在传输的订单立即按 `router_restarted` 免费结束，并释放冻结与并发。已交付的订单继续等待用量核验。没有对应尝试的回执每个请求只记录一次。已结算后的矛盾证据禁止追加扣款。未到账先保护性冻结，到账后登记独立差错，保留原订单与凭证。

### 用量对照

订单详情同时列出卖家上报的输入、输出和 Router 估算的输入、可见输出。输入包含缓存读写。Router 对最终发给卖家的正文计数，ASCII 约每 4 字节记 1 个 Token，其他文字每个字符约 1 个，图片跳过 base64，每张估算 1,600 个。实测 624 次真实 Codex 请求，上报输入是估算的 0.87 到 0.92 倍，不计加密思考。输出包括交付的文字、可见思考摘要和工具参数。差额可能包含隐藏思考或估算误差。关闭思考或目录明确不支持思考时，不把差额解释为思考。单笔没有结论。没有独立卖家报告或没有估算的历史订单会写明无法对照。

迁移 0210 只保存计数、关联标识和判断状态，不保存正文。后台每十分钟按时间索引分批读取最近七天的成功请求，按卖家、供应商（每日订阅按 Share）和实际模型汇总。排除自用、体检、连接测试。相同请求只用一份最新用量。至少 30 笔且有两位买家，或至少 100 笔，才判断偏高。

- 输入合计严格超过估算合计的 1.5 倍加每笔 4,000 个 Token，记为输入偏高。
- 每笔上报输出减去可见估算，负数按零计。差额之和除以上报输出之和，得到未显示占比。按实际模型合并同一卖家的来源，排除本人后取其他卖家的中位数，不足 30 笔的卖家不算。占比同时超过中位数的 2.5 倍并高出 50 个百分点才记为输出偏高。其他卖家少于两位时仅展示占比。明确无思考的请求单独达到样本门槛时，差额超过可见输出的 50% 即可判断。
- 两项分别恢复。连续 48 小时低于对应阈值的 80% 才清除。样本不足不能证明恢复，七天内完全没有调用才随对照一起清除。持续偏高期间只通知一次。供应商行显示上报量与估算量的倍数，站长收到复核提醒，卖家收到核对方法。审核队列保留人工处理记录。

**对照估算不参与计费。** 既有硬限制、停止计费、钱包扣款、到账和退款规则不变。提醒不会冻结收益、停售、改排序或改派供应商。

**Usage comparison.** Router estimates the final prompt and visible reply, including summaries and tool arguments. The seven-day comparison can prompt a review. Estimates never set the price, change payouts or select a supplier.

### 争议和资金复核

买家选问题后，Router 附上订单结束原因、上报用量、已有的独立估算、首字时间、总时长和实付。卖家在「挂售」查看买家文字和快照，可全额退款或写明不同意的理由。提交时和剩24小时时各通知一次。72小时内未回应，系统按原退款流程退回实付，执行人记为 `timeout`。买家可在回应前撤回，撤回后不能再提。迁移0211前已打开的申诉重新计时72小时。

卖家不同意后，申诉才进入站长待办。停用或注销的卖家直接转站长。Share 与 Token 合并计算买家最近30天被站长驳回的次数。达到3次后，接下来30天的新申诉直接由站长处理，不自动退款。

管理端的「风控」队列覆盖需要裁决的申诉、独立冻结、核验异常、到账阻塞与未处理差错。等待卖家的申诉可另行查看并提前裁决。按到期时间与订单 ID 翻页。需要站长处理时，原到账时间前24小时和1小时提醒，逾期每天提醒。独立冻结逾期继续提醒。驳回只释放本申诉的冻结，其他冻结逐项解除。退款以实际支付金额为限，到账后不再允许原路冲销。独立差错由管理员登记核查和外部处置结果，系统不自动发补偿凭证或扣回卖家钱包。

Owner 通过 `GET /v1/admin/token-market/orders?review=true&reviewKind=all` 读取队列。可按 `claim`、`waiting`、`frozen`、`blocked`、`evidence`、`finance` 和 `resolved` 查询。按到期时间排序，缺少到期时间时用请求开始时间。每页最多 50 笔，有下一页时传入末行的 `cursorMs` 和 `cursorId`。一个订单可以出现在多个分类，`review.count` 和 `review.units` 按订单去重。已处理记录排除仍在待办队列的订单。

买家端返回剩余申诉名额和当前可执行动作，卖家订单列表显示本人收益、限制和复核时间。卖家从 `GET /v1/token-market/me/claims` 查看待回应的反馈，接口不提供买家身份和 Key。买卖双方用 `POST /v1/token-market/me/claims/:id` 提交各自有权执行的操作。Owner 可以看到限制来源、操作历史、异常与派单轨迹。页面依据 `allowedActions` 显示操作，服务器在实际提交的事务中再次校验身份、权限和订单版本。冻结未解除而证据原因变化时，旧页面的裁决也会被拒绝。驳回申诉不清除仍存在的到账阻塞。超过一天的阻塞会再次提醒，最后一个待处理原因消失后才关闭对应复核告警。

管理裁决经 `POST /v1/admin/token-market/actions` 提交，保留原 `operationId`、`expectedRevision`、原因和目标。单独解除冻结还须明确 `holdId`。相同操作重试读取回执，操作 ID 换内容或版本过期返回冲突。发生账差时先核对凭证和用量，修复后经财务复核再解除对应限制。若出现重复扣款、非预期重放、越权执行或无法解释的价差，Owner 先停接新单，维持核验、申诉、退款与清算。

## 账户收入与汇总核对

「账户收入」合并展示租赁和 Token 市场收入。市场订单沿用原订单 ID，争议中的净收益计入受限，解除后回到待到账，退款冲减成交额和服务费。仅成熟且实际入账的部分可以消费。卖家身份或财务异常会停止相关派单，未受影响的供给仍可接单。

日汇总 `token_market_daily` 在结算和收益变化时同步更新。请求按 UTC 开始日统计，金额按 UTC 结算日统计。进行中的冻结直接读取订单。`me/orders`、`me/earnings` 和 `admin/orders` 的 `daily` 按模型返回近 30 个结算日（UTC）的金额，供趋势图使用，卖家为扣除服务费后的净额，退款计为零。买家按 Key 筛选时只统计该 Key，其他筛选不影响 `daily`。趋势图可切换近 7 天和近 30 天，7 天之前没有金额时默认显示 7 天。概览金额取 2 位小数，订单列表取 4 位，悬停可看完整金额，订单详情的账单逐项列出用量、单价和金额，合计等于实付。`admin/orders` 的 `q` 按订单 ID、买卖双方的账号 ID 或邮箱片段、故障码查找，`codes` 传入名称与搜索词相符的故障码，两者只对 Owner 生效。`names` 给出 Share 的子域名，买家和卖家的邮箱只返回给 Owner。汇总仅用于展示，扣款和分账都以订单和钱包凭证为准。定期在同一只读快照或备份上运行以下复核，两项应均为零。该查询扫描完整历史，请避开业务高峰。

```sql
SELECT
 (SELECT count(*) FROM (SELECT * FROM token_market_daily EXCEPT SELECT * FROM token_market_daily_rebuilt)) AS extra,
 (SELECT count(*) FROM (SELECT * FROM token_market_daily_rebuilt EXCEPT SELECT * FROM token_market_daily)) AS missing;
```

发现差异时暂停新单，保存一致性快照。先逐单核对冻结、原始计价和钱包凭证。若仅展示层异常，在隔离副本上从 `token_market_daily_rebuilt` 重建汇总并复核。修复展示不能重放订单、付款或退款。

### 离线独立复算

在受控主机用 SQLite 备份接口生成一致性快照。禁止单独复制运行中数据库的主文件。使用下列命令复算迁移 0180 及以上的订单。

```bash
python3 -B scripts/ops/token-market-audit.py "$ROUTER_DB_SNAPSHOT"
```

工具只读打开数据库，按结算顺序使用整数运算复算冻结价目、长上下文、缓存拆分、停止费、买卖双方尾差及期末余额。另核对交易分录、日汇总、案件和冻结。0186 起检查执行许可、换池依据和同一安装、所有者及授权版本停单期间的许可。时间戳无法区分同毫秒操作，身份已变更的历史授权需回看当时的业务事件。旧单不会因缺少新版字段被判为异常。

0187 起，管理端的执行记录显示当次时段版本、UTC 窗口、许可签发与最晚开始时间。对账工具用 Python `zoneinfo` 独立复算周期准入，检查 `schedulePermit` 和 `scheduleRefusal`，同时统计待确认时段。核对的是许可时刻，订单结束可以晚于窗口。遇到时区规则变更，请将审计主机的时区数据与历史版本记录的 `tzdb` 核对。许可越界、未执行收费或时钟异常时先暂停受影响的供给，保留在途订单和结算证据。

- 返回码 0 表示 `failures` 中的检查均通过。出现差异时返回 1。先保留原快照，在受控后台定位原单。得到修复批准后再处理，不直接改动历史分录或尾差。
- `counts` 另列未决申诉、未核验、到期未放款、停单同步、异常及积压。快照中可能有在途订单，需持续观察最长等待时间和积压是否回落。出现未结财务案件、无法解释的差异、异常授权或无法追平的积压时停止放量。
- `groups` 按模型、供应商和用量版本聚合，金额单位为钱包整数。回执延迟相对交付记录，负数表示回执先到。卖家净额包含未到账部分，实际到账另见 `creditedUnits`。

## 巡检和回退

- 上线先升级 Router 和 Client，再按 API 逐项启用。回退前先暂停接单并等待执行完成。不支持挂售许可与时段的版本不能继续承接新单。

- Owner 的管理入口都在「Token 市场 → 管理」，系统设置中不再有单独页面。「审计」检查订单、最早冻结、短收、失败原因、缓存命中、停止与免费断开次数、分账和操作记录。「风控」处理争议、对账告警、已暂停的买家卖家供给和冷却。「设置」管理开关、各供应商和模型的折扣，平台服务费为全站共用，仍在系统设置中。模型可接单率按已采样分钟计算，同时看覆盖率和全忙率。订单表独立于 Share 生命周期，交易表只留核账元数据。尝试 ID 对应 Client 的请求 ID。不要将请求正文、Key 或调试帧写入工单。
- 账差、重复扣款或跨买家资源泄露须立即关闭市场或停用相关模型。可单独暂停买家、卖家或 Share。关闭后继续结算、解冻、处理退款和已到期收益。检查 `token_market_verified_orders`、冻结价目复算、`market_finance_reconciliation_cases` 和钱包凭证。保留证据，使用反向凭证处理差异，不直接改历史订单。
- 以保留兼容读取的版本关闭接单作为首选回退。降级前停止派单、等在途清零、核对争议及待到账、撤销或隔离全部市场授权并验证两端收敛。旧版本可能将角色解释为普通授权。无法安全隔离时保持兼容版本，禁止直接回滚账本或删除迁移。
- 边界包括同一上游在不同安装间可能无法去重，独立核验卖家实际执行型号和 Token 数量仍未提供。真实来源许可、外网 TLS、支付渠道和付费范围须由实际运营方确认。

## 可重复验收

在 Router 仓库运行 `cargo test token_market::` 和 `cargo test schema::tests`。在 `frontend/` 运行 `npm run test:token-market` 验证流式解析，再用 `npm run test:token-market-browser` 检查移动端的分页、付费体验与订单链接。浏览器检查使用静态数据和 Playwright Chromium，也可通过 `CHROME_BIN` 指向本机 Chrome。

编译两端后，在 Client 仓库执行下列命令，先将 `TOKENSWITCH_ROUTER_ROOT` 指向 Router 仓库。场景启动临时 Router、Client、SSH 反向隧道和回环 Responses 供应商，钱包为带凭证的测试数据。证据文件保存在仓库外。

```bash
python3 -B scripts/smoke/share-market-golden-path.py --token-market \
  --router-bin "$TOKENSWITCH_ROUTER_ROOT/target/debug/tokenswitch-router" \
  --client-bin target/debug/tokenswitch-client \
  --evidence /tmp/tokenswitch-market-evidence.json
```

在支持时段的 Router 上，脚本还会核对首次限时授权、到期截短、越权拒绝、时段外自用、跨截止流式交付、独立供给池和重挂保留。恢复模式另测离线收紧与下架后迟到回执。脚本还会新增独立容量池，核对上游错误正文和已输出内容的失败流均不触发重放，同时验证首包前停止、已执行停止、被动断线、独立清理、重新授权以及旧下架重放。最后核对逐单凭证、日汇总与账户收入。

分别追加 `--token-market-api chat`、`--token-market-api messages`、`--token-market-api gemini`、`--token-market-api chat-bridge` 和 `--token-market-api responses-bridge`，检查本机真实隧道内的普通和流式请求、幂等、用量、尾差与订单 API。后两项由 Client 负责协议适配。

异价切换另用 Client 仓库的 `scripts/smoke/token-market-multi-supplier.sh`。在独立源码副本中启用 `reqwest/rustls-tls-native-roots` 构建测试 Client，常规部署仍使用默认特性。脚本使用 Linux 私有网络和挂载命名空间、回环 HTTPS 和临时测试 CA，将两个供应商类型的请求都送至本地模拟服务。覆盖低价恢复、切换时实际计费、额度不足拒绝、买家暂停及请求进行中 Key 范围变化。构建和用法见 Client 的 `docs/share/access-policy.md`。

在 Client 仓库运行 `RUN_TOKEN_MARKET_GOLDEN_PATH=1 scripts/release-readiness.sh` 将按量验收加入发布检查。用 `TOKEN_MARKET_GOLDEN_EVIDENCE` 指定单独的证据文件。可同时设置 `RUN_SHARE_MARKET_GOLDEN_PATH=1` 回归拼车。两项检查共用构建产物，各自使用独立的临时数据库和钱包。若使用预构建文件，设置 `SHARE_MARKET_GOLDEN_ROUTER_BIN` 和 `SHARE_MARKET_GOLDEN_CLIENT_BIN`。回环测试覆盖授权、派单和内部账务，开放真实交易前还需单独验证外网入口、许可来源与支付渠道。

### 故障恢复、混部和持续负载

在上述 `--token-market` 命令后追加下列参数之一，每轮使用不同的证据路径。使用隔离网络和可丢弃的临时目录，长路径可能超过 Unix 套接字限制。每个场景只连接回环模拟上游。

| 参数 | 观察项 |
| --- | --- |
| `--token-market-api chat`、`--token-market-api messages`、`--token-market-api gemini` | 普通及流式交付、计量、幂等和订单 API |
| `--token-market-api chat-bridge` | Client 的 Chat 至 Responses 适配。同一 Codex 绑定分别授权、撤销一个 API 后的 Key 影响以及账号池去重 |
| `--token-market-api responses-bridge` | Client 的 Responses 至 Chat 适配。检查实际执行模型、Client 回执、交付计量和幂等扣款 |
| `--token-market-api messages-bridge` | Client 的 Messages 至 Chat 适配。上游在结束标记之后才发送用量。需经 Client 仓库的 `token-market-multi-supplier.sh` 运行 |
| `--token-market-recovery` | 在交付待核阶段终止临时 Router，再启动并检查一次执行和扣款、角色隔离、签名裁决及退款重试、Client 离线停单与恢复。准入及恢复场景均需 Python `cryptography` 与系统 `libargon2`，临时账号的设备签名和密码确认走实际 HTTP 接口 |
| `--token-market-legacy-client` | 配合不支持执行许可的旧 Client，确认普通 Share 可用且不派新市场单 |
| `--token-market-soak-seconds 3600` | 每分钟 45 笔持续 1 小时，再以每分钟 90 笔运行 1 分钟。核对上游次数、首字节、结算、增量核验积压、冻结、尾差和日汇总 |

给普通交易场景加 `--keep` 后，可在 Router 仓库运行 `python3 -B scripts/ops/test-token-market-audit.py "$FIXTURE_DIR/router-data/tokenswitch-router.db"`。该命令从测试快照创建内存副本，注入异常验证巡检的检出能力。临时目录含测试凭据，用完即清理。

放量前检查持续负载、混部及恢复结果。资金与授权差错应为零，核验积压应能追平。Router Owner 先在明确许可、模型、买卖双方与金额上限的范围内完成一轮 7 天成熟、申诉、退款、对账及停单验证，再决定是否扩大。发生异常先停止受影响的接单入口，保留在途核验、解除冻结、申诉、合法清算和授权移除。恢复需要核实备份、异常原因及订单状态，禁止用旧程序直接接管新账库。

## 已有局域网测试环境增量更新

Router 仓库的 `scripts/ops/update-test-market.sh` 仅用于已有的 88 测试环境。使用已核验的 SSH 主机密钥和免密登录，依赖 Linux、rsync、Rust、Node、strip 及远端现有的 Caddy、Chrome 和 Playwright。默认使用相邻的 `tokenswitch-client` 工作区。若目录名不同或要使用隔离源码副本，请将 `TOKENSWITCH_CLIENT_ROOT` 设为 Client 仓库的绝对路径。命令按需触发。测试站从 0187 双端升级到 0188 时，脚本逐张核对旧授权与新签名来源。只允许原先由自定义 Responses 提供的混合组合暂停，保留原有目录、订单、授权和隧道检查。没有文件监听或 Git 钩子。

| 命令参数 | 作用 |
| --- | --- |
| `check` | 核对数据库、服务、隧道、供给和实站模型详情，不重启服务 |
| `build-web` | 在远端临时目录构建 Router 静态资源，完成浏览器检查并取回本地 `frontend/out/` |
| `router` 或 `client` | 构建并仅更新对应服务，前端随各自二进制一起发布 |
| `both` 或省略 | 构建两端，先用待部署文件在隔离网络中运行交易验收，随后更新两端。需要创建网络命名空间的权限 |
| `upstream FILE` | 仅更新经审核的本地 Python 模拟供应商文件并重启该服务 |

已完成构建和检查时可设置 `TOKENSWITCH_TEST_ROUTER_BIN`、`TOKENSWITCH_TEST_CLIENT_BIN` 指向待部署文件，跳过对应的构建步骤。双端模式仍运行隔离交易验收。没有人工确认过的工作区改动应通过独立源码副本或预构建产物隔离。

脚本在独占锁下校验文件、历史迁移、在途订单、财务告警、逐单凭证和每日汇总。停止受影响的服务后，在远端 `/data/tokenswitch-test/backups/` 保存原程序及相应数据快照，再原子替换程序。双端更新会等 Router 的 HTTPS 健康接口就绪后再启动 Client，检查原有隧道、Share、模型供给和订单，并用 Chrome 打开模型及收费说明。验收失败且迁移版本兼容时自动恢复原程序，绝不覆盖活动数据库。迁移已推进时保留快照供人工核对。备份含私有数据，仅限受控主机本地访问。常规更新不调用环境重置脚本。
