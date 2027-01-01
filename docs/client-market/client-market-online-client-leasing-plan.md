# Client Market 在线 Client 能力租用规划

状态：已实施。在线租用于 2026-11-24 取代 SSH 托管（`d72b37d`），2026-11-26 按改进计划修订，2026-12-01 起默认实体子域租赁（§5.4）。本文记录在线 Client 租赁设计。卖家出租已验证 Client 的服务能力和网络出口，租户在独立工作区管理应用。第 5 节说明上架、选购和健康指标，第 6 节说明存量租约如何迁移，第 9.1 节记录五项调整的实现及兼容范围。第 11 节保留对应日期和版本的验收记录。

## 1. 已确认的产品决策

| 编号 | 决策 |
|---|---|
| D1 | Client Market 卖的是 Client 能力：服务、管理界面、Share、出口 IP 与地区，不卖主机 root。 |
| D2 | 开租关闭所有人的 Web Terminal，结束已有 PTY。 |
| D3 | 卖家在 Client Market 的「我的挂售 → 添加」选择自己的设备，也可从 Clients 卡片直接带入该机。Router 确认设备在线并具备独占管理能力后才接受上架。 |
| D4 | 租期内卖家**不能使用该 Client 的能力**：不能用自己的账号、Share 或流量，也包括卖家本机 CLI 经回环地址访问。 |
| D5 | 租期内控制台与应用管理权归租户。卖家本人、本机管理接口和旧凭据均不能进入。支持实体子域租赁的 Client（状态上报 `physicalHostLease`）把**自己的子域直接交给租户**：好的子域本身就是租用理由（2026-12-01 调整，见 §5.4）。 |
| D6 | 租户可在 Router Clients 页发起升级，在工作区重启、升级、回滚及设置自动升级策略。 |
| D7 | 从 SSH 托管切换到在线供给时采用空环境。已有在线租赁库通过迁移 0129 保留原租约、报价和回执，新租约直接采用独占管理。 |
| D8 | 只运行一个常驻进程（即 Client 本身），不在主机上另装 Agent 或 standby。 |
| D9 | 必须支持 NAT 后的主机。Client 本就通过反向隧道主动连 Router，这一点天然满足。 |
| D10 | 「选购 Client」统一展示已挂售的 Client，包含商家自己的设备。「我的挂售」单独管理供给。支持自租的设备对卖家本人成交价为零，对外挂牌价继续生效。 |
| D11 | 租户用下单的 Router 账号进入控制台。owner 的原密码保留在 Client 上，交还后要重新登录。卖家邮箱公开；租户邮箱只对该租约的卖家、租户本人和 Router 管理员可见，其他人看到「已租出」（2026-11-26 调整，见 [改进计划](../history/client-market-improvement-plan.md) P1）。 |

## 2. 为什么放弃 SSH 托管

| 问题 | SSH 托管现状 | 在线 Client 租用 |
|---|---|---|
| Router 运营者的权限 | Router 用唯一一把 provision 私钥以 `root@ip` 登录所有主机，私钥是普通文件（原 provision SSH 模块）。Router 被入侵即等于所有主机 root。 | 只能经 HMAC 控制通道执行固定的租约指令和触发升级，不会以管理员身份进入 Client。 |
| NAT 后的主机 | 需要从外部连入 22 端口，不支持。子域名认领还要求请求来源 IP 等于主机 IP（`authorize_client_market_subdomain_claim`）。 | Client 主动外连，天然支持。 |
| 租户权限 | 托管安装刻意保留 Web 终端，Client 以 root 运行，租户在租期内有 root，可以留后门、读取下一任的数据。 | 租户只有工作区内的应用层权限，读不到 installation 私钥，无法冒充 Client 抢隧道。 |
| 主机上的进程 | 租期内 Client 加 standby 两个常驻进程，空闲期 standby 一个。 | 一个 Client 进程。 |
| 运维面 | SSH 上架、依赖安装、二进制预下载、远端防并发脚本、standby 部署、隔离复查、SSH 终端。 | 全部不再需要。 |

## 3. 目标模型

### 3.1 对象

| 对象 | 含义 | 取代 |
|---|---|---|
| 上架项（Listing） | 一个卖家已在线、owner 邮箱已验证、签名确认 `exclusiveManagement` 的在线 installation | `router_ssh_hosts`（IP、端口、SSH 主机密钥） |
| 租约（Lease） | 某个租户在一段时间内独占该 installation 的能力 | 每份在线租约都有独立的 ID 和别名 |
| 租户工作区（Workspace） | 租户在这个 Client 上的全部数据，与卖家数据隔离，租约结束时删除 | 旧模式整机重装、整个配置目录清掉 |
| 租户子域名 | 每份租约一个，在 Router 侧映射到该 installation 的租户工作区 | 旧模式每次租用注册一个全新的 installation 和子域名 |

### 3.2 角色与权限

| 能力 | 卖家（owner） | 租户 | Router 签名代入 |
|---|---|---|---|
| Web Terminal | 关闭 | 关闭 | 关闭 |
| 升级、重启、回滚、升级策略 | 无 | 当前买家，含自租 | 代买家提交签名升级 |
| installation 绑定、owner 邮箱、主机级设置 | 交还后恢复 | 无 | 平台只处理签名租约指令 |
| 工作区管理、Share、备份、聊天和推理 | 无 | 当前租户 | 按买家账号、别名和有效租约校验 |

Clients 卡片与抽屉显示完整 owner 邮箱。当前租户邮箱只对该租约的卖家、租户本人和 Router 管理员返回，其他查看者只看到「已租出」；租户 Share 的 owner 邮箱同样按此规则打码。释放后移除租户。[快照过滤](../../src/store.rs)。租户使用自己的 Router 登录，自租免付款并使用同一工作区规则。[代理鉴权](../../src/proxy.rs) · [窗口票据](../../src/store/client_web_sessions.rs)

## 4. tokenswitch-client 改造

### 4.1 配置拆分为 installation 级和工作区级

| installation 级（始终属于卖家） | 工作区级（每份租约一份） |
|---|---|
| Router 身份：`installation_id`、Ed25519 私钥、`control_secret` | providers、accounts 及**独立的** `accounts.key` |
| owner 邮箱、owner 密码与会话 | shares、用量、请求审计、聊天记录 |
| 物理终端开关、出站代理、端口、owner 升级策略 | 租户会话、API token、租约自动升级策略 |
| 主机级日志 | 工作区日志、工作区备份 |

目录约定（示例）：

```
~/.tokenswitch-client/                 # installation 级：server.json 中的身份、owner 认证、主机设置
~/.tokenswitch-client/workspaces/owner/        # 卖家自己的工作区
~/.tokenswitch-client/workspaces/lease-<id>/   # 租户工作区，租约结束时删除
~/.tokenswitch-client/market-lease.json        # 上架状态、持久化指令序号和当前工作区授权
```

- 首次上架时备份现有数据。首次开租时将卖家数据迁入 `workspaces/owner/`，清理租户工作区后恢复到原路径。迁移可重入。
- **切换工作区通过重新执行同一二进制完成**。Server 持久化授权后结束当前运行时，以原启动参数载入目标工作区，重新建立 provider 密钥缓存、会话、Share 后台任务、SQLite 连接。installation 身份和卖家子域名持续有效，隧道自动重连。
- 租期内卖家工作区**冻结、不加载**。D4 靠这个机制保证，而不只是界面上隐藏。

### 4.2 身份与权限

Server 的 `resolve_web_admin_principal` 区分三个来源。

1. **LocalOwner** 在空闲安装上使用原密码。开租撤销该身份的浏览器会话并结束 PTY，租期内拒绝本机登录和管理请求。交还后用原密码重新登录。
2. **Router** 代入的物理身份在未释放租约期间同样被拒绝。签名平台控制通道继续处理同一租约的交付、回执和交还。
3. **LeaseTenant** 要求签名邮箱和请求域名同时与本机有效授权的 `tenantEmail,alias` 匹配。租户从自己的 Router 账号进入，不另设密码。租户的命令按 Web runtime contract 的 `workspaceAccess` 过滤，隧道接口投影本租约别名，创建和导入 Share 都按当前租户归属。

Router 控制面使用 installation HMAC 验证 `/_ctl/*`。未上架时，原有 Bearer 入口仍支持 Router 管理员协助，物理 Client 窗口票据仅签发给该 Client 的 owner。

此外：

- **本机回环也要拦截。** 租期内，127.0.0.1 上的代理请求同样必须持有租户工作区的 token。卖家本机 CLI 因此在租期内不能使用该 Client（D4，已接受）。
- **管理接口审计。** Server 的命令契约给每个 invoke 命令标注工作区权限。请求鉴权和 `/web-api/context` 使用同一分类。REST 入口单独按匹配路由授权；终端和 installation 级输入始终受主机策略约束。
- 备份与恢复只在当前工作区内生效；租户不能恢复 installation 级文件。

### 4.3 租户运维与交还

租户可从 Clients 卡片或个人租约详情升级 Client，也可在工作区调整本租约的升级策略。操作回执绑定租约，断线后重传。旧卖家协助与终端回执保留历史类型。退租先关闭租户入口，再处理第三方车位、审计回执与清理。Client 在本机保持锁定，直到收到 Router 已释放同一租约的签名确认。

### 4.4 上架和租期内锁定的主机级设置

| 设置 | 约束 | 原因 |
|---|---|---|
| 出站代理 | 租期内锁定 | 改动会改变租户买到的出口 IP 与地区 |
| owner 邮箱、Router 地址 | 上架期间锁定 | 上架项与收益归属的身份 |
| 终端开关 | 租约期间强制关闭 | 开租同时结束已有会话 |
| 重启、升级 | 租户可操作，按租约记录 | 停机计入探测记录（§5.7） |
| 下架 | Owner 可立即停止新订单，当前租约继续；本机同步独立推进 | 下架不改变租户权益 |
| 删除 installation 或改身份 | 有未完成租约、财务或清理义务时不允许 | 保护租约与清理隔离 |

### 4.5 租约指令 `/_ctl/market/*`

复用现有 HMAC 控制通道（Router [ctl_client.rs](../../src/ctl_client.rs)，Server `src/api/market_workspace.rs`）。下表描述逻辑操作。写入通过 `/_ctl/market/command` 提交，带 installation 级单调递增的 `sequence`。重复投递须与已持久化的操作一致，过期序号直接拒绝。检查和读取分别通过 `/_ctl/market/check` 和 `/_ctl/market/status` 执行。实际字段和回执见 [协议文档](../architecture/protocol.md)。

| 指令 | Client 行为 | 回执 |
|---|---|---|
| `/_ctl/market/check` | 按本次 challenge 检查设备并回调真实出口 | 版本与能力、工作区状态、资源快照、可选的 `aiReach`。Share 挂售与车位占用由 Router 先查市场记录。 |
| `lease_begin{leaseId, buyerId, tenantEmail, expiresAt}` | 创建工作区、写入授权、冻结卖家工作区、切换到租户工作区 | 工作区就绪、授权已生效 |
| `lease_extend{leaseId, expiresAt}` | 更新本地到期时间 | 新到期时间 |
| `lease_end{leaseId}` | 撤销授权、吊销租户会话与 token、删除租户工作区、恢复卖家工作区 | 工作区已删除、授权已撤销 |
| `return` 与状态确认 | Client 确认工作区已清理，Router 落库释放后回传 `releasedLeaseId`，Client 才解锁本机管理 | 匹配本次租约的交还回执 |

- **本地到期处理**。授权到期立即停止租户访问。有待交付的访问记录或第三方车位时保留工作区，重连后完成核对。其余工作区经过五分钟续租宽限且已排空，可以离线清理。Router 收到与本次租约匹配的回执后才释放库存。
- Client 在注册或心跳中声明能力 `marketLeaseV1`。上架和新租约还需要签名的 `exclusiveManagement`。

### 4.6 出口与地区

- `installations` 已经记录 `last_seen_ip` 与 `country_code`，来自隧道来源 IP。
- 上游请求的实际出口可能不同，例如卖家配置了出站代理。`listing_check` 必须通过**上游实际使用的出站路径**访问 Router 的出口探测端点，由 Router 记录真实出口 IP 并判定地区。
- 两者不一致时，市场卡片使用实测出口国家的旗帜。上架项接口另提供 `egressDiffers`。未识别出口国家时使用未知地区标识。

### 4.7 资源快照

Client 在本进程内读取 cgroup 的有效 CPU、内存和工作区数据盘容量，经签名控制请求返回硬件快照。

### 4.8 模型服务可用性

Client 从这台机器的实际出口直接访问 Claude 和 OpenAI，按[服务商的回应](../architecture/protocol.md#client-出口访问模型服务)分别报告可用、不可用或未检测。结果只反映当时的网络访问，无法保证买家账号可用。平台不做 IP 评分，不查询第三方 IP 数据。

- 卖家在发布前看到两家结果。明确不可用时，预检和挂售卡提示买家会看到这一项。服务状态不改变上架、租用、计费或退款条件。
- 商品卡和租约卡只列出明确结果。目录中有任一家明确结果时才出现「可用 Claude」和「可用 OpenAI」。每项只匹配 `ok`，两项同时选中时取交集。「查看全部」清除服务筛选和「只看可租」。
- 商品详情和「管理租约」显示每家最近的明确检测时间，缺失时显示「未检测」。结算时在确认框上方提示当前不可用的服务，买家仍可继续。

Router 将结果写入 `online_client_listings.check_json` 的 `$.aiReach`。每家独立保存状态、明确检测时间和连续拒绝次数。硬件刷新及能力同步保留该字段。首次明确拒绝可直接显示不可用。已有 `ok` 时，同一出口须连续两次复查明确拒绝才切换为 `blocked`。首次拒绝和 `unknown` 均保留原状态和时间，`unknown` 打断连续计数。超过 24 小时未刷新时按未检测返回。换 IP 后只使用新出口当次结果。

从可用确认转为不可用时，Router 向在租租户发一条 `client_ai_unreachable`，同一次复查的两家变化合并。站内信、双语邮件和已启用渠道共用一条通知记录，打开对应租约的「管理租约」。外发前核对收件人、租约有效期、检测时效和本次拒绝的起始时间。已经恢复、换出口或结束的租约不再补发旧提醒。

## 5. Router 改造

### 5.1 卖家上架

「我的挂售 → 添加」和 Clients 卡片的「上架到 Client 市场」打开同一个弹窗。单台设备直接显示，多台可更换。从卡片进入时预选该机，原设备失效时由卖家重新选择。单栏弹窗按设备、出租方式、发布确认排列，正文可滚动，底部操作保持可见。[上架弹窗](../../frontend/components/dashboard/client-market/client-listing-add-dialog.tsx)

| 卖家看到的状态 | 行为 |
|---|---|
| 检查设备 | Router 先查归属、激活与隧道、挂售资格、Share 占用，再经签名控制通道检查工作区、硬件和实际出口。返回首个阻塞及检查进度。仍有按日、整租、试用或拼团产生的 Share 买家，或有未释放车位时，弹窗列出 Share、买家数和已付/试用截止日，提供「管理 Share 挂售」，隐藏价格及确认项；没有买家的按日或整租挂售不阻塞，但提示租期内停售。车位挂售即使暂无买家也须先关闭。返回自动复检，保留同一设备的草稿。 |
| 可以上架 | 展示实测出口国旗、CPU、内存、架构、24 小时在线率和运行时长。默认免费，每位租户的免费天数不限，也可设 1–365 天。选择按月收费后填写 0.01–1,000,000 美元的月租，精确到美分，可加 0–720 小时免费试用（迁移 134 起按小时设置；0 表示不试用）。免费天数与试用小时分别保存。 |
| 收费资格待处理 | 设备预检同时读取收费资格。首次收费的已验证用户可在弹窗内认领自己的供应商身份，验证成功后回到原草稿。邮箱未验证、收费暂停、身份冲突分别提供相应处理提示。 |
| 确认发布 | 卖家确认租户独占控制台并管理升级，租期内 Web 终端关闭。更换设备会重新检查并清除旧确认。提交时 Router 再核验。`locking` 显示「已提交上架，等待 Client 确认」。结果不明时先查现状，收到对应 Client 的签名回执后才显示为已挂售。 |

协议保留旧版响应字段。新界面用 `probeStatus` 区分跳过远端检查、未收到有效回执和已经检查，用 `blocker` 选择处理入口。预检使用短时 challenge，验证供应商身份与正式发布各自显式提交。[上架协议](../architecture/protocol.md#在线-client-market-购买与控制协议) · [Router 实现](../../src/online_client_market.rs)

### 5.2 数据模型

- `online_client_listings` 以 `installation_id` 为主键，保存卖家、价格与试用条款、出口地区与 IP、上架状态、修订号、最近探测及硬件快照。
- `online_client_leases` 以租约 ID 标识每次出租。部分唯一索引 `online_client_exclusive` 保证每个 installation 同时只有一份未释放的租约。
- 退租、争议和审计使用不可变的 `terminationId`。退租记录中 `installation_id` 保存本次租约 ID，`host_id` 保存物理 installation ID。清理回执必须同时匹配这两个值。

### 5.3 租用流程

「选购」按大洲和国家浏览。Router 分别返回设备库存状态和当前账号的购买操作。「只看可租」采用与购买按钮相同的资格判断，卖家可以免费租用支持自租的设备。卡片展示价格、出口国旗与网段、可租子域名、30 天在线率和接入时长。观测稀疏时标记「样本不足」，硬件与在线日历在详情中查看。稳定性排序优先展示可租且观测充足的设备，也可按月租或接入时长排序。付费 Client 默认任何人可租，卖家可在挂售或修改条款时选「先由我批准」（卖家级设置，作用于其全部付费 Client）。需要批准的机器照常出现在「只看可租」里，排在可直接租的之后，显示「需卖家批准」和「申请租用」，申请后显示「等待卖家批准」；被拒绝的买家默认看不到。卖家在「挂售」页直接批准或拒绝，也可一键改为任何人可租，等待中的买家会收到通知。报价确认简短提示主机所有者可读取磁盘。自租要求 Client 签名声明 `ownerRental`，对外月租照常展示在卖家的挂售管理中，自租报价为零，无钱包冻结、分佣、免费额度消耗或自动续费。两种租用都会独占同一设备，成交回执定位到「账户 → 我的租用」中的该笔租约。[选购卡片](../../frontend/components/dashboard/client-market/online-shop.tsx) · [报价与成交](../../src/online_client_market.rs)

```
下单（复核报价、钱包余额和卖家访问权限，买家确认租用）
 → lease_begin（ctl，等待回执）
 → 启用租户子域名映射
 → 租户凭现有租约票据自动登录
退租或到期
 → 立即删除租户路由映射、停止计费
 → 结束租户 Share（§5.5）
 → lease_end（ctl）
 → lease_status 核对工作区已删除
 → 结算 → 上架项恢复可租
```

- 开通等待最长十分钟。开通失败走撤权与解冻流程，买家可以查看原回执，待库存恢复后重新选购。
- 开启自动续费的付费月租，本机授权延至本期结束后 72 小时。试用期间，在线的 Client 始终保有至少 72 小时授权。Router 用现有续期指令补足授权，暂停时也覆盖补款截止时间。本机授权只控制失联后的清理，停用和计费以合约为准。未开启或中途关闭自动续费的租约仍在本期结束，退租和收回仍按原截止时间执行。续费缺款的处理见 §5.7。
- 退租截止满 24 小时、第三方车位已结清但仍未收到清理回执时，Router 先按原规则退款或解冻买家余额（未开通的订单全额解冻，已开通的退还未使用部分），审计记为 `settled_without_cleanup`。上架项继续占用，直到 Client 交回与本租约匹配的清理回执；该回执不会重复结算。
- Client 离线时，Router 侧撤销照样立即生效，因为所有公网访问都必须经过 Router。磁盘清理等 Client 重连后由 ctl 或本地自治补做。**核对通过之前，上架项不能再租。**
- 租户在退租前可以导出工作区备份，复用现有备份接口，范围限定在工作区内。

#### 换一台 Client 或导入备份

租客可在新工作区清单第一步选「从旧 Client 搬过来」。Router 确认两份不同的租约都属于当前买家、仍在使用且两端支持 `workspaceMoveV1`。自租同样适用。新工作区必须没有账号、供应商和 Share。每份租约同时只能参加一次搬家。不支持时走现有租户升级入口。

1. 旧 Client 先拒绝新调用，停下使用登录凭据的后台任务，最多等 60 秒让在途任务完成。停用标记在工作区单独保存，重启后仍有效。
2. Router 在内存中转交最多 8 MiB 数据。新 Client 校验账号、供应商和 Share 的引用关系，一次写入，回执确认前保持停用。明确拒绝时 Router 请求旧 Client 恢复。未收到回执时按原编号重试，买家也可以取消。取消后先恢复旧 Client，新 Client 连上后只清理这一笔未经修改的导入。进入启用阶段后不能取消，启用结果不明时继续查询，不恢复旧 Client。新租约若在搬完前结束，要等新工作区确认删除后才恢复旧 Client。
3. 新 Share 使用新编号，尽量保留名称前缀，地址改用新机器的后缀。等它们绑定到新租约后，Router 在同一事务中更改买家所有层的首选和备用路由、去重、增加版本号、更新限定 Share 的 Key，并标记完成。满 10 分钟仍未出现的 Share 单独标明，不再阻塞其余部分。绑定机器的 Key 保持原样，结果里列出编号。网关地址不变，直接使用 Share 地址的工具要换地址。旧 Client 保持停用，买家自行按现有规则退租。

只带走账号登录、供应商和模型设置及顺序、Share 设置和本人限制。给别人的权限要重新授权，Token 市场的挂售也要在新 Share 上重新确认。已有登录失效的账号按原顺序列出。用量、日志、聊天、快照和机器设置留在原处。Router 的请求记录照常保留。

新版 ZIP 首项是未压缩的 `workspace.json`。浏览器校验后只上传这一项。Router 要求文件中的原租约属于本人且已释放，只对原租约绑定过的 Share 改指向。旧版 ZIP 需要更新原 Client 后重新下载。Router 不代存文件，重启后若新 Client 也没有收到备份，需要重新选择文件。旧 Client 无法再连接且没有备份时，只能重新登录。

先发布 Router，再发布 Client。接口和恢复责任见[通信协议](../architecture/protocol.md)。

### 5.4 入口与路由

- 每份租约仍分配内部句柄 `rent-<20 hex>`（`online_client_leases.alias`），它的 public host 是租约的生命周期闸门：开通前 disabled，reconcile 确认工作区后激活，结束时 tombstone。
- **实体子域租赁（2026-12-01 起的默认）**：Client 上报 `physicalHostLease: true` 时，报价把该 Client 当前的隧道子域 S 写进 `hostLabel`，成交时存入 `online_client_leases.host_label`（迁移 0146，未释放租约间唯一）。下发给 Client 的 grant `alias` 就是 S，租户直接使用 `https://S.<域>` 和 `{slug}--S` 的 Share。报价后子域改名或 Client 降级会让成交返回「Client offer changed」，需重新报价。
  - Router 代理在 S 上按租约状态放行：active 走租户路径（与别名租约相同的票据、终端禁用、`tenant_session_required`），starting 返回 409 `lease_starting`，已结束未释放返回 410 `lease_ended`。根路径 GET 跳转到 Router 的「打开工作区」或租用记录，与 `rent-` 主机一致。
  - `rent-` 主机在实体租约下不再解析（`alias()` 只认 `host_label IS NULL` 的旧租约）。
  - 租期内子域不可改名（`client_market_pins_installation`），也不能被别的 Client 申请（`label_held_without_tunnel` 检查 `host_label`）。
- **旧租约与旧 Client**：`host_label` 为 NULL，租户使用 `rent-` 别名，卖家原子域名关闭控制台入口（403 `workspace_leased`）。
- 商店卡片对可实体租的 Client 公开显示子域（`physicalHost`、`hostUrl`）并支持按子域搜索；其他 Client 仍显示中性标签。
- 租约结束时撤销闸门，前租户手里的票据和 token 立即失效；实体租约结束后同一子域回到卖家。

### 5.5 Share 归属

- 租户创建或导入的 Share 使用当前工作区身份。Router 核对签名请求所属租约，将 Share 与 `leaseId` 绑定。[Share 归属](../../src/online_client_market/shares.rs)
- 租户可以在「我的租用」从在线 Share 进入 [Token 市场](../architecture/token-market.md)，用自己的账号按用量卖额度，收入归租户。机主和租户各自管理自己的挂售。出租期间机主的旧 Share 暂停接单，交还后符合条件即可恢复。整机租约仍与按日、整租、拼团和旧车位互斥。
- 租约到期、收回或退租时，工作区一旦失效就停止派新单，已发出的请求按原规则结算。清理工作区时一并退役租户的 Token 挂售和待确认的修改。下一份租约不能沿用这些挂售。
- 实体子域租约结束后，租户 Share 的主机名 `{slug}--S` 保留 30 天（`TENANT_SHARE_LABEL_QUARANTINE`），期间卖家不能用同名 Share 接走前租户 API 用户的流量；超过 30 天按原规则随子域复用。
- 租约结束后，先撤销租户公网访问，再结清其挂售和第三方车位。Client 的清理回执与资金结算分别记录。原卖家恢复可租需要同时满足清理与结算条件。[Share Market 立即退租](../share-market/share-market-immediate-termination.md)

### 5.6 Web 访问委托

[client_web_sessions.rs](../../src/store/client_web_sessions.rs) 中的委托规则调整为：

| 访问者 | 规则 |
|---|---|
| 当前租户 | 从市场、账户或租户域名根地址进入独立标签页，以 Router 账号自动登录。旧 Client 回退到 Router 内嵌控制台。 |
| 卖家 | 空闲期正常登录，租期内只能在 Router 管理供给和退租事项 |
| Router 管理员和 Router owner | 继续不委托 |
| 市场页面的终端入口 | 租期内不显示入口，物理与租约请求均被拒绝。 |

浏览器经主域签发并用表单 POST 交接一次性票据。工作区窗口在到期前轮换短期 token，父会话失效后回主域重新验证。退租会撤销别名及窗口访问，买家可在确认退租之前直接下载工作区 ZIP。请求、响应、错误码及兼容握手见 [Client Web 窗口登录](../architecture/protocol.md#33-client-web-窗口登录)。

商店是买家的下单入口。自动续费选项变化或报价到期时只重新读取本商品。刷新失败后显示重试入口，条款变化后需要再次确认。限时免费报价显示买家剩余额度，待开通订单预留该额度。试用时长按可用服务计算。余额不足时可在原页充值。成交回执定位本次租约，开通期间只加快读取这份订单。响应丢失时，当前买家可用原报价 ID 重取同一回执。开通成功后通知买家，开通失败时展示冻结款状态。修改挂售价默认只影响新订单。卖家可以另选「也改成新月租」，本期价格不变。

### 5.7 健康与结算

选购卡片、可租判定和租金结算分别回答设备是否稳定、现在能否交付、已交付服务如何计费。

| 用途 | 数据口径 |
|---|---|
| 选购中的 30 天在线率 | 最近 30 个 UTC 日的在线分钟之和 ÷ 观测分钟之和（`installation_online_days`）。观测不足 3 天或覆盖不足一半时标记「样本不足」，无观测显示「暂无观测」。 |
| 上架弹窗中的 24 小时在线率 | 最近 24 小时内有健康记录的分钟数 ÷ 有健康或不健康记录的分钟数。覆盖不足半天时附样本分钟数。与 Clients 页共用隧道观测数据。 |
| 运行时长 | 从 installation 首次接入 Router 起算。当前系统这次开机的时间不参与计算。 |
| 当前可租 | 已挂售、没有未释放的租约、没有待完成的退租结算、没有使用中的 Share 买家或车位，具备租赁能力、签名确认独占管理，最近十分钟工作区探测健康，控制台通过下述可用性判断。自租还要确认自租能力。 |
| 服务结算与规格刷新 | Router 约每五分钟经签名通道探测服务，按 UTC 时段记账。硬件快照约每小时由 Router 主动请求。旧 standby 的每小时随机自报已退役。 |

- 供给视图把 Share 占用记为 `share_in_use`，优先级直接高于 `available`、低于占用、暂停、离线、升级、切换、待升级和未知故障；它不是空闲库存。任一未结束的按日、整租、试用或拼团订阅，或未释放的旧车位都会进入该状态，全部结束后无需人工操作即恢复可租。只有卖家库存和上架预检返回 `shareUse`（买家总数及各 Share 的买家数、截止日和是否还能续订）；商店对买家只按普通不可租处理，不披露原因或买家信息。谁先成交谁优先：已有这些订阅时不能上架或成交整台 Client，已有未释放 Client 租约（包括 `starting`）时不能新卖、试用或绑定拼团。
- Router 定时检查已上架或租用中的 Client 的控制通道及工作区。每五分钟窗口内的调度带有抖动。空闲挂售的 Client 离线后重新连上隧道时，Router 会立即重查，但离上次检查至少 30 秒。已租出的 Client 仍按原计划检查。
- 控制接口正常时，市场还会[核对控制台入口](../../src/online_client_market/console.rs)。最近 10 分钟没有一次 `probe_succeeded`，且 `public_probe_failed_backend_reachable`、`probe_failure_confirmed`、`route_offline`、`route_reconnecting` 合计至少 15 次，才记为 `console_unreachable`。网站入口未转交、检查忙、路由变化等不算失败。用户请求记录没有响应结果，不能证明打开成功。
- 已标记的机器要在最近 3 分钟有一次成功才恢复。重启后没有读数时保持原判断。读数查询出错会记警告，沿用原有检查。挂售预检、发布、报价和付款也会即时核对。报价和付款仍要求供给为 `available`，失败不扣款。续租、归还、清理和下架照常进行。
- 控制台持续打不开时，空闲挂售显示暂不可租。卖家能看到首次确认时间和排查建议。恢复后自动可租，原价和挂售设置不变。
- 每 5 分钟记录一个探测时段。一个完整 UTC 小时含 12 个时段，其中 10 个成功即计为可用。首尾部分小时按相同比例计算。服务在某个时段中途开始或结束、而该时段带随机偏移的探测落在窗口之外时，该时段不计入分母，避免卖家因探测时机损失最后不满一小时的收益。
- 单台控制台故障按租约探测失败处理。不可用的小时不收费，中断提醒、免补偿退租和信用记录沿用原规则。若同时打不开的在线 Client 至少有 2 台且占在线总数的一半或以上，已租设备保留健康样本，同格记一次 `entry_down`，按下述平台入口故障结算。在线范围包括未挂售设备，只计已激活、开启监控且状态为在线的 Client。空闲设备仍不可租。
- A failed console counts as a failed lease check. If at least two online Clients are affected and they make up at least half of all online Clients, the seller keeps a healthy sample. Router marks the slot as an entry outage for billing. Unrented Clients with a failed console stay unavailable in either case.
- 付费月租不可用的小时全额退回买家余额。工作区正常，但最近 3 分钟内最后两次公网检测都没有连到 Router（包括前置代理直接返回 200 的情况）、请求均未转交给 Client 且直连均正常时，若过去 24 小时公网探测成功过或上一格已标记，就把这一格记为入口断开。本次连续失败期间有外来请求到达该 Client，就不标记。若 Router 也无法访问主站，但仍收到过半在线 Client 的心跳，同样不标记。只有外部用户无法访问、Router 自己还能连通的断线无法检出。入口断开的格子计为平台原因，不计可用。其余格子正常时，同一 UTC 小时的 12 格中满 3 格断开才退整小时租金。停机前最后一次探测正常时，整段缺失的探测和 Router 启动后 5 分钟内的失败探测也计为平台原因。正常和平台原因合计达到同一可用门槛，平台在退款时一次性补给卖家该小时按本期费率扣除佣金后的净额。补偿立即可用，平台不收佣金。未达门槛由卖家承担，已结算的小时不追补。
- Buyers get a full refund for each unavailable hour of paid monthly rent. Router marks an entry outage when the workspace is healthy and neither of the two most recent public checks in the past three minutes reached Router. This includes cases where a front proxy returned 200 itself. Neither request may have been forwarded to the Client, and both direct checks must have passed. A public check must have passed in the past 24 hours or the preceding slot must already be marked. Router skips the mark if an outside request reached this Client’s address during the outage. It also skips the mark if it cannot reach the main site but still receives heartbeats from a majority of online Clients. Router cannot detect outages that affect only outside users while its own checks succeed. Marked slots count as platform failures. If all other slots passed, three marked slots out of 12 in one UTC hour trigger a full hourly refund. If the last check before downtime passed, the platform also counts missing checks in full slots and failed checks in the first five minutes after Router restarts. If healthy and platform slots together meet the availability threshold, the platform credits the seller once, alongside the refund. The credit equals the usual net rent at the period’s fixed commission rate. It is available immediately and carries no fee. The seller bears the loss below that threshold. Previously settled hours receive no additional credit.
- 租户发起维护时的停机照常计入可用性。
- 卖家和使用中租约的租户在卡片出口行看到完整出口 IP。其他人看到 IPv4 的前三段（如 `192.0.2.xx`）或 IPv6 的 `/64` 网段，IPv4 映射地址按 IPv4 处理，无法解析的地址留空。非卖家看到的设备名使用 `client-<installation 前 8 个字母或数字>`。[地址处理](../../src/store.rs) · [网络详情](../../frontend/components/dashboard/client-market/online-shop.tsx)
- 当前页面只请求在线率、观测覆盖和运行时长等选购数据。旧版页面仍可通过原列表请求取得过去 24 个完整 UTC 小时的可用小时数，详见 §9.1。[列表 API](../../src/online_client_market.rs) · [市场探测与对账](../../src/online_client_market/reconcile.rs)

#### 月租改价和续费

- 第一笔月租已付、仍在使用的租约才可改价。免费、自租、试用、待开通、退租中和收回中均不适用。新价按美元分填写，范围为 1 到 100000000。改挂售价和提出新月租在同一事务完成。
- 降价从本期结束时自动生效。涨价提前至少 7 天提出，从本期结束时生效。差一秒也要先按原价再租一个月，日期按原月租起始日计算，遇短月取月末。未同意涨价的租客在新价生效日结束租用，不扣新一期的钱，照常撤销访问和清理工作区。
- 每份租约只有一条[待生效价格](../../schema/0227_online_client_price_changes.sql)。修改金额会换版本、清除同意并重算日期。已同意的金额只能调低或撤回。卖家撤回后按原价续租。租客可以关闭自动续费反悔，本期结束后停止租用。重新开启须确认看到的金额和版本。涨价仍有效时提前退租免补偿，已核准的退租预览在两分钟内有效。
- [下期取价](../../src/online_client_market/price_changes.rs)供钱包、缺款提醒、租约详情和实际扣款共用。待同意的涨价到生效期前不列作该期支出。已同意或降价后，续费成功才在同一事务更新合约价格、移除待生效记录。每期金额以该期实际扣款为准，历史写入 `online_client_events`。
- 已付过月租的 Client 自动续费缺款时，暂停工作区和租约内的 Share，保留数据和待生效改价。买家在暂停后 24 小时内补足余额，按已确认的下期价格自动续租，新一个月从扣款成功时起算。暂停期间买家不付费，卖家没有收入。满 24 小时仍未扣款，租约以 `insufficient_funds` 结束并清理工作区。暂停期间关闭自动续费或退租立即结束，免补偿。财务冻结的等待时间不计入补款期限。

#### 免费 Client 闲置收回

卖家免费挂售时默认勾选「没人用就自动收回」。现有免费挂售也默认开启。修改开关会递增报价版本，旧报价需要重新确认。租约只认下单时的条款。付费、付费前的试用、自租、旧租约和关闭开关后新下的订单都不适用。

- 从开通和最近一次使用中较晚的时间开始算。没建过 Share 的，连续 3 天没用就收回。建过 Share 的按 7 天算，删掉 Share 也一样。
- 打开工作区、加账号、建 Share、升级、重启或点「继续保留」都算使用。任何人成功调用工作区里的 Share 也算，包括 Token 市场的买家。机主的操作、探测和健康检查不算。
- 每 15 分钟检查一次。按五分钟探测记录累计可用时间。离线、网站入口中断、维护和 Router 停机缺失的时段不算。通知期间遇到中断也会顺延。
- 至少提前 24 小时发一条站内通知，邮件可用时也发一封，直达「我租的 Client」。使用一次或点「继续保留」就会取消收回，重新计时，不另发取消通知。保留接口为 `POST /v1/client-market/online/leases/:id/keep`，只允许当前租客操作。
- 查不到本次站内通知就不自动收回。邮件已发出时，从发出起算满 24 小时可用时间。没有邮件投递记录时，从站内通知写入起算满 24 小时可用时间。有投递记录但一直没发出时，等到站内通知写入满 72 小时，再按站内通知判断是否已满 24 小时可用时间。
- 安排和执行时都要在线可用，最近一次网站入口探测必须成功。到点后取得新的在线回执，在撤权的写事务里重新核实条款、通知、使用和可用时间。证据不全就顺延。清理确认后通知双方，机器保留挂售，不拉黑租客，不收补偿。免费租约结束不受双方账务核对影响。固定免费期仍按原期限结束。
- 开通满 24 小时，租客从没加过账号、没建过 Share、没有请求时，卖家可以选「租客没用过，立即收回」。提交时再次核实。默认不下架，不用填说明。卖家看到使用天数，看不到具体操作。
- 这两种收回都不计入卖家中途收回次数或租客违规。闲置通知期间，卖家仍能按原规则收回。卖家另行安排后，以卖家安排为准，租客使用不会撤销它。详见[闲置判断](../../src/online_client_market/idle.rs)。

#### 卖家出租记录

卖家可以随时提前收回机器，买家租之前就能看到他们过去怎么做。[统计](../../src/online_client_market/record.rs)按卖家一次算好，商店、卖家本人和游客看到的数字相同，只含数字，不含买家、租约或说明。

- 范围是最近 90 天内有服务的租约，包括正在出租的。自租和没有开通的订单不算。
- **中途收回**排除上述两种闲置收回。其他收回已生效，且约定的收回时间早于租约自己的结束时间，才计入。结束时间是已付月租的期末、剩余试用用完或固定免费期满，不定期免费租约没有结束时间，收回就算。
- 卖家手动安排的通知期内租客先走，仍算卖家收回。「本期结束时」收回、24 小时内本来就到期的、续费缺款暂停后（已付的一期已用完）收回的、已取消的和还没生效的都不算。机器离线、入口故障、试用结束、余额不足和租客自己退租也不算。
- 卖家称租客违规的次数单独列出，仍计入中途收回。
- 已结束的租约不足 2 次不显示最长时长，不足 3 次不显示通常时长，中途收回不足 2 次不显示收回前用了多久，避免对应到某一位买家。
- 已结束的租约里，中途收回至少 2 次且不少于三分之一，记为经常收回（`frequentReclaims`）。商店卡片标成琥珀色，「稳定」排序在同一可租状态内排到后面，价格和接入时长排序不变。这条规则只写在 Router。

商店卡片、详情抽屉和租用弹窗显示记录，租用弹窗还写明卖家可以提前收回。卖家在「挂售」页的「买家看到的记录」里看到同一份，收回前会提示是否计入。有 Client 在挂时，[供应商页](../market/provider-ranking.md#卖家记录)的详情也显示这份记录，经常收回时列表和「我的排名」还会显示收回次数和出租总次数。

## 6. 环境迁移与验收计划

新环境可从空库初始化。已有在线租赁库经 0129 将存量租约标为管理版本 1，0130 更新供给视图。现有租约 ID、资金和历史事件继续有效。原买家可重取已成交报价的回执，未成交的旧报价需要重新获取。[租约迁移](../../schema/0129_client_rental_management.sql) · [供给视图](../../schema/0130_online_client_supply_availability.sql)

版本 1 的有效租约保留买家的工作区，缺少独立窗口交接能力时回退至内嵌窗口。Router 关闭物理公网窗口，旧宿主程序仍按原规则处理本机访问。Clients 卡片提示待迁移，抽屉和买家租约详情说明两种处理方式。需要继续履约时由 owner 在宿主上更新 Client，也可先退租再由 owner 升级。原位更新后，Router 须收到序号一致的签名回执，确认独占能力、同一租约、别名、租户邮箱、运行工作区及有效授权期限，回执若带买家 ID 也须匹配。正在封锁、切换或交还的工作区会继续等待核对。确认后原租约转为版本 2，有升级能力的 Client 自动向租户显示升级入口。[状态核对](../../src/online_client_market/reconcile.rs) · [买家租约详情](../../frontend/components/dashboard/client-market/rental-records.tsx)

以下步骤用于环境验收。本轮只做静态检查，未执行环境验收。

1. 在新环境为 Router 准备独立数据目录、空数据库、域名、TLS 和 owner 设置，按正常启动方式初始化。Router 的入站 SSH host key 用于 Client 反向隧道。
2. 在另一个空数据目录初始化 Server，配置同一 Router、Client 子域名和卖家身份，验证 owner 并建立反向隧道。Client 进程直接处理资源探测。
3. 分别从「我的挂售 → 添加」和 Clients 卡片进入。检查 Share 占用、处理后返回、免费和月租切换、收费资格验证、发布待确认及签名回执后的库存。检查卡片的地区旗帜、CPU、内存、架构、在线率与运行时长。
4. 用第二个账户报价并确认租用，检查独立租户工作区、租户升级权限及卖家入口和所有网页终端的关闭状态。在 Clients 卡片和抽屉核对买卖双方及匿名查看的完整邮箱。若验证第三方车位，让第三个账户购买租户工作区内的 Share 车位。
5. 租户退租后核对旧票据立即失效。第三方车位须先撤权结算，卖家工作区恢复并完成本次清理回执与待处理结算后，卡片应自动恢复可租。最后由卖家下架并重新上架，记录公网链路的实际验收结果。

## 7. 信任关系

| 一方 | 能做什么 | 与 SSH 模式比 |
|---|---|---|
| 卖家 | 持有主机 SSH/root 权限，租期内无 Web 控制台或终端权限 | 系统权限仍由主机所有者持有 |
| 租户 | 只有工作区内的应用层权限，没有终端 | 更安全：读不到 installation 私钥，无法冒充 Client 抢隧道或留后门 |
| 前租户 | 地址、票据和 token 随映射删除失效；工作区随租约结束删除 | 更安全 |
| Router 运营者 | 只能执行固定的租约指令和触发升级（升级来源固定为 GitHub release） | 从“所有主机长期 root”缩小到固定指令 |

Router 运营者与 release 发布者目前是同一方，因此本方案不防运营者本人作恶。它收窄的是 Router 被入侵后的影响面。

## 8. 边界情况

| 场景 | 处理 |
|---|---|
| 租期内 Client 离线（卖家关机、网络或进程故障） | [租约探测](../../src/online_client_market/outage.rs)从首次失败起计，缺样时段不计，短暂恢复后又失败仍算同一段。中断满 10 分钟通知租客，连续成功 10 分钟后通知恢复。不可用的 UTC 小时不计收益，已付费用按整点结算退回，试用不扣不可用时间。连续中断满 48 小时或最近 7 天累计满 48 小时，通知租客可免补偿退租。恢复后七天滚动累计仍达标也可免补偿。退租撤销访问且关联 Share 结清后，退回全部剩余租金，不进入补偿争议。 |
| 租约将在到期时结束（未开自动续费、免费期、仅试用、卖家收回） | 提前 72 小时和 24 小时各发一条必达通知 `client_lease_expiring`；总时长不足 72 小时的只在剩四分之一（至少 1 小时）时发一条。写明到期后账号、Share 和 Key 会删除，并给出开启自动续费和下载备份的入口；发送前复核，已续费的不发。租用卡片和管理租约在最后 72 小时显示同样的提示。结束后只发一条 `client_termination_settled`，写明原因、数据是否已删除、退款和补偿。[到期计算](../../src/online_client_market/expiry.rs) |
| 自动续费余额不足 | 提前 72 小时、24 小时提醒差额。扣款失败时发一条必达暂停通知，剩 6 小时仍未扣到款再发必达提醒。买卖双方都能看到截止时间，补款续租成功后通知买家恢复使用。 |
| 试用后继续租用，首月余额不足 | 按剩余可用试用时间预计结束时刻，沿用到期提醒分档，每档提醒一次。补足后不发。首次扣款失败立即结束并清理工作区。 |
| 自动续费成功但机器一直连不上 | 本机授权到期再过 5 分钟仍未续上授权，以 `client_unreachable` 结束租约，退回未使用的租金，不扣补偿。 |
| 到期或退租时 Client 离线 | Router 侧立即撤销；重连后执行 `lease_end` 或本地自治清理；核对前不能再租。除上述中断免补偿退租外，离线满 24 小时先完成买家退款或解冻（§5.3） |
| 卖家 Client 下单后再未上线 | 未开通的订单 10 分钟后结束；24 小时后全额解冻买家余额，上架项保持占用 |
| `lease_begin` 回执超时 | 先用 `lease_status` 判定是否已生效；未生效则不扣费并允许重试；已生效则继续后续步骤 |
| 卖家在租期内下架 | 立即停止新订单，当前租约继续，本机下架在租约收尾后同步 |
| 卖家在租期内删除或改 owner 邮箱 | 不允许 |
| 卖家在租期内改出站代理 | 锁定 |
| 租户升级后出现问题 | 自升级流程已有健康检查与回滚；停机计入探测记录 |
| 卖家想绕过冻结使用租户账号 | 回环同样需要租户 token；root 直接读盘只能靠告知与信誉约束 |
| 卖家 Client 版本过旧 | 缺少独占管理能力时暂停新上架、新报价和成交。存量租约在签名确认升级前显示待迁移 |
| 租户 Share 上仍有第三方车位 | 先走 Share 立即退租与结算，再下发 `lease_end` |
| 卖家提出涨价后租客尚未同意 | 立即发送必达通知。生效前 72 小时和 24 小时提醒租客查看新价、下载备份或搬家。发送前复核版本和租约。同意、撤回或退租后停止对应提醒。 |
| 卖家希望本期结束时收回 | 付费月租还剩超过 72 小时时默认选择「本期结束时」。撤回待生效价，关闭自动续费，立即通知租客结束日期。到期按正常服务结清整月，因收回退款为零。取消后恢复原续费设置，已撤回的改价不恢复。 |
| 免费 Client 没人用 | [闲置收回](#免费-client-闲置收回)单独提前 24 小时提醒一次，租客可以继续保留。 |
| 卖家需要提前收回机器 | 可提前 24 小时通知（已付租期更早结束则在租期结束时收回，续费缺款已暂停的立即收回，未开通的订单立即取消），期间自动续费关闭、「试用后继续」改为仅试用、租户退租不扣赔付，取消收回后恢复原来的设置；卖家的说明对租户可见并写入退租记录；租户违规时可立即收回，必须写明原因。两种方式都按卖家责任结算，租户未使用的租金全额退回；付费期内提前收回还要[另外补偿租户](client-market-immediate-termination.md#卖家提前收回的补偿)，违规收回由站长裁定。可选「以后拒绝这个租户」「收回后下架」。提前收回计入[公开出租记录](#卖家出租记录)。[卖家操作](../../src/online_client_market/seller.rs) · [到期执行](../../src/online_client_market/reconcile.rs) |
| 租期内出口 IP 变化 | Router 每小时重新验证真实出口；IP 变化时记入租约事件并通知租户，通知带完整的新旧 IP 和国家。[出口复核](../../src/online_client_market/reconcile.rs) |
| 卖家想暂停接新订单 | 「暂停接单」不影响当前租约；商店隐藏，报价和成交被拒绝，恢复后可再租。未选择同步改价时，修改挂售价只影响新订单 |

## 9. 分期与验收

| 阶段 | 内容 | 验收要点 |
|---|---|---|
| P0 供给切换 | 建立在线 Client 上架入口 | 市场仅展示在线 Client 供给 |
| P1 Client 端 | 配置拆分与数据迁移；工作区与切换；三类身份；管理接口审计与标注；独占管理与租约操作回执；`/_ctl/market/*`；本地自治清理；出口探测；资源快照；`marketLeaseV1` | 卖家数据在租期内不可用、租后完整恢复；租户看不到 installation 级数据；回环拦截生效；指令幂等、过期序号被拒绝 |
| P2 Router 端 | 上架项与前置检查；租约流程；租户子域名映射；Share 按工作区归属与租后结束；Web 委托调整；主动探测与结算改造 | 租户建的 Share 收益归租户；租后旧入口立即失效；离线到期能补清理；核对前不能再租 |
| P3 前端 | 上架弹窗、选购卡片、租户控制台与升级、完整租户身份、退租前备份 | Share 阻塞时只有处理入口，收费验证保留草稿，自租报价为零，租户通过自己的 Router 账户进入工作区 |
| P4 空环境切换 | 移除 SSH 托管入口、出站 provision 密钥、远端任务和独立 standby | 空数据库可初始化，在线工作区、主动探测、退租和反向隧道工作正常 |

<a id="client-market-design-gaps"></a>

### 9.1 五项调整的实施结果（2026-11-26）

| 项目 | 当前行为及兼容范围 |
|---|---|
| 存量租约 | Clients 与买家租约详情识别待迁移的版本 1 租约。原位更新以有效签名状态为准，保留原租约、别名和账务。首次迁移与交还后升级的路径见第 6 节。[租约核对](../../src/online_client_market/reconcile.rs) · [租户升级](../../src/online_client_market/upgrades.rs) |
| 可租供给 | 商店、报价及首次成交、卖家库存、地区统计、排名空闲数和准入申请统一使用供给视图的 `availability`。缺少有效检查快照的已挂牌设备继续接受签名探测。总挂售包含已挂牌的占用或待升级设备，可租数只计 `available`。自租单独核对 `ownerRental`，第三方买家的准入和收费条件仍在交易时核验。2026-12 的迁移 0200 在同一视图加入 `share_in_use`，所有读取方无需各自判断 Share 占用。[供给视图](../../schema/0200_online_client_share_use.sql) · [报价与库存](../../src/online_client_market.rs) · [地区统计](../../src/market_providers.rs) · [排名](../../src/market_provider_rank.rs) · [准入](../../src/market_access.rs) |
| 出口地址 | 服务端按地址族生成公开网段，卖家仍能核对完整出口；租户在租期内可看到完整出口 IP。商店卡片以出口国家和网段为首要信息。租户邮箱不再公开（D11）。[地址处理](../../src/store.rs) · [出口展示](../../frontend/components/dashboard/client-market/online-shop.tsx) |
| 不可租原因 | 最近十分钟有明确隧道断开记录才显示离线。签名回执可区分升级中和工作区切换中。控制请求失败、缺少观测或观测过期时，已具备独占管理的空闲设备显示暂不可租。[探测与对账](../../src/online_client_market/reconcile.rs) · [前端状态](../../frontend/components/dashboard/client-market/host-utils.ts) |
| 旧健康展示 | 已删除停用的 standby 健康组件辅助代码和词库。当前页面请求 `includeAvailableHours24=false`，跳过可用小时聚合。旧版商店还读取 `availableHours24`，原 URL 继续返回真实结果，一次查询按设备和小时汇总。五分钟履约样本仍用于结算。[列表请求](../../frontend/lib/online-client-market.ts) · [兼容查询](../../src/online_client_market.rs) |

本轮未运行测试或部署。行为验收条件见 [Client Market 用例 H-01 至 H-32](../ui/ui-test-plan.md#7-client-market-在线供给h)。

### 9.2 改进计划的实施（2026-11-26）

租户邮箱不公开、卖家收回、公开标题与修改条款、暂停接单、Client 仅试用与精简结账、以出口为中心的商店（30 天在线率、按接入时长排序、搜索与分页、详情抽屉）、「我租的 Client」与开通引导、计费小时展示和用词统一已按 [Client Market 改进实施计划](../history/client-market-improvement-plan.md) 实施。数据库变更见 [迁移 0131](../../schema/0131_client_market_seller_controls.sql)，供给视图在其中增加 `paused`。本轮同样未运行测试或部署。

## 10. 关键代码位置

| 主题 | 位置 |
|---|---|
| Router 签名身份与租户授权校验 | tokenswitch-client `src/api/session.rs`（`resolve_web_admin_principal`） |
| HMAC 控制通道 | Router [ctl_client.rs](../../src/ctl_client.rs)；Server `src/api/market_workspace.rs` |
| Share 工作区绑定与收益归属 | [shares.rs](../../src/online_client_market/shares.rs)（`bind_share`、`share_owner`） |
| 市场 Client 的隔离与委托 | [proxy.rs](../../src/proxy.rs)（`online_client_market::management_protected`）；[client_web_sessions.rs](../../src/store/client_web_sessions.rs) |
| 租约唯一索引 | [迁移 127](../../schema/0127_online_client_leasing.sql)（`online_client_exclusive`） |
| Share 托管授权（可参照） | [share_market.rs](../../src/share_market.rs)（`managedGrant`、`try_apply_dispatched_edit_via_ctl`） |
| 资源采集 | tokenswitch-client `src/workspace_hardware.rs` |


## 11. 历史实现与运维记录

以下为当时版本的验收记录。2026-11-26 的独占管理规则取代下列历史卖家协助流程，当次测试结果仅适用于其记录的版本。

- 在线租约放在迁移 127 的独立表中，物理 installation 和租约使用各自的身份。平台钱包、准入、退租预览、赔付和争议共用既有服务。公开结算证据只取本租约的探测时段。
- Server 首次上架会做一致性备份。在持有 installation 目录锁的启动阶段，存在租户授权就把卖家私有存储原子移至 `workspaces/owner/`，再加载 `workspaces/lease-<uuid>/`。恢复卖家时将原文件移回原路径，使离线维护工具和既有备份继续可用。逐项重命名与目录同步可重入；同时存在两份文件时停止恢复并保留两份。当前工作区以 installation 级 `market-lease.json` 为准，进程切换使用原参数重新执行同一二进制。
- 买家通过绑定租约的现有 Router 登录票据进入工作区。回环 CLI 使用独立可轮换令牌并指定 `X-Workspace-Share`。卖家的协助视图通过固定字段投影 provider 健康、HTTP 状态和访问事件，终端和维护操作要求本机 owner 身份。租户可导出备份；曾经承载第三方托管授权的工作区保留结算证据，禁止回滚旧快照。
- 按 UTC 自然小时结算。每小时统计成功的不同五分钟时段，首尾部分使用相同的 5/6 门槛，完整小时以 10/12 计。结束时先停止路由和计费，已知的第三方订阅按父租约截止时间处理，退租记录使用独立 terminationId。
- P4 以新环境为发布边界。仓库内验证使用本地构建、隔离测试和空库迁移。实际部署与公网验收由用户手动完成。
- 自动结束租约先持久化截止时间并撤销公网入口。钱包暂时不可用时按原截止时间重试，结算挂起的 installation 不接新单。付费报价展示提前退租赔付比例，并冻结供应商首期佣金条款。首次提交时校验报价对应的试用额度版本和剩余秒数。试用额度已重置的买家需重新报价，已成交买家重试原报价会取回同一租约。
- 协助页展示资源、最近心跳和 provider 健康。卖家凭本机 owner 身份调整终端及升级策略，设置写回 installation。市场上架期间，Router 发起升级使用单独的签名控制端点，自动升级和委托升级同样产生租户可见的记录。
- P0–P3 当时的本地联测使用独立 Router、Server 进程、临时数据库和真实反向隧道。已验证上架、出口及硬件读取、同一报价重复提交、切换工作区、租户票据和卖家协助。免费和付费均覆盖租户创建 Share、第三方购买车位、父租约退租的完整流程。退租后旧票据立即失效。测试钱包验证车位收款方为租户、第三方取得退款、每笔分录平衡。收到最终消费回执并完成结算后，Server 清除租户工作区、恢复卖家数据，Client 恢复可租。独立回归覆盖 UTC 小时的 10/12 与 9/12 两种结算结果、同秒开通和退租、历史回执补收。
- 等待清理的租约分批轮询。即使首批 100 台 Client 持续离线，后续租约的第三方车位也会进入退租处理。Server 升级回滚在健康检查截止时再次读取替换进程的退出状态，运维记录能区分进程退出和健康检查超时。
- P0–P3 在 2026-11-24 的本地验收中，Router Rust 全量分片 2,106 项通过、1 项忽略，Client Market 前端单测 65 项通过，生产构建及结账、退租、审计浏览器回归均通过。Server Rust 4,760 项通过、5 项忽略，Web 452 项通过，静态检查通过。离线发布检查为 `contract_verified`、0 个内部阻塞。真实 Provider 凭据和生产部署仍待验证。

### P4 空环境切换的本地验收（2026-11-24）

| 范围 | 实际结果 |
|---|---|
| 空库 | 迁移 127 成功，重复初始化通过。最终 295 张表的增删改查、13 个视图的查询均通过 SQL 编译检查，外键引用的目标表全部存在。旧 SSH 主机、作业、终端授权和 standby 上报表均已移除。 |
| Router | 常规二进制构建通过。Rust 测试清单 1,985 项逐项核对，全部通过。覆盖同一 installation 排他租用、试用重置后的拒单、佣金从报价传递到首期、退租清理和卖家历史隔离。 |
| Router 前端 | TypeScript 单测 602 项、类型检查和生产构建通过。结账、退租、Owner 审计和 C2C 四组本地模拟浏览器流程通过。结账覆盖 409 后重新报价，以及成功回执丢失、报价过期后取回同一租约。 |
| Server | Rust 4,752 项通过、5 项按测试标记忽略。Web 在 Node 22 下 452 项通过，类型检查通过。Provider 审计套件 2,205 项通过。 |

### 工作区交付、买卖双方路径与兼容性验收（2026-11-25）

- 使用空 Router 库、独立 Server 目录及反向 SSH 隧道，验证了只读上架预检、付费成交、同一报价重取原租约和独占。租户创建的 Provider 和 Share 归属当前工作区。导入含其他 owner 邮箱的 Share 时，Server 将归属重设为当前租户。第三个账户实际购买了 Share 车位。结束父租约后第三方撤权并收到退款，所有测试钱包分录平衡。卖家的原始数据恢复后库存重新可租，卖家可下架。
- 使用两个二进制内置的 Web 页面，走通卖家发布、买家下单、从市场和账户页开新窗口、刷新、单窗口退出、ZIP 备份、结算退租及旧窗口撤权。同一租户窗口超过 10 分钟后成功轮换凭据，并读取到已认证的租户上下文。基于 `28b7649` 的旧 Server 本地构建也验证了从别名自动回退到已登录的内嵌工作区。
- 卖家已打开的本机控制台收到上架提示，切换进程后用原密码重新登录并进入协助视图。通过 Router 内嵌窗口进入时，先验证本机密码，再连接终端。浏览器确认了终端行列数，保存并恢复了一项主机设置。
- 本地浏览器回归可用 `frontend/` 下的 `npm run test:client-checkout-browser`、`npm run test:client-termination-browser` 和 `npm run test:client-rental-audit-browser` 重跑。双进程浏览器用 `npm run test:client-workspace-browser`，从标准输入读取一次性夹具 JSON。字段为 `origin`、`installationId`、`sellerEmail`、`sellerToken`、`sellerPassword`、`buyerEmail`、`buyerToken`。夹具使用可发布的测试 Client、已登录的两个独立账户。可选 `ownerLocalOrigin` 和 `sellerPassword` 用于验证本机入口在租期内关闭、交还后原密码登录。设置 `WORKSPACE_LONG_SESSION=1` 可验证跨 10 分钟的工作区会话。[浏览器验收脚本](../../frontend/scripts/client-workspace-browser-test.mjs)

| 本地回归 | 结果 |
|---|---|
| 数据兼容 | 在 0127 库中保留一份上架、活跃租约和旧访问回执，再执行 0128。原数据与外键检查通过，原回执次数为 1，待确认批次初始化为空。 |
| Router | Rust 1,986 项通过。前端 TypeScript 单测 579 项、国旗资源测试 5 项通过，类型检查和生产构建通过。 |
| Server | Rust 共 4,783 项通过、5 项按原标记忽略，含 139 项 API 契约测试。Web 单测 454 项通过，类型检查和生产构建通过。 |
| 契约与审计 | Server 审计测试 2,207 项通过。262 条 Web 命令均有工作区权限分类，Provider 覆盖、UI 矩阵及写入路径审计通过。 |
| 浏览器专项 | 结账、续费重报价、原页充值、过期及回执重放通过。退租争议和管理员审计通过中英双语、键盘及多宽度回归。 |
| Server 本地发布检查 | `RUN_TESTS=1 RUN_REAL=0 scripts/release-readiness.sh` 返回 `contract_verified`。本地启动、密码登录、Provider 与 Share 冒烟通过，失败 0 项、内部阻塞 0 项。 |

公网域名与 TLS、生产部署、真实上游 Provider/OAuth 调用、安装新版本与回滚二进制仍待环境验收。

## 2026-11-27 身份恢复与离线下架修订

普通离线清理保留持久身份和域名归属，原密钥恢复原 ID。Owner 下架不依赖原机恢复；市场状态、本机同步、租约与资金分别推进。旧 unlocking 迁移为已下架，本机同步等待重连；在租保护不能只判断挂售状态。权威补充见 [身份恢复与离线下架](client-identity-recovery-and-offline-unlisting.md)。
