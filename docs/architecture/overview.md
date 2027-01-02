# tokenswitch-router 架构

本文档描述 `tokenswitch-router` 的**当前实现现状**。协议层面的接口契约见 [协议文档](protocol.md),部署与配置见 [README.md](../../README.md)。

> 最后核对：2026-12-07，对应提交 `d59b56d`（迁移至 0155）。2026-12-17 按 `91abf9c` 补核了迁移范围（至 0168）、§5 表分组和 §7 后台任务，其余章节未重新核对。代码引用使用符号名而非行号，以免随代码漂移。

> 2026-12-24 补核站内 Token 市场的入口、API 接收规则和表分组，覆盖迁移 0179 至 0191 的相关变更。

> 本文替换了 2026-04 的同名设计提案。那份文档写于项目立项期,描述的是「建议改成…」的目标形态,且以 `tokenswitch` Tauri 桌面版为客户端。实现已大幅偏离该提案,客户端也已换为 `tokenswitch-client`。

---

## 0. 术语

`provider` 一词在本仓库有**两个不兼容含义**,文档中一律加限定词区分:

| 术语 | 含义 | 代码位置 |
|---|---|---|
| **Host Provider**(主机供给方) | Client Market 中出租已验证在线 Client 能力的用户 | `online_client_listings.seller_id`、成交时写入的 `online_client_leases.seller_id` |
| **Upstream Provider**(上游供应商) | Share 绑定的 API 后端。`ShareAppRuntimes` 有 claude / codex / gemini / kiro / cursor / antigravity / copilot 七个运行时槽位;Share 对外开放的 App 仍只有 claude / codex / gemini。Antigravity 只服务 Gemini（迁移 155 停用其 Claude 入口） | `models.rs` `ShareUpstreamProvider`、`ShareAppRuntimes` |

与 Server 侧对齐的其余词汇:

| 术语 | 含义 |
|---|---|
| `installation` | 一个运行中的 Server 实例,Router 注册的基本单位 |
| `client tunnel` | Server 属主自己的管理端点隧道 |
| `share tunnel` | 对外提供额度共享的隧道,每个启用的 share 一条 |
| `share descriptor` | Server 同步给 Router 的 share 配置与运行时快照;一个 descriptor 可绑定 Claude/Codex/Gemini 中的 1 到 3 个 app。Router 对 Server 送来的 `ops`/`share`/edit `ack` JSON 原文验签,claim 通过原文 SHA-256 绑定 descriptor,再用严格解析后的结构校验和落库 |
| `account` | 绑定在 Upstream Provider 上的凭据(OAuth token 或 API key),存于 Server |
| `capacity pool` | 同一物理账号或 API key 的匿名容量标识;可跨多个独立 Share URL 复用，在凭据源变化时重派生 |
| `统一模型入口` | 区域级 `api.<tunnel_domain>`；按用户的 App/模型映射（精确模型名，或该 App 显式配置的 `*` 全量路由）选择 Share，不拥有独立容量或授权 |
| `control_secret` | 注册时下发的对称 HMAC 密钥,用于 Router → Server 方向认证 |
| `ingress context` | Router 注入转发请求的签名身份上下文 |
| `pending share edit` | Router 侧排队的 share 变更,由 Server 拉取并 ack |
| `官方充值模式` | Router Owner 控制的 `market_finance_control.mode`（`disabled` / `shadow` / `enabled`），只决定网关充值是否关闭、仅 Owner 测试或正式开放，不控制已有余额流转 |
| `平台钱包` | 每个 Router 用户一个、两个 Market 共用的 USD 余额，由 USD 整数复式 journal 记账；只存在于 Router，Server 不感知 |
| `Share 美元等值额度` | 模型 API 标价换算的使用资格，不是资金；Router 发布冻结价目和私有投影，Server committed SQLite 独立计量和执行，不操作钱包 |
| `Router Owner` | `TOKENSWITCH_ROUTER_OWNER_EMAIL`（未配置时为隧道域名默认管理员）；财务模式、支付渠道、费率等资金操作只允许 Owner |

---

## 1. 系统定位

Share v10 为普通授权增加 Token／USD 等值二选一配额。`share_value_pricing` 负责严格快照与定点算法，`store/share_value_quotas` 保存不可变价目、installation ACK 和私有动态投影（每个 Share 用户仅保留当前窗口一行，删除 Share／清理 installation 时一并删除投影与 ACK）；Server 是准入、在途风险、历史用量和校准的权威。该子系统不读取支付渠道，也不写 `market_*` 资金表。默认无执行快照，须 Owner 明确发布并经 Server ACK；旧 v7／Token 行为和活跃市场车位合同保持。具体协议、恢复与 `live_pending` 验收边界见 [PROTOCOL §13](protocol.md#13-share-v10v14-额度与媒体工具权限)。

tokenswitch-router 是 TokenSwitch 的**公共汇聚层**。它为 `tokenswitch-client` 实例提供公网可达性，并在 Client + Router 边界内承载 Router 自有的 Share Market、Client Market、[站内 Token 市场](token-market.md) 与中性的 Gateway 容量适配。旧独立 Token Market 不再是 Router 的运行时角色。

单进程同时承载三个职责:

```
                  ┌────────────────────────────────────┐
                  │          tokenswitch-router          │
  HTTPS ────────► │  HTTP API + 子域名反代 + 内嵌前端 (:80) │
  (Cloudflare)    │                                    │
  SSH   ────────► │  SSH 反向隧道服务端 (:2222)           │
                  │                                    │
                  │  libSQL 业务库 + 本地 metrics 库    │
                  └────────────────────────────────────┘
                                  ▲
                                  │ SSH reverse tunnel
                                  │
                         tokenswitch-client 实例
```

核心依赖:`axum`、`russh`、`libsql`、`tokio`、`reqwest`。

**客户端**:`tokenswitch-client` 是唯一客户端。`install-client.sh` 负责在远程主机上部署它；Router 按动态 Settings 把 `latest` 或已验证的 7 位 Commit Release 写入每次返回的脚本，脚本在安装前校验对应架构的 checksum，Commit 模式还核对 staged binary 的构建 Commit。`uninstall-client.sh` 与版本无关，以 root 运行后停止并删除服务（systemd／OpenRC）、`/usr/local/bin` 下的程序及自升级残留、数据目录（`/root/.tokenswitch-client`、`/var/lib/tokenswitch-client` 及 `TOKENSWITCH_CLIENT_CONFIG_DIR`，仅删除含 Client 标记的目录）和 Alpine 安装创建的 `tokenswitch` 用户。默认在终端要求输入 `uninstall` 确认，`--yes` 跳过。它不联系 Router：注册和子域名需在「Client → 我的」中卸载释放；Router 发起的远程卸载由新版 Client 自行删除服务、程序和数据目录；主机离线或 Client 较旧时，卸载弹窗会给出这条本机命令。

在「加入」对话框中核对有权管理主机的 Owner 邮箱，再执行命令。默认参数只有 Router 地址和邮箱。终端分别报告公网探测结果与邮件回执，Router 接收通知后仍需完成投递。指定子域名可用 `--client-subdomain NAME`，禁用 Web 终端可用 `--disable-web-terminal`。安装时不能指定密码。

用该邮箱登录 Router，首页状态筛选栏上方会列出全部「待认领」设备。核对安装终端中的地址，设备连接后选择「验证并认领」，也可直接打开终端打印的 Client URL。两种方式都在 Router 主站通过邮箱验证码或密码验证归属。遇到陌生安装，选择「拒绝」并在主站验证。待认领区独立于列表筛选，处理完全部申请后自动隐藏。

注册邮件直达 Client，包含登录方式，不含密码或 Key。通知总开关下可通过 `TOKENSWITCH_ROUTER_CLIENT_REGISTRATION_EMAIL_ENABLED` 和 `TOKENSWITCH_ROUTER_CLIENT_OFFLINE_EMAIL_ENABLED` 分别控制注册和离线通知。

脚本要求通过校验的 Client 支持 `--no-password`。先升级 Router，再安装配套 Client。已有安装使用升级流程，保留身份；新版 Client 不再有本机密码，一律在 Router 登录。[安装回执及窗口授权](protocol.md#33-client-web-窗口登录)说明新旧版本互通规则。

**多区域发现**。公网 Router 默认公开加入，通过新加坡和美国两个 HTTPS 种子加入网络。各站从加入公告、邻居推荐和 Owner 配置的额外种子获取候选地址。直接验证通过后，本站将对端列入页脚，对已知官方域名使用稳定的名称和排列顺序。Owner 在「设置 → 站点访问 → Router 节点发现」管理参与方式。[发现协议与生命周期](protocol.md#14-router-节点发现)

---

## 2. Client + Router 的能力边界

Token Market、Share Market 和 Client Market 由同一个 Router 提供，共用本站 USD 钱包。按量订单、拼车授权和工作区租约分别检查准入。官方充值模式只决定是否开放充值，见 ⑤。旧 `router_markets` 注册和 bearer session 已退役。

### 可选的用户统一模型入口

已有 Share 使用权的用户可使用以下两条入口。按量订单另用市场专用 Key。

```text
Direct Share:
  API Key + <share>.region.example/v1/...
    -> Share ACL/App 检查 -> 原 Share 代理链

统一模型入口:
  同一 API Key + api.region.example/v1/... + requested model
    -> (user, app, requested model) 查映射：精确模型名优先，其次该 App 显式配置的 `*`
    -> 映射目标的 Share ACL/App/在线状态检查
    -> 原 Share 代理链
```

统一入口是薄选择层，不是新的 Share、市场或计量主体。映射键固定为 `(appType, requestedModel)`；精确规则优先于用户显式配置的 `*` 默认出口，不支持其他模式匹配，也不跨规则兜底。规则内可保存首选与最多 5 个备选，按用户顺序检查授权、模型禁用、路由级熔断和隧道在线，最多实际转发 4 次；可切换状态为 401/403/429/500/502/503/504。收到最终响应头即锁定，不重放流。它不分配每用户子域名、不改写模型、不从列表外自动挑选。映射不授予访问权；每次请求重新判定 ACL 和 App。实际转发继续走原 `proxy_handler`、IngressContext、并发及计量链，请求日志、usage、额度和账务归实际 Share。直接 Share URL 保留，没有配置时行为不变。熔断、诊断限流及最近结果都是有界实例内状态；详见 `docs/architecture/protocol.md` 第 9.2 节。

控制面使用 `user_model_routing_profiles` 的 revision 做乐观并发控制，`user_model_routes` 保存区分大小写的精确键，`user_model_route_events` 按用户保留最近 100 次原子替换审计。Share 删除不级联删除 route：失效目标必须在 UI 中保持可见；运行时跳过失效首选，继续尝试用户保存队列内的合法备选。全部目标失效时 fail closed，不能静默变成未配置或选择队列外的 Share。

### 站内 Token Market 按量调用

`/token-market/` 为本站市场。主站 `GET /v1/token-market/models` 公开模型、API 与报价。`token.<本站规范域名>` 使用专用 Key，提供[余额、用量和模型查询](token-market.md#余额用量和模型查询)，支持 Responses、Chat Completions、Messages 和 Gemini 生成接口。网页体验按选定报价收费。每笔订单要求至少 $0.10 可用余额，最终按可核实用量结算。

Router Owner 在管理设置中发布供应商、模型、API 和价格。自定义来源由 Owner 逐张核验，最长 90 天。只有 Share Owner 能在挂售页选择具体组合并确认额度、并发、时段和期限，市场邮箱在普通授权表中只读。派单时检查已生效的挂售、Client 授权、实际绑定和可用状态。不同 API 共用真实账号池，协议适配保留在 Client。迁移 0189 至 0191 和升级检查见[站内 Token 市场](token-market.md)。

### ① Share Market —— 固定拼车位租用

Share Market 内建于 Router,不注册为外部 `router_markets`。Share owner 只能从 Router 的 Share Market 页面通过「添加 Share」选择自己当前 active、尚未挂售的 Share,候选项同时展示 subdomain、owner 和已绑定应用，并创建最多 20 个拼车位。每个拼车位独立配置用户 Token／美元等值用量限制、并发限制、价格、试用和服务期限。新发布的付费拼车位从付费生效时起按账月计价（`prepaid_calendar_month`）；默认试用从独立的「市场试用规则」继承（初始 12 小时，Token 位 100 万 Token，美元等值位 1 美元等值），车位可分别覆盖，0 小时关闭试用、0 预算表示仅时长。同一买家／Provider／Share 的一次性预算跨车位和租约累计，耗尽不复活；不是周期性用户 quota。按日计价（`legacy_metered_daily`）只为既有车位与合同保留。详情见 [市场试用规则](../market/market-trial-rules.md)。

- Token 与美元等值限额都留空表示不限额，此时周期固定归一为累计且 UI 不显示周期。有限额度可选累计不重置、每天、自然周、每 7 天、自然月或每 30 天。支持新版租约的月租车位还可按付费账月重置。有限累计额度不会自动续租。
- Share 也可以改为按每日美元额度整块出售，由 `src/share_daily/` 管理，默认关闭，与车位互斥。规则和结算见[按每日美元额度出售 Share](../share-market/daily-quota.md)。
- 卖家可以按套餐创建多个相同车位，选购时合并同条款的空闲库存。买家可选择立即付费，也可在新版试用租约中主动转正。已开通加量的月租用户可在首页和市场「我的」查看余额并原地购买。加量到期后按未用比例退款，符合条件的账月套餐可预约下期换档。详见 [月租套餐和加量](../share-market/rental-plans.md)。
- 用量限额可按「Token 数量」或「美元等值」设置（二者互斥，共用同一周期）。美元等值是按请求时模型 API 标价折算的用量上限，不是租金或钱包余额；只有该 Share 的 Server 金额能力就绪且声明支持车位金额额度时才能发布、编辑、恢复或报价，Server 按合同计量（从该合同首次应用金额策略起，新合同重新开始），买家并发不超过 4，达到上限只拒绝新请求。试用预算与车位的用量单位一致：Token 车位用 Token，美元等值车位用美元等值。买家在租用确认中看到完整折算规则，在「我的租用」看到本期已用。
- 免费拼车位与按日计价的付费拼车位可设置 1–365 天固定服务期限或无固定期限；按月计价的付费拼车位按付费账月续期，不设固定期限。固定期限从 Server 首次应用该授权时开始：Router 在 managed grant 中下发相对期限 `durationSeconds`，Server 按自身的 `appliedAtMs` 写入绝对 `expiresAt`，Router 校验一致后冻结到 Subscription。授权下发前的等待不消耗期限，账单暂停也不会顺延，到期后任何状态都不得恢复服务。
- 价格留空时是免费拼车位，不进入任何资金流程。付费固定期限到期时会立即终止账务合约，并通过现有 revoke 流程安全回收授权；回收失败时座位不会提前恢复为可租。
- 准入按 `share/free`、`share/paid`、`client_host/free`、`client_host/paid` 四个作用域独立配置。Client、免费车位、每日额度和拼团默认开放。每日额度开卖后，准入面板按每日额度显示付费 Share 的默认值。未设置过的旧付费车位仍需先批准。卖家保存付费 Share 策略后，旧付费车位、每日额度和拼团共用该策略。同一买家对同一卖家的同一作用域只需申请一次。明确拒绝的买家和已撤销的关系在任何模式下都不放行。申请、批准、拒绝和改回开放的通知与状态变更在同一事务写入。每日额度只在新购、试用和参团时检查准入，已有订阅的续订、扩容和已参团的买家不受影响。Token 市场由系统分配买家，不受这些规则影响。选择试用后继续租用的付费商品要求完整首期可用余额；「仅试用」不检查、不预留余额，试用结束自动退租。
- 付费拼车位先授权服务，试用期按健康服务时长消耗、不扣费；按日计价的服务在试用后只按实际健康服务区间计费，未知或不可用时间不计费。扣款、出账、付款与供应商结算规则见 ⑤。
- 买家点击租用先经过交易确认，确认内容固定展示 Owner、服务、在线状态、USD 价格（月租或历史日费）或免费报价、服务期限与试用；平台钱包模式下同时展示全站可用余额与需充值差额，余额不足时先充值差额再重新报价，不自动下单。提交继续携带 `offerRevision` 防止确认后报价被替换。
- 租用后,Router 才通过 pending Share edit 在 Server 上创建 `routerShareMarket` 管理的 `shareto` entitlement。普通 Share 编辑不能修改或删除仍为 active 的这类 entitlement；租约结束后的 tombstone 不再占用该邮箱，可供普通 Manual `shareto` 复用。
- Owner 可强制回收、回收并拒绝该买家后续 Share 租用,或停止挂售。停止挂售只关闭空闲拼车位,不打断现有租约；同时递增这些车位的报价 revision 并失效未提交 quote,阻止停止前报价在恢复后被消费。
- **恢复挂售**:停止挂售是可逆状态,始终恢复原 listing,不创建替代 listing。Owner 可勾选全部或部分未出租、未退休的 disabled 旧车位,复核并修改条款,也可在同一操作中添加新车位；进行中的租约不阻止恢复且不受影响。恢复在 Immediate 事务中完成全部校验、旧车位更新、新车位插入和 listing 激活,任一失败完整回滚。「添加 Share」只用于从未挂售或已删除旧 listing 的 Share；存在 closed listing 时直接引导「恢复挂售」。
- 普通 Share 的 `freeAccess` 是独立的公开免费策略：默认私有，开启后任意持有效 Router 用户 API Token 的已登录用户可调用，匿名仍拒绝。它与 Share Market listing/subscription 严格互斥；候选列表排除 Free Share，业务事务和数据库 trigger 双向阻止“公开免费 + 活跃市场 entitlement”，尚未应用的“开启 Free”控制面编辑也会阻止新建或重新打开 listing。

市场挂牌、拼车位、租用及控制操作保持独立持久化，服务期限从实际授权生效计算。准入策略按产品与价格类型隔离，批量保存及申请批准使用 Immediate 事务，不再处理授信。付费合同、扣费、履约及释放统一使用平台钱包子账本；业务联系方式位于独立 market_provider_contacts 表。旧金融记录仅保留审计证据，不启动旧服务或修改旧账目。

账户 UI 按「安全（API Key／通知）→ 用量 → 资金 → 市场交易」组织：资金区为平台余额 `/account/wallet/`；市场交易区保留 Provider 设置 `/account/provider-settings/`（首屏 `#income` 为供应商收入，其后为业务联系方式、四项准入策略与准入申请收件箱，不再配置买家授信或预存）。旧 `/account/share`、`/account/client` 只保留兼容跳转：默认进入对应市场的「选购 → 我的」，`?tab=provider` 进入 Provider 设置；旧账务页 `/account/billing`、收款资料页 `/account/payments` 和独立收入页已删除，不提供兼容跳转。准入及市场准备旧入口进入 Provider 设置；`disabled`／`shadow` 模式也不会恢复旧的商家直付或授信界面。

市场成交后在本市场「选购 → 我的」突出显示新租用的卡片。Share 卡片可连接，Client 卡片可进入工作区，均可原地管理租约。卡片下方按买家身份加载历史记录，资源下架不影响查阅。旧 `/account/rentals/` 书签由 Router 跳转至对应市场，缺少市场参数时进入 Share 市场并提示 Client 入口。订单提交、幂等重放和本人订单状态查询返回 `subscriptionId`、`shareId`、当前 `subdomain`（可为空）和 `state`。接入页重新校验订单与 Dashboard 授权；定位参数不授予权限。关闭等待窗口后，本标签页在当前登录期间最多保留 20 条提醒，24 小时过期。跨设备可从 Share 市场「选购 → 我的」重新接入。登录后在接入页为工具创建只能调用的 Key，或粘贴已有 Key。

买家前端通过 `POST /v1/share-market/me/onboarding` 上报 `shareId` 与 `event`。Router 只对本人有效租约记录首次打开、复制地址、复制密钥和加载失败的时间。事件不含密钥、剪贴板内容或请求正文，不参与结算。[近七天接入统计](../../scripts/ops/share-onboarding.sql) 在业务库只读执行。浏览器事件可能漏报，首次调用按现存请求日志中租期内同 Share、同邮箱的成功非健康检查文本请求估算。历史日志过期、部署前的订单会影响统计。

Share 的 token/并发限制、请求 usage、用户 `usageRebase` 重基线、模型健康和容量池是 Share/Router 运行时能力，不等于外部 Token Market 的用户账本。普通 Share 的旧官方价格比例已退役；Share Market 报价只属于 listing/seat。Router 保存本地 Share/seat entitlement、脱敏 observation、服务账务和本站按模型付费的订单及结算；未来外部平台的下游用户、API key、token 售价、余额与 token settlement 必须留在平台自身。用户周期重基线由 Server 保存并通过 descriptor 下发，Router 不拥有编辑权。

Share 的供应商品牌展示由 Server Registry 派生的 `providerIdentityV1` 提供，Router 按真实
Bundle 绑定聚合，不从 Claude/Codex/Gemini API、兼容类型或名称猜测。Client 卡片、抽屉、
模型入口和市场消费同一公开身份及本地冻结图标 catalog；市场每个 Share 只有一个展示
分类。此展示维度不改变路由、健康、计费或租约不可变 `providerFamily` 快照。旧 reader
通过 heartbeat 能力协商隔离；未知和历史多源分别中性显示，不做破坏性迁移。

### ② 中性 Gateway 容量适配

`/v1/gateways/register`、`/v1/gateway/*` 与 `/_gateway/proxy/*` 是未来跨 Router 容量消费者的基础入口。Gateway 使用 Ed25519 公钥、timestamp、nonce、原始 body SHA-256 和 scope；当前 self-reported owner email 仅用于本地审计，绝不参与授权。完整 tenant/seat/grant contract 尚未形成，而旧 `forSale=Yes + marketAccessMode=all` 已退役，因此当前 Gateway Share inventory/proxy 对普通 Share 整体 fail-closed。站内 Token Market 直接使用本站已绑定的 Share 隧道，外部 Gateway 没有本站按量扣款权限。

#### Share 离线清理

Router 默认每 5 分钟检查一次。Client 没有心跳，或启用的 Share 没有隧道且长期未更新时，普通 Share 按 `TOKENSWITCH_ROUTER_CLIENT_STALE_SECS`（默认 1 小时）清理。已暂停的普通 Share 按 `TOKENSWITCH_ROUTER_PAUSED_SHARE_STALE_SECS`（默认 1 小时）清理。

未结束的每日额度订阅、未关闭的每日额度挂售（含暂停、整租和已绑定的拼团）、未下架的 Token 挂售、在售或仍有未释放订阅的旧车位，都会保留对应 Share。保留期从 Client 最后一次上线（`installations.last_seen_at`）起算，取 7 天和 Client 离线阈值中较长者。期间暂停或断开隧道不会删除该 Share，整机回收也会等待。同机其他 Share 各自判断，请求历史仍按独立期限清理。

离线期间停止接单，恢复心跳、同步和健康检查后可自动恢复销售。持续离线到期后才下架，未结束的订阅按原规则退款。卖家删除、站长下架和 Client 主动同步删除仍即时生效。详见[每日额度离线保留](../share-market/daily-quota.md#卖家离线与挂售保留)。

### ③ Client Market 在线 Client 租用

每个上架项对应卖家的一台 installation。Router 经现有隧道发送签名控制请求，Client 经业务实际使用的出站路径回调 Router，确认出口 IP 与地区。每份租约有独立 ID、子域名和工作区。在独占管理租约中，物理域名的控制台关闭，当前买家从租约主机名管理应用，Web Terminal 对所有人关闭。签名探测报告 `physicalHostLease` 的 Client，新租约直接使用其自身子域名（`online_client_leases.host_label`，迁移 146）；旧 Client 仍使用 `rent-…` 租约别名。只有付费他租建立钱包合同。自租成交价为零，使用同一套工作区与交还流程。

唯一索引限制每台 installation 同时只有一份未释放租约。商店、卖家库存、报价与首次成交、地区统计、排名空闲数和准入申请共用 `online_client_supply.availability`。当设备已挂牌、未占用、未暂停接单、签名确认独占管理且最近十分钟探测健康时，状态为 `available`；卖家暂停接单时为 `paused`。待完成的退租结算仍占用库存，自租另验 `ownerRental`。卖家可以提前 24 小时收回已租出的 Client（租户违规时可立即收回），按卖家责任退回未使用租金。[供给视图](../../schema/0131_client_market_seller_controls.sql) · [实施与兼容范围](../client-market/client-market-online-client-leasing-plan.md#client-market-design-gaps)

Client 身份登记独立于运行记录。离线超过 `TOKENSWITCH_ROUTER_CLIENT_INSTALLATION_RETENTION_SECS`（默认六小时）且没有活动控制隧道时，Router 在清理事务中先停止挂售，再按租约、退租清理、结算、未结束的 Share 订阅和通知状态判断能否回收。没有阻塞项时同轮回收，有阻塞项时在解除后的下一轮复查。回收保留公钥到原 installationId 的映射、Owner、域名预留与通知事件序号。原密钥可恢复原身份，重连不会自动重新挂售。域名目录的 active/disabled 表示预留生命周期，在线状态以当前反向隧道和心跳判断。

Owner 下架在 Router 事务内立即关闭库存与新订单，不等待 Client 回执。当前租约、财务义务和清理隔离独立保护身份与权限。本机解除挂售锁的意图在租约收尾后执行，离线进入等待重连，不累计发送次数；已下架项有遗留义务时仍参与协调。详见 [身份恢复与离线下架](../client-market/client-identity-recovery-and-offline-unlisting.md)。

上架、授权、延长、撤权和清理的意图都在数据库事务内写入，再由 worker 经 HMAC 控制通道送达。每次重试先读 Client 持久状态和序号。签名回执与正在运行的工作区一致时才开放访问和激活付费合同。退租事务冻结结算时点、撤销租户访问（别名或自身子域名上的租约授权）并关闭其 Share 挂售；Share 的车位撤权和结算使用原有流程。租后财务争议按 terminationId 访问，清理回执绑定租约与物理 installation。

卡片的 30 天在线率按 `installation_online_days` 最近 30 个 UTC 日汇总（旧 Router 回退为 24 小时），运行时长从 installation 首次接入 Router 起算，商店按它从长到短排序。租户邮箱只对卖家、租户本人和管理员可见。市场每五分钟探测工作区，按 installation、租约和 UTC 时段去重写入 `online_client_probes`，月租履约按这些样本结算。Router 约每小时在签名状态请求中要求 Client 刷新硬件快照。[租赁协议](protocol.md#在线-client-market-购买与控制协议) · [租用规划](../client-market/client-market-online-client-leasing-plan.md)

### ④ 跨市场供应商排名

Router 用稳定的公开编号 `mp_*` 归并同一卖家的 Share 每日额度、旧车位、Token 挂售和 Client。身份冲突时暂停归并。公开接口只提供汇总指标和可公开的挂售资料，Token 只显示挂售数量。

`provider-rank-v5` 每 15 分钟原子发布一次。服务质量、有效选择、履约和供给广度占比依次为 45%、30%、15%、10%。同一 Share 的观测和请求按挂售时段和安装归属去重。排名和近 7 天可用率不计平台停机和重启造成的断线。退款、提前退出和实际交付判断仍计入全部断线。每日额度须有实际交付，Token 须在两个 UTC 日付费使用。同一买家跨市场只算一次。至少有 3 位买家和 7 个观测日才获正式名次。TTFT 和 TPS 只展示，官方标记与探索位不影响名次。名次变化只比较同版本。刷新失败保留上次结果，超过 30 分钟标记为过期。详见[供应商排名](../market/provider-ranking.md)。

### ⑤ Market 资金 —— 官方充值模式与平台钱包

Token Market、Share Market 与 Client Market 的价格、余额和账单由 Router 管理。Share 通过 `managedGrant` 的 `upsert` / `revoke` 下发或回收授权。Client 租约因欠费进入回收时，Router 记录截止时间、撤销租户访问并关闭该租约的 Share 挂售。物理反向隧道继续承担撤权、清理和回执。新付费发布、报价与购买使用平台钱包，官方充值模式决定哪些用户可以充值。

| 官方充值模式 | 新付费商品资金轨道 | 说明 |
|---|---|---|
| `disabled`（新部署默认） | 平台钱包（`platform_wallet`） | 不开放新的官方充值；已有余额仍可消费、转账和发行卡密 |
| `shadow` | 平台钱包 | 仅 Router Owner 可通过合格渠道测试官方充值；不限制普通用户的已有余额 |
| `enabled` | 平台钱包 | 通过当前渠道、真实入账和账本 readiness 后开放官方充值；可以关闭或退回测试，再次开放需重新检查 |

卡密市场是唯一的余额交易市场。迁移 142 退役 C2C：仅在所有 C2C 订单结清且无未结对账案件时执行，把争议处理人授权、卖家暂停和下单尝试记录迁入卡密表，打开卡密切换并停用 C2C，压下排队中的 C2C 通知。C2C 表只读归档，账单以 `legacyTrade` 标出旧版余额交易。普通转账与卡密锁单／通用码启用共用转出额度；市场新订单暂停只拦截新钱包购买。原订单完成、取消与对账仍遵循各自证据及冻结规则。旧 Provider 资金运行模块与接口已删除，准入审批拒绝附带旧授信；旧付费商品需显式重新发布，旧付费报价需重报，不自动转换历史资金。

**平台钱包**（`src/market_payments/`、`src/market_wallet*.rs`、`src/market_platform_contracts.rs`、`src/market_finance.rs`、`src/market_provider_finance.rs`、`src/market_commission.rs`、`src/market_earning_conversions.rs`、`src/market_vouchers.rs`；迁移 0053 起，此后的钱包、卡密与 Binance Pay 变更见[迁移历史](migration-history.md)）：

- **账本**：USD 整数复式 journal（1 美分 = 86,400 单位）。每个 Router `user_id` 一个钱包，两个 Market 和所有 Provider 共用；余额、冻结、月租未履约款、Provider 沉淀中／待到账／冻结中的收入与平台费用都能从 journal 逐笔重算。对账器发现不变量破坏时按范围冻结相关资金路径，而不是自动改账。
- **充值**：Owner 在 Settings 配置支付渠道。DujiaoPay（托管收银台或站内直付二维码；API／Webhook 密钥用独立主密钥 AEAD 加密）按 `off → canary → live` 灰度，canary 首笔严格验真入账后自动转正。Binance Pay（迁移 151，`src/market_payments/binance_pay.rs`）支持多个收款账户，每个账户使用只读 API Key 和独立 socks5h 出口；用户支付与美元金额相同的整数 USDT/USDC，按（账户、币种、金额、时间窗口）槽位匹配，不加尾数、不换汇，对不上的到账留给 Owner 核对，退款在平台外处理。单笔支付金额全站固定 1–1,000 美元（`MIN_TOPUP_MINOR`／`MAX_TOPUP_MINOR`），充值维护费（默认 5%，Owner 可设 0–100%，精度 0.01 个百分点）从支付金额中扣除：按 5% 支付 $10 到账 $9.50。报价 5 分钟有效。入账只认事务外的认证查单与链上回执核验（`paid_source=chain`、允许的链与币、确认数、金额不短付）；浏览器回跳和无签名通知都不算付款证明，证据不足的订单进入 Owner 核对。
- **消费余额**：不可提现，也不能自助外部退款；可按精确邮箱免费转给本 Router 已验证的其他用户（默认单笔与 UTC 自然日上限各 5,000 美元，Owner 可调整并可暂停）。
- **固定规则代替用户自管安全**（迁移 121）：高风险资金写入（首次转给某人、≥ 500 美元的转账或卡密交付、Owner 财务写入）以登录密码按请求确认，取代 Passkey 与“收款人同意退回”；所有转账即时到账，旧版 24 小时待到账已退役，遗留记录由后台任务立即到账；新设置的密码立即可用于确认，没有冷却期。用户页不再展示钱包安全或转账纠错设置，Owner 的资金聚合限额与充值熔断移至「设置 → 钱包与支付 → 限额与风控」。保存限额与手动熔断分别校验版本和签名。详见 [钱包安全](../wallet/market-wallet-security.md)。
- **充值固定规则**：同一时间只保留一笔可支付订单（同金额同渠道复用，否则停止旧单，迟到付款照常入账）；买家只有“继续支付/不付了”（`POST /topups/:id/close`），核实由系统自动完成；支付金额全站固定 $1–$1,000，维护费从中扣除；订单 DTO 附 `buyerView`（待支付/确认中/已到账/已关闭）。
- **平台余额页结构**。余额 → 待处理 → 充值／兑卡／转账三个标签（充值默认 $1 或上次金额，预设 $1/$5/$10/$50/$100）→ 账单。卡密市场是独立的顶层页面 `/vouchers/`。导航余额弹窗提供快捷充值和兑卡入口。
- **余额卡密**（迁移 140，`market_vouchers`）：每张卡由发行人余额全额出资并单独记入未兑负债。站内成交转移卡的持有权，通用码只在启用后可兑换。兑卡将面额计入持有人钱包。见[卡密市场契约](../wallet/market-voucher-market.md)。
- **购买与履约**：报价不冻结资金；非试用提交时冻结开通所需金额，Share 授权或 Host 开通成功后才捕获当期款，失败须确认清理完成才释放。试用不冻结，耗尽时若首次支付失败立即回收；Share 试用转换先预留、确认正式授权，再捕获。月租按半开服务区间的可用时间生成履约片段；按日计价的历史服务以约 24 小时滚动预算按健康秒数批量过账。已有付费周期的续费余额不足仍暂停服务，默认第 5 天提醒、第 7 天进入清理终止（`TOKENSWITCH_ROUTER_MARKET_SUSPENDED_TERMINATE_DAYS`）。服务未履约款和争议补偿只回到钱包，不提供余额对外退款。
- **Provider 收入**：只由买家已扣款且已履约的服务生成，按冻结费率扣除平台服务费。净收益在 `max(buyer_debited_at, fulfilled_at) + 7 天` 后自动 1:1 计入本人平台余额，不需要手动确认，不再扣费。冻结或异常款项保持原有隔离，解除后自动重试；余额可用于服务消费、邮箱转账或发行卡密。外部提现、地址管理和手动收益转入已退役，历史账本证据只读保留。完整规则见 [收益自动到账契约](../wallet/market-earnings-automatic-credit.md)。
- **权限与应急**：财务模式、暂停开关、渠道凭据、手动入账／外部退款冲正、严重 case 结案只允许 Router Owner，其他管理员只读或处理非严重事项。「暂停新钱包订单」与「暂停新充值」是独立开关，用于事故处置，不影响既有合同履行、回调与对账。
- **页面**：平台余额 `/account/wallet/`、站内付款核对页 `/wallet-checkout/`、Provider 设置 `/account/provider-settings/`（供应商收入整合于 `#income`）；Owner 在「设置 → 钱包与支付」管理渠道、维护费、转出限额及卡密策略（含争议处理人授权），在「设置 → 市场与计费」管理租用规则和 Provider 平台服务费。「运维 → 财务处理」提供卡密订单与库存、卡密卖家（暂停／恢复出售）和 Client 退租工作列表。Owner 可授权其他现任管理员处理卡密订单争议，当事人永远不能自裁。买家额度、未付款冷却与虚假付款限制只看卡密历史。

生产状态：代码已接线。当前钱包行为以 [平台钱包当前契约](../wallet/market-platform-wallet.md) 及专题权威文档为准；真实商户影子验收和生产切换属于部署侧验收，不能把本地 fixture 或代码接线当作生产支付已通过。实施过程与历史验收记录见 [平台钱包实施历史](../history/market-platform-wallet-implementation.md)。

**旧支付退役边界**：商家专属充值、授信、预存、账单声明确认、旧版商家 Binance 自动到账（迁移 37–48，与迁移 151 的 Binance Pay 平台充值无关）、收款资产和旧月租运行模块已移除。已发布基线和迁移不修改；旧金融证据不自动迁成余额，也不删除历史 journal。迁移 87 只分离业务联系方式，不复制支付方式。详见 [市场支付清理契约](../history/market-wallet-retirement.md)。

USD 是唯一记账资产；人民币每 15 分钟按验证后的汇率近似展示。独立 GET /v1/market/config 返回来源、时间及新鲜度，不依赖支付渠道或充值模式。

### Router 联邦 —— 横向扩展

未来外部容量消费者将以 Gateway 身份按 Router 分别注册，并通过版本化 grant 读取该 Router 的 Share capacity、查询已授权 headroom、反馈已授权 Share 的运行状态或使用签名 proxy。当前 grant contract 尚未形成，普通 Share 可见集为空并整体 fail-closed。observation 只允许保存 Gateway principal、已授权 Share/model、状态、延迟、token 数和地域；不保存下游用户/API key、USD 价格、余额或 settlement。Gateway 不跨 Router 共享 Router-local session。

| 表/入口 | 主体 | 认证/状态 |
|---|---|---|
| `router_gateways` / `/v1/gateways/register` | 单个 Router 上的 Gateway 公钥身份 | 公开基础注册；当前 owner email 为本地审计字段 |
| `/v1/gateway/*`、`/_gateway/proxy/*` | Gateway capacity adapter | Ed25519 signed headers (`x-cc-gateway-*`)、timestamp、nonce、body SHA-256、scope |
| `gateway_request_observations` / `capacity_request_observations` | 中性 observation 写入与兼容读取面 | 仅 Gateway source；不含旧 Market identity、价格或 settlement |

旧 `router_markets`、Market host/session/proxy 和 `/_market/proxy/*` 已从 active path 退役。Migration 19 创建并校验临时不可写 archive；migration 21 在再次校验后物理删除全部旧 live/archive 表，只保留不含身份的聚合 retirement receipt。

---

## 3. 隧道数据路径

```
浏览器 / CLI
  → Cloudflare
  → axum (:80)
      ├─ <share> host → proxy_handler
      └─ api host → user_model_proxy_handler → proxy_handler
  → subdomain_for_host()  剥离 tunnel_domain 后缀    src/proxy.rs
  → ProxyRegistry.routes 查表
  → reqwest 请求 127.0.0.1:<临时端口>
  → 双向字节桥 ↔ SSH forwarded-tcpip               src/ssh/bridge.rs
  → tokenswitch-client → 真·上游供应商
```

**路由表**是子域名到逻辑路由的映射:

```rust
routes: Arc<RwLock<HashMap<String, LogicalRoute>>>
```

`LogicalRoute`(`src/proxy.rs`)用三段式管理连接世代,支撑无损切换:

| 字段 | 作用 |
|---|---|
| `active: Option<RouteEntry>` | 当前生效的后端 |
| `candidates: BTreeMap<u64, RouteEntry>` | 已注册但未提升的连接,按世代号排列 |
| `draining: BTreeMap<u64, RouteEntry>` | 老连接排空中,上限 5 分钟 |

路由处于 `Reconnecting` 状态时,新请求经 `watch` channel 最多阻塞等待 3 秒(`ROUTE_RECONNECT_WAIT_TIMEOUT`),每条路由最多 128 个等待者,超时返回 `503 tunnel-reconnecting`,而非立即 502。

响应体由独立 pump 任务经容量为 8 的 channel 流式透传，`ProxyResponseLifecycle`（`src/proxy.rs`）持有并发许可与流量记录直至流关闭。首个事件、空闲与最长生命周期超时分别为 120 / 900 / 7200 秒。SSH 侧的双向桥另有写阻塞与半关闭空闲各 300 秒超时。

同一条 SSH 隧道上的图片、日志同步和健康检查共用一条 TCP 连接。为减少大响应在慢链路上阻塞新通道确认的时间，Router 给每个新通道的初始接收窗口为 24 KiB。后续窗口目标按会话内实际收到的 SSH DATA 调整，750 毫秒内收满一个目标窗口就翻倍，最大为 2 MiB。采样耗时达到 1.5 秒时，目标回到 24 KiB。已发给 Client 的窗口额度无法撤回。

SSH 转发通道建立超时（默认 15 秒）时，Router 立即断开该通道的本地 TCP 连接，不转发或重试该请求。若同一隧道还有其他桥接连接，Router 保留原通道的确认等待和并发许可，每隔一个观察周期检查收到的 DATA 字节数。周期取通道建立超时与 30 秒的较小值。只要字节数仍在增加就继续等待，额外等待最多 180 秒。SSH 心跳和通道管理消息不计入进度。迟到的成功确认会立即触发通道关闭，迟到的拒绝也会结束等待，两者均释放许可。若一个周期内没有进展、达到等待上限、其他桥接连接全部结束或 SSH 会话报错，Router 会回收异常隧道。显式关停无需等待。

> **已知行为**:排空窗口内新老两条 SSH 连接可同时为同一子域名转发流量。这是优雅轮换的设计取舍。

---

## 4. 认证与准入

### 用户登录与密码救援

网页和 Client Web 的登录验证码共用发信流程。单次邮件请求总超时为 15 秒，不自动重试。邮件未配置、发送失败或超时都返回 503 `email_code_unavailable`。响应不含服务商原文、邮箱、密钥或账号状态。失败不写入验证码记录，不触发新的冷却，也不作废之前仍有效的验证码。超时后才送达的那封邮件里的验证码无效。登录框和 `/client-login/` 的处理一致：首次发送失败时提供「用密码登录」链接并保留邮箱；重发失败时回到输码页，提示之前的验证码仍可用。

冷却中返回 429 `email_code_cooldown`，`details.retryAfterSeconds` 给出还需等待的秒数。邮箱、认证来源或 IP 达到发送上限时返回 429 `email_code_rate_limited`。验证码错误返回 401 `email_code_invalid`，过期或找不到返回 401 `email_code_expired`，输错次数过多返回 429 `email_code_attempts`。这些错误保留原英文 `message`，登录框按错误码显示中英文提示。

Router 默认邮箱验证码登录，可选密码登录。`store::password_auth` 使用 Argon2id（64 MiB / t=3 / p=1），限制两个并发计算任务，并在计算前持久化邮箱、来源、设备与全局尝试预算。网页改密和本机 CLI 共用版本校验事务，更新密码哈希、撤销全部旧 Session（含 refresh 宽限）、记录审计，并在 `market_notification_outbox` 写入一条 `login_password_changed`。入队失败时事务回滚。改密不改变 API Token、角色或资金。

`user_sessions` 保存真实认证方式、原始邮箱验证时间和登录事件 ID。刷新仅继承这些事实，不续期最近 10 分钟的邮箱证明。旧 Session 不追认新证明。Session 解析和 refresh 使用权威数据库写事务检查 `auth_version`，包括 Turso 委派到主库的事务读取。

`user_cli` 通过受限本机 Unix socket 在线管理任意已有用户；只有 root／服务 UID 可用。显式离线模式复用进程锁和项目数据库层，不运行迁移、不建用户、不自动回退写库。每次设置或修改密码，本人的铃铛都会保留一条通知。邮件和已启用的 Telegram 使用英文，发送失败不回滚改密。再次改密会停发此前尚未发出的通知。详见[密码登录与本机管理](password-authentication.md)。

### SSH 面

见 [协议文档](protocol.md) 第 5 节。要点:仅一次性密码认证、用户名必须为 UUID、无 shell / exec / sftp、只放行 `tcpip_forward`。

每份 SSH 凭据只能登录一次。Client 控制台或 Share 通道登录后若在激活前断开，在凭据仍有效时用同一 `rotationId` 和相同的通道信息再次申领，Router 会换发新凭据。

### 分层限流

| 层 | 结构 | 存储 |
|---|---|---|
| 注册准入 | 全局 / 来源 / 公钥三级 TokenBucket | 内存(`registration_admission.rs` `LimiterState`) |
| 新身份配额 | 10 分钟 / 小时 / 日 滑窗 | 业务 libSQL(重启不重置) |
| 未绑定 Owner 水位 | 默认 50000,达到后暂停新身份准入 | 业务 libSQL |
| 请求并发 | Share 级租约表 `ShareRequestRegistry`,加免费 Share IP 与图片任务两个 `KeyedConcurrencyLimiter` | 内存(`proxy.rs` `ProxyRegistry`) |
| API 密钥查验 | 每地址可突发 20 次失败，每 3 秒恢复一次。相同错误缓存 60 秒，近期成功的密钥始终重新查验 | 内存(`abuse.rs`) |
| Share 级滥用 | 同一 Share 10 分钟 10 次违规 → 封禁 1 小时 | 业务库 `share_client_bans`(`ShareAbuseTracker`) |
| 请求体体积 | 三档上限:普通 10 MB / 视频 32 MB / 图片 48 MB(可配置) | 内存缓冲上限(`proxy.rs` `proxy_request_body_limit()`) |

请求体体积不是速率限制。`proxy_request_body.rs` 为统一 API、Share、Gateway 和图片/模型封禁前置检查提供一次读取、共享缓存及全局内存准入。三档大小由 `TOKENSWITCH_ROUTER_PROXY_{,MEDIA_,IMAGE_}REQUEST_BODY_LIMIT_MB` 配置；默认首字节/有效数据空闲/上传硬时限为 30/30/300 秒，有进度的长历史上传可以超过 30 秒。旧 `REQUEST_BODY_TIMEOUT_SECS` 保持总时限别名语义，新 `REQUEST_BODY_MAX_DURATION_SECS` 优先。

请求体读取与有界 JSON 检查发生在 Share 并发准入之前，大小超限 413、读取/长度错误 400、超时 408、内存或解压容量不足 503，不能据此给账号记故障或换账号。缓冲容量、扩容复制、解压工作集、JSON scratch 和图片重写结果受共享预算约束；lease 跟随 `Bytes` 的最后一个副本及转发生命周期释放。JSON 路由仅检查有界解压视图，常规转发/签名仍使用原始 wire bytes。Responses 请求入口各阶段和隧道流的首块、结束耗时以 DEBUG 级别记录为 `Responses ingress timing`。配置迁移与验收见 [运行手册](../operations/runbook-ingress-body-timeouts.md)。

普通 HTTP/1 请求提前返回时，`src/http_listener.rs` 会在发送响应前逐块读完并丢弃处理函数已放弃的请求体，避免前置代理仍在上传时因连接重置而丢失原始错误。每次最多丢弃 64 MiB，块间最多等 5 秒，总计最多 30 秒，全站最多同时处理 256 个，未能读完或遇到尚未开始读取的 `Expect: 100-continue` 时会加上 `Connection: close`。入口保留代理层已有的关闭指示，不接管其他任务仍在读取的请求体，也不干预 HTTP/2、101 升级和成功的 CONNECT。

Router 转发到 Client 时,会在签名头旁再写一个**不参与签名**的 `x-tokenswitch-ingress-body-limit`(十进制字节,值 = 该请求命中的档位),Client 取 `min(本地上限, 声明值)` 作为本次 ingress 的生效上限。因此:

- 该头不必签名——伪造只能把上限压低(伪造者自伤),抬不高 Client 的本地配置;`is_internal_share_context_header()` 还会剥离来自公网的同名头。
- 两端可独立升级:旧 Client 忽略该头、沿用自身硬编码值;旧 Router 不发该头,新 Client 回退到历史默认值(普通 2 MiB / 视频 32 MiB / 图片 48 MiB)。
- 新版 Client 的本地上限默认取 Router 允许的最大档位(64/256/256 MB),所以默认由 Router settings 决定实际天花板;卖家可在 `server.json` 的 `requestBodyLimits` 或 `TOKENSWITCH_{,MEDIA_,IMAGE_}REQUEST_BODY_LIMIT_MB` 中主动收紧。

Router 侧并发只按三类键限制:`share_id`(Share 并发池)、免费 Share 的真实用户 IP(默认 1)、每个 Share 的图片任务(同时最多 1 个)。按用户邮箱的并发由 Server 的 email grant 执行,Router 只识别并映射其稳定错误码。

> **已知限制**:内存 TokenBucket 无持久化,进程重启即清零。业务库侧的新身份配额能兜住真正的身份创建,但尝试洪水本身在重启瞬间不受限。

### 真实客户端 IP

`src/cf.rs` **不调用任何 Cloudflare API**,它只硬编码 Cloudflare 的 IPv4/IPv6 网段(`cf.rs` `CF_IPV4_CIDRS` / `CF_IPV6_CIDRS`),用于判断 TCP peer 是否为 CF 边缘节点。

- peer 是 CF → 信任 `CF-Connecting-IP` / `CF-IPCountry` / `CF-ASN`
- peer 非 CF → 回退 socket peer IP

这防止伪造头绕过免费档限流(`client_meta.rs` `extract_client_metadata()`、`proxy.rs` `trusted_asn_header()`)。

### 请求审核

`src/request_moderation/`（迁移 154）在 Direct Share、统一模型入口、图片与 Gateway 各入口转发前检查请求：本地规则，加可选的 OpenAI 兼容审核模型。模式为 `off`（默认）／`observe`／`enforce`，分类可单独覆盖；`enforce` 命中时返回 400，错误码 `tokenswitch_content_policy_blocked`。事件、申诉与公开的 30 天违规计数存于 `request_moderation_*`。Owner 在「设置 → 站点与访问 → 请求审核」配置，在「运维 → 请求拦截」处理事件与申诉。

### Agent 识别

统一模型入口只按原生请求指纹识别 Agent CLI（`src/agent_detect/`，详见 [agent-routing.md](agent-routing.md)）。鉴权后，只有 `route` 模式下唯一匹配的指纹能选择同一用户的 Agent 规则组。其他请求使用默认层。各实例每 10 秒刷新 Owner 策略。

---

## 5. 数据层

业务库与 metrics 库分离。业务 schema 由冻结 baseline 与顺序 migration 管理，清单以 `src/schema.rs` 的 `MIGRATIONS` 为准（逐条说明见[迁移历史](migration-history.md)）。

使用本地文件库时，每日额度 Share、Token 市场和在线 Client 列表等页面通过 `AppStore::read` 复用独立只读连接，每次读取都开启新的事务快照。每个业务库同时最多执行 4 个读取，其余排队，最多保留 4 个空闲连接，下次取连接时关闭已空闲 60 秒的连接。登录校验仍走主连接，下单时在主锁内重新核对权限和余量。

**数据库模式**:

- `local` 使用独立的本地 libSQL 文件和 WAL。启动 10 分钟后开始按文件时间检查，相隔 24 小时保存一份每日备份。已有库需要升级时，`schema::apply_with_hook` 在校验通过、第一条待执行迁移之前同步备份一次。新库和无待执行项的启动跳过钩子。失败会记录原因并继续升级。
- `database_backup` 在阻塞线程用单独的 SQLite 只读连接一次复制全部页面，不拿业务库连接锁。副本改用 DELETE 日志，通过快速检查和压缩解压校验后才发布到 `<data_dir>/backups/`。每日留 7 份，手动和升级前各留 3 份。手动备份不影响每日备份的计数和时间。只备份业务库，密钥需另存。离线恢复见[数据库备份与恢复](../operations/runbook-database-backup.md)。
- `database_backup::offsite` 是本地库可选的独立上传任务。设置、本站编号、Ed25519 私钥、确认过的完整主机公钥和上传状态原子写入 `<data_dir>/offsite-backup.json`（0600）。首次握手在登录前中断，管理员核对指纹后再次连接。用 SFTP 传输，不执行远程命令。每站独占目录，按编号核对归属。只传数据库，文件未加密，密钥需分开保管。
  - 「测试并保存」用本机最新成品的大小按上传规则试算总量。只要新上限能容纳备份机上最新一份、新文件及受保护的未来日期成品，就允许把上限调到当前总量以下。测试小文件只参与磁盘空间检查。保存时只清理本站临时文件，超额成品留到下次上传前清理。
  - 首次只传最新成品，后续按时间补传。上传前按总量上限从最旧的成品开始列出待删文件，保护最新一份。检查剩余空间时计入这些文件和本站临时文件的大小。仍放不下整份新文件和额外的 1 GiB 时，只清本站临时文件。读回校验通过后改名，再按类别和份数清理。
  - 读写串行。若 SFTP `VERSION` 声明 `limits@openssh.com` 版本 1，每条连接查询一次。读写块大小取 255 KiB、读上限、写上限和包长上限减 1 KiB 的最小值，零值表示不限。未声明、回复格式错误或算出的块不足 1 KiB 时用 32 KiB。收包上限为 262144 字节。
- `turso`:Turso Cloud Embedded Replica,本地读、远端委派写,周期拉取远端 frame。未启用 offline writes,远端不可用时写操作失败并将健康状态置为 unavailable。
- metrics 始终通过独立本地 `libsql-rusqlite` 文件存储,不进入 Turso。除采样表外,持久化事故、transition、投递 outbox/attempt、渠道测试和 source-event 去重也位于该文件；清空 metrics 采样不会清理这些事故表。
- 开启 metrics 时，Share 签名推送、补拉和 Gateway 上报在各自的业务事务中把每个已接受版本的指标字段写入 `metrics_usage_outbox`。业务 ACK 代表日志与待同步记录已提交。后台每批最多读取 96 条，指标库事务提交后仅确认本批序号。失败时退避重试，进程重启可以继续。相同请求按 ID 幂等合并，后到的未定用量不能覆盖已确认用量。队列沿用业务日志保留期。
- Share 推送、补拉和日志补写从主库 `shares` 按批取当时的子域名。补写时 Share 已删除或没有子域名就留空。同一请求已有子域名时保留原值。
- 代理在途计数、转发尝试序号和代理终态来自当前 Router。终态通过容量 2,048 条的内存队列批量写入。队列满时增加 `proxyDropped`，进程退出可能丢失尚未写入的代理证据。签名日志和 Gateway 上报有独立的持久队列。
- 新建或升级指标库时，后台按业务表行号从新到旧扫描一次 Share 与 Gateway 日志，按 metrics 保留期回填。游标与对应批次在指标库同一事务提交。管理员清空采样时，会在同一事务中删除采样、LLM 指标和 Token 市场的路由记录（`token_route_decisions`），停止历史回填并记录清空秒。开始时间不晚于该秒的请求即使迟到也会被过滤。升级前的旧库没有保存清空时间，首次回填无法识别当时已清空的区间。
- 主机采样只由后台更新基线。网络速率和进程 CPU 按单调时钟差计算，进程 CPU 的 100% 表示一个逻辑核。磁盘历史保留数据目录所在各挂载点，概览和告警按占用率最高的挂载点判断。采样和快照读取 Client 状态时最多等主库锁 3 秒。超时跳过该次 Client 数据，保留已有的 `client_metrics_unavailable` 事故，不新开也不关闭。查询报错仍按原规则告警。主机和 Router 样本照常保存，其他可判断的告警继续检查。趋势缺桶返回空值，进程标识变化时累计计数重新建立基线。
- `GET /v1/admin/metrics/snapshot` 的 `unavailable` 给出失效数据源，`projection` 包含待同步量、最早排队时间、连续与累计失败、最后成功检查与写入时间、回填状态及代理队列计数。没有流量时检查时间仍会推进。LLM 投影落后或回填期间，服务告警暂停用不完整数据判定恢复。事件历史从 `alert_transitions` 读取，按 transition ID 区分相同时间的多起事故。


**连接模型**。业务读写共用一个 `Arc<DatabaseLock>`。它封装原有的 `tokio::sync::Mutex<Connection>`，由 Tokio 负责排队和唤醒。外键开启，`busy_timeout = 5000ms`，local 模式额外启用 WAL。同步 facade 在专用 Tokio runtime 执行 libSQL async I/O，保持现有 store 的同步 SQL 边界。Turso 周期同步通过独立的 database handle 运行，健康快照通过共享原子状态读取，两者都不获取业务连接锁。

**落盘规则**。local 模式的业务库保持 SQLite 默认的 `synchronous=FULL`，每次提交都等磁盘写完，余额和订单在断电后不会丢。唯一的例外是隧道续租 `renew_lease`，它的两段写入通过 `DatabaseGuard::write_at_risk_on_power_loss` 临时改为 NORMAL，只写 `request_nonces`、`installations`、`leases` 和 `installation_client_tunnels` 的续租编号、最近在线与到期时间。断电可能丢掉最后几次续租，但那时隧道已断，Client 会重新申请租约。进程崩溃不会丢。该方法只接受同步闭包，拒绝在事务里调用，结束时一定改回 FULL 并读回确认，改不回就终止进程。别处要用，必须写明写了哪些表、丢了会怎样。

独立统计库使用 WAL 和自动检查点，指标和告警各复用一个空闲连接，告警连接开启外键并保持 `FULL`，先提交投递认领再发送通知。指标写入使用 `synchronous=NORMAL`，进程崩溃不会丢失已提交的统计，断电可能丢失最近几笔。

**Router 自己的请求编号**。健康检查、请求日志补拉、Share 运行状态和模型目录由 Router 签名后经公网隧道地址发出，再由同一进程验证。编号只记在内存（`ctl_client::TunnelGets`），签名和 5 分钟时间窗通过后取走一次，最多 10,000 条，满了清最旧的。重启前发出的请求会得到 404，下一轮重发。直连 Client 的请求和 POST 不登记。Client 发来的签名请求仍用 `request_nonces` 查重。

**Schema 策略**:仅支持全新环境。空库首次启动在 `BEGIN IMMEDIATE` 事务中安装 `schema/0001_baseline.sql`,随后写入版本与 SHA-256 checksum。非空且没有迁移元数据的旧库、未知版本和 checksum 不匹配都会拒绝启动,不执行历史探测、补列或数据迁移。

**baseline 不可再修改**:已部署的库都记录了 `schema/0001_baseline.sql` 的 SHA-256,改动该文件会让所有既有库以 `database migration 1 checksum mismatch` 拒绝启动,同时使自升级在 `check-db` 自检阶段静默失败。任何后续 schema 变更只能新增 `schema/00NN_*.sql`,`src/schema.rs` 的 `baseline_checksum_stays_frozen` 测试钉死了该文件的 checksum。

**Turso 运行约束**:只支持单个可写 Router 实例,不包含 leader election 或多写协调。`/v1/healthz` 暴露模式、可用状态、最近同步/失败时间、连续失败次数与同步 frame 数；远端故障时返回 503,但不向调用方暴露底层连接错误或 Token。

### 表分组

| 域 | 代表表 |
|---|---|
| 身份与隧道 | `installations`、`leases`、`tunnel_route_heads`、`shares`、`installation_client_tunnels` |
| 计量 | `share_request_logs`、`gateway_request_observations`、`capacity_request_observations`(兼容视图)、`image_generation_*`;`llm_request_metrics` 位于 metrics 库 |
| 健康 | `share_health_checks`、`installation_health_checks`、`share_model_health_state` |
| 平台钱包与 Provider 收入 | `market_finance_control`、`market_wallet_accounts`、`market_wallet_holds`、`market_journal_transactions`、`market_journal_postings`、`market_journal_seals`、`market_payment_channels`（含 revisions／settings）、`market_topup_*`、`market_platform_contracts`、`market_platform_periods`、`market_delivery_slices`、`market_provider_earning_lots`、`market_provider_earning_holds`、`market_payout_*`、`market_wallet_policy`、`market_wallet_transfers`、`market_earning_wallet_conversions`、`market_commission_*`、`market_service_disputes`、`market_notification_outbox`、`market_finance_reconciliation_cases`、`market_finance_audit_events` |
| 旧 Provider 资金轨道（baseline 遗留，只读归档，运行代码不再写入） | `supplier_billing_profiles`、`market_credit_accounts`、`market_service_contracts`、`market_service_intervals`、`market_accrual_entries`、`market_invoices`、`market_invoice_lines`、`market_payment_declarations`、`market_payment_receipts`、`market_payment_intents`、`market_prepaid_*`、`market_funding_*`、`market_recurring_*`、`market_billing_*`、`market_credit_restrictions` |
| 卡密市场与 Binance Pay | `market_voucher_*`（policy／batches／listings／orders／cards／events／receipts 等，迁移 140 起）、`market_binance_pay_accounts`／`_orders`／`_slots`／`_transfers`／`_payers`（迁移 151）；C2C 表由迁移 142 只读归档 |
| 请求审核 | `request_moderation_*`（迁移 154：设置、规则、事件、申诉与公开违规计数）；`moderation_hits_v2` 记录每次命中的规则及其正式或试运行修订（迁移 161） |
| Client Market | `online_client_listings`、`online_client_leases`、`online_client_operations`、`online_client_probes` |
| 站内 Token 市场 | `token_market_*`，含商品、API 规则、卖家挂售、专用 Key、订单、用量证据、时段和核验。钱包凭证仍由本站统一账本保管 |
| 联邦与市场 | `router_gateways`、`share_market_listings`、`share_market_seats`、`share_market_subscriptions`、`share_plan_changes`、`share_addon_orders`、`share_rental_alerts`。旧 registry/live/archive 表均已由 migration 21 物理删除 |
| 租用接入引导 | `share_rental_onboarding`、`client_rental_onboarding`（迁移 163、164：买家首次接入的里程碑事件） |
| Share 保存围栏 | `share_free_access_intents`、`share_subdomain_intents`、`share_model_filter_intents`、`share_settings_edit_tombstones`（迁移 158、159：开启公开免费和改地址前的十分钟预留；模型名单发布或对账完成前暂停报价与下单；已放弃的设置编辑） |
| Free Share 防护 | `share_protection`、`share_user_blocks`、`share_protection_events`（迁移 165：Router 本地记录，Client descriptor 同步不会覆盖；Share 换 Owner 时清空） |
| 市场供应商身份与排名 | `market_provider_profiles`、`market_provider_aliases`、`market_provider_identity_events`、`market_provider_share_windows`、`market_provider_effective_selections`、`market_provider_rank_generations`、`market_provider_rank_entries` |
| 通知 | `installation_notification_state`、`client_notification_events`、`client_notification_runtime`、`notification_deliveries`、`notification_delivery_items`、`notification_delivery_attempts`、`user_notification_channels`、`telegram_bot_runtime`、`telegram_bind_tokens`、`telegram_inbound_updates`、`telegram_poll_cursors`、`bark_binding_attempts`、`bark_provider_runtime` |
| 运维告警信号 | `operator_alert_signal_outbox` |
| 聊天 | `chat_rooms`、`chat_messages`、`chat_visits`、`share_presence_state`、`client_chat_system_outbox`、`chat_rate_limit`、`chat_email_events`、`chat_email_deliveries`、`chat_email_delivery_items` |
| 认证 | `users`（含用量卡片公开开关与 auth version）、`user_sessions`、`user_api_tokens`、`email_login_challenges`、`user_password_credentials`、`auth_password_attempts`、`auth_password_events`、`auth_password_notifications`、`user_login_devices` |
| 用户模型路由 | `user_model_routing_profiles`、`user_model_routes`、`user_model_route_candidates`（按 priority 排序的备选 Share）、`user_model_routing_agents`（各 Agent 规则组的开关）、`user_model_route_events` |
| Share 收藏 | `user_share_favorites`（迁移 176：按会话邮箱保存的 Share 星标，不级联删除，读取时与 `shares` 连接） |
| Agent 识别审计 | `agent_capture_sessions`、`agent_capture_signatures`、`agent_capture_signature_users`（迁移 138、167、174、194） |

### 账户用量（Provider / Consumer）

`/account/usage/` 按登录邮箱展示近 24 小时、7 天或 30 天的用量。小时标签用浏览器本地时间，日桶按 UTC 日计。

- **我使用的**走 `GET /v1/me/usage/consumer`。按邮箱读 `share_request_logs`，排除健康检查、重复的 Gateway 观测和请求 ID 命中 Token 市场尝试或订单的日志。用登录邮箱对应的用户 ID 读 `token_market_orders.buyer`，每个已结算订单按 `started_ms` 计一次。先取合同 `decision_json` 的 `usage`，缺失再取 `usage_json`。中断但有用量也算。订单按合同 `terms_json` 的 `tier` 估值，JSON 无效或档位缺失时用标准档。来源分为 `byShare` 和可选的 `tokenMarket`。后者的实付 `paidUsdMicros` 由累计的 `paid_units` 按钱包单位换算，不含已退款订单。退款订单仍计入用量和估值。
- **我提供的**走 `GET /v1/me/usage/provider`。只查登录邮箱名下的 Share，保留空闲的 Share。按请求 ID 和 Share 匹配网关观测，观测没用量时用日志补齐，其他日志各计一次。安装实例和 Share 下的调用方表保持原样。
- **估值**沿用[订阅用量](../share/subscription-usage.md#用量怎么算)的小时价格，按请求实际模型、供应商、档位和单次上下文折算。金额用微美元字符串。总额和趋势分别列输入、输出、缓存读和缓存写。部分缺价时 `usdMicros` 为下限，`unpriced` 为真，`unpricedModels` 列出缺价模型。全无价格时金额为 null，仍显示 Token。消费视角的实际花费看平台余额。供应视角的收入看供应商中心。
- **次数**中，`requests` 只数有用量的请求。`emptyRequests` 只数没有用量且 HTTP 状态码至少为 400 的请求。成功但没报用量的请求不算失败。
- **查询**用时间和行号翻页，每页最多 512 行。消费总览和供应总览各用一个只读事务，按安装取价目，按 Share 取绑定。供应总览在同一事务里先查归属，再读日志和网关观测。只读连接打开失败只影响用量页。公开卡片和全站统计仍在页间释放主库锁。

#### 我提供的 · 谁在用

`GET /v1/me/usage/provider?period=7d` 默认查7天。响应标记为 `private, no-store`，服务端按登录邮箱和周期缓存60秒。只返回用量汇总和失败分类，不返回请求内容、原始错误、工具名、会话编号或会话数。

- 去掉调用方邮箱两端的空白并转成小写，跨 Share 合计。`split` 分为自己 `owner`、其他人 `others`、Token 市场 `tokenMarket` 和没记名的 `unnamed`。市场买家合成一行。网关请求即使能匹配日志也不推断身份。每组的 `count` 是调用方行数。
- `people` 是按金额、失败次数和最近请求时间各取前100名的并集。`peopleTotal` 含未列出的人。`peopleRest` 汇总其余人的人数、请求数、Token、金额、失败和取消。列表加上剩余合计，与四组之和及总览一致。
- 每行的 `lastMs` 记录最后一次请求时间，`daily` 和总览的小时或日期一一对应。`shares` 最多10个，含失败次数。`models` 最多5个。`sharesRest` 和 `modelsRest` 是各自剩余的个数。
- 状态码至少400时，499或明确由请求方取消的计入 `cancelledRequests`，其余计入 `failedRequests`。有用量的失败同时计入 `requests`。只有失败也列出。网关缺状态码时看匹配的日志，都缺就不判失败。
- 每人的 `failureReasons` 先认明确代码，再看状态码。并发满或暂时排不上归 `busy`，额度用完归 `quota`，没开放或401、403、404归 `denied`，其余429归 `limited`，其余4xx归 `request`。明确超时或504归 `timeout`，其余5xx归 `upstream`，其他失败归 `other`。

#### 我使用的 · 对话和等待

消费总览、对话列表和明细只认登录邮箱，响应标记为 `private, no-store`。周期 `period` 支持 `24h`、`7d` 和 `30d`，默认 `7d`。供应视角、公开卡片和全站统计都没有对话、缓存没命中和等待数据。

- `GET /v1/me/usage/conversations?period=7d` 和总览共用一份 60 秒缓存。同一邮箱、同一周期只算一次。按金额、最近请求时间、总等待各取前 100，去重后放进 `items`。`total` 包括未列出的对话。`rest` 汇总其余对话数、请求数、Token 和估值。把列表、`rest` 和 `tokenMarket` 相加，就得到总览的请求数、Token 和估值。Token 市场的对话在市场用量页看。
- `GET /v1/me/usage/conversation?period=7d&id=...` 按邮箱和首末请求的开始秒走同一索引，再按编号过滤。明细也缓存 60 秒。`summary` 覆盖整个所选周期，`items` 是三种排序各前 100 条请求的并集。页面一次只看一种排序。失败请求也列出，`total` 含零用量失败，可能多于 `summary.requests`。别人的编号和周期内不存在的编号都返回 404。
- 去掉编号两端的空白后，按 `session_id` 分组。普通编号用 `s:` 加原编号。疑似密钥、自由文本等异常值只用摘要分组，不展示原文。缺编号的合成一行「未归入对话」，标识为 `none`。不保存对话标题或内容。工具沿用日志里的 `agent_key`，缺失时只用匹配已知工具的 `client_family`，冲突或不确定时留空。
- 上文等于输入、缓存读和缓存写之和。平均只算有用量的请求。同一对话、同一实际模型，比较相邻两次有用量的请求。上次上文至少 5 万，这次至少保留 80%，缓存读却不到上次上文的一半，且上次已在这次开始前结束，才估算没命中。按 `started_at_ms` 加 `latency_ms` 判断结束，缺开始毫秒时按 `created_at` 秒的先后判断。
- 取两次上文的较小值，减去本次缓存读。把这部分先从本次缓存写、再从输入移到缓存读，按相同价格、服务档和长上文档重算。原价减去重算价，最低为零。没价格只计次数。没有对话编号不判。这个周期内，本人同一 Share 和实际模型从没报过缓存读时，排除这一组，全无依据时不返回 `cacheMiss`。页面只在有没命中时显示估算。
- `wait` 只累计有用量的 Share 请求。总等待取 `latency_ms`，首字取 `first_token_ms`，最多算到总等待，剩下算输出。缺首字时间时整段记作「没记录」。用时 30 秒以上的请求计入慢请求统计，详情也按这个门槛显示耗时原因。首字至少占一半算等首字久，否则算输出长，缺记录的单列。等待按请求相加，含并行重叠的时间，不含用户本地网络用时。

#### 公开用量

个人卡片的公开开关由 `GET/PATCH /v1/me/usage-card` 管理，默认开启。`GET /v1/public/embed/usage/:user_id` 每次先检查开关，使用稳定的用户 UUID，显示账号邮箱。全站 `GET /v1/public/embed/global.svg` 和 `GET /v1/public/usage/global` 共用 `usage_global`，按日志统计，已有市场尝试，不再加订单。公开接口默认 `24h`，SVG 默认浅色。公开数据使用独立结构，模型和时间桶只含原有 Token 统计，不含金额、实付、来源、请求数或缺价明细。没有个人 JSON 出口。

- **Share 收藏**：`GET /v1/me/share-favorites`、`PUT/DELETE /v1/me/share-favorites/:share_id`；按会话邮箱存在 `user_share_favorites`（迁移 176），每个账户最多 500 个，已删除的 Share 读取时跳过。首页 Share 卡片星标和「收藏」范围页签使用它

### 已知限制

- **单连接全局锁**仍是扩展瓶颈。业务 store 使用主连接时要经过 `self.conn.lock().await`。local 模式的 WAL 无法消除进程内 Tokio Mutex 的排队，Turso 委派写也经过该锁。周期 replica sync 和数据库健康快照不经过该锁。
  - 账目核对和卖家排名通过 `AppStore::read` 读取本地文件库快照。内存库和 Turso 退回主连接。核对每项读完释放连接，排名算完才重新拿锁发布，发布时跳过已合并或删除的卖家资料。
  - `GET /v1/dashboard` 先核验会话，再按访客身份复用响应。匿名访客共用一份，构建完成后保留 4 秒，短于页面的 5 秒刷新间隔。登录用户按认证来源、用户 ID 和邮箱区分，保留 2 秒。进程内最多保留 16 份。同一身份的并发请求只构建一次。用户写操作成功后清空响应缓存，写入前开始构建的结果不能回填。
  - 释放数据库锁后，Router 在 `spawn_blocking` 中为整份首页和可用的补丁做 5 级 gzip 压缩，原文、压缩正文和 ETag 随快照一起失效。客户端接受 gzip 时返回压缩正文和带 `-gzip` 后缀的 ETag，压缩失败或客户端不接受 gzip 时返回原文。整份响应使用 `Cache-Control: private, no-cache` 和 `Vary: Authorization, Cookie, Accept-Encoding`。两种 ETag 及其 `W/` 弱标签都可命中无正文的 304。
  - 首页轮询有 ETag 才同时发送 `If-None-Match` 和 `X-Dashboard-Patch: 1`。未命中 304 时，只有同一身份的旧 ETag 可用且补丁 gzip 后小于整份的一半，才返回带同名响应头的补丁。补丁用 `base` 指明基准，`generatedAt` 更新时间，`set`、`unset` 和 `lists` 分别替换顶层字段、删除字段和重建列表。其余情况返回整份，合并失败时页面清除基准并无条件重取一次。历史只留指纹，按先进先出每身份最多 4 份、全站最多 64 份。写操作不清指纹，写入前开始构建且已返回给页面的快照也保留指纹。
  - 主域无查询参数的首页 `GET /` 在 HTML 到达时尝试先取一次 `/v1/dashboard`。浏览器本地没有 `accessToken`、`refreshToken` 和 `email` 时，按访客先取公开数据，使用 `credentials: "omit"`，不带 Cookie 或 Authorization。有剩余有效期超过 10 秒的 `accessToken` 时，通过 Authorization 请求头发送。其余情况（包括无法读取本地存储）跳过先取。页面等会话核验完成后才取用结果，仅靠 Cookie 登录时丢弃访客结果，按登录会话正常取数。先取仍在途中就等它完成，等待前后都要核对身份，访客须仍无上述三项登录信息。只接收同一登录、同一 Token、正文读完不超过 15 秒的 200 响应。请求超过 10 秒、失败或结果失效时走正常请求和续期流程。取用、丢弃、退出或换号时清除先取记录。换号和中止后丢弃旧请求的结果，页面可见时仍每 5 秒刷新。
  - 每次构建都读取当前在线状态、进行中的请求、近 10 分钟检查和模型健康。Share、授权、租约、绑定和屏蔽在同一次持锁期间读取。最近请求按现存 Share 走 `idx_share_request_logs_share_id`，排除健康检查后按时间和请求 ID 倒序各取 10 条，再按请求 ID 回表并去重。
  - Share 可用率、Share 和 Client 健康时间线、Client 在线及观测分钟数这四项 24 小时统计由全站共享，每 30 秒按需刷新。可用率每次持锁最多读 5 个 Share，其余三项各自持锁，读完一项就释放连接。刷新期间，距上次成功刷新不超过 2 分钟时，其他请求可直接用旧值。超过 2 分钟或没有旧值时，等待刷新结束再复查缓存。刷新失败时沿用旧值，不限时长，没有旧值才报错。
- **单活 Turso 写实例**:当前不支持多个 Router 同时写同一 Turso 数据库；云端不可用时写请求直接失败,没有本地补写队列。
- **`user_api_tokens.token_plaintext`** 仅旧管理 Key 可能保留明文。新建和重置只保存哈希与识别前缀。旧管理 Key 改成只能调用时清空明文，保留原工具的调用能力。旧数据库及备份仍须按密钥保护。见[账户安全](../market/account-market-ux.md#账户安全与-api-key)。
- 健康检查类表使用 AUTOINCREMENT 追加,依赖 `cleanup_expired_data` 清理而非 schema 层 TTL。

### Client 公开聊天室与市场事件

聊天室身份只使用 `installation.id`。每个已验证 Owner 的 installation 最多有一个 active 房间,该 Client 下所有 Share、Share Market 租约和 Client Market 租约的市场事件都写入同一房间；系统不创建 Share 房间或 Share 成员期。

市场事件在原业务事务内写入 `client_chat_system_outbox`。Client 在线状态通知在状态提交后单独写入同一发件箱。Share 离线和恢复逐份留审计，每轮探测结束后按房间归并，首次离线立即说，仍有有效 Share 离线时不报恢复。1 小时内再次断开后不再逐次说，只补充新离线的 Share、单份连续离线满 30 分钟的提醒和全部稳定在线满 1 小时的总结。后台再物化为 `author_kind=system`、`message_kind=market_event` 的不可删除消息。`source_kind + source_event_id + installation_id` 提供幂等键；失败事件指数退避,达到上限进入 dead-letter,不会阻塞后续事件。Owner、Provider、租客和事件 actor 会自动写入 `chat_visits`,因此可在各自入口看到房间与未读数。

当前房主发言时，Router 用保存点将 `chat_reply` 写入 `market_notification_outbox`，按收件人和 `chat_room` 合并，只通知近 30 天在本房间有未删除发言、账号正常且邮箱已验证的最近 50 人，归档申诉房间只通知房主快照所对应的申诉对方。铃铛立即显示，邮件和 Telegram 等 2 分钟后逐渠道核对房主、已读进度和可见回复并现取摘要，同一房间持续未读时两次外发至少间隔 1 小时。

通知服务每分钟按 Client 和供应商账号检查近期使用或挂售的 Share，两个不同半小时格出现登录或凭据错误且其后没有成功，再等 10 分钟才通知主人。同一台 Client 的失效账号合并写入 `market_notification_outbox`，投递前再次核对，限流、额度不足和模型不存在都不会触发。

Client 有心跳但控制台打不开时，通知服务复用市场的判断，满 12 分钟后按主人合并写入 `market_notification_outbox`，每个渠道发送前再核对，平台故障、计划维护和主动停机期间不发。每台 Client 每次故障只提醒一次，最近 5 分钟至少 5 次成功且没有确定失败才记恢复，再次故障距上次提醒至少 6 小时才发。

通知服务每分钟检查手动授权，使用权限稳定 5 分钟后按用户合并开通或停用提醒，只通知已验证的正常账号。手动授权的额度提醒按周期和上限去重，通过 `object_kind=share_access` 与月租区分，每个渠道发送前重新核对授权和用量。

通知服务每 10 分钟用 `client_first_call` 查找近 30 天成功调用至少 3 次、没有其他授权或租用历史的已验证非主人账号，主人查询免费使用人数时也沿用这套判断。关闭免费开放后，状态稳定满 1 小时才合并提醒，有可买的按天出租时发 `share_free_listed`，否则只对近 14 天用过且未收到过出租提醒的人发 `share_free_ended`，每人每份 Share 每种提醒 30 天内最多一次，发送前逐渠道复核。

平台钱包的充值、扣款、余额、Provider 供应商收入不进入公开聊天室,只写入私有的 `market_notification_outbox`(站内通知、邮件与 Telegram)。收款资料与付款凭证随旧商家直付一起退役，baseline 中的 `chat_public_payment_assets` 表不再被写入。后端禁止 API Key、OAuth/Session token、Cookie、Authorization、密码、secret、私钥、SSH/lease 凭据和带凭据 query/fragment 的 URL 进入 outbox，前端渲染前再次过滤。系统消息不创建 `chat_email_events`,只有真人访客消息可触发 Owner 聊天提醒邮件。

---

## 6. 控制平面

Router 需要把 dashboard 上的 share 配置变更推送到 Server。两条路径:

**同步路径**(首选,`src/ctl_client.rs`):复用已建立的反向隧道,直接调用 Server 的 `/_ctl/apply_share_settings`,HMAC-SHA256 认证。延迟从「一个轮询周期」降到「一个 RTT」。

**异步路径**(降级):写入 pending-edit 队列,Server 经 `POST /v1/shares/pending-edits` 拉取、`POST /v1/shares/edit-ack` 确认,并可通过 `GET /v1/shares/edit-events`(Ed25519 签名的 SSE 流)获得即时唤醒。

降级触发条件见 [协议文档](protocol.md) 第 7 节。

Router 从不改写 Server 返回的 descriptor,只做校验;若客户端只部分应用补丁,Router 拒绝落库而非静默持久化(`store::validate_returned_share_against_patch`)。

---

## 7. 后台任务

**工作线程栈预算**　逐层按值等待大型 future 会放大调用方的状态和栈帧。Router 在任务、代理和控制请求的入口装箱，断开请求时仍会立即丢弃正在等待的 future。Tokio 工作线程预留 4 MiB，已有更大的 `RUST_MIN_STACK` 时沿用该值。`src/stack_budget.rs` 用 1.25 MiB 工作线程跑真实路径，并将装箱前的异步函数体限制在 32 KiB。发布时 `scripts/audit/audit-stack-frames.mjs` 检查带符号的 x86-64 文件，每个函数的栈帧上限为 160 KiB。检查报错时，按函数名找到大对象或子 future，把大对象移到堆上，或用普通函数返回 `BoxFuture`，在里面调用 `Box::pin(实际异步函数(...))`，由原调用方继续等待。

Router 拿到进程锁后先续做中断的数据库恢复，成功后才允许打开业务库。`src/run_health.rs` 读取数据目录的 `router-run.json`，再用临时文件改名写入本次启动时间和可用的 Linux 主机启动编号。收到 SIGTERM 或 Ctrl-C 时立即写 `stoppedAt`，所以关停超时被 systemd 强制结束也不算异常退出。首次启动或记录损坏时不推断上次异常退出。读写失败只记日志。

`main.rs` 在监听器绑定后启动下列任务。

| 任务 | 周期 | 职责 |
|---|---|---|
| `database backup` | 启动 10 分钟后每分钟检查 | 本地业务库按需备份，失败后每小时重试，和手动备份互斥 |
| `offsite database backup` | 启动、本机成品发布、设置保存成功或每分钟检查 | 与本机备份分开运行，失败每小时重试，成功保存设置后立即重试。单份最多 6 小时、20 MB/s，停用、保存设置或关机时可取消 |
| `cleanup` | 300s（`TOKENSWITCH_ROUTER_CLEANUP_INTERVAL_SECS`） | 过期数据清理 + 市场主机对账 |
| `database sync` | 按配置 | 仅 Turso 模式：周期拉取远端 frame |
| `Share request watchdog` | 10s | 释放超时未结束的 Share 请求占用 |
| `route health probe` | 30s | 签名检查公网连通性（`/_share-router/health`），Share 公网异常时再直连同一隧道复核 |
| `Share runtime refresh` | 5min | share 运行时快照刷新 |
| `Share catalog refresh` | 30s | 维护最近一小时内被读取过、且所属 Share 在线的 Claude／Codex／Gemini 模型目录缓存 |
| `Share model health` | 30s 唤醒 | 按 UTC 半小时槽领取并执行模型健康探测；槽内已有成功请求的 Share 不探测，已预热的 epoch 延后到槽开始 20 分钟后才领取（[请求验证](protocol.md#81-连通性与模型健康是两套信号)） |
| `Share model health retention` | 启动后 15s，随后每小时 | 与路由检查错峰，清理过期槽位、探测记录和不再被引用的观测，保留 400 天历史和 7 天实时观测 |
| `Share listing usage rollup` | 1h | 重建 Share 挂牌用量汇总 |
| `Subscription usage` | 1min | 重算日志有变化的小时，更新各订阅近 7 天和近 30 天的用量。见[订阅用量与额度](../share/subscription-usage.md) |
| `Market Provider rank` | 启动后至少等 3 分钟，此后每 15 分钟。没有兼容代次时启动即加跑一次 | 单独整理卖家身份，在同一快照计算有效选择和排名，原子发布，失败保留上一代 |
| `Share request log recovery` | 15s | 从在线 Client 补拉缺失的 Share 请求日志 |
| `Resend usage refresh` | 10min | Resend 配额轮询 |
| `metrics collector` | — | 后台主机与客户端采样、LLM 用量批写和历史回填 |
| `Router peer watch` | 每 5 秒读取设置，每个地址 60 秒，失败后 20 秒 | 并行检查站长指定的其他 Router，结果供指标采样判断 |
| `clock health` | — | 以多路 HTTPS `Date` 仲裁主机时钟偏差 |
| `operator alerting` | 2s | Client 信号入库、静默到期、已注册 IM 渠道投递与重试 |
| `client notifications` | 5s | 离线/恢复通知 outbox（邮件 / Telegram / Bark） |
| `telegram bot` | 长轮询 | 用户通知 Bot 的入站半边:消费 `/start` 深链完成账号绑定 |
| `chat email notifications` | — | 聊天邮件投递 |
| `online Client Market` | 3s 唤醒 | 调度到期的五分钟探测，核对签名状态、租约期限、释放与清理回执 |
| `Share Market` | 5s | managed grant、免费期限与 Share 租约状态对账 |
| `Market wallet delivery` | 5s | 处理钱包合同的试用、服务计费、月租续期与余额不足状态。在线 Client 租约由市场任务按合同状态续期或回收 |
| `market payments` | 30s（Webhook 可即时唤醒）；Binance Pay 轮询 3s；网关扫描每 10min 检查一次 | 充值订单对账与补偿查单、Binance Pay 到账匹配、Provider 收入成熟解锁及自动计入钱包、每日／每周孤儿已付单扫描 |
| `Market finance audit` | 启动 5 分钟后首次运行，此后每小时 | 独立于充值对账。每项从快照找出可疑编号，写事务每批最多复查 20 个，确认差异才开单。整页处理成功且原游标未变才推进游标。单项失败会报告核对不可用，其余项继续运行 |
| `market notifications` | 10s；提醒 1h | 投递钱包、Provider 和登录密码变更通知（邮件 / Telegram），处理续费与余额不足提醒 |
| `Market notification tracking` | — | 采集市场通知邮件的 Resend 投递回执（只观测，不触发重发） |
| `USD/CNY market FX` | 15min | 获取并验证 USD/CNY 展示汇率 |
| `USD tariff delivery` | — | 向 Server 下发已发布的 Share 美元等值价目并跟踪 ACK |
| `Router federation` | — | Router 节点发现与对端验证 |
| `password security notifications` | — | 仅处理升级前已排队的改密邮件 |
| `local user administration` | — | `admin/user-password.sock` 本机用户管理通道 |
| `Agent detection policy` | 10s | 刷新 Owner 的 Agent 识别策略 |
| `request moderation` | 30s | 落盘请求审核规则计数并加载其他实例的配置变更 |
| `request moderation writer` | — | 审核事件每批最多 32 条写入业务库。拦截事件优先，入队最多等 100 毫秒；观察事件在队列满时丢弃并计数 |
| `Free Share protection` | 30s（有待处理项时连续处理） | 复核有新活动的公开免费 Share，同一 Share 至少间隔 5 分钟；按防护策略封禁或解除用户，并记录事件 |
| `Agent capture writer` | — | 写入 Agent 识别审计样本 |
| `Router upgrade recovery` | 启动后一次 | 自升级重启后确认新实例健康 |
| `IP blacklist logger` | 600s | 黑名单统计落日志 |

`spawn_background_task` 和独立启动的常驻循环共用任务登记。范围还包括 Token 市场的结算、估价、速度统计、用量比对、停用同步、路由写入及维护，支付服务的子任务，每日额度维护、市场到货提醒、Client 操作恢复、服务器日志维护和首次调试后启动的会话清理。任务在停止信号前返回错误或发生可捕获的 panic 时，登记任务名、时间和原因类别，原文只进日志。正常返回和关停期间的退出不登记。单轮报错后继续工作的任务沿用各自的处理方式。

指标采集（含写入）、告警服务、本机和异地备份任务异常退出后每隔 10 秒重建一次，重建后连续运行 10 分钟就清除该任务的记录。其他任务不自动重跑，以免重复执行未完成的工作。进程重启会清空登记。指标快照的可选字段 `stoppedTasks` 供「指标 → Router」显示任务名和停止时间，无记录时省略。

**关停**:收到 SIGTERM 或 Ctrl-C 后,先向全部后台任务广播停止信号,再停 HTTP 接入并排空最多 30 秒,然后关闭 SSH(最多 15 秒,其中转发任务排空 5 秒);超时的服务任务才会被 abort。随后所有后台任务共用 15 秒期限退出,只有超时者被 abort;Turso 模式最后再做一次 `sync_database()`。

> **已知行为**:后台任务在关停开始时就于下一个 `.await` 处停止。store 方法在业务库锁内同步执行,单次 store 调用的事务不会被切开,但跨多个步骤的工作流仍可能在步骤之间中断,依赖各自的幂等对账在重启后补齐。

### Router 运行日志

`src/router_log.rs` 与标准输出共用 tracing 过滤器。服务启动时先排队，拿到进程锁后由独立线程写入 `<data_dir>/router-log/`。目录权限为 `0700`，文件为 `0600`。命令行子命令不写这些文件。代理日志中的网址参数只保留名称，值统一写为 `_`。写入文件前，`router_log/mask.rs` 还会统一遮住网址参数值、网址里的账号密码、Bearer 和常见密钥，邮箱只留首字母和域名；标准输出不经过这一步。

| 范围 | 当前文件 | 单个文件上限 | 文件数（含当前） |
| --- | --- | --- | --- |
| 警告和错误（默认） | `problems.log` | 10 MB | 3 |
| 全部 | `router.log` | 20 MB | 5 |

轮转时旧文件依次改名为 `.1`、`.2` 等，覆盖最旧文件。队列满时丢行，恢复后补记数量。写入失败时向标准输出提示一次，60 秒后重试。正常停止最多等 2 秒排空队列。

站长在「运维 → Router 日志」可用 5xx 响应的 `errorId` 查找日志中的 `error_id` 和原因。`GET /v1/admin/logs/router` 从新到旧查找，每次最多读取 8 MB。继续查询使用响应的 `nextBefore`，对应文件被覆盖时返回 409。相同范围的 `/tail` 先发送最后 100 行再跟随新行，`/download` 从旧到新流式下载。三者只读取上述文件，独立于启动方式和 Client 上报的日志。

---

## 8. 通知系统

采用 outbox 模式,三阶段循环(`src/notifications.rs`):

1. **reconcile** —— 扫描在线状态,产出离线/恢复事件;推进持久化 baseline,使停用期间的事件不会补发
2. **aggregate** —— 同收件人事件在窗口内（默认 60s）合并为一个批次；风暴检测触发时进一步合并为 digest，并解析账号当前唯一选中的可用渠道，不可用时回落 Email
3. **deliver** —— worker 以 90 秒租约认领批次，按批次自身的 `channel` 经 Resend、Telegram Bot API 或 Bark `/push` 发送

主站或 API 入口曾经可用却连续两次探测失败，或主库停顿满 30 秒时，Router 暂缓判定 Client 离线。常规检查和清理补报都从最后一次心跳与平台恢复时间中较晚的时刻起算（常规默认 180 秒），每次恢复只给一次宽限。入口故障开始后仍有超过半数在线 Client 发来心跳时，说明只是 Router 访问不到自己，不再推迟；故障满 1 小时后，有一个 Client 发来心跳就不再推迟。依据只在内存里，见 `src/store/presence.rs`。

第一次确认离线和恢复时，Client 主人的铃铛和站长告警各通知一次，Client 聊天只发掉线消息。确认恢复后不足 60 分钟再次确认离线时，重开同一事故并通知一次。此后只更新离线或已连回观察中的状态和次数。确认恢复后连续在线满 60 分钟才关闭，汇总次数和累计离线时间。每段时长从最后一次心跳算到恢复后的首次心跳。

从第 2 次掉线起，只有定时检查发现 Client 已处于 `offline` 状态、距最后一次心跳满 30 分钟，才为这次断线额外提醒一次。刚确认离线时或连回后不补发。Router 启动、入口或主库恢复后，沿用邮件通知的宽限期，宽限过后仍离线才发。检查宽限期失败时跳过本轮提醒，在线状态不受影响。

在线状态先提交，再用原有定时检查与告警发件箱记录处理通知。Client 聊天也发第 2 次掉线、连续离线满 30 分钟和稳定在线满 1 小时的消息。租客能看到聊天，消息中不写 Share 份数。主人铃铛和站长告警的离线提醒共用同一次 Share 统计，按未删除的 Share 计数。接单按自身状态、到期时间和应用开关判断，挂售和出租沿用车位与每日额度规则，三类可以重叠。统计失败时省略影响说明。

发给 Client 主人的邮件、Telegram 和 Bark 等有效心跳中断满 10 分钟才发，同一 Client 在最短间隔内再次离线时，事件推迟到间隔结束，届时仍离线就发。心跳回来后暂停发送，稳定后取消待发的离线提醒，若本次已通知离线或此前应发的恢复通知未能发出，就按本次断开时长发一条恢复通知（渠道调用结果未知按已发出处理，仍在排队的不重复发）。

可靠性设计:

- 聚合时冻结渠道载荷和稳定幂等键,重试不会重新渲染正文
- 12 次尝试后进入死信
- 可重试状态码:408、425、429、5xx,以及带 `concurrent_idempotent_requests` 的 409
- 单收件人与全局双层小时配额按真实发送 attempt 统计,offline 与 registration 两条 lane 额度互不占用

### 8.1 通知渠道抽象

渠道 ID 使用可扩展的小写字符串(`src/notification_channels.rs`),用户偏好、outbox、attempt 和 transport registry 均不依赖组合枚举。`user_notification_channels` 每个用户/渠道一行,`enabled` 与绑定 `state` 分离；目标、provider identity 和 revision 会冻结到 `notification_deliveries`。外部调用开始前再次验证 revision,因此关闭、解绑、换绑或 Bot 身份变化会取消尚未开始的旧目标。`target_revision = 0` 只用于没有账户渠道归属的强制注册邮件与兜底邮件。

- **通用 outbox**:`notification_deliveries` 保存具体渠道、脱敏归属、冻结 payload 与结构化失败信息；`notification_delivery_items` 以 event/recipient/channel 唯一。正常聚合只生成当前单选渠道的一份投递；渠道切换或目标失效会取消尚未开始的旧投递，再把原事件释放并重新聚合到新渠道。
- **attempt 级额度**:claim 时先写 `reserved`,provider 调用前改为 `started`,结果最终进入 `sent`、`retry`、`failed` 或 `cancelled`。小时额度统计 started attempt 与未过期 reservation；过期 attempt 会先终结再重新认领,不会永久占住 live-attempt 唯一索引。
- **回落而非丢弃**:目标为空、Telegram Bot 不可用或 Bark Provider 不可用时至少生成 Email。Registration lane 固定走邮件，首次登录口令提示不进入第三方 Push 渠道。
- **并发关闭语义**:禁用渠道或解绑会取消 pending/retry 及未开始的 reservation；已经进入 provider 调用的 started attempt 可完成,避免在未知发送结果下重复投递。
- **不可达处理**:Telegram 明确返回 chat 不可达，或 Bark 明确返回已知的 Device Key 查询失败时，事务会校验 delivery 归属、Provider identity、目标与 revision，结束当前 attempt，只使匹配绑定失效，并释放原事件生成一次邮件回落。普通 Bark 400/404 或 401/403 归为 Provider 配置故障，不会删除用户绑定。

Telegram 绑定链路：`POST /v1/me/notifications/telegram/bind-link` 只持久化 128 位 token 的 SHA-256，返回基于已验证 Bot username 的深链。已使用或撤销 token 保留 7 天，所以反复申请/撤销不能绕过用户与 IP 小时限额。polling 与 webhook 都先以 `(bot_id, update_id)` 幂等写入 `telegram_inbound_updates`；polling cursor 与整批 insert 在同一事务推进，handler 使用租约重试并且不会因单条失败丢弃后续输入。Bot token 热更新后先调用 `getMe`：Bot ID 不变时保留绑定并恢复对应阻断投递，Bot ID 变化时撤销旧链接、使旧绑定失效并启用邮件回落。该 Bot 与下节的运维告警 Telegram adapter 配置和状态相互独立。

Bark 绑定链路：`POST /v1/me/notifications/bark` 只接受管理员指定 Server 下的完整 Push URL，持久化脱敏的用户/IP 尝试记录并先发送验证消息。成功后 Device Key 以 XChaCha20-Poly1305 加密，AAD 绑定用户、credential revision 与 Provider identity；完整 Push URL 不回显。主密钥和版本是启动期边界，修改后绑定、选择和自动投递都会 fail closed，直到 Router 重启；Provider generation 还会阻止验证期间配置离开再恢复造成 ABA。Server 或密钥身份变化会使旧绑定失效，用户需重新绑定。连续系统性失败会打开持久熔断，显式绑定或管理员测试可探测并提前恢复。绑定尝试与 Telegram token 审计均保留 7 天。

### 8.2 运维事故与 IM 渠道

`src/alerting/` 使用 metrics SQLite 保存 `alert_incidents`、`alert_transitions`、`alert_deliveries`、`alert_delivery_attempts`、`alert_channel_checks` 和 `alert_source_events`。Fingerprint 保证同一条件同时只有一个活跃事故；Metrics 条件按完整观测集 reconcile，Client presence 则通过业务库 `operator_alert_signal_outbox` 跨库传递，source event ID 同时在两侧去重。

事故状态为 `firing`、`acknowledged`、`silenced`、`resolved`。指标和时钟告警用 `alert_condition_candidates` 持久化连续采样时间。warning 和 info 持续 30 秒才触发。主机 CPU 按最近 5 分钟平均使用率判断，至少覆盖 4 分钟，达到 75% 触发警告。磁盘和内存使用率达到 80% 为警告，分别达到 90% 和 92% 为严重。两者直接触发严重和从警告升级都需持续 30 秒。FD 达到 85% 立即触发严重。这三类连续 15 分钟低于严重线才降回警告，降级不发通知。LLM 服务失败率沿用独立的触发、恢复和重开规则。其余 critical 条件立即触发。

启用指标后，`build_alert_conditions` 在 `metrics` 范围内检查以下运行状态。异常退出全站共用一个事故指纹，后台任务按任务名各开一个，条件消失后按现有规则连续确认 60 秒再关闭。

- `database_backup_stale` 是全站警告。进程已运行满 1 小时且超过 48 小时无成功备份时触发。升级前备份失败可直接进入警告候选，不等 48 小时。首份成功前从 `backups/status.json` 保存的首次计时起点算起。下一份成功后按现有恢复规则关闭。读不到状态时标为不可用，不判定恢复。通知只含固定原因，不带系统路径。Turso 跳过本地检查。
- `database_backup_offsite_stale` 是全站警告。启用后从本次启用或最近成功上传起算，超过 48 小时没有成功上传时触发。主机指纹变化、上限放不下新旧两份和设置读坏直接进入告警候选。详情只有固定原因码。保存设置成功会清除失败和紧急原因，启用中仅改保留规则会保留上次成功时间。告警条件消失或停用后按现有规则关闭，Turso 跳过。
- `router_unexpected_exit` 在上次记录有 `startedAt`、没有 `stoppedAt` 时触发。每次在新进程启动时计一次，保留最近 30 分钟内的最多 20 次。第 1、2 次为警告，候选时间可跨短暂重启累计。第 3 次起立即触发严重告警或升级同一事故。本次运行满 10 分钟后开始确认恢复。未满 10 分钟就正常停止时，`router-run.json` 的可选字段 `pendingExit` 保留原退出信息。每次短重启都从新进程启动时重新等 10 分钟，不增加退出次数，也不重复触发。运行满 10 分钟后正常停止就清除此字段。停机时长用本次启动时间减去指标库最后一条主机采样时间估算，缺失或为负时省略。两次主机启动编号都可用且不同时，通知说明服务器重启过。每次发现新的异常退出，Router 日志都会记录估计停机秒数和近期退出次数。崩溃原因可能只在服务的标准错误里，使用 systemd 时可查 `journalctl -u <服务名>`。
- `router_task_stopped` 在登记中有任务时立即触发，级别为 Action。每个任务单独一条，后停的任务不会被先停的盖住。触发详情只包含任务名、停止时间和 `error` 或 `panic`。通知区分自动重建和需要重启 Router 的任务。登记清空后开始确认恢复。任务卡住但未退出时不会触发。

「指标 → Router → 从外面访问」显示主站、API 和 Share 的最近一次有效检查及时间，数据取自指标快照的 `entries`。配置 `use_localhost` 时跳过公网检查和 Share 汇总，快照省略该字段。Router 整个停机时无法自行告警。

- `src/entry_health.rs` 在启动 30 秒后分别请求 `web_origin()` 和 `tunnel_url("api")` 的 `/v1/healthz`。正常每 60 秒检查，失败的入口每 20 秒复查至确认恢复。每次新建连接，禁用系统代理和跳转，限时 10 秒。两条路径共用 `health`，它在进程内核对一次性随机请求头并记录本次应答。只有状态码和 JSON 都匹配才算通，数据库不可用时的 503 也算通。随机值不进入响应、日志或指标。
- 公网失败后，用 `api_addr` 的端口直连本机，限时 3 秒。本机也没有回应时标为 `router_busy`。其他原因限定为 `dns`、`tls`、`connect`、`timeout`、`http`（附状态码）和 `wrong_server`。不保存底层错误原文。
- Share 沿用每 30 秒的路由检查，不增加请求。只统计 `probe_succeeded` 和 `public_path_failure` 识别的公网失败。有一次成功就算通，全部公网失败才算失败。没有结论时保留原状。Share 检查不提供 HTTP 状态码。
- 成功记录按完整地址保存在数据目录的 `router-entry.json`，Share 用通配域名。首次成功写入，同一地址之后最多每天更新一次。先写临时文件再改名。损坏或超过 4 KiB 的记录按空记录处理。从未成功的地址只提示服务器可能访问不了自己的域名。
- 启用指标后，各入口连续失败 3 次分别触发严重告警 `router_entry_unreachable`。只有新检查能推进计数。重启后没有结果、只有一两次失败或只成功一次时，`unavailable` 保留旧事故。连续成功 2 次直接关闭。恢复通知中的中断时长取 `details.outageSecs`，从首次失败算到连续成功的第一次。通知写明地址、起始时间、原因和排查建议，链接指向 `/metrics/?tab=router`。Telegram 和 Bark 都关闭时，「指标 → 告警」顶部提供两个渠道的设置链接。

「指标 → 客户端」把可信心跳和控制台能否打开分开显示。管理快照的 `clockOffsetMs` 为 Client 相对 Router 的毫秒偏差，负值表示慢。绝对值达到 2 秒时在在线状态下提示自动校时。`entryFailingSince` 为这次连续失败开始的 Unix 秒数，满 10 分钟才显示时长。两个字段都可省略，不写入历史指标，也不提供给公开接口。

- `client_entry_failing` 是站长的关注级告警。监控中的 Client 心跳为 `online` 且入口连续 10 分钟没有成功时，每个安装最多一条。沿用现有 Client Web 检查，`public_probe_failed_backend_reachable`、`probe_failure_confirmed`、`route_offline`、`route_reconnecting` 算失败。检查繁忙、路由更换、没有结论或公网请求未转发但直连成功，都不开始也不打断计时。
- 失败开始时间和最近一次失败原因只存内存。重启后还没有读数、读取心跳失败或新失败不足 10 分钟时，原告警标为「暂时没有读数」。一次 `probe_succeeded` 即确认恢复。离线、下架或停止监控时关闭告警并注明不再跟踪。
- `router_entry_unreachable` 开启时不新开单机告警。最多同时开 5 条，空位按持续失败时间从长到短补入，已有事故继续跟踪。告警正文只说明 Client 名称、持续时间及隧道或控制台问题，不包含邮箱、IP 或报错原文。此规则不改变心跳状态、市场健康判断或租用流程。

「指标 → Router → 其他 Router」显示快照 `peers` 中各地址的最近检查结果。站长在「设置 → 运维告警 → 看着其他 Router」填入另一台 Router 的 HTTPS 地址，每行一个，保存后生效。默认不检查任何站点。允许内网地址和端口，去重后最多 10 个。两台 Router 互填就能互相看着。建议分开放在不同机房，两台同时停机时没人能发告警。

- `src/entry_health/peers.rs` 并行请求各站的 `/v1/healthz`，每次新建连接，不带本站探测头或凭据，禁用系统代理和跳转，限时 10 秒，最多处理 4 KiB。状态码为 200 或 503 且 `ok`、`database.available` 都是布尔值就算连通。数据库问题由对方自行报告。本站地址或无法确认本站地址时跳过检查。
- 域名解析失败、连接失败和超时只在最近 2 分钟内有联网证据时计数。其他被检查的 Router、时钟来源、联邦验证有一项成功即可。证据有效期比 3 分钟的告警门槛短，给证据过期后的检查留出时间，避免本站断网时误报。缺少证据时显示没法判断，保留连续计数。证书错误或 HTTP 回应本身就能证明网络通。单条线路故障也可能触发告警。
- 首次成功后才会告警。成功时间单独保存在数据目录的 `router-peers.json`。首次失败满 3 分钟且连续至少失败 3 次时，指标采样为每个地址触发一条严重告警 `router_peer_down`。连续成功 2 次确认恢复，按原始首次失败到首次恢复成功计算中断时长。关闭指标后停止判断，保留旧事故。
- 删除地址时清除成功记录。下一次指标采样在同一事务中以 `watch_removed` 关闭该地址的活跃事故，就地更新站内通知，不发送站外消息。重新添加时从头计数。

「指标 → Router → 主数据库」在其他 Router 下方显示最近一次取锁等待和最近一小时的最长等待，数据来自快照的 `database.lastWaitMs` 和 `database.hourMaxMs`。前者是检查任务自己等的，后者取自下面的计时，包括全站每一次等待和中途放弃的等待。没有数据时隐藏这一行。未响应时显示 `database.since` 对应的本地时间。

- 下方的「谁占用了主数据库」默认收起。快照的可选字段 `databaseLock` 给出统计起点、窗口秒数、占用比例、合计占用与等待毫秒数。统计不足一小时显示本地起始时间。展开后按其他请求累计等待时间降序显示前 10 处代码，等待相同再按合计占用降序排列。总数包含榜外位置。无数据时隐藏。
- `src/database_lock.rs` 用单调时钟计时，按取锁调用处的文件和行号汇总。排队人数每次变化时，按此前人数乘以这段占用时间累计等待。两人各等一秒就计两秒，因此总等待可能超过一小时。取消即退出排队，`try_lock` 不排队。放锁到下一位实际取得锁之间的空档不计入任何位置。
- 守卫先放锁再记账。每次完成的占用按释放所在分钟归桶，记录次数、合计占用、最长一次及其开始时间和累计等待。内存仅保留最近 60 个分钟桶，重启清零。快照在统计锁内只取各分钟桶的引用，在锁外合并、排序。单次占用满 1 秒写 WARN，包含代码位置、占用和等待毫秒数。同一位置每 60 秒最多一条，下一条带上期间省略的次数。服务器日志默认保留 7 天。
- 慢锁日志按这几项判断慢在哪里。`queue_ms` 是这次调用自己排队取锁的时间，不算在 `held_ms` 里；`waited_ms` 是别人排它的队累计等的时间。`held_ms` 分为四段：`begin_ms` 大表示在等别的连接放开数据库文件，`commit_ms` 大表示提交时写盘慢，`autocommit_ms` 是没开事务的单条写入，执行和提交分不开，其余都在 `work_ms`，包括查询、代码运行和等 CPU。没有用 `IMMEDIATE` 开的事务到第一次写入才等文件，这段也算在 `work_ms`。Turso 模式不写后四项。每次开始、提交和单条写入各取两次时间，事务里的语句不计时。
- `src/database_watch.rs` 每 5 秒排队取一次 `AppStore.conn`，取到就释放，不执行 SQL。一次只排一个等待者。等待期间每 5 秒用单调时钟检查一次，取锁和告警入库并行轮询，关停时一起取消。
- 同一次仍在进行的等待满 30 秒，检查任务在指标库的 `database` 范围内触发全站唯一的严重告警 `router_database_stuck`，无需等采样。每次长等待只记一次 ERROR，取到锁后记一次 WARN。连续 3 次在 5 秒内取到锁才关闭，中间慢一次重新计数。启动后尚无结论时保留原事故。和公网检查一样，`outageSecs` 从首次异常算到连续成功的第一次，重启不会重置原始起点。
- 首次触发时，ERROR 和事故的 `details.blocker` 记录持有者的代码位置和已占用秒数。无人持有时记录队首位置和已等待秒数，排除检查任务自己。后续检查及重启保留首次证据。通知在处理建议后附上这条线索，仅接受 `src/…rs:行号` 格式的位置。没有线索或已恢复时省略。日志和告警均不记录 SQL、参数、账号或请求内容。
- Telegram 和 Bark 的正文给出 UTC 起点和处理办法，链接指向 `/metrics/?tab=router`。先看服务器负载。负载高时等它降下来，负载不高时重启 Router，停止可能需要一两分钟。Router 不会自动重启。检查不改变 `/v1/healthz`。进程停止或运行时所有线程都被占住时无法自行告警。

「指标 → 大模型」的总计、趋势、模型和 Share 排行、没成功的请求、模型替换共用一次只读事务。先用 `idx_llm_service_time` 读取窗口内的完成记录，再用 `idx_llm_request_metrics_ts` 补上窗口内开始、完成时间在窗口外的请求。每个请求只聚合一次。请求数、活跃模型和活跃 Share 按开始时间统计，其余按完成时间统计。成功、失败原因、用量覆盖等分类取自 `llm_analytics`。各组的 p95 直接从原始样本取值。

同一 Router 进程内，各管理员和页签共用相同范围、结束时间和趋势步长的计算。省略 `end` 时共用当前窗口，指定过去的 `end` 时按该秒单独缓存。24 小时及以上的窗口同时最多计算两份，其余排队，开始读取后限时 10 秒，超时中断查询。只保留最近完成的 8 份成功结果。清空采样会立即使缓存失效，清空前启动的任务也不能回填。

大模型页和总览趋势在 7 天范围每分钟更新，24 小时范围每 30 秒更新，较短范围每 5 秒更新。缓存有效期与刷新间隔相同。总览的在途数等实时数据仍每 5 秒更新。范围数据暂时读不到时显示上次成功的数字和时间，切换范围时清空旧值。

「指标 → 大模型 → 没成功的请求」列出服务失败、拒绝、取消和原因未知的请求。管理员只读接口 `GET /v1/admin/metrics/llm/unserved` 接受 `range`、`end` 和 `limit`，按完成时间查询 `[end - range, end)`，默认最近 1 小时，限时 10 秒。按 Share 显示名、模型和原因分组，优先用实际模型，缺失时用请求模型。名称沿用告警的标识符校验规则。结果按次数降序列出最多 20 组，每组标明是否计入服务失败率和最近一次的时间。总组数和总次数包含未显示的组。Token 市场未建单的请求另见「没接成的请求」。

指标库初始化在同一事务内创建 `llm_service_observations_v4` 并重建 `llm_analytics`，保留 v2 和 v3 供回退。流状态或终止结果判为上游失败时，HTTP 429 归入上游限流，仍计入全站失败率，不计入单个模型的连续失败。原因未知的 429 保持原样。新记录在原有的 `failure_code` 中区分 Share 未开放功能、Client 账号搬迁、未设置价格、额度用完。这四类都计为拒绝，`service_ok` 为空，不进入服务失败率的分子和分母。例外：未设置价格以 5xx 返回时，仍和以前一样计为服务失败。未开放功能从原因未知改计为拒绝，其他三类的总数归属不变。升级不回填历史原因。

Share 用量和性能排行、「没成功的请求」、连续失败告警和全站告警的 `worst` 共用一套 Share 取名规则。每个 `share_id` 取查询范围内按完成时间最近的非空子域名，都为空时用 Share ID。不同 ID 同名时也合并。先按名称归组，再用组内全部请求计算次数、失败率、平均值和 p95。旧记录保持原样。

启用指标后，Router 在转发文字请求前记下请求模型。统一网关复用选路时的模型名，Token 市场用派发时的模型名，Responses 复用流处理已取的名称，Gemini 从路径取名。直连 Share 和旧网关复用请求审核或模型屏蔽检查的取名结果，包括空结果。其余尚未取名的 Chat、Messages 等请求只扫描未压缩的请求体或已有解压结果的前 256 KB，读到第一个顶层 `model` 就停。名称通过标识符校验才写入 `requested_model`，取不到就留空，照常转发。Router 不填 `actual_model`。同一请求以 Client 上报的模型名为准，Client 未提供请求名时保留 Router 记下的值。

LLM 告警每次采样按请求完成时间读取指标库 `llm_analytics`，绕过页面缓存。通过 `idx_llm_service_time` 检查最近 10 分钟是否有服务失败，有失败时才按 Share 和模型分组。连续失败告警和全站告警的 `worst` 优先用请求模型，缺失时用实际模型。这样请求 A 而实际使用 B 的成功记录也计入 A。大模型页的筛选和排行、「没成功的请求」和长回复告警仍优先用实际模型。Share 和模型名通过标识符校验后才能写入告警。

- `llm_error_rate` 仍按全站最近 5 分钟的可判定请求计算，包含上游限流。至少 3 次失败且失败率达到 10% 时警告，至少 5 次且达到 25% 时为严重，两档分别持续 30 秒才触发。详情中的 `worst` 列出失败最多的 3 组及各组的失败数、可判定数和最常见原因。没有 Share 的请求只按模型分组。触发、升级和提醒时，若首组占全部失败的半数以上且没有并列，通知会点名该组。分组不可用时省略这句话，不影响全站规则。恢复仍需失败率低于 5% 且最后一次失败后有成功，连续满足 60 秒。
- `llm_target_failing` 检查最近 10 分钟内同一 Share 的同一模型。仅统计可判定请求，上游限流从分子和分母同时剔除。至少失败 5 次、跨至少两个自然分钟、失败率达到 80%，且最后一次失败后没有成功，就计入该 Share。每个 Share 一条警告，指纹为 `llm_target_failing:share:<名称>`。详情保存符合条件的模型总数，按失败次数列出前 5 个模型。升级时关闭旧的全站指纹，不发渠道通知，原有站内消息改为「原规则已停用」，原因记为 `rule_replaced`。
- 全站失败率告警开启期间，触发时列在 `worst` 的 Share 和触发后 10 分钟内开始连续失败的 Share 不另开警告。已开的继续更新。同一全站事故重新触发时，以最近一次触发为准。全站告警关闭后，仍在失败的 Share 可重新进入 30 秒触发确认。

「有模型买不到」按模型汇总指标库 `token_route_decisions` 最近 10 分钟的记录。未建单且原因为 `model_temporarily_unavailable` 或 `market_busy` 的请求按 `requests` 累加。Key 或网页试用限定了供应商时，只有范围外存在符合请求条件的卖家才记为 `token_market_supplier_scope`，各家都缺货时照常计入告警。只剩买家不再用的卖家能接单时记为 `token_market_excluded_sellers`，是买家自己的限制，不计入告警。某模型在至少两个不同分钟内共被拒至少 3 次，次数不少于同一窗口的不同订单数，且最后一次拒绝晚于最后一次接单（或没有接单），即符合条件。

- 以每个模型最近一次供应拒绝中最常见的候选原因为准。没有卖家上架（`not_listed`）的模型合用 `token_model_unavailable:router:router`，记录模型总数、拒绝总数和拒绝次数最多的 5 个模型。其他模型各用 `token_model_unavailable:model:<模型>`。原因切换时，本次采样只计入最新原因对应的一条。

这两类警告各自最多同时开 5 条，未上架模型合计占一条。条件持续 30 秒后，按 Share 的失败总数或模型的拒绝总数从高到低补空位。已开、已确认、已静默和等待恢复的告警都保留名额，不因排名下降关闭。两类警告都不升级、不周期提醒。每次用完整名单判断恢复。查询失败或超时时显示「暂时没有读数」，保持打开并重置恢复计时。

连续失败告警只核对触发时点名的模型。采样在同一次指标库读取中取得打开的告警、打开时间和首次触发名单。仅对已不再触发的告警，按完成时间倒序查打开之后每个模型最近 5 条可判定请求，跳过上游限流，能判定就停，最多回看 24 小时。遇锁最多等待 200 毫秒，预查、分组和恢复查询合计限时 2 秒。

- 最新一条成功，或最近 5 条中至少 3 条成功，算该模型恢复。所有点名模型都恢复且 Share 不再符合触发条件，连续 5 分钟才关闭，说明已有请求成功。条件不足时显示「等待有效请求」，等待或核对恢复期间，连续失败和长回复告警的摘要都省去时间窗口和次数。
- 从打开或该模型最近一次可判定请求起连续 24 小时没有可判定请求，就不再等该模型。所有点名模型都已恢复或不再等，且至少一个不再等，立即关闭并说明不确定是否修好（`no_requests`）。Share 改名或删除后，旧名称也按这条规则关闭。
- 没有触发详情的旧告警仍在连续 5 分钟不再触发后关闭。已关闭的旧记录保留原文。

「有模型买不到」仍在连续 5 分钟不再符合条件后关闭。恢复通知按触发时的名单点名并显示持续时间。买不到的模型只说明请求不再因没有卖家被拒，未上架的模型只说明最近不再被反复请求。

「回复攒到最后才一起出现」按完成时间合计同一 Share 所有模型的成功文字请求。首字时间大于 0、耗时至少 5 秒、输出至少 150 个 token 算长回复，首字时间达到总耗时的 95% 算攒到最后。只有模型在窗口前 7 天内全站有至少 3 条正常长回复，它攒到最后的次数才计入触发分子。最近 10 分钟至少 5 条长回复，其中至少 80% 攒到最后且分布在至少两个自然分钟，持续 30 秒触发 `llm_replies_held:share:<名称>`。按攒到最后的次数补位，最多同时开 5 条警告，不升级、不周期提醒。从触发后最新的一条长回复往回数，数到至少 10 条且首尾相差至少 5 分钟为止。其中攒到最后的占比不超过 20%，连续满足 5 分钟才确认恢复。请求不足时等待，查询失败或超时保持打开并重置恢复计时。自触发或最近一条长回复起连续 24 小时没有长回复（包括 Share 改名或删除后），关闭并说明无法确认是否恢复。首字趋势图按所选范围统计，不扣除缺少基线的模型，攒到最后的至少 5 条且占比达到 20% 时显示提示。

管理员可在「指标 → 大模型 → 没接成的请求」查看所选范围内的拒绝数。`GET /v1/admin/metrics/llm/refusals` 接受 `range`、`end` 和 `limit`，按没有卖家和卖家全忙的合计次数降序返回最多 10 个模型。余额、额度（含在途请求占用 Key 额度的 `token_market_key_busy`）、限价、请求频率、供应商限制（`token_market_supplier_scope`）、只剩买家不再用的卖家（`token_market_excluded_sellers`）和不能联网搜索（`token_market_search_unavailable`）都计入「买家自己的限制」，不触发「有模型买不到」告警。联网搜索不可用有多种原因，不能仅凭该代码判断 Key 的设置。未建单的请求不计入大模型请求数、失败率或 `llm_error_rate`。

恢复从首个确认正常的采样开始计时，时长取该类型的 `flap_suppress_secs`。资源和时钟类需连续正常 15 分钟，未设置窗口的类型默认需 60 秒。平台邮件、公网访问、其他 Router 和主数据库由各自的检查确认恢复，无需再等。SSH 监听文件描述符耗尽还要先连续 60 秒确认有余量。时钟偏移需取得时间源共识且连续 3 次偏移绝对值小于 2 秒，NTP 需明确同步。暂时无法判断时保持事故，既不刷新也不关闭。再次异常、无法判断或采样断档都会重置恢复计时。恢复计时允许的最大采样间隔，指标为配置周期的两倍加 1 秒，时钟为 120 秒与探测周期两倍加 1 秒中的较大值。触发计时至少容忍 120 秒，因为主机内存耗尽时采样会明显变慢。除 LLM 服务失败和 Client 反复掉线的重开规则外，确认恢复后再次触发会创建新事故。初始化时只为曾静默重开且最新状态流转仍为已恢复的活跃事故补一条 `reopened`，供站内通知同步，不补发渠道消息。

告警服务每轮领取和回写业务信号、核对市场事故、同步站内通知时，等主库的时间合计最多 5 秒。超时记日志并继续从指标库领取和投递 Telegram、Bark，站外发送及结果记录不受这个时限影响。站长邮件在站外发送之后才排入，单独限时 5 秒。未领信号下轮再取。已领的一批总会全部写进指标库，后到的恢复信号不会抢在触发信号前面。已领未回写的信号在 60 秒租约到期后可重领，按 `source_event_id` 去重。每小时清理已完成信号时遇到主库忙就跳过。管理员鉴权、站内通知和邮件仍依赖主库，保存设置时持有的写锁也可能阻塞告警设置读取。

市场告警也通过业务库的信号队列进入 `client` 范围。告警服务启动后在首轮信号处理完时核对一次，之后每 60 秒核对一次。`src/alerting/settled.rs` 按告警类型和对象只读查询主库，例如检查 Share 是否解封、申诉是否结案。一轮核对最多合计等主库 0.5 秒，查不到的留到下次核对，本轮暂缓市场提醒。财务对账看仍为 open 的严重问题总数。充值订单须已到账、过期或取消，且没有未结案的问题。查询失败或缺少必要证据时保留事故。关闭前在指标库事务中复核事故仍活跃，且最后触发时间和次数均未变。佣金政策变更、钱包政策变更、渠道上线、服务通知熔断在最后一次触发满 24 小时后收起，站内通知保持原样。

告警接口返回 `closeMode`。能核对状态或已有恢复信号的事故、客户端离线、指标、时钟和主数据库告警为 `auto`，上述四类记录为 `record`。其余市场事故为 `manual`，管理员可通过 `POST /v1/admin/alerting/incidents/:incident_id/close` 标记已处理，可附备注。其他类型或已关闭的事故返回 409。核对关闭和手动关闭保留原详情，在详情里分别记录 `closedBy=settled` 和 `closedBy=owner`，记录类满时收起为 `closedBy=age`。两者都会作废未发出的旧投递，不新发渠道消息。除上述四类记录外，站内通知更新为已恢复。业务方发来的恢复信号仍按原有规则处理。

恢复时，事故和流转的 `details.durationSecs` 记录恢复时间减去事故开始时间的秒数，最小为 0。Client 反复掉线的稳定通知只累计各次离线秒数 `details.offlineSecs`，不含在线观察时间。站长站内通知、Telegram、Bark 和告警页共用 `notification_compose` 的中英文摘要。Client 单次恢复在线和移除分别使用「Client 已恢复」和「Client 监控已结束」，手机标题不再重复标注恢复。指标告警恢复时在 `details.trigger` 保留触发时的详情。一般指标和时钟告警显示已恢复正常，市场和 Share 业务告警显示已处理，触发字段齐全时附原告警摘要。外部市场和 Share 恢复信号在 `trigger` 中保留原详情，买家填写的 `reason` 保持原样。恢复通知不附处理建议。Client 移除、LLM 错误率、SSH 监听文件描述符耗尽、规则停用以及缺少时长的旧记录均不展示持续时间。

站内通知读取时，仅修正缺少 `durationSecs` 且已恢复的站长 `client_offline` 通知。按旧英文摘要的固定格式提取 Client 名称，取不到时只显示标题，不回写数据库。指标概览和事件页共用 `MetricEvent.copy`，快照使用事故当前状态，历史事件按各自流转的状态和详情生成文案。列表跳过 `observed`，缺少文案时显示原消息。事件页的类型代码和 JSON 默认折叠在「详情」中。

指标页可用 `/metrics/?tab=` 加 `overview`、`users`、`host`、`router`、`clients`、`llm`、`alerts` 或 `events` 直接打开页签。活跃事故按触发中、已确认、已静默排列，各组先列严重，再列警告和其他，同级按最近变化时间倒序。数据库排好序再截取列表。告警页带 `incident` 时单独置顶该条，超出列表上限也会按编号补查。已恢复历史按时间倒序折叠，概览的「最近告警」仍按事件时间排列。

管理员打开「指标 → 用户」可看新用户走到哪一步。只读接口 `GET /v1/admin/metrics/users` 的 `period` 默认是 `7d`，也可选 `30d`，其他值返回400。按UTC自然日统计，含今天。只读主库快照，服务端缓存60秒，响应带 `no-store`。打开自动刷新后每分钟更新一次。

- 每天分别统计注册人数和有成功请求的人数。Share请求排除健康检查，只有状态码在200到399之间才算成功。Token市场按买家的成功订单算，重试和Share回执不重复计数。找不到账号的调用方只计入 `unknownCallers`。
- Share请求状态码为0到199时只算试过，不计成功或失败。`service_terminal_json` 里有非空的 `outcome` 且值不是 `pending` 时记为中断（`interrupted`），其余记为在途（`pending`）。例如Client重启后补关的请求可能只有状态码0。
- 新用户按注册、试过、调通、隔天还在用逐步统计。用过Key、有请求或有订单就算试过。第一次成功至少24小时后再次成功，才算隔天还在用。首次成功还不满24小时的人计入 `tooEarly`。购买扣款单独计人数。
- `logsSince` 等于采样时间减去请求记录保留天数。所选周期内早于这个边界注册的人仍计入每日注册人数，在步骤里单列为 `tooOld`。从边界起注册的人都计入步骤，哪怕注册时全站还没有第一条请求。刚调长保留天数时，边界附近的记录可能不全。
- 三张名单看全站，互不重叠，排除停用账号。管理员不进名单，仍计入总人数、活跃人数、新用户步骤和每日统计。每组按对应时间从新到旧列出最多100人，另给总数。次数按保留的记录算。只显示邮箱、时间、次数、消费标记和固定的失败分类。
  - 「没试过」包括从 `logsSince` 起注册、已满24小时且没试过的人。
  - 「试了没成功」包括近30天试过且从没调通过的人，也包括上次调通已超过7天、最近7天又试过的人。后者还显示上次调通时间，失败次数和最近的失败原因只看上次调通之后的记录。取消、中断和在途不计失败，也不覆盖真实的失败原因或更晚的成功。没有失败时显示最近的未完成原因，只有Key使用时间时显示 `noRecord`。
  - 「不再来了」要求调通过，且上次调通和上次尝试都超过7天。上次尝试看请求、订单和Key使用时间。Key使用时间在请求记录之前写入，每分钟最多更新一次。若它比上次调通晚不超过5分钟，即使跨过7天界线，也不单独算一次新尝试。真实请求和订单仍按实际时间算。

快照状态只看触发中的事故。严重优先于警告，两者都没有时为正常，采集关闭或有数据源不可用时改为不可用。概览的「需要处理」列出前三条触发中的事故。快照的 `firingCount`、`handledCount` 和 `firstHandledId` 分别给出全部触发数、已确认与已静默合计数和后两组按上述排序的首条编号，均不受列表上限影响。点击异常状态可打开告警页，点击合计数可定位该条。活跃和严重事故卡片仍包含已确认和已静默的事故。

未恢复事故的 `copy.actionZh` 和 `copy.actionEn` 由 Telegram、Bark 共用的 `alert_action` 生成。平台邮件按失败原因给出一次建议。财务审计沿用通知里的未处理条数，旧记录没有这项时改写本次发现的处数。每种告警在 `notification_kinds` 选择站内目标或明确不提供链接。只有经检查的订单编号可以补到固定路径上，正文和详情中的网址不能作为跳转目标。前端只显示站内路径，查找所需的编号在正文缺少时单列。原始类型和对象编号可在「事件 → 详情」查看。

确认和静默不会关闭事故。告警升级时两者都会结束，事故清除确认与静默信息并回到 `firing`。每个符合条件的渠道只收到一次 `escalated`，不另发静默结束通知。业务方发来的信号按告警类型的固定级别记录，重复发来不算升级。Client 反复掉线时，重开事故会把同一条站长通知标为未读，普通次数更新不推送。连续离线满 30 分钟时，静默未到期的告警只更新内容并记录 `observed`，保留已读状态，不推送。其余告警（含已确认）回到 `firing`，站长通知标为未读，按 Action 级别投递给已开启的 Telegram 和 Bark。其他级别不变或降低的告警继续静默，到期仍异常时回到 `firing` 并通知一次 `unsilenced`。恢复后再次触发不继承此前的确认或静默。真实恢复始终产生恢复流转。warning、已确认和静默中的事故不产生周期提醒。指标和时钟告警在采样时检查仍在触发的 critical 事故，提醒间隔从 `TOKENSWITCH_ROUTER_ALERT_REPEAT_INTERVAL_SECS`（默认 6 小时）起步，每提醒一次翻倍，最长 24 小时。

市场和 Share 告警每 60 秒先核对并关闭已处理的事故。核对成功后，在指标库写事务内重新读取 `client` 范围内未关闭、状态为 `firing` 且级别为 `Action` 的事故。每个 `kind` 只给开始最早的一条写 `reminder`。间隔按这条事故已有的提醒次数同样翻倍，从它最近一次通知与同类最近一次提醒中较晚的时间算起。同类提醒包括已关闭事故的提醒，换代表和重启都不会重置计时。新事故的首次通知单独发送，不推迟旧事故的提醒。

提醒流转在原详情上加 `durationSecs`，市场和 Share 再加 `openCount`（含代表在内的同类待提醒事故数），两个字段都不写回事故。手机标题标明「仍未解决」，正文显示已持续多久、同类还有几条未处理，并保留处理建议。事件页显示提醒，站内铃铛不新增条目，也不改变已读状态。

每次可通知的流转在同一指标库事务内保存渠道消息并创建投递。总开关关闭时不创建投递。同一事故尚未发送的旧投递会先进入不可重试的 `superseded`，曾接收高等级首次通知的当前启用渠道不会因事故降级而漏掉恢复通知。worker 使用 60 秒 claim lease、带稳定 jitter 的指数退避和 12 次自动尝试。attempt number 防止过期 worker 覆盖已被重新认领的投递。

渠道适配器通过稳定的字符串 ID 注册，投递 policy、outbox、渠道状态和管理 API 均不依赖具体供应商。当前注册 Telegram adapter（Bot `sendMessage`）与独立的运维 Bark adapter（`POST /push`）；未来渠道可在不改动事故状态机和存储模型的前提下加入。所有渠道错误在持久化和 API 返回前截断并清除换行或 Token/Device Key，Secret Settings 只返回 `hasValue`。

一般事故触发满 10 分钟后进入邮件检查，`router_peer_down` 从触发后的下一轮每分钟检查起就能进入。Telegram 和 Bark 仍没有一条送达，也没被读过、确认或静默时，`market_notifications/owner_alert.rs` 给管理员发一封汇总邮件。只包括 action 级别和 `WAITING_FOR_MONEY` 里的类型，不含 `platform_email_failing`。收件人是登录过且邮箱已验证的管理员，不含按域名推算的 `router@` 地址。每人每小时最多一封，同一事故间隔 24 小时、最多三次，次数从 `market_notification_outbox` 的 `owner_alert` 记录计算。因最低等级没有推送的事故不发邮件。`GET /v1/admin/alerting/email` 返回打码后的收件状态和表示平台邮件是否故障的布尔值 `down`。

---

## 9. 前端

Next.js 静态导出(`output: "export"`),`build.rs` 遍历 `frontend/out/` 生成 `include_bytes!` 匹配表编译进二进制,由 `/*path` catch-all 提供服务。单文件部署,无外部资源依赖。

- 无外部状态库,纯 React Context
- i18n 覆盖 `en` / `zh-CN`
- **Settings 控制面**(`/settings/`):受管环境变量按 9 个分类组织，分类下的标签页、字段分组和非 `.env` 面板由后端 `SETTINGS_SECTIONS` 声明，每个字段分组恰好属于一个标签页，字段分类由此推导。后端 schema 是字段类型、约束、依赖、风险、重启边界和展示层级（essential/advanced/bootstrap/managed）的唯一来源，前端 i18n catalog 只覆盖文案。bootstrap 字段（监听地址、文件路径）只读，validate/PATCH 拒绝修改。快照附带 `unrecognizedKeys`：`.env` 中既非 Settings 字段、也不在 `UNLISTED_ENV_KEYS` 的 `TOKENSWITCH_ROUTER_*` 键；`audit-settings-contract.mjs` 保证代码读取的每个键都已登记，避免清理误删仍在使用的配置。`GET /v1/admin/settings` 在一个快照中返回 schema、持久化值、进程有效值、来源和 SHA-256 revision；validate/PATCH 都要求 `expectedRevision`。进程启动前已有的环境变量被标记为只读 override，Secret 只暴露 `hasValue`。静态字段以启动快照计算 durable pending-restart，动态字段保存后直接更新 `DynamicSettings`；快照从当前 `DynamicSettings` 反向生成热更新字段的运行值，因此手工修改 `.env` 也不会被误报为已经生效。Client 分发设置额外通过 `POST /v1/admin/client-server-release/validate` 检查 GitHub Release 的 tag、目标 Commit 和 AMD64/ARM64 binary/checksum；相同 selector single-flight，并使用短期正/负缓存，404 与限流/超时不会混淆
- **持久化边界**:`PATCH /v1/admin/settings` 先在锁外完成 schema 与必要的外部 Release 验证，再获取 `DynamicSettings` 写锁并重新确认 revision，随后完成 `.env.new` 写入与 fsync、旧文件备份、原子 rename、目录 fsync，再发布动态快照。通知 lifecycle 同步失败会回写旧 `.env`。地图和公告使用独立 revision，前端在 409 时加载最新版本并保留用户草稿供复核
- **Operations 控制面**(`/operations/`):版本/服务操作、Router 日志、统一通知中心和 admin audit 从 Settings 中独立出来。通知中心按时间合并 metrics SQLite 的运维告警投递与业务 SQLite 的用户通知投递，支持来源、渠道、状态和文本筛选，并保持目标脱敏
- **网关**(`/gateway/`，顶部导航「网关」，仅登录可见；Share 卡片「添加路由」跳到 `/gateway/?action=add-route&shareId=`，旧的 `/?tab=mine&action=add-route` 链接由首页转发):独立页面，展示区域统一入口、账户安全链接和 revision 化模型映射。默认出口与指定模型都用「可选 Share／路由队列」双栏维护首选 + 最多 5 个备选：每行自带指向另一栏的箭头，单击即移动，队列内可拖拽或上下移排序；Share 行只显示名称、在线状态和“供应商 · 模型”，额度与账号明细在 tooltip 中，健康色只取当前协议和执行指纹匹配的共享健康证据。「请求」默认实时列出本人最近 15 分钟经统一入口的请求，显示命中的规则、依次尝试的 Share 及各自结果、最终状态和流式进度。指标开启时还可按工具和失败情况查看最近 24 小时或 7 天已结束的请求，每人最多 10,000 条。工具清单和路由队列的转发、失败与切换统计仍只使用 15 分钟的实时记录（见 `docs/architecture/protocol.md` 9.5）。草稿显式保存，后台元数据刷新不覆盖草稿，版本冲突与账号切换独立隔离。失败切换最多 4 次实际转发，跳过离线/熔断目标不占次数；Clients「我的」中的 Share 卡片只读展示首选及备选映射摘要。草稿只存在于网关页：站内链接或头像菜单离开前会确认，关闭标签页由 beforeunload 提示。
- **配置契约审计**:`cargo test admin::settings` 覆盖后端 schema、来源、关系和文件权限；`npm run audit:settings-i18n` 保证所有字段与分组都有中英文文案；`npm run audit:settings-contract` 保证 Rust schema、默认 `.env` 和前端字段 catalog 精确一致，且旧 Settings API 不会回流
- **账户 → 通知设置**(`/account/notifications`)：邮件、Telegram、Bark 三选一，邮件始终可选；第三方渠道未绑定或 Provider 未就绪时不可选，已选渠道临时不可用时明确显示 Email 回落。Telegram 绑定按钮在 `await` 前先 `window.open("about:blank")` 保留用户手势，失败则回落为可复制深链与 `/start <token>`；页面以 3 秒间隔轮询 `GET /v1/me/notifications`，并以 `verifiedAt` 变化识别重新绑定，5 分钟后停止。Bark 表单使用密码输入接收完整 Push URL，验证成功后只显示 Server 与设备掩码，解绑与重新绑定均受后端 revision fence 保护
- 设计 token 以 `--router-*` CSS 自定义属性承载(`frontend/app/globals.css`);当前 UI 只有浅色主题,没有可切换的暗色模式
- **Client 自带的 Web 终端**:Clients 页条目上的「终端」按钮,与「控制台」共用同一套 iframe 窗口管理器(`components/dashboard/client-console/`)。Router 自身不再提供 PTY 终端（随 SSH 主机租用一起移除），而是把 client web URL 加上 `?view=terminal&embed=1`(`lib/client-web-view.ts`)后在 iframe 中打开,请求经 client tunnel 转发到 Server 的 `/web-api/terminal/*`,Client owner 通过短期、绑定父 Router Session 与当前 installation/Host/owner 的窗口凭据自动鉴权，Router 每次复核并注入签名身份；本地密码登录继续由 Server 管理。市场页面终端仅 Router owner 可访问。`embed=1` 让 Server 前端隐藏自己的页头、状态条和「结束会话」按钮,只渲染 xterm 画布——窗口标题栏和关闭按钮由 Router 这侧提供,不重复一遍。窗口按 `clientId + kind` 去重,因此同一 client 的控制台与终端各占一个窗口

---

## 10. 自升级

运维「服务与版本」的数据库备份格仅对管理员可见。`GET /v1/admin/database-backup` 返回最近文件、失败原因和需另存的密钥文件名。`POST` 立即启动一份手动备份，记入管理员审计，同时有备份在跑时返回 409。仅在进行中轮询，不提供下载。Turso 显示由平台备份。旧版无法打开当前数据库且存在升级前备份时，回滚格链接到[恢复说明](../operations/runbook-database-backup.md)。

本地库返回的 `offsite` 字段只供管理员查看，不含私钥。首次打开设置时用 `POST /v1/admin/database-backup/offsite/key` 生成或读取公钥。管理员用 `PUT /v1/admin/database-backup/offsite` 测试并保存。仅在启用中且地址和端口不变时沿用已确认的主机公钥。首次设置、停用后再启用或更换地址、端口时，都要核对并带回指纹。保存先取消上传，最多等 2 秒取锁，忙时返回 `busy`，测试总限 45 秒。相同路径的 `DELETE` 停用并保留密钥与远端文件。三项写操作均记录管理员审计。

运维「服务与版本」的「最新版本」查询失败时显示简短提示。原始错误和 HTTP 状态码保留在默认收起的「详情」中。

`src/admin/upgrade.rs` 实现进程自替换:

1. 同目录暂存临时文件(避开跨文件系统 rename 的 EXDEV)
2. 从 GitHub `latest` release 下载 `tokenswitch-router-linux-amd64`(180s 超时,仅 amd64,不校验 checksum)
3. `chmod +x`，执行 `--help`（5s）、`build-info`（5s，要求 `upgradeProtocolVersion=1`）及只读 `check-db`（30s）
4. 分块计算目标 SHA-256，保存目标构建和执行指纹
5. 复制并 fsync 同目录备份，原子覆盖 `.bak` 后原子覆盖安装目标，保留安装路径连续存在
6. 持久化重启交接，探测 systemd/nohup，再由 `setsid -f` 子进程延时重启
7. 新实例核对实际运行的 `/proc/self/exe` SHA-256，HTTP/SSH 启动且数据库健康后才确认成功

`src/admin/upgrade_task.rs` 将最近任务及最多 1000 条有序日志原子写入 `data_dir/upgrade/current.json`；broadcast 仅唤醒 SSE，快照和序号负责重放与补发。Operations 在版本卡下方显示固定高度的浅色面板，刷新恢复，结果须手动关闭。准备／下载／校验／哈希可中断，取消接受与进入安装共用同一状态锁；安装和重启不可中断。升级、重启、回滚共用服务操作锁。journal 故障隔离维护操作，不阻塞 Router 启动；替换后失败保留实际安装状态和备份，不自动回滚数据库。旧深色弹窗、断线就解锁和 health HTTP 200 就自动刷新升级页的逻辑已移除。[完整设计、协议和验证范围](../operations/router-upgrade-progress-and-cancellation.md)

升级可能改变数据库结构，旧程序未必还能启动。公开的 `GET /v1/admin/version` 仅为管理员预查 `.bak`，可选的 `rollback` 给出状态和能读到的目标构建信息。页面仅在 `ready` 且服务空闲时允许两步确认。预查结果按备份修改时间和大小在进程内复用，最多等 3 秒，未完成时后台继续检查。

执行回滚时持有服务操作锁，每次重新运行备份的 `--help` 和只读 `check-db`（30 秒），不使用预查结果。检查通过后才互换程序和备份并安排重启。数据库不兼容或无法确认时返回 409，保留两个文件原样，释放锁并记录 `service.rollback_refused`。回滚只替换程序，不还原数据库。

### Client 重启、关闭、卸载与下架

首页 Client 卡片的「运维」菜单按 `canRestart`、`canShutdown`、`canUninstall` 和 `canDelist` 提供入口。Client Web「设置」也提供关闭和卸载。两端都由 Router 复核当前归属、激活状态、在线情况、Client 和 Share 租约及结算进度。控制指令通过当前安装的签名通道下发。

| 操作 | 谁能执行 | 本机与 Router 的结果 |
|---|---|---|
| 重启 | 沿用升级权限，未出租时为所有者，出租期间按租约授权租户 | 保留数据，等待新进程心跳 |
| 关闭 | 已激活的 Client 所有者，要求在线 | 停止服务并退出进程。保留本机数据、安装身份和子域名。主机上执行 `tokenswitch-client resume` 可恢复 |
| 卸载 | 已激活的 Client 所有者，要求在线 | 清理本机应用数据并退出，保留程序和服务定义。默认保留 Router 身份和子域名，也可以选中同时下架 |
| 下架 | Client 所有者或 Router 所有者 | 解除平台接入，立即释放域名并从在线、离线列表移除。本人下架在线 Client 时先让本机受理清理。离线下架或 Router 所有者下架他人 Client 时仅处理平台数据 |

Client 或 Share 尚在租用、清理交接或结算时，三种停用操作都会被拒绝。关闭前还要先停止挂售。卸载和下架在受理后同步结束空闲挂售。市场里的「停止挂售」只阻止新订单，现有租约继续履行，子域名保留。预检与执行之间如果安装、域名版本、在线情况或清理范围发生变化，需要重新确认。数据库在处理期间阻止抢先成交、重新挂售、变更所有者及冲突的运维操作。

`installation_process_operations` 保存重启和关闭的记录。新 `boot_id` 结束原操作。重启窗口为 15 分钟，未确认请求或关闭后仍在线的确认窗口为 120 秒。Client 在关闭前写入 `shutdown-latch.json`，按实际托管方式禁用自启。只要停用标记仍在，再次拉起就会退出。预期离线仍计入在线状态，抑制相应的离线和恢复通知。

`client_lifecycle_operations` 单独记录卸载和下架。平台下架与本机清理分别显示结果。Router 收到受理响应或有效清理回执后推进平台操作，每 30 秒补处理未完成记录和待删文件。只有本机成功回执能确认清理完成，断开连接无法证明成功。Router 所有者下架他人 Client 须填写 1 至 200 字的原因，系统向原所有者发出 `client_delisted_by_router_owner` 通知。

下架会撤销安装来源的会话和窗口凭据，移除 Client、关联 Share、路由、运行日志及缓存。该 Client 的聊天室随下架清理，尚需用于处理交易争议的记录按争议保留规则处理。平台保留必要交易、结算、审计、域名版本历史和隔离旧公钥的 `installation_fences`。旧公钥再次注册得到 `403 client_delisted`。常规离线回收仍保留安装身份和子域名，回收后的域名可在「Client → 我的 → 已保留子域名」中下架。接口和回执字段见[协议说明](protocol.md)。

### Client 修改子域

首页 Client 卡片「运维」→「修改子域」（取代旧的「切换域名」双 Client 接管）。只有已验证所有者、隧道启用且在线的 Client 可以发起；输入框经 `GET /v1/installations/:id/subdomain/preview?subdomain=` 实时判定，提交走 `POST /v1/installations/:id/subdomain`（`expectedSourceInstallationId` 防止判定后持有者变化）。

- **判定顺序**（`src/store/client_subdomain_change.rs`）：语法不合法 → 保留名（`namespace::is_reserved_client_subdomain`：admin、api、dashboard、gateway、market、router、tokenswitch、www 等，及 `retired-`/`system-`/`internal-` 前缀）→ 本 Client 已在用 → 正在另一笔修改中（持有它的 Client 正参与另一笔修改，或已完成但目标 Client 尚未经显式 commit 或授权轮询确认的旧名，最多保留 24 小时）→ 有隧道行：属于本人 active installation 为 `own_*`，否则占用 → 无隧道但仍被 live public host、未释放 Client 租约别名或 Share 标签持有为占用 → 其余（包括只剩 tombstone 的历史名字）为空闲。保留名只对新选的名字生效，已在用的不受影响。复用历史名字时 public host revision 接着历史最大值递增，旧的 Client 网页窗口授权不会复活。
- **两种模式**（共用 `client_subdomain_takeovers` 两阶段状态机、恢复循环与签名 authorization 端点，migration 0145 加 `mode`）：`claim_free` 只改目标 Client，原名释放后任何人可再申请；`adopt_offline` 接管本人离线 Client 的名字，来源 Client 与旧接管一样被永久隔离、Share 停用、隧道改为 `retired-*`。来源在线、在宽限期内重连或正在重启时不可接管，提交前与提交时各再查一次。
- **阻断**：目标离线、隧道停用、已有进行中修改、在 Client 市场挂售/出租（来源同样检查）、目标 Share 有在租用户、重启/关闭进行中、新后缀下 Share 标签冲突，以及每 Client 滚动 24 小时最多 5 次非失败修改（`429`）。
- **名字复用**：tombstone 状态的 public host 在复用前移入 `public_host_label_history`，catalog 中每个 label 只保留一行。

### Buddy 积分摘要展示

Router 在 `frontend/lib/buddy-quota-summary.ts` 处理分享卡片、供应商详情及市场状态行。每次只汇总当前账号的单份快照，原始批次与同步协议保持不变。

- CodeBuddy 与 WorkBuddy 都将账号内各类有效 credits 合并为一项“已用/总额”，悬浮显示剩余积分。已用完和已过期批次同时退出金额与期限计算。只显示仍有余额的最早未来 `expiresAt`，悬浮只列同一时刻的本地日期时间。期限不全时提示最近已知到期，缺少期限时提示未知。全部用完显示暂无可用积分，仅剩过期余额时提示待刷新。官方用量独立展示。
- 两种产品的 `resetsAt` 只表示原始周期，不能当作积分失效时间。
- 国际 CodeBuddy 月度基础包有 Server 确认的 `buddyCreditBoundary` 时，摘要对比本期事件与各批真实失效。按最早时间显示「下次重置」「本期结束」「预计重置」或「最近到期」。同刻优先真实失效。已过期、已耗尽批次不提供倒计时。跨期后等待下一份账单，不沿用长期权益倒计时。
