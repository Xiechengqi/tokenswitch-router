# Router ↔ tokenswitch-client 协议契约

本文档记录 `tokenswitch-router`(以下简称 Router)与 `tokenswitch-client`(以下简称 Server)之间的接口契约。

Server 是唯一可以注册为 **Client installation**、建立隧道并出现在 Client 监控中的程序。Dashboard 浏览器和公开 Share Web 使用独立的 **auth device** 身份,不会创建 Client。Router 内建 Share/Client Market 与未来外部容量平台通过独立的 Gateway 身份接入；它们不是 Client installation。

本文所有断言均标注 Router 侧源码位置(`file:line`),便于与实现对账。

---

## 1. 协议常量

| 常量 | 值 | 出处 |
|---|---|---|
| `PROTOCOL_EPOCH` | `namespace-flat-1` | `src/namespace.rs:1` |
| Client 注册动作 | `register_installation` | `src/store.rs::verify_registration_signature` |
| Auth device 注册动作 | `register_auth_device` | `src/store.rs::verify_auth_device_registration_signature` |
| Ingress 签名域 | `tokenswitch-router-ingress-v2` | `src/ingress_context.rs:26` |

Epoch 参与所有 Ed25519 签名的规范串。两侧 epoch 不一致时**硬失败**,不做协商降级。注册协议没有独立 proof 版本字段或其他版本分支,当前规范串就是唯一格式。

---

## 2. 注册:两类 Ed25519 身份

### 2.1 Client installation

`POST /v1/installations/register`

Server 首次启动时生成 Ed25519 密钥对,公钥随注册请求上送。请求体字段见 `RegisterInstallationRequest`(`src/models.rs:201-209`):
`protocolEpoch`、`publicKey`、`platform`、`appVersion`、`instanceNonce`、`timestampMs`、`signature`。所有字段必填,未知字段会被拒绝。

**签名规范串**:

```
{PROTOCOL_EPOCH}\nregister_installation\n{public_key}\n{platform}\n{app_version}\n{instance_nonce}\n{timestamp_ms}
```

公钥与签名均为标准 base64。注册时 `installation_id` 尚不存在,故不入签名串;后续所有签名请求改用第 3 节的通用规范串。

**响应**(`RegisterInstallationResponse`,`src/models.rs:213-222`):

| 字段 | 说明 |
|---|---|
| `installationId` | Router 分配的实例 ID,后续所有请求的身份标识 |
| `controlSecret` | **对称** HMAC 密钥,与 Ed25519 密钥对相互独立。Server 必须持久化,并用它校验 Router 发来的控制平面调用与 ingress 身份头 |

> `control_secret` 是 Router → Server 方向的认证凭据;Ed25519 私钥是 Server → Router 方向的认证凭据。两者用途不可混用。

Client 公钥与 installationId 的映射持久化在 `client_identities`，普通离线清理只回收运行记录、连接和缓存，不回收身份或域名预留。原密钥签名重新注册恢复原 ID、已验证 Owner 和原子域名。重建运行记录时签发并持久化新的 controlSecret，不恢复旧会话；重复注册取得同一已落库结果。响应可追加 `previousInstallationIds`：仅用于已审计的历史身份修复，Server 不得将未经该别名证明的 ID 变化静默覆盖到已注册身份。封禁和子域名接管的永久 fencing 优先于恢复。

历史孤立域名通过管理员会话调用 `POST /v1/admin/client-identities/recover`。请求包含 `originalInstallationId`、`replacementInstallationId`、`publicKey`、`subdomain`、`expectedHostRevision` 和独立核验的备份 `evidence`。准备工具同时填入备份中已验证的 `expectedOwnerEmail`，Router 将其与当前已验证 Owner 比较。旧请求可省略此项，管理员应核对预检返回的 Owner。请求只使用公钥。

`apply=false` 是默认预检。成功返回 `planHash`、两个 ID、域名修订、`ownerEmail`、`recordCounts` 和以下清单。

| 字段 | 应用时的处置 |
| --- | --- |
| `preservedUpgradeTasks` | 已终结、无待重启、无租约关联的升级任务随原 ID 完整保留。清单含任务 ID、状态、目标版本和内容摘要。 |
| `pricingReceiptsToRenew` | 临时 ID 的全局费率回执随该 ID 退休。清单含版本、发布来源、文本或资源类型、是否当前、首次确认时间。Server 用原 ID 重新获取适用版本并签名确认。 |
| `pricingActivationToRefresh` | 有全局费率激活回执时列出其版本。新的生效确认来自恢复后的 Server。 |
| `retiredRuntimeReferences` | 按表列出将随临时 ID 清理的运行记录和行数。离线通知序号取已知最大值，重新建立尚未监控的在线状态基线。 |

恢复要求原运行记录已清理，临时身份与公钥、已验证 Owner 一致，域名仍属于原 ID。封禁、接管、租赁、财务或额度义务、专属价格、租户任务、待执行升级及未知外键均受保护。身份凭证核对后，业务或引用冲突返回 409 `CLIENT_IDENTITY_RECOVERY_OBLIGATIONS` 或 `CLIENT_IDENTITY_RECOVERY_REFERENCES`，`details.blockers` 列出各项原因，同时返回可处理记录的清单。

应用传入 `apply=true` 和预检的 `expectedPlanHash`。Router 在同一写事务内复核计划，按计划处理临时记录、恢复原 ID 及完整任务历史，再写入身份锚点、别名和审计。缺少哈希或计划内容已变化时要求重新预检；当新状态本身不安全时直接返回阻塞清单。已保存升级报告单纯更新时间或重复心跳不影响计划。任何一步失败均回滚。相同公钥、身份对、域名和修订的重试返回审计中已提交的结果及 `alreadyApplied=true`。[证据准备与现场步骤](../client-market/client-identity-recovery-and-offline-unlisting.md)

注册成功只建立 installation 控制身份,不会立即形成可见 Client。Server 还必须完成 owner 验证、启用同 owner 的 Client tunnel,并签名上报 setup 完成;Router 随后写入 `client_activated_at`。Dashboard、Metrics、Client 日志入口、Client chat、公开地图和 Share 清单只读取已经激活的 Client。在线状态只由 `/v1/installations/heartbeat` 更新,其他签名控制请求只更新一般活动时间。

Client 运行日志不公开。`GET /v1/clients/:installation_id/logs` 未登录返回 401，只有 Client owner、出租期间的租客、Router owner 和管理员可读（其他人 403），每次最多 100 行。Dashboard 的 `canViewLogs` 按同一规则计算，日志入口位于 Client 卡片的「运维」菜单。

离线时，`GET /v1/dashboard` 的 `clients[]` 可返回 RFC 3339 时间 `marketUnlistAt`（停止挂售）或 `removalAt`（预计回收运行记录）。两者互斥。Router 按最后在线时间加离线保留期计算，在下次清理时复核。下架使未成交的报价失效，已成交的租约继续履约。已下架但仍受交易保护的设备不返回移除时间。重连只同步遗留命令，重新挂售需要 Owner 主动操作。

### 2.2 Auth device

`POST /v1/auth/devices/register`

Dashboard 和公开 Share Web 生成独立 Ed25519 密钥对并注册 auth device。请求字段为:
`protocolEpoch`、`publicKey`、`kind`、`platform`、`appVersion`、`instanceNonce`、`timestampMs`、`signature`;`kind` 只允许 `browser` 或 `service`。

**签名规范串**:

```
{PROTOCOL_EPOCH}\nregister_auth_device\n{public_key}\n{kind}\n{platform}\n{app_version}\n{instance_nonce}\n{timestamp_ms}
```

响应只返回 `authDeviceId`。Auth device 没有 `controlSecret`、隧道、Share、Client presence 或 Client 可见性语义,其记录位于 `auth_devices`,不会写入 `installations`。

### 准入限流

两类注册都受尝试速率保护,新 installation 与新 auth device 使用独立的持久化额度事件。触发时返回 `429` 并携带 `Retry-After`。使用已有公钥恢复同类身份仍受尝试速率保护,但不消耗新身份额度。

---

## 3. 通用签名请求

注册之后的 installation 和 auth device 签名请求统一使用以下规范串:

```
{PROTOCOL_EPOCH}\n{identity_id}\n{action}\n{payload_json}\n{timestamp_ms}\n{nonce}
```

- Client installation 的 `identity_id` 是 `installationId`;auth device 的 `identity_id` 是 `authDeviceId`
- `payload_json` 的表示由 action 契约定义。普通结构化 action 使用契约声明的紧凑 JSON；下文明确标记为 raw-signed 的字段必须字节级等于请求体中的 JSON 原文
- 任何包含 `ShareDescriptor` 的 raw-signed action 都不得为验签把 descriptor 解开后再序列化；Server 必须只序列化一次被签名字段，并把同一份 JSON 原文嵌入请求
- 业务解析失败(未知字段、类型错误)是 4xx 解码/校验,不是 401
- `action` 为动作名,例如 `installation_setup_completed_v1`
- 签名为 Ed25519 签名的标准 base64
- installation nonce 由 `request_nonces` 拦截;auth device nonce 由 `auth_device_nonces` 拦截

### 3.1 Dashboard 邮箱登录 challenge

Dashboard 浏览器通过 `POST /v1/auth/devices/register` 建立 `kind=browser` 的 auth device。该身份是验证码 challenge 的设备边界,必须满足以下约束：

- 同一浏览器 profile 的并发初始化必须收敛到同一组 `authDeviceId`、公钥和私钥。单标签页使用 single-flight；支持 Web Locks API 时,跨标签页以 auth-device identity lock 串行初始化,并在持锁后重新读取持久化身份。身份失效后的自动替换也在同一把锁内执行,且只替换发起失败请求的旧 ID。
- `POST /v1/auth/email/request-code` 使用 action `auth_request_code` 和 `{ email, purpose: "login" }` 签名。前端必须保存该次请求实际使用的完整 auth device 身份快照。
- challenge 的逻辑作用域是 `email_normalized + auth_source_kind + auth_source_id + purpose`。同一邮箱可在多个 auth device 或 Client Web 上同时持有有效 challenge；重发只消费同一作用域的旧 challenge,不得影响其他设备。
- 同一邮箱和认证来源的并发发码在 Router 进程内串行执行,后到请求必须在前一请求落盘后重新经过冷却检查；等待邮件供应商时不得持有业务数据库连接锁。
- challenge 的 `created_at`、过期时间和重发冷却从邮件供应商确认发送成功后开始计算，发信耗时不占用验证码有效期。
- `POST /v1/auth/email/verify-code` 必须提交发送 challenge 时保存的 `authDeviceId`,不得在校验时重新解析可能已变化的浏览器身份。
- 正确验证码的消费、用户写入和会话创建位于同一个 libSQL `IMMEDIATE` 事务。错误验证码的尝试次数独立提交。登录不会创建 API Key。

**账户 → 安全 / Account → Security**

登录后通过 `GET /v1/me/share-keys` 查看 Key 列表，通过同路径 POST 创建只能调用的 Key。在 `/v1/me/share-keys/:id` 用 PUT 修改、DELETE 停用。指定的 Share 只会缩小账号已有的可用范围，空列表涵盖全部。POST 到 `/v1/me/share-keys/:id/convert` 保留原值并收回管理权限。旧 `GET /v1/me/api-token` 只读取现存管理 Key，无记录返回 404。同路径 POST 明确创建，`POST /v1/me/api-token/reset` 重置。新 Key 仅返回一次完整内容。

`GET /v1/me/secret-protection` 返回当前账号的 `block` 和未处理的 `items`。同路径 PUT 提交 `{"block":true}` 或 `{"block":false}`，`POST /v1/me/secret-protection/:id/replaced` 确认更换。三个操作都要求有效登录会话，API Key 无权访问。命中拦截时，直连、统一网关、WebSocket 每轮及 Token 市场使用 400 和双语说明，错误标识为 `secret_detected`，HTTP 响应含 `x-should-retry: false`，WebSocket 错误含 `retryable: false`。

Sign in to create, edit or disable keys. New keys work for Share and gateway requests only. Existing management keys keep their permissions until you choose **Allow calls only** or **Reset**. See [Account security](../market/account-market-ux.md#账户安全与-api-key).
- 客户端只接收通用安全错误。Router 日志仅记录 `expired`、`consumed`、`source_mismatch`、`not_found`、`invalid_code` 或 `attempt_limit` 原因码，不记录邮箱、验证码或验证码 hash。

Client Web 邮箱登录使用 `/v1/client-web/auth/email/request-code` 和 `/v1/client-web/auth/email/verify-code`,由 Server 使用自己的 installation 私钥签名,因此 challenge 来源是 `client_installation`。Session 创建后只由 access/refresh token 标识；refresh 请求只提交 `refreshToken`,不会把 Session 生命周期绑到来源记录是否仍存在。

### 3.2 Router 可选密码登录

`POST /v1/auth/password/login` 接收 `email`、`password`、`authDeviceId`、`timestampMs`、`nonce`、`signature`，按 action `auth_password_login` 签名。payload 为规范化小写邮箱和原样密码的紧凑 JSON，字段顺序固定为 `{"email":"...","password":"..."}`。密码不能 trim。此 nonce 使用独立 action 持久化；签名时钟窗口沿用通用请求契约。请求体最大 4096 字节。

登录成功返回用户和 Session token，不创建 API Token。密码登录、验证码登录、`GET /v1/auth/session/me`、刷新、切换账号和网页改密都返回当前账号的 `password: { hasPassword, version, proofRequired, loginEventId }`。密码登录时，未知用户和未设密码返回 `401 password_unavailable`，密码错误、账号禁用或邮箱未验证返回 `401 password_invalid`。

`proofRequired` 是布尔值，缺失时按 `true` 处理。仅当 `auth_method='email'` 且 `email_authenticated_at` 在服务器当前时间前 10 分钟至后 5 秒之间时为 `false`。密码登录、切换账号和 `legacy` 会话都要验证。页面据此显示表单，服务器在收到请求后独立判定。

`PUT /v1/auth/password` 用于首次设置和修改密码。请求体最多 4096 字节，必须提交 `newPassword` 和 `expectedVersion`。只接受有效 Session 的显式 Bearer，校验浏览器 Origin，Cookie、API Token 和开发模式不能替代。

| 验证方式 | 附加字段 | 适用条件 |
| --- | --- | --- |
| 近期邮箱登录 | 无 | `proofRequired=false` |
| 当前密码 | `currentPassword` | 已有密码 |
| 邮箱验证码 | `emailCode`、`authDeviceId` | 先通过 `POST /v1/auth/email/request-code` 给当前会话的邮箱发码，再提交六位验证码和发码时的设备号。邮箱取自会话 |

免验证时主动提交的凭证也会核对。两种凭证不能混用。设置或修改密码的错误如下。

| HTTP | 错误码或原因 |
| --- | --- |
| 401 | 缺少有效登录会话 |
| 403 | `password_proof_required` 缺少验证，`current_password_invalid` 当前密码错误或未设置，`email_code_invalid` 验证码错误，`email_code_expired` 验证码过期或不存在。浏览器来源不符也会被拒绝 |
| 409 | `password_changed` 凭据版本冲突 |
| 422 | `password_policy` 新密码不合规，或请求包含未知字段（包括邮箱）、混用验证方式、验证码与设备号只传一项 |
| 429 | `email_code_attempts` 验证码输错次数已达上限，或密码尝试过多 |
| 503 | `password_busy` 密码计算繁忙 |

改密验证失败不会触发客户端对 401 的刷新重试。验证码登录的错误和过期仍返回 401。改密时，正确验证码的消费、版本提升、替换密码、撤销全部旧 Session、记录审计与通知及签发替换会话在同一事务中完成。失败时一并回滚。输错验证码独立计次。

改密和刷新继承原认证方式、邮箱验证时间及登录事件。使用验证码改密不更新 `email_authenticated_at`。切换账号将认证方式改为 `account_switch`。刷新宽限期不能恢复改密前的会话。CLI 更新不签发会话。限流与运维见[密码登录文档](password-authentication.md)。

#### 浏览器账号管理

迁移 0183 新增 `router_browser_accounts`。同一 Router 主机、浏览器 Cookie 和签名设备最多关联 10 个用户，同一时刻至多一个活动账号。网页只在原有 `tokenswitch_router_auth_v2` 中保存当前账号的令牌和设备密钥。服务端保存账号列表 Cookie 的哈希，以及指向各登录会话的引用。生产 Cookie 为 `__Host-tokenswitch_router_accounts`，使用 `Path=/`、HttpOnly、Secure 和 SameSite=Strict，不设置 Domain。localhost 使用 `tokenswitch_router_accounts` 并省略 Secure。有效期沿用刷新期限，成功登录、切换或匹配活动会话的刷新与改密可续期。

网页通过 `x-router-account-proof` 发送 JSON 对象，字段为 `authDeviceId`、`timestampMs`、`nonce`、`signature`、`revision`。沿用第 3 节签名格式，payload 固定按 `{"revision":"…","target":"…"}` 顺序紧凑序列化。只接受有效 browser 设备，时钟允许偏差 60 秒，成功请求的 nonce 不可重用。写操作要求 Router 同源 Origin，并提交最近一次列表的 revision。浏览器对切换、登录、退出、刷新和改密共用 Web Lock。

| 请求 | action | target | 成功结果 |
| --- | --- | --- | --- |
| `GET /v1/auth/accounts` | `auth_accounts_list` | 空字符串，revision 也为空 | `{revision, accounts: [{id, email, active, expired}]}`，无列表 Cookie 时返回空列表 |
| `POST /v1/auth/email/verify-code` 或 `POST /v1/auth/password/login` | `auth_accounts_login` | 规范化邮箱 | 交互登录成功后加入列表，返回原登录结果 |
| `POST /v1/auth/accounts/switch`，正文 `{"id":"…"}` | `auth_accounts_switch` | 目标用户 ID | 新的登录会话与令牌 |
| `DELETE /v1/auth/accounts/:id` | `auth_accounts_remove` | 目标用户 ID | 移除后的列表 |
| `POST /v1/auth/accounts/logout-all` | `auth_accounts_logout_all` | 空字符串 | 空列表，清除会话和账号列表 Cookie |

交互登录的附加签名为可选项，旧客户端保留原有流程。首次添加时可以迁移同一设备显式提交的有效旧会话 Bearer。列表写入按版本串行校验，冲突返回 `409 accounts_changed`，超过上限返回 `409 account_limit`，目标需要重新登录时返回 `409 account_expired`。列表响应不包含会话令牌，禁止缓存。

切走时立即作废该次登录的访问令牌、刷新令牌、并发轮换宽限和旧窗口授权。切回时校验原刷新期限、用户状态及凭据版本，签发新会话并继承原始认证时间和登录事件。过期或撤销的记录可在清理前短期提供邮箱提示，通常保留至失效后七天。移除当前账号后保持未登录。普通 `POST /v1/auth/session/logout` 只退出对应登录。上述操作不变更账号的 API Token、Share 或租约。

#### 已登录的设备

迁移 0244 新增 `user_login_devices`，每个用户和登录来源（浏览器设备或 Client 安装）一行，保存设备名、国家代码、登录方式、首次和最近登录时间。验证码登录、密码登录和 Client 网页验证码登录成功后，用紧接着的短事务写入。已有记录而来源第一次出现时，在同一事务写入 `login_new_device` 通知。写入失败不影响登录。每个用户最多保留 50 行，超出时删除最旧且已没有有效登录的行。远程退出一台设备时，在同一事务删除它的行并补上本机缺失的行，所以它再次登录会产生新通知。普通退出、切换账号、刷新和改密不删除。迁移会回填当时有效的会话。

| 请求 | 成功结果 |
| --- | --- |
| `GET /v1/auth/devices` | `{devices: [{id, label, country, method, signedInAt, lastUsedAt, current, parked}]}` |
| `POST /v1/auth/devices/:id/sign-out` | 退出一台设备，返回剩余列表 |
| `POST /v1/auth/devices/sign-out-others` | 退出本机以外的全部设备，返回剩余列表 |

列表来自仍有效的会话，同一设备的多次登录合并成一行，本机在前，其余按最近使用倒序。`parked` 表示该浏览器已切到其他账号但还能切回。`label` 和 `country` 可能为空。`id` 是不可逆的摘要，不能用来推出会话或设备号。`lastUsedAt` 随请求更新，最多每 5 分钟写一次。

只接受 browser 设备的登录会话。API Token、Share Key 和 Client 安装会话返回 401。写操作与改密相同，要求显式 Bearer 和同源 Origin，不接受 Cookie。目标是本机时返回 409，不存在或属于别人时返回 404。退出复用浏览器账号管理的撤销流程，访问令牌、刷新令牌、并发轮换宽限、切回资格、浏览器 Cookie 和派生的 Client 窗口同时失效。响应使用 `Cache-Control: private, no-store`，不含 IP、令牌、会话号或设备号。

#### 首页增量刷新

`GET /v1/dashboard` 可同时带 `If-None-Match` 和 `X-Dashboard-Patch: 1`。当前 ETag 命中仍返回 304。否则仅当请求启用补丁、同一访客身份有对应的基准指纹且补丁 gzip 大小小于整份的一半时，返回 200、`X-Dashboard-Patch: 1`、`Cache-Control: private, no-store` 和新整份的 ETag（gzip 时加 `-gzip`）。其他情况返回整份。

补丁形如 `{"base":"旧标签","generatedAt":"…","set":{"stats":{}},"unset":["pendingClients"],"lists":{"shares":[0,[1,{"requestsCount":5}],{"shareId":"s"}]}}`。`base` 去掉 `W/`、引号和 `-gzip`。`set` 整体替换新增或变化的顶层字段，`unset` 删除消失的字段。`lists` 仅重建新旧都是数组且有变化的 `shares`、`tickerShares`（按 `shareId`）、`clients`（按 `installation.id`）和 `recentRequestEvents`（按 `requestId`）。按新顺序逐项给出旧下标（从 0 起）、`[旧下标, 覆盖字段]` 或完整新对象。嵌套字段整体替换，身份缺失、重复或旧字段消失时发整条。页面仅凭响应头识别补丁，基准不符、下标越界或格式错误时丢弃缓存，去掉两个请求头重取一次整份。

### 3.3 Client Web 窗口登录

#### 安装与 Client 登录

安装签名只证明安装身份。以邮箱和 Router 地址初始化时，Router 返回 `ownerVerified: false` 和 `activationPending: true`。待认领节点可以建立受限隧道、接受签名探测和提交安装回执。注册通知可使用待验证邮箱。此时账号没有获得该节点，节点也无权以邮箱所有者身份管理或创建 Share。

`GET /v1/dashboard` 仅对邮箱匹配的 Router 设备会话返回可选字段 `pendingClients`。每项含 `installationId`、`subdomain`、`createdAt`（登记时间，Unix 毫秒）及 `online`（Client 路由当前可用）。按登记时间倒序列出全部仍可认领的申请，包括未连接的设备。仅返回归属邮箱一致、地址有效、隧道已启用且无未释放租约的未激活节点。没有符合条件的记录时省略该字段。待认领设备不进入 `clients`、地图和正式设备统计，也不授予管理权限。认领和拒绝沿用主站登录校验。

Client 的所有网页登录都在 Router 主站 `/client-login/` 完成，Router 凭证（密码、验证码、会话）不进入 Client 页面。旧路径 `/client-activation/` 保留参数跳转到新页面。代理把以下根地址请求跳转到该页：

- 待认领节点的根地址，附 `claim=1`；
- 已认领节点的 `/?login=1`（新 Client 的登录入口）；
- `/?verify-password=1`（旧 Client 的改密入口），附 `password=1`。

登录页对用户只呈现"登录 Client"。首次登录即认领：主站 `POST /v1/auth/client-activation` 检查同源请求、设备会话、10 分钟内在本站完成的交互登录（邮箱验证码或 Router 密码，`auth_method ∈ {email,password}` 且 `authenticated_at` 新鲜）、安装 ID、当前子域名、归属邮箱和租约。仅凭旧会话不能认领，所以待认领节点总要重新登录。已认领节点在主站已登录时直接签发票据进入。页面底部的"不是我安装的？"与注册邮件中的 `reject=1` 链接进入拒绝模式，登录后关闭隧道并锁定本次安装身份。登录完成后，主站通过表单 POST 将一次性票据交给对应子域名的 `/web-api/auth/router-launch`，Client 在内存中兑换窗口凭据；刷新页面或 Router 重启后经由登录页重新进入。

已认领的 Client 如果当前账号无法取得窗口票据，登录页可显示此浏览器已保存的其他账号。切换后重新向 Router 申请 Client 票据，仍由 Router 验证归属或租约。首次认领、拒绝安装和旧 Client 密码管理页面不提供快切。通过快切签发的会话标记为 `auth_method=account_switch`，即使原认证时间仍在十分钟内，也不能用于认领或拒绝。后续令牌刷新保留该标记。

新 Client 没有本机密码，也不在自身页面提供邮箱验证码或 API Token 登录。旧 Client 的本机密码仍按原规则工作：`/web-api/auth/password/set` 需要已激活的 Owner 会话或当前有效的 Client Web 密码会话，租户不能管理宿主密码。换绑需要原归属匹配、安装签名和新邮箱的验证码或有效会话。安装邮件不包含密码或 API Key。

先升级 Router 并应用 0169、0170，再升级 Client。旧 Client 可能无法识别待认领响应。迁移保留已有密码、Share 和租约。无法从历史会话确认邮箱的旧节点标记为 legacy，直接访问时引导补验，迁移 30 天后限制未补验节点的公网管理和新增 Share。

`POST /v1/installations/setup-completed` 沿用 `protocolEpoch`、安装 ID、时间戳、nonce、签名和 `setup` 外层结构。签名中的 `payload_json` 是 `setup` 对象。版本间不可混用 action 和字段。

| 版本 | action | 按序签名的字段 |
| --- | --- | --- |
| 3 | `installation_setup_completed_v3` | `protocolVersion` 为 3、`setupId`、`loginMethods`（依次为布尔值 `email`、`password`，至少一项为真）。禁止携带 `passwordHint` |
| 2 | `installation_setup_completed_v2` | `protocolVersion` 为 2、`setupId` 为小写带连字符的 UUID v4。禁止携带 `passwordHint`，包括 null |
| 1 | `installation_setup_completed_v1` | `protocolVersion` 为 1、`setupId`、`passwordHint`。兼容旧格式，两端为 ASCII 字母、数字或星号，中间为六个星号 |

支持 Router 登录的 Client 优先使用 v3。只有 HTTP 422 明确提示未知 `loginMethods` 或缺少 `passwordHint` 时才重新签署 v2。若 v2 返回 HTTP 422 且明确提示缺少 `passwordHint`，使用同一 `setupId`、新 nonce、固定值 `********` 重新签署一次 v1 请求。签名和授权失败不触发降级。Router 按安装身份幂等处理激活及通知，返回 `queued`、`already_recorded` 或 `suppressed_disabled`。新回执不保存密码提示。新生成的注册邮件直达 Client 并说明登录方式，原有已冻结投递按原幂等规则处理。

#### Client 内连接 Share

公网 Client 同源调用 `POST /web-api/router/share-connection`，由 Router 直接处理。要求匹配的 Origin 和 `application/json`。请求携带 `shareId`、`subdomain`、`app` 和 `action`。Router 检查安装归属、当前域名、Share 状态和应用调用权限，拒绝出租中的主机和租户入口。响应禁止缓存。

- `key` 仅在查看或复制时请求。已经使用管理 Key 的请求只回显来时的 Key。Owner 登录会话返回 `shareScoped: true` 和绑定安装、Share、子域名的直连 Key。能读取旧管理 Key 时沿用 `ccsk_` 派生方式，重置后失效，改成只能调用后按已保存的绑定哈希继续验证。否则签发独立的直连 Key，账户安全页可停用。
- `models` 读取当前 Owner 可见的模型缓存。`refresh` 申请刷新。
- `test` 使用对应应用的默认模型进行真实调用，可能产生费用。只返回测试摘要。
- 密码登录时，Router 在当前安装的隧道内签名请求 `GET /web-api/context`，使用原密码会话令牌，不注入委托身份。校验登录状态、已激活 Owner、当前 Client 子域名及租约。此检查不创建 Router 登录会话，也不向 Client 发放个人默认 Key。租户通过 Router 的 Share 定位链接使用自己的身份连接。

#### 窗口凭据

租约和签名 IngressContext 使用同一 `routerId`，取 Router 主机名的小写形式，去掉末尾的点和端口。连接地址、窗口的目标地址和 Origin 校验仍保留非默认端口。

Router 主 Host 的 Session 鉴权 `POST /v1/auth/client-web-tickets` 接收 `{installationId,kind:"console"|"terminal",nonce}`，返回 `{ticket,origin}`，响应使用 `Cache-Control: no-store`。物理 Client 的目标 ID 为 installation ID，由已验证的当前卖家领票。租户控制台的目标 ID 为当前租约 ID，由原买家领票。票据绑定父 Session、用户、目标 Host revision、nonce 和能力，60 秒内可兑换一次。租户票据只开放控制台。自成交至释放，物理入口拒绝控制台和终端票据并撤销既有绑定。租户以 Router 原账号单点登录，原机密码保留，交还后须重新认证。

Client 嵌入页的 `routerOrigin` 查询参数只携带父 origin。子页通过 `postMessage` 发出 `cc-client-login-request` 和随机 nonce；父页核对准确的 origin 与 iframe `contentWindow` 后签发并返回 `cc-client-login-ticket`。子页在本 Client Host 上 POST `/web-api/auth/router-exchange`，请求 `{ticket,nonce}` 且 Origin 必须匹配目标 Host。此端点由 Router 自身处理。兑换结果 `{token,expiresAt}` 最长有效 10 分钟，且不超过父 access Session 期限。

Client 请求通过 `x-tokenswitch-client-web-session` 携带内存凭据。Router 每次重新校验父会话、owner、Host revision、隧道启用及市场租约，剥离窗口头后复用已有签名 IngressContext。事件流每 5 秒复核授权，撤销后关闭；新输入也逐次验证。`POST /web-api/auth/router-logout` 撤销对应窗口凭据。票据及窗口凭据不写 Cookie、localStorage、sessionStorage、URL 或业务日志。窗口刷新／恢复重新握手，旧客户端继续本地登录。

租户从商店、账户页或租户域名根地址进入时，`GET /client-market/leases/:id/open` 引导浏览器到 Router 主域。主域使用已有登录或要求登录，核对有效租约后领票。浏览器通过跨域表单 POST 把 `ticket,nonce` 交给目标别名上的 `/web-api/auth/router-launch`。Router 校验主域 Origin、目标 Host 和租约，读取 Client 首页。支持 `cc-workspace-launch-v1` 的页面从一次性 meta 数据读取票据，立即删除并在本域兑换。旧版 Client 返回主域内嵌窗口，继续使用原有握手。

独立工作区向本域 `POST /web-api/auth/router-renew` 提交窗口头。成功时原 token 失效，返回新的 `{token,expiresAt}`。窗口最长十分钟，截止时间受父 access Session 约束。已有登录的独立工作区如遇父会话轮换或过期，经别名根路径回主域恢复登录。主动退出关闭当前窗口授权。租约结束返回 `410 lease_ended`。匿名读取租户 context 返回 `401 tenant_session_required` 和 `details.openUrl`，登录方式列表为空。Client 已出租时访问物理控制台返回 `403 workspace_leased`。挂售期间修改主机绑定需先下架，返回 `403 unlist_first`。

#### Client 关闭、卸载与下架

先升级 Router 并应用迁移 0172，再升级 Client。旧 Client 不支持清理预检时，Router 拒绝在线清理并提示升级。原有 `shutdown` 路径继续只执行关闭。主站使用真实用户会话，浏览器请求校验 Origin。来自单个安装的会话只在该安装范围内生效。普通 API Key、租户和匿名请求无权关闭或卸载。

| 接口 | 用途 |
|---|---|
| `POST /v1/installations/:id/lifecycle/preview` | `action` 取 `shutdown`、`uninstall` 或 `delist`。返回 `operationId`、`label`、`revision`、`online`、`cleanupLocal`、`forced`、`listed`、`shareCount` 和 `userCount`。涉及本机清理时先请求 Client 只读预检 |
| `POST /v1/installations/:id/shutdown` | 仅已激活的 Client 所有者可关闭在线 Client。保留可选 `reason`，返回 `ok` 和 `operationId` |
| `POST /v1/installations/:id/uninstall`、`POST /v1/installations/:id/delist` | 使用同名 `action` 和预检的 `operationId`、`revision`、`online`、`cleanupLocal`，`confirmation` 必须匹配当前 `label`。卸载可传 `release: true` 同时下架。Router 所有者下架他人 Client 必须提供 `reason`，最长 200 字 |
| `GET /v1/client-lifecycle/reserved` | 返回已完成运行数据回收但仍保留子域名的安装。普通用户仅能看到本人已确认归属的记录 |
| `GET /v1/client-lifecycle/operations/:id` | 操作者查询卸载或下架结果。这里的 `:id` 为操作 ID |
| `POST /v1/client-lifecycle/operations/:id/receipt` | Client 在清理后提交 `{receipt,ok}`。凭据限本次操作，24 小时有效。失败后可补交成功回执，成功即失效 |

Client Web 使用同源 `POST /web-api/lifecycle/{preview,shutdown,uninstall}`。公网入口验证真实 Owner 会话、窗口授权，或回源核对密码会话的 `localOwner` 和 `canManageProcess`。直连本机时 Client 验证交互式所有者会话，使用安装私钥签署 `client_lifecycle_v1` 的 `{command}`，向 Router 提交 `POST /v1/client-lifecycle/local`。`command` 是包含 `path` 和 `input` 的 JSON 字符串。两种入口都需要可用的 Router 和在线控制通道。`POST /web-api/owner/backup` 导出当前所有者的可迁移工作区，压缩前最多 128 MiB，包含敏感凭据。

存在未释放租约或待完成结算时返回 `409 client_rental_active`。关闭前仍有挂售返回 `409 client_listed`。卸载和下架会停止空闲挂售。重复提交同一卸载或下架操作和目标时返回已记录状态。

Router 分别记录 `removal`（`pending`、`completed`、`retained`）和 `cleanup`（`requested`、`accepted`、`completed`、`failed`、`offline`、`not_requested`、`unknown`）。本人在线下架需要本机受理响应或有效回执，清理失败仍单独报告。离线下架与平台强制下架不发送本机指令。控制请求超时或 5 分钟未收到清理确认时，`cleanup` 显示 `unknown`。收到迟到回执时，Router 重新核对归属、公钥、域名和版本。目标已变更则只更新清理结果，保留当前安装。

首次响应的 `poll` 只允许在原域名以 `x-client-operation` 请求 `GET /web-api/lifecycle/operations/:id`，有效期 15 分钟。Router 在解析活动隧道前处理该请求，凭据不会转发给复用域名的 Client。本机服务退出后，直连本机的页面可通过 Router 核实结果。Router 只保存回执和轮询凭据的哈希。

公网 Client 页面读取持久化登录信息前，先无凭据请求 `GET /web-api/router/client-binding`。响应 `{binding,reused}` 绑定安装 ID 和 Host revision。后续请求使用 `x-client-binding`。下架后的域名被复用时，首个页面响应要求浏览器清除该源的存储和缓存，缺少绑定的敏感请求或绑定不匹配的请求返回 `409 client_binding_changed`。Router 撤销原安装窗口并拒绝旧公钥重新注册，返回 `403 client_delisted`。

#### Client Web 通道容量与健康检查

每个已认证的控制台文档按当前工作区复用一条 `GET /web-api/events`。终端与升级输出保留独立流。不同窗口、租约、用户的事件和凭据互相隔离，已有的窗口有效性复核继续生效。

Client 在安装签名验证成功的 `GET /_share-router/health` 响应中可以携带内部头 `x-tokenswitch-client-web-capacity`。例值 `v1 6 2 2 1` 的四个整数依次表示启动时的活动通道上限、当前短请求数、业务事件流数、终端或升级流数。另留一个签名健康检查名额。Router 只在 Client Web 候选或活动通道上采信成功探测，过滤浏览器双向的同名头。该字段不用于授权、推理并发或 Share 计量。

- 仅接受单个 v1 值，长度最多 32 字节，启动上限 6 至 32。后三项最低分别为 2、2、1，加探测后的总和不能超过上限。同代次的启动上限不可改变。无有效通告的旧 Client 使用兼容路径。曾经有效的通告 60 秒未更新后按最低分配接入，畸形值不会刷新有效期。
- 同一物理安装的租户域名、原域名、活动连接、候选和排空代次共享在途计数。每条新连接独立学习容量。短请求在读取正文前最多排队 1.5 秒，每个安装最多等待 `min(4 × 短请求数 + 4, 64)` 个短请求和 2 个探测，进程共用 1,024 个等待位，排队的 URI 和请求头合计上限为 8 MiB。专用流和普通事件流满时直接拒绝。排队后重新核对目标、租约与会话，响应体结束或取消才归还名额。
- Router 转发前容量不足时返回 HTTP 429、`code=client_web_busy` 和 `Retry-After: 1`。Client 的已验证 Web 流入口另有独立硬限制，拒绝时返回同码和 2 秒等待提示。写操作及结果未知的请求不可自动重放。常规负载出现 429 或 503 都需要排查。
- 每 30 秒通过完整域名发起签名 GET，限时 5 秒。真实成功更新该代次容量。过渡响应 204、400、409、413、422、429 记为不确定，保留路由。首次传输失败、认证失配或服务错误触发最多两次同代次的直连签名 GET，使用独立 nonce、200 至 299 毫秒抖动、单次 2 秒和合计 5 秒的复核期限。直连成功但公网失败记为 `unknown`。只有两次复核均失败、没有更新的成功记录且路由仍匹配时才撤销。旧代次结果丢弃。SSH 会话实际退出沿用即时下线流程。Share 的失败缓存和探测逻辑保持原有行为。
- 实时指标 `router.clientWeb` 按短请求、事件、专用流、探测四类提供活动数、等待数、累计等待时间、接入、取消、超时、拒绝和传输失败计数。`webProbeBusyTotal`、`webProbeRecoveriesTotal`、`webProbeRetirementsTotal` 分别跟踪不确定、直连恢复、确认失败后摘除。每个周期只写一次最终判定。

先升级 Router，再升级 Client。旧版 Client 未通告容量时仍可能发生原有的通道拥塞。回退任一端后应复核首次打开、设置、终端、健康记录及真实断线恢复。

### 2.3 Gateway（中性容量接入身份）

Gateway 不是 Client，也不是旧 Token Market 注册。它是一个外部容量消费者在**单个 Router**上的 Ed25519 公钥身份。当前注册接口仍是公开的基础注册；`ownerEmail` 是调用方自报、未验证的本地审计元数据，不参与 Share 可见性、proxy、headroom、feedback 或 observation 授权，也不会创建下游用户、API key、余额或 token 账本：

`POST /v1/gateways/register`

请求字段：`ownerEmail`、`displayName`、`publicKey`（Ed25519 公钥，标准 base64），以及可选的 `publicBaseUrl`、`appVersion`。同一公钥重复注册会更新该 Gateway 的显示信息并复用 `gatewayId`；当前默认授予固定 scope，撤销、轮换和 tenant 绑定尚未形成版本化外部 contract。由于还没有中性的 tenant/seat grant，且旧 `forSale=Yes + marketAccessMode=all` 已退役，Gateway 当前看不到任何普通 Share；inventory、proxy、headroom、feedback 和 observation 都必须 fail-closed，不能用自报邮箱、`freeAccess` 或 email ShareTo 绕过。

除注册外，Gateway 请求必须携带以下 headers：

| Header | 说明 |
|---|---|
| `x-cc-gateway-id` | Router 返回的 Gateway ID |
| `x-cc-gateway-timestamp-ms` | Unix 毫秒时间戳 |
| `x-cc-gateway-nonce` | 单次随机 nonce；Router 记录并拒绝重复值 |
| `x-cc-gateway-signature` | Ed25519 签名，标准 base64 |

当前签名规范串**准确为**（不含 HTTP method、path 或 protocol epoch）：

```
{gateway_id}\n{action}\n{body_sha256_hex}\n{timestamp_ms}\n{nonce}
```

`body_sha256_hex` 是实际请求体原始字节的 SHA-256 小写十六进制；无 body 的 GET 使用空字节串 hash；JSON 请求使用 Router/调用方序列化后的实际字节。Router 当前接受约 ±60 秒时间偏差，nonce 保留约 10 分钟。控制平面 `control_secret` 的 HMAC 规范（第 7 节）与 Gateway Ed25519 签名互不相同。

当前保留的 Gateway 端点：

| 方法 | 路径 | 必需 scope / action | 说明 |
|---|---|---|---|
| `GET` | `/v1/gateway/shares` | `gateway:shares:read` / `gateway:shares:read` | 返回本 Router 可见的 Share capacity 与脱敏运行信号；wire 使用 opaque `shareName`，不包含 Share/installation owner 或 Provider account email |
| `POST` | `/v1/gateway/shares/headroom` | `gateway:shares:read` / `gateway:shares:headroom` | 只查询该 Gateway 当前可见 Share 的并发余量；混入越权 ID 整批拒绝 |
| `POST` | `/v1/gateway/shares/feedback` | `gateway:feedback:write` / `gateway:shares:feedback` | 只对该 Gateway 当前可见的 Share 上报限流/配额反馈 |
| `POST` | `/v1/gateway/request-logs/batch` | `gateway:request_logs:write` / `gateway:request_logs:batch` | 幂等写入脱敏 Gateway observation（最多 500 条/批）；带 Share ID 的记录必须属于当前可见集 |
| `ANY` | `/_gateway/proxy/:share_id/*path` | `gateway:proxy:use` / `gateway:proxy` | 经过 Share ACL、App 路径和并发检查后转发 |

Gateway observation 的 active payload 只接收 request ID、Router/Share/model、请求 agent、状态/HTTP 状态、错误、延迟、token 数、时间与地域。它使用 `deny_unknown_fields`，明确拒绝旧 `userEmail`、`apiKeyPrefix`、`usageAmountUsd`、`settledAt` 以及尚未定义的 `tenantId`/`consumerRef`；`settled` 也不是合法 active 状态。Router 的 metrics 只投影 `gateway_id`，不写 USD cost 或 legacy `market_email`；兼容观测视图也只保留专属 `gateway_id` 列，Gateway 行的 `user_email` 固定为 `NULL`，因此不会进入用户用量或配额身份聚合。

Gateway 转发文本推理请求时，Router 生成 `req_gwrouter_` 前缀的请求 ID，通过 `X-TokenSwitch-Request-Id` 同时传给上游和 Gateway。Gateway 应在上报时原样使用此 ID 和对应的 `shareId`。Router 校验已认证的 Gateway 和 Share 绑定，仍接受既有独立 `req_` 观测。Codex Gateway 输入含缓存读，Router 先扣除缓存读再汇总。Share 日志中的输入已经扣过缓存读。Gateway 协议未标记零值是否由上游明确提供，全零观测按用量缺失处理。


Gateway inventory wire 不序列化 Share owner email、installation owner email、Provider account email 或 Provider API URL。`shareName` 是由 Share ID 派生的稳定 opaque label，不是 Server 的 owner-derived display name；Owner email 仅可作为 Router 进程内的 owner-scope feedback 分组键，不得成为外部 inventory 字段。这条边界必须在未来启用 tenant/seat grant 时继续保持。

Gateway proxy 的当前签名只绑定 Gateway ID、固定 action、原始 body hash、时间戳和 nonce；method/path/share ID 未进入签名域，后续版本必须在 contract review 中决定是否补强。Router 不为 Gateway 伪造终端用户邮箱，因此非免费 Share 的最终用户授权仍由未来平台/新 contract 解决；当前不能宣称跨 Router Token Market 已可用。

### 2.4 旧 Token Market 路径

[站内 Token 市场](token-market.md) 使用独立域名和 `/v1/token-market/` 控制接口。它沿用现有 Share 隧道，所有旧市场注册与代理接口继续退役。

以下旧注册、bearer、Market host、通知和代理路径返回 `410 Gone`。精确匹配的 `GET /v1/market/config` 仍用于本站汇率配置，不属于旧服务。

```text
/v1/markets*
/v1/market/*
/v1/admin/markets/*
/_market/proxy/*
```

它们只在 frozen baseline、migration 19/21、显式 `410` 和负向退休测试中出现；migration 21 完成后不存在可查询的旧 archive。Share Market、Client Market、`/v1/market-access/*` 与 `/v1/market-wallet/*` 是 Router 内建能力，名称中的 market 不表示旧 Token Market。

---

## 4. Lease:一次性 SSH 凭证

`POST /v1/tunnels/lease` / `POST /v1/tunnels/lease/renew`

Router 不接受长效 SSH 凭据。每次建链前 Server 申请一次性 lease,响应结构见 `TunnelLease`(`src/models.rs:179-197`):

| 字段 | 说明 |
|---|---|
| `id` / `connectionId` / `rotationId` | lease 与连接标识 |
| `routeId` | 逻辑路由标识,见第 6 节 |
| `generation` / `expectedGeneration` | 世代号,用于抢占判定 |
| `subdomain` | 分配的子域名 |
| `tunnelType` | 隧道类型,见第 6 节 |
| `sshUsername` | **必须是合法 UUID**,否则 SSH 层直接拒绝(`src/ssh.rs:522-525`, `is_valid_lease_username` `src/ssh.rs:716`) |
| `sshPassword` | 一次性密码,`consume_lease` 原子校验并作废(`src/ssh.rs:528`) |
| `expiresAt` | 过期时间 |
| `share` | share 隧道携带 `ShareDescriptor`,client 隧道为 `null` |

`ShareDescriptor` 面向全新部署时必须满足以下约束:

- `personalOnly` 是已废弃的兼容字段。Router 仍接受并保存它，但不再据此隐藏 Share：所有 Share 对任何访问者（含匿名）都展示卡片、详情和请求动态。展示不授予调用权限，调用仍须满足授权。Client 新建或编辑时固定发送 `false`。
- 先升级 Router 再升级 Client。旧版 Router 的严格描述解析会拒绝未知字段。Client 应展示同步异常，不能丢弃隐私偏好后重发。

- Router 当前 reader 支持 **Share Contract v2..v16**。未迁移且未启用新版能力的基础 Share 仍可使用 **Share Contract v7**。已迁移的 Share 发布 v14，协商站内 Token 市场后发布 v15 或 v16，个人权限写入要求 `shareGrantCapabilitiesV1`。v4 引入本节 `modelProbe`（Router 仅对 v4 以上执行探针），v5 引入 Grok 媒体权限，v6 增加 scoped quota metadata，v7 增加只展示的 `unobservedTiers` 及 Codex `bankedReset`。展示字段不参与调度、限流和容量评分。连接测试与模型健康检查保留 v7 兼容。
- Share Market 最低版本仍为 v5（`MIN_SHARE_MARKET_CONTRACT_VERSION=5`），不因账号周期的协商扩展抬高。reader 上限、普通 descriptor 版本与市场最低版本是三项独立约束。
- v8 增加 `tokenPeriod=accountReset` 及 `userGrants` 的只读 `accountQuotaCycle/accountResetCapability/accountUsageBaseline` 与 `usageQuota.usageWatermark`。当前心跳返回 `shareContractVersion=16`，`capabilities` 含 `accountResetV1`、`marketTrialV1`、`usdEquivalentQuotaV1`、`cacheCreationTtlV1`、`resourceValueQuotaV2`、`quotaUnitConversionV1`、`shareCapabilityPolicyV1`、`shareGrantCapabilitiesV1`、`tokenMarketV1`、`tokenMarketV2`、`tokenMarketSourceV1`、`tokenMarketListingV1` 和 `tokenMarketExecutionV1`。Server 同时检查显式能力、Router URL 与安装实例的绑定及 300 秒有效期。v7 必须省略这些新字段，市场报价不开放动态周期。
- v9 的 `marketEntitlements` 按 entitlement ID 返回 `trialScopeId/email/phase/active/trialTokenAllowance/trialTokenLimit/trialTokensUsed/usageRevision/usageUncertain/appliedAtMs/paidStartedAtMs`。`phase=trial|paid`，Token cap 缺省表示仅时长试用，不能写普通 `tokenLimit:0`。试用累计数和修订只增不减，与普通日／周／月 quota 分开；使用量变化不提升静态 descriptor generation。完整 descriptor 的 Notify＋周期重放持续携带动态试用水位。v9 以下不得携带非空试用状态。
- v10 的普通用户 `policy.valueQuota={limitUsdMicros:"10000000",tariffPolicyId:"api-equivalent-v1"}` 与 `tokenLimit` 互斥，共用原 `tokenPeriod` 和 anchor。它是模型 API 标价等值使用限额，不是钱包余额或 Provider 账单。缺省仍为不限额；零额度非法。grant 可带 Server-owned `valueMetering={quotaPolicyEpoch,valueMeteredFromMs,effectiveFromMs,pricingRevision}` 和 `pendingValueQuota={policy,effectiveFromMs,retainAccess}`；`valueMetering` 只出现在金额模式或已排期金额策略的授权上，Token 授权不带（见 §13.2）。切换到未完整覆盖的自然窗口时保留原 policy，到边界后持久化启用；新授权等待期间不提供无限制访问。首次累计模式从确认的计量起点开始，之后删加授权、改策略、切换单位均不能重设该起点或清空同窗口消费。v7–v9 不接受这些字段。市场托管授权可携带 `valueQuota`（见 §7.1 美元等值车位），但不得带 `pendingValueQuota`：车位额度按合同计量，Server 在该合同首次下发金额策略时以当时为计量起点立即生效，同一 entitlement 的后续 upsert（试用转正式、欠费暂停后恢复、App 范围升级）沿用该起点，新合同重新开始；金额校准对托管授权仍然禁止。
- `cacheCreationTtlV1` 是独立的请求日志能力，不能从 reader v10 或 `usdEquivalentQuotaV1` 推断。协商后可同时附 `cacheCreation5mTokens`、`cacheCreation1hTokens`，两者非负且和等于原 `cacheCreationTokens`；两者必须同时缺省或同时出现。历史合并值保持 unknown TTL，不能虚构拆分；原四桶 Token 总数不变。
- 这两个槽位随协议保留原名。Anthropic 使用 5 分钟和 1 小时，公开 OpenAI 的分档写入依次传递 30 分钟和 12 小时。按分项计价时不得再叠加总量。OpenAI 仅在两个时长可以与权威总量对账时发送分项，时长未知的部分在适用的模型上按两个费率中较高者估算。
- `shareRequestReportedModelV1` 允许 Client 在签名日志中附可选的 `reportedModel`，位于 `actualModelSource` 之后。只有原始上游回应中的模型名与发出模型不同且无冲突时才发，去除控制字符，最多 128 个字符。未协商时省略，以免旧 Router 重新序列化后验签失败。判定与展示见[付款后服务有变化](../share-market/daily-quota.md#付款后服务有变化--changes-after-purchase)。
- `shareRequestClientIdentityV1` 是独立的请求日志能力。协商后 Server 可附 `clientFamily`（如 `workbuddy`）和 `clientVersion`（规范化版本号），表示 Server 按请求头识别的 Agent 客户端。这是调用方自报的观测值，只用于展示与排查，不参与计费、容量和路由。Router 入库前校验格式：`clientFamily` 为小写字母开头、最长 32 字符的 `[a-z0-9-]`，`clientVersion` 以数字开头、最长 32 字符、只含 `[0-9A-Za-z.+-]`；不合格的值丢弃，没有 `clientFamily` 时同时丢弃版本。后续修订缺少客户端信息时保留已入库的值。与 Router 自己识别的 `agentKey` 互不覆盖。
- Agent 客户端兼容性独立于请求日志。Web 启动时读取随前端发布的 `frontend/lib/generated/agent-client-compatibility.json`。Share 按 `bindings[app]` 精确匹配 `appProviders` 中的供应商，使用已校验的 `providerIdentity.familyId` 和接口确定审核范围。旧版缺少身份时，只允许在目录中唯一的 App 与 `providerType` 组合回退。接口支持、请求头和使用成功率都不能直接证明 Agent 兼容。
- 市场列表的 `appCapabilities[].agentCompatibility` 为可选展示对象，只含当前接口的公开 `familyId` 和明确上报的 `providerType`。空对象表示绑定缺失、冲突或缺少可用身份，不再回退到显示用的 `kind`。旧版完全缺少该字段时，Web 可按唯一类型回退。关停接口不参与支持计数，站点和最低 Client 版本未确认的证据只作条件说明。此对象不进入租用报价、权限、计量或路由。发布时从 Client 工作目录执行 `node scripts/generate-agent-client-compatibility.mjs --export-router <Router工作目录>`，追加 `--check` 校验两端目录。
- managed upsert 可附 `marketPhase/trialScopeId/trialTokenAllowance/trialTokenLimit`；revoke 不附这些字段。相同 entitlement 不得改变 scope、重新赋予试用或增加原始预算。Server 在转发前持久化请求所属 entitlement 和 phase，迟到试用用量不能计入正式额度。正式授权回执确认后 Router 才从预留款捕获首期费用；失败或未知回执先撤权，确认清理后才释放预留。`usageUncertain` 表示崩溃等情况下消费不能证明完整，须安全回收，不能当作零用量续试。
- `accountQuotaCycle`包含`streamIncarnation/sourceRef/sourceEpoch/bucketId/cycleId/cycleSequence/cycleRevision/startsAtMs/endsAtMs/basis/observedAtMs/eventId`，UTC毫秒半开区间，end可空。缺完整历史时`usageQuota=null`而非0；Router不按本机时间外推窗口，不把本地历史加回Server权威账号quota，不用跨周期max。
- 动态账号投影不改变管理员configRevision/静态descriptor generation/fingerprint。当前复用完整descriptor同步及ACK，Server Notify+30秒重放，**没有独立dynamic envelope或精确usageWatermark ACK**。先检查stream/source/epoch，再按cycleSequence、同cycle revision和usageWatermark合并；合法更高水位允许数值下降，旧周期/旧水位丢弃。source交接要求更新config revision；新stream完整descriptor为restore握手，允许合法静态版本从旧备份恢复，旧stream在Share级永久retire，不能随用户删除/新增复活。
- `schema/0088_account_quota_projection.sql`追加nullable历史`started_at_ms/quota_source_ref/quota_source_epoch/quota_bucket_id`和active/retired stream表。旧created_at秒级日志保持unknown provenance，不乘1000伪造精确。请求日志wire新增可选`startedAtMs/quotaAttribution`；账号用量仍以Server投影为权威。
- `POST /v1/shares/:share_id/account-reset-preview`要求Share owner并经已签名`/_ctl/preview_account_reset`读取Server当前config/cycle/逐用户用量；不消费券、不改policy。周期冲突返回 409 `QUOTA_CYCLE_CONFLICT`，只透出 `currentConfigRevision`、`accountQuotaCycle` 和 `previewRequired`。市场托管授权仍只读。真实账号接受性与部署另行验收。
- 设置与用量修改按窗口核对 `expectedAccountCycle`。同步流、来源、来源 epoch、桶和周期 ID 须一致，开始与结束时间各允许相差至多 60 秒，终点有无须一致。Client 用当前周期入账。同周期终点抖动小于 5 秒时，已存终点与修订号保持不变。
- 兼容严格比较修订号的 Client 时，Router 只在同步保存收到上述 409 且所有预期均与返回周期同窗时重发一次。重发前同步更新待处理补丁的顶层和逐用户周期，保留原请求指纹、操作 ID、配置及授权版本，按更新后的补丁核验回执。真实重置、信息不足或重发仍冲突时返回 409。编辑器重读 Share 并按草稿重新预览，跨窗口的用量修改须重新确认。
- 只读详情为 `GET /v1/shares/:share_id/account-reset-details?expectedConfigRevision=N`，要求 Share owner。独立 Share 域名使用 `GET /share-api/share/account-reset-details` 与 `POST /share-api/share/account-reset-preview`，凭 owner API token 和当前 host 确定 Share。Router 签名调用 Server 的 `/_ctl/account_reset_details`。响应含当前来源与周期、覆盖起点、最后有效观测、待恢复数和账本健康，普通打开或重试详情不触发额度刷新。原配置修订过期时返回 409。
- 详情与预览可携带 `diagnostics.cycleSyncStatus`、`cycleReason` 和 `recovery`。前两项描述账号周期观测。`recovery.status` 可为 `healthy`、`recovering`、`needsReview`，并提供异常数量、检查次数和检查时间。按 `nextRetryAtMs` 刷新时只读详情。管理员点击“重新检查账本”时以 `policies: {}` 调用已有预览端点，Client 核对该 Share 的本地计量证据并刷新投影。保留 `accountResetCapability` 和逐用户拒绝原因作为策略准入依据。旧 Client 只返回 `QUOTA_LEDGER_UNAVAILABLE` 时合并显示一次，已有窗口仍可查看。
- `diagnostics.recovery` 可附带 `blockedUserCount` 和 `ownerBlocked`，表示此项账本保护对当前生效授权的 API 准入影响。按用户去重，应用同一限额及窗口判断。缺失时保留通用状态，不能由异常数推断受阻人数。单笔异常可附带 `cause`、`requestRef` 和 `checkReason`。复核结果 `terminalPending`、`valueEvidence`、`usageConflict`、`verification` 分别表示缺少可证实终态、美元等值用量待核、计量冲突及其他核验失败。
- `offlinePreview=true` 仅提示主机管理员可离线预览旧版开流故障。界面需同时确认单笔所有者写入故障、金额待核及 `request_[0-9a-f]{16}` 格式。普通详情和复核都不能发起离线结算更正。不要把原始请求 ID、邮箱、协议回执或底层错误传给界面。
- 详情和预览中的 `ledgerHealth` 为同一 Client 所有 Share 共用的容量信息。`revisionCount/admissionLimit` 表示在线修订数及上限，`totalRevisions` 对应累计 `usageWatermark`，`archivedRevisions` 表示已归档的修订数。`requestCount` 为累计请求身份数。`hotBytes/hotByteLimit` 统计未压缩原文，`archivedBytes` 统计压缩块。`revisionsLast24h` 统计近 24 小时开始的请求对应的在线修订，`estimatedDaysRemaining` 取两项上限中较早到达者，无样本时可为空。`lowDiskSpace` 单独提示磁盘风险。新增字段均可选，保留 `capacityWarning` 和 `retentionPolicy`，新策略为 `losslessExactArchive`。
- `level` 取 `normal/notice/warning/critical/limited`。占用达到 70%、85%、95% 或预计剩余 14、7、3 天时依次提醒。缺少级别的旧 Client 只按已有占用比回退。`capacityLimited` 仅在实际触限时为真，影响设有账号周期 Token 上限的用户发起新请求及新增、重新启用或改动此上限。Client 通过逐用户 `reason` 返回 `QUOTA_LEDGER_CAPACITY_LIMIT`，周期观测状态独立。普通周期、不限额、美元等值策略及在途结算不受这项容量限制。
- `supportedUserTokenPeriods` 控制能否新选策略。已宣告来源支持、但只有六个普通周期时，“账号重置周期”在单人和批量编辑中可见、禁选，并解释原因。Server 未提供详情端点时返回 `ACCOUNT_RESET_DETAILS_UNAVAILABLE`，可依据已协商能力及原有预览继续编辑。离线时展示已有周期快照，重新取得有效预览后才可新启用。市场托管授权遵循原合同。
- OpenAI OAuth 兑换的边界和个人用量由 Server 登记。Router 按同一来源的 cycleId、cycleSequence、cycleRevision 与用量水位同步投影。已选账号周期的用户按各自限额重新累计，普通周期用户保留原策略。
- quota 的 `tiers` 只承载真实上游数值；`unobservedTiers` 每项携带 `name`、`label`、`scope`、`capacityPool`、可选 `modelFamily` / `relativeWeeklyCapacity`、`source` 与 `reason`，不包含 utilization/reset。相同 `capacityPool` 或规范化 tier 身份的真实 `tiers` 项必须覆盖展示提示，不得把未观测状态渲染为 `0%`。
- v7 quota 可选携带 `bankedReset`（仅 Codex OAuth）：`availableCount` 为已知且大于零的可用次数，`detailsAvailable` 标识到期明细是否可信，`expiresAt` 至多三个去重后的未来到期时间。该字段只供 Share 私有额度摘要显示，不属于 `tiers`，不得影响调度、限流、容量评分或公开 Share Market DTO；不得传 credit ID、workspace ID 或消费操作。Router 的 quota 解析拒绝未知字段，部署时须先升级 Router，再升级写出该字段的 Server。
- Router 在安装 heartbeat 宣告 `claudeLimitResetsV1` 且 reader ≥ 7 后，Client 可在 `claude_oauth` 的 `quota.claudeLimitResets` 发送最多 32 项只读摘要。每项包含 `kind`（full、fiveHour、weekly、fable、other）、`remaining`（1 到 10000）、`state`（ready、needsLimit、cooldown、blocked、stale）、`freshUntilMs` 和可选 `expiresAtMs`。时间为 UTC 毫秒。订阅首行显示 Limit Reset 剩余次数和最多三个不同的到期倒计时，过期的机会自动移除。缓存过时标注缓存，次数不代表可立即使用。不得发送权益或组织 ID。摘要只用于订阅行展示，不参与调度、结算及授权。
- 当安装 heartbeat 的 reader ≥ 7 且宣告 `claudeLimitRecoveryV1` 时，Client 可在 `POST /v1/shares/descriptor-batch-sync` 的单个 upsert 操作中加入 `claudeLimitRecovery`。该对象包含 `providerId`、`binding`、`resetAtMs`、`queriedAtMs`、`fiveHour`、`sevenDay`。`binding` 是按 Share、供应商和账号身份代次隔离的 64 位小写十六进制摘要。`resetAtMs` 取成功兑换的发起时间，`queriedAtMs` 取兑换完成后再次查询普通配额的时间，均为 UTC 毫秒。两个布尔值只标明回执已清除且查询确认可用的共享窗口。该对象随 `ops` 整体签名，仅用于本次同步，不写入 Share 描述、指纹或公开视图。旧版批量同步省略该对象。
- Router 在安装 heartbeat 宣告 `devinPlanPeriodV1` 后，Client 可在 Devin OAuth 的 `quota.planPeriodEndAt` 发送当前计划周期的 RFC 3339 结束时间。签名 descriptor 与运行时快照使用同一个字段，Share 额度摘要按它显示 `expire in 29d3h`。已结束或缺少日期的周期省略倒计时。市场租期校验继续读取 `subscriptionPeriodEnd` 等到期字段。
- 缺价扩展 `valueQuotaUnpricedV1`：heartbeat 声明后 Server 才可在 `ValueQuotaStatus` 写出可选 `unpricedRequests/unpricedTokens/unpricedModels`（模型至多 20、排序）。自有授权缺价按 $0 计量并标记，带 entitlement 的市场席位/试用仍严格拒绝。Share 拥有者价格只为全局目录解析不到的模型补价（目录已定价则拒绝 `catalog_priced`，目录后来定价则目录价生效、拥有者价格惰性），使有生效价格的 installation 获得独立叠加 revision（无价格者仍为全局 revision），替换生效时刻按 installation 计 now+60s，ACK 仅接受全局或签发给本 installation 的 revision。市场席位门槛将 `state:"unpriced"` 视为阻断。
- 缺价策略扩展 `valueQuotaUnpricedPolicyV1`：heartbeat 声明后 Server 才在 descriptor 的 `policy.valueQuota`／`pendingValueQuota.policy.valueQuota` 写出可选 `unpricedUsage`（`zero`｜`reject`，缺省 `zero` 不序列化，既有载荷与签名凭证不变）。`reject` 让普通授权的缺价模型／tier／资源在发网前以 400 `price_unavailable` 拒绝；Market 席位不论取值始终拒绝。未声明能力时，若存在生效或排期 reject 策略，Server 拒绝发布该 descriptor 并保留本地策略；禁止删字段投影造成后续编辑将 reject 降级为 zero。Router 编辑写入该字段需先升级 Server（旧 Server 严格解析会拒绝该编辑）。
- 批量水位扩展 `valueQuotaWatermarkBatchV1`：heartbeat 声明后 Server 可用 `POST /v1/shares/value-quota-watermarks`（签名 action `share_value_quota_watermarks`，载荷 `{items:[{shareId,status}]}`，1–64 项，Server 同时将序列化 payload 控制在 192 KiB 内以适配 256 KiB 控制入口）一次上报多个授权的 `ValueQuotaStatus`。每项按单项 `share_value_quota_watermark` 的同一规则校验并在独立 savepoint 中应用，单项失败不影响其他项；响应 `{items:[{shareId,email,ok,usageWatermark?|error?}]}`，成功项与单项 ACK 等价。未声明该能力的 Router 继续使用单项端点；Server 在用量提交／守卫结算后约 5 秒合并推送变化投影，心跳负责保活与旧 Router；整轮网络预算 5 秒，按游标轮转。逐项校验唯一 ACK，只有本地持久化成功才抑制再次发送；失败项继续重试。
- 按日额度扩展 `dailyQuotaV1`：双方协商后，Server 在 `supportedTariffPolicies` 中附带该名称，Router 才允许其 Share 按日出售。Router 可在市场授权中下发 `policy.dailyQuota=true`，并在价目应答（包括 `unchanged`）中返回 `ownerPricedModels`。Server 用 `POST /v1/shares/daily-statements`（签名 action `share_daily_statements`，载荷 `{items:[{shareId,entitlementId,day,usedPicos,usageWatermark,unpricedRequests}]}`，1–64 项）上报已结束 UTC 日的最终用量；响应 `{items:[{entitlementId,day,ok,retry,error}]}`，只有 `ok` 或 `retry=false` 才停止重发。Server 还会每小时用 `POST /v1/shares/daily-capacity`（签名 action `share_daily_capacity`，载荷 `{items:[{shareId,windowDays,usedMilli,meteredPicos,observedMs,meter}]}`，1–64 项）上报账号容量参考。`meter` 可选，`2` 表示同一个供应商配置挂在几个应用下时请求只算一次；Router 声明 `accountMeterV2` 表示认识它，没有标记或为其他值的项照常应答但不保存，新 Server 也只向声明了它的 Router 上报；失败不重发，等下一小时。未协商时双方都不出现这些字段。规则见[按每日美元额度出售 Share](../share-market/daily-quota.md)。
- 每日额度联网搜索扩展 `dailyWebSearchV1`。Router 在心跳中声明。支持每日额度与资源价目 v2 的 Client 在签名 fetch 的 `supportedTariffPolicies` 中声明此能力，另附 `dailyWebSearchShares`。键是 Share ID，值为当前能搜索的 `{app,providerId,model,codexBinding}`，后两项可为空。旧 Router 拒绝新字段时，Client 去掉该字段重签重试。未声明或未附列表的 Client 只收到原有授权，不会收到搜索权限。
- Token 市场联网搜索扩展 `tokenMarketSearchV1`。Router 在心跳中声明。支持市场挂售和资源价目 v2 的 Client 在签名 fetch 的 `supportedTariffPolicies` 中声明，附带 `tokenMarketSearchShares`。其中 `revision` 是本地价目版本，`shares` 按 Share ID 和入口（`messages` 或 `responses`）给出 `binding`，Codex 订阅另给 `codexBinding` 供核对次数限制。缺入口表示不支持，值为 `null` 表示缺价。Router 按签名时间更新，核对激活版本、模型单价与当前绑定。新版 Client 遇旧 Router 返回 400 时先去掉该列表并重新签名，必要时再按已有流程去掉每日额度搜索列表。旧 Client 没有声明就不派搜索。
- 独立展示扩展 `buddyQuotaPresentationV1`：heartbeat 显式声明且 reader≥7 时，Server 才为 `codebuddy_oauth` / `workbuddy_oauth` 在 quota 写出 `providerUsage`、在 `tiers[]` 写出可选 RFC3339 `expiresAt`。不提高普通 descriptor、reader 上限或市场最低版本；能力绑定 Router URL/installation，300 秒失效。所有 descriptor/claim/lease/runtime 出口对旧 peer 省略新字段，能力变化强制补发已 ACK 的 Share。资源包保留官方 `label`，`resetsAt` 是周期结束，`expiresAt` 是权益失效，两者不能互相替代。
- Buddy `providerUsage` 是账号级、只读的官方逐请求 credit 汇总：必填 `status=complete|unavailable`、`source=buddy_official_request_usage`、`scope=account`、`timezone=UTC|Asia/Shanghai`、UTC 毫秒 `collectedAt`。complete 必须有 `rangeStart/rangeEnd`（ISO 自然日，含首尾至多 31 日）、非负有限的 `usageToday/usage7Days/usageThisMonth/usageTotal` 和非负整数 `requestCount`；unavailable 省略这些值，不能填零。请求数对应整个采集范围，不是今日次数。严格拒绝未知字段，禁止请求/模型明细、prompt、账号标识及原始错误。公开 Share Market DTO 仅保留校验通过的官方用量摘要。
- 资源包 `queriedAt` 和官方明细 `collectedAt` 分别记录各自采集时间；用量刷新只更新动态快照并强制完整 descriptor 同步，失败沿用既有错误重试，不提升 configRevision/静态 generation/fingerprint。官方明细沿用 30 分钟成功缓存；手动强制刷新绕过缓存。两套账本包含该账号其他 Share/客户端的活动，资源包周期与自然日不同，金额不要求相等。一类失败不能隐藏另一类的可用证据；新增字段不参与调度、限流、容量评分或本地 Token/USD 计量。CodeBuddy 和 WorkBuddy 账号卡片合并同一账号仍有余额、未过期且未跨期的积分，显示已用/总额及最近一次 `20d12h` 形式的倒计时，随后以 ` · ` 接今日/本月官方 credits，不固定换行。真实失效读取 `expiresAt`。CodeBuddy 月度基础包有独立的本期展示提示，按最早事件显示。有金额时省略重复百分比，不展开完整期限、采集时间、7 日用量、请求范围和重复说明，完整线格式及校验保持。
- 可选展示能力 `buddyCreditBoundaryV1` 要求 reader ≥ 7 且同时支持 `buddyQuotaPresentationV1`。只接受 `codebuddy_oauth` 的成功现代账号级 credits 快照。Server 确认国际月度基础包后，发送 `tiers[].buddyCreditBoundary`，仅允许字段 `kind`、`at`（RFC 3339）。`reset` 表示北京时间月初零点，须与原 `resetsAt` 相同，或在本月最后一秒的基础上加一秒。`cycle_end` 须等于上游周期截止。`estimated_reset` 只允许周期缺失时使用资源包 `queriedAt` 所在北京时间自然月的下月 1 日零点。禁止使用官方用量时区推算。该提示不影响执行和调度，也不覆盖 `resetsAt` 或 `expiresAt`。市场只转发校验过的时间与类型。先部署 Router，降级前先停止写出并回填不带扩展的快照。
- Buddy 私有账号卡片的身份行使用既有 `accountLabel`，与 Server 的 `displayName` 共用安全显示规则：邮箱、脱敏手机号、昵称／姓名、内部账号 ID 依次回退。该值只来自匹配产品／账号／身份代次的托管账号；标签缺失时显示 `-`，不猜供应商名或分享者邮箱。账号信息不进入 `providerUsage` 汇总或公开 Share Market 身份；Buddy 公开能力的 `accountHint` 固定省略，不能回退到邮箱或昵称，不新增线格式字段。
- 浏览器账号身份按当前调用授权隔离：后端验证的当前 Share owner、有效且已生效的 ShareTo／租客，以及 `freeAccess=true` Share 的所有已认证用户，可读取完整 `accountLabel/accountEmail`；匿名用户始终脱敏（包括免费 Share），非免费 Share 的无授权、撤销、停用、到期或尚未生效授权用户只取得脱敏展示值，管理员身份不额外放行。浏览器只读 DTO 的 `canViewAccountIdentity` 独立于管理及密钥权限，按当前 owner／freeAccess／权威 userGrants 在裁剪授权前计算；不以历史挂售 owner、租约记录或在线／额度状态代替授权。该规则覆盖 Dashboard 的 `upstreamProvider/appRuntimes/appProviders`、Model Hub `appCapabilities` 与 Share Market `accountHint`（Buddy 公共能力仍省略）；非 owner 不因一个 Share 授权取得未绑定 Provider 的账号，旧 standalone runtime 仅在绑定账号元数据独立确认同一身份时保留完整值。邮箱沿用既有脱敏格式；原始非邮箱 ID 保留首尾各一个 Unicode 字符，中间固定 `****`，单字符为首字符加 `****`，两字符也插入 `****`；上游已脱敏手机号不还原，重复脱敏结果稳定。文字、title 与 tooltip 共用该展示投影，Provider 分组按完整／脱敏范围隔离；无账号数据的未授权视图不以 Provider 名称或配置 ID 猜测账号，短账号别名也须从展示文本清理。脱敏只作用于浏览器只读响应，不写回 Server 签名描述、Router 存储、健康证据或租约快照；Share contract 版本及执行标识保持不变。完整账号响应禁止共享缓存；市场 ETag 保持 `private, no-cache` / `Vary: Authorization`，按当前授权后的响应体生成，浏览器缓存按登录 epoch 隔离，身份切换后丢弃迟到响应。
- `capacityPoolId` 是非空匿名标识。同一 Router 下复用相同物理账号或 API key 的不同 Share URL 使用同一值,用于容量与故障域去重；该值在凭据源不变期间稳定，账号绑定或 API key 改变时必须重新派生并同步。
- `bindings` 必须包含 1 到 3 个不同 app 的 `{ app: providerId }` 绑定,app 仅允许 `claude`、`codex`、`gemini`;顶层 `appType` / `providerId` 必须对应其中一个绑定。
- `support` 表示当前对外开启的 App API。关闭某个 API 不会删除对应 binding；至少保留一个已绑定 app 为开启。未开启的 app 不接受直连、Share Market 或 Gateway 请求。
- `appRuntimes`、`appProviders` 与 `appAvailability` 只可声明已绑定 app。访问策略由 Share 级 `freeAccess` 与 `userGrants` 统一定义；v4 延续 v2 的边界,不包含分 app ACL、`appSettings` 或普通 Share 价格字段。
- 独立扩展 `providerIdentityV1`：heartbeat 显式声明后，Server 才在 `appProviders.*[]` 增加可选 `providerIdentity`（不改变 Share contractVersion）。字段为 `schemaVersion=1/familyId/category/displayName/icon?/iconColor?/catalogVersion/revision`；family 来自 Server Registry，category 来自同源展示契约，绝不由 App、协议、模型、名称、URL 或 Logo 推断。所有 descriptor/claim/lease/runtime 出口均按能力投影；未知能力或旧 Router 不收到新字段，能力变化自动通过现有 generation/fingerprint/ACK 补发已有分享。
- Router 在 heartbeat 声明 `geminiIngressV1` 后，Server 在签名 descriptor 的 `appProviders.gemini[]` 中发送 `geminiIngress: {profileId, driverId}`。允许的组合见下表。Router 核对同一条目的 `providerType`、当前绑定 ID 和启用状态。只有同 Bundle 的合法候选可在编辑弹窗中重新启用。运行时快照只更新观测值。
- Router 升级后等待 Server 重新同步带身份的 descriptor。混合 Share 按各自启用的接口工作。仅 Gemini 的 Share 需要双方支持这个扩展。发布顺序为 Router、Server。配额和按用户授权继续沿用各自的契约版本。

| Gemini 客户端入口 | Profile | Driver | 兼容 providerType |
| --- | --- | --- | --- |
| Antigravity OAuth 一次性码 | `gemini.antigravity_oauth` | `special.antigravity_oauth` | `antigravity_oauth` |
| Google Gemini API Key | `gemini.google_api_key` | `http.gemini_native` | `gemini` |
| Custom | `gemini.custom_http` | `http.gemini_native`、`http.openai_chat`、`http.openai_responses`、`http.anthropic_messages` | 依次为 `gemini`、`codex`、`codex`、`claude` 或 `claude_auth` |

三种入口支持生成和流式生成。Antigravity OAuth 和 Gemini 原生 HTTP Driver 支持 `countTokens`。原生 HTTP 还允许显式请求嵌入，具体模型能力由上游决定。聚合目录按有权调用的目标列出生成方法。

- Antigravity OAuth(`antigravity_oauth` / `agy_oauth`)仅通过 Gemini API 提供推理。Router 对旧 descriptor 和存量 Share 中的 Antigravity Claude 绑定关闭 `support.claude`,清除 Claude 的可用性与模型健康投影；迁移 0155 关闭存量 `enabled_claude`。为 Antigravity 绑定开启 Claude 的设置补丁被拒绝。仅绑定历史 Claude 的 Share 保留原记录，其 API 为停用状态。
- Router 将已绑定 Provider 聚合为 Share 级公开 `providerIdentity`，只保留 `schemaVersion/familyId?/category/displayName/icon?/iconColor?/catalogVersion`，不发布 Bundle/provider/account/credential 标识。同 Bundle 多 App 须有相同 Bundle ID 和一致身份；历史多 Bundle/无法证明同源为 `legacy_mixed`，缺失/冲突为 `unknown`，不猜品牌、不自动改绑或停用。分类筛选只读这个单值 category；旧 `providerFamily/providerFamilies` 尤其不可变租约快照语义保持不变。
- Share 市场的每日额度出口不直接用上面的聚合身份显示自定义来源。身份为 `custom`，或 `marketSource` 任一应用的 `profile` 以 `.custom_http` 结尾时，`providerIdentity` 统一为 `family.custom_http`/`custom`，`subscriptionLevel` 和 `officialLimits` 为 `null`，并增加 `source: {custom, name, verification}`。其他来源省略 `source`，报价的 `service.source` 为 `null`。旧前端忽略新字段，旧 Router 不返回它，新前端按原样显示。Client 无需改动。
- 展示身份属于静态 descriptor ACK 内容，但不改变 configRevision、执行/健康指纹、凭据、隧道或健康历史。runtime 是观测而非身份 writer，按 app/providerId/Bundle ID 保留已确认身份，丢弃迟到的静态覆盖；旧 writer 省略扩展不抹掉已知身份。图标只按 icon ID 从本地冻结 catalog 取值，保存色优先于 metadata 默认色；未知 ID 回退首字母，禁止远程 URL/任意 SVG 注入。两产品独立构建，catalog 仅显式联合发布导出，资产哈希由各自本地审计验证。
- v5 的 `grokMediaPolicy` 包含 `imageGenerationEnabled`、`imageEditEnabled`、`videoGenerationEnabled` 三个独立布尔权限，缺失时全部为 `false`。它只授权 Share 使用能力，不能绕过 Server Grok Provider 的对应开关或绑定账号 capability evidence。
- `userGrants[].usage` 是当前周期的 Server 派生快照；可选的 `usageRebase` 是 Server-owned 的官方额度重置基线。Router 必须原样 round-trip 该字段并使用 descriptor 中的有效 usage 做限制判断，不能通过普通设置补丁伪造或修改基线。
- `upstreamProvider`、`appRuntimes` 和 `appProviders` 中的 Provider 投影携带有效 `modelPolicy`，并用 `modelPolicyScope=global|per_app` 与 `modelPolicySource=bundle_global|app_independent|profile_fixed` 明确控制来源。`global` 只统一 Bundle 中可配置的 Surface；Profile 固定策略可不同且必须标记为 `profile_fixed`。这些字段属于静态 descriptor 指纹，单独切换 scope 也必须提升投影并同步 Router。
- v4 的每个可测试 Provider 运行时携带无凭据的 `modelProbe`。它是 Server 供应商测试请求的唯一公开描述,连接示例和 Router 定时测试不得自行维护模型名或请求模板。字段语义如下:

| `modelProbe` 字段 | 语义 |
|---|---|
| `apiType` | 公网 API 协议名:`openai`、`anthropic` 或 `gemini`;分别对应内部 `codex`、`claude`、`gemini` |
| `requestedModel` | Server 供应商配置选定的测试模型,可包含 `@low` 等请求修饰符 |
| `wireModel` | 实际写入公网请求的模型名;请求修饰符已拆入 body 的对应字段 |
| `method` / `path` / `body` | 可直接通过 Share URL 发出的结构化模型测试请求;当前 method 固定为 `POST`,body 上限 64 KiB |
| `stream` / `responseMode` | 是否流式及完成判定:`json`、`anthropic_sse`、`responses_sse` 或 `gemini_sse` |
| `payloadRevision` | 请求模板版本,当前为 `2`;未知版本必须 fail closed |
| `healthFingerprint` | Provider revision、凭据世代和运行时策略的非敏感指纹,用于拒绝配置变更后的陈旧结果 |

  Codex 使用 OpenAI Responses `/v1/responses`,Claude 使用 Anthropic Messages `/v1/messages`,Gemini 使用 URL 编码模型段的 native `generateContent`/`streamGenerateContent` 路径。Router 入库和执行前均校验固定路径、body 中的 wire model、stream/responseMode 一致性及 SHA-256 health fingerprint,并递归拒绝 Authorization、API key、OAuth token、Cookie 或其他凭据字段。
- 调用 app 只由 URL 协议路径判定,客户端提供的 app header 不参与授权。未绑定 app 的直连、Share Market 和 Gateway 请求均被拒绝。

已连接的 Server 使用签名续期 API 在**原 SSH 连接上**续期,不按 lease TTL 周期重建连接。

---

## 5. 建链与激活

```
POST /v1/tunnels/lease          申请一次性凭证
  → SSH 密码认证(用户名 = UUID)
  → tcpip_forward 请求远端端口
POST /v1/tunnels/activate       候选提升为活跃
  → 轮询 POST /v1/tunnels/state 直至 state == "active"
```

SSH 侧约束(`src/ssh.rs`):

- **仅** `auth_password` 认证,用户名必须是合法 UUID
- `channel_open_session` 一律以 `AdministrativelyProhibited` 拒绝(`src/ssh.rs:540-550`)，无 shell、exec、sftp、pty
- 只放行 `tcpip_forward` / `cancel_tcpip_forward`
- lease 的 `generation` 必须**严格大于**当前活跃世代,否则候选被判定为陈旧而拒绝(`src/proxy.rs:1362`)

Router 在收到 `tcpip_forward` 后绑定本地 TCP 监听(`0.0.0.0`/`::`/`[::]` 归一化为 `127.0.0.1`,`src/ssh.rs:1197`),注册为候选路由。Client-web 与 Share 隧道需经 `activate` 显式提升；旧 `market-http` lease 会被拒绝，不再创建候选路由。

SSH 断连或 `cancel_tcpip_forward` 时,`ForwardHandle::shutdown` 移除该世代并中止监听任务。

---

## 6. 隧道类型

| 维度 | Client 隧道 | Share 隧道 |
|---|---|---|
| `tunnelType` | `client-web-http` | `http` |
| `routeId` | `client-web` | `share:{share_id}` |
| 子域名 | `{client_subdomain}` | `{share_slug}--{client_subdomain}` |
| lease 携带 `share` | 否 | 是(`ShareDescriptor`) |
| 用途 | Server 属主自己的管理端点 | 对外提供的额度共享端点 |
| 数量 | 每 installation 一条 | 每个启用的 share 一条 |

当前只有 Client-web 与 Share 两种 tunnel type。旧 `market-http` 属于已退役 Token Market 集成，Router 在 lease/SSH 层 fail closed；Client 不应申请或识别该值。

子域名格式与保留字规则见 `src/namespace.rs`:分隔符固定为 `--`,slug 为 6–30 位小写字母数字连字符、必须以字母开头、不得含连续 `--`,组合后须满足 DNS 63 字节限制。保留标签:`admin`、`api`、`cdn-cgi`、`router`、`www`。

---

Share HTTP 隧道使用 256 KiB 的 Client SSH 接收窗口。某个通道等待打开超时后，Router 立即关闭这次请求的本地连接。有其他活动传输时保留未确认通道及容量许可，迟到的确认只用于关闭通道。Router 每隔打开时限的四倍（最多 60 秒）检查同一会话的下行数据与上传窗口更新。SSH 保活不算传输进度。观察期间无进展、活动连接全部结束或累计等待达 180 秒仍未收到确认时，结束故障会话并重连。

平时已登记的 Share 隧道断开，直连最多等 3 秒。Router 进程启动后 90 秒内，[停机前在线](../share-market/daily-quota.md#平台停机和重启)的 Share 即使还未登记隧道，直连推理 POST 和 Responses WebSocket 握手也最多等 15 秒。每份 Share 同时最多 128 个等待者。超时或满员返回 503 `share_offline`、`Retry-After: 5` 和 `TokenSwitch just restarted and is reconnecting to this Share. Please try again in a few seconds.`。WebSocket 离线时和 POST 一样返回 JSON，错误 Key 返回 401。浏览器普通 GET 仍显示网页。

Token 市场优先使用在线货源。无货且有符合条件的货源正在重连时，冻结资金前最多等一次 15 秒。重连超时同样返回上述 503。唤醒后重新检查 Key、模型、价格、额度和并发。

## 7. 控制平面:Router → Server

Router 复用已建立的反向隧道**同步调用** Server 本地 API,避免等待客户端轮询(`src/ctl_client.rs`)。

Router 调用的方法:

| 路径 | 用途 |
|---|---|
| `POST /_ctl/apply_share_settings` | 下发 share 配置补丁 |
| `POST /_ctl/refresh_share_usage` | 触发用量刷新 |
| `POST /_ctl/verify_share_account_recovery` | 对 Share 当前绑定 Provider 执行一次真实恢复探针；仅在账号身份与冷却快照均未变化且探针成功时清除 `account_rate_limit` |
| `POST /_ctl/preview_account_reset`、`POST /_ctl/account_reset_details` | 账号周期预览与详情 |
| `POST /_ctl/preview_value_quota`、`/_ctl/prepare_quota_history`、`/_ctl/edit_value_usage`、`/_ctl/value_quota_breakdown`、`/_ctl/legacy_quota_credit` | §13 额度预览、校准与旧额度折算 |
| `POST /_ctl/preview_share_capabilities` | Share 权限预览 |
| `POST /_ctl/client-subdomain-adoption/{prepare,commit,abort}` | Client 子域名接管两阶段提交 |
| `GET /_ctl/logs/tail?lines=1..100` | 读取 Server 日志尾部 |
| `POST /_ctl/process/shutdown` | 关闭 Client 进程。带 `requestId`、`actorRole: "client_owner"`、`actorEmail` 和可选 `reason`，写入停用标记后返回受理结果 |
| `POST /_ctl/process/uninstall` | 带 `requestId`、`installationId`、`actorEmail`、`receipt` 和 `preview`。`preview: true` 仅检查，正式操作在持久化清理任务后返回 `accepted`、`requestId` 和 `preview`。本机清理结果另行回报 |
| `/_ctl/market/{check,command,status,restart,restart-status,upgrade,upgrade-status}` | 在线 Client Market 租约操作；响应上限 512 KiB,非 2xx 记为 `Malformed` |

**HMAC 规范串**(`src/ctl_client.rs:277-322`):

```
{METHOD}\n{PATH}\n{BODY}\n{TIMESTAMP_MS}\n{NONCE}
```

以 `control_secret` 为密钥做 HMAC-SHA256,结果取标准 base64。请求头:

| 头 | 内容 |
|---|---|
| `x-ctl-installation-id` | installation ID |
| `x-ctl-timestamp-ms` | 毫秒时间戳 |
| `x-ctl-nonce` | 随机 nonce |
| `x-ctl-signature` | 上述 HMAC |

**降级策略**:`Unreachable` / `Timeout` 时回落到异步 pending-edit 队列。Router 在 `GET /v1/shares/edit-events` SSE 上广播 `{kind:"share_edit_available",installationId,shareId,revision}`,edit 未完成期间每 20 秒重发,最多 3 次(`src/api.rs:7954`)。`Rejected` / `Malformed` 将 edit 标为拒绝并向 dashboard 返回硬错误(`src/api.rs:7870-7945`)。

Router **从不改写** Server 返回的 descriptor,只做校验(同步路径 `store::apply_share_edit_with_quota_result`,ACK 路径 `store::apply_share_edit_with_receipt`);若客户端只部分应用了补丁,Router 拒绝落库而非静默持久化。

普通 Share 配置保存使用同一个持久化操作身份贯穿同步 RPC 和异步队列：

- 浏览器冻结编辑时的 `baseConfigRevision`；Router 将其写入 `patch.editContext.expectedConfigRevision`，并用 edit ID 设置 `operationId`。浏览器不得指定 `editContext`。
- `userGrantEdits[email] = { expectedRevision, policy }` 只提交变化的用户；`policy: null` 撤销普通授权，不能撤销 owner 或修改 active 市场托管授权。不得与整表替换的 `userGrants` 混用。未修改用户的 revision、用量及校准记录保持不变。
- `userUsageEdits` 仅用于显式用量校准，和普通配额编辑分离。批量参数默认不勾选，清除基线也必须显式操作。Server 在同一 quota mutation 中校验全部用户及最新用量，任一失败则整笔不落地。
- Server 将成功操作的 `settingsReceipt = { operationId, patchFingerprint, configRevision }` 与 Share 一同持久化；同 ID、同载荷的重试只返回已有结果，不再执行。指纹为递归排序对象键后的紧凑 JSON `[shareId, patch]` 的 SHA-256 小写 hex。回执缓存最多 4096 条；缓存淘汰后，旧操作的冻结配置版本仍会阻止重放。
- RPC 响应及 applied ACK 必须附带匹配回执，不能只凭当前动态用量判断校准是否执行。回执版本的 descriptor 必须满足补丁；若期间已出现更高版本，回执证明历史操作成功，而 descriptor 表达最新状态。晚到的已 applied 响应幂等返回，不覆盖新配置。
- owner 可通过 `GET /v1/shares/:share_id/settings-edits/:edit_id` 查询确切任务；独立 Share 页面对应 `GET /share-api/share/settings-edits/:edit_id`。前端仅跟踪本次 edit，不用路由健康或任意 dashboard 刷新冒充成功，不重开已关闭的编辑器。
- 同步拒绝保留记录和错误原因，写入 `retired_at` 使该编辑退出 `activeEdit`。后台拒绝仍显示原因。属主可对上述任一回执路径追加 `/dismiss` 并用 POST 确认已读，重复调用无副作用，仅对该 Share 指定的 rejected 编辑生效。更高修订的成功编辑也会隐藏旧拒绝。历史周期冲突按错误码或旧 Client 的固定同步错误文案过滤。
- 提交响应丢失时，两条回执路径均可在末尾加 `/abandon` 并用 POST 确认结果。已有记录返回 `outcome=exists` 及原回执。尚无记录时 Router 按 Share 和操作 ID 记下放弃，返回 `outcome=abandoned`，同 ID 的迟到保存会收到 `SHARE_EDIT_ABANDONED`。
- Router 宣告 `shareConfiguredSupportV1` 后，支持独立 App 设置的 Client 在描述中带 `configuredSupport`，即使它与 `support` 相同。前者是 owner 的选择，后者是其中 Provider 已启用且可调用的 App。Router 在 App 设置编辑的 `editContext` 中标记 `requiresConfiguredSupport=true`。签名的 `share_pending_edits` 请求追加 `configuredSupport=true`，声明 Client 能读取并应用这类编辑。未声明的 Client 仍可领取普通设置及市场授权编辑。
- Router 宣告 `shareFreeAccessIntentV1` 后，Client 为已有 Share 开启公开免费前调用 `POST /v1/shares/free-access-intent`。签名 action 为 `share_free_access_intent_v1`，payload 只含 `shareId`。Router 在同一事务检查在售挂售和未结束租约，成功后返回 `intentId` 和 `expiresAt`。预留有效十分钟，在此期间市场无法为该 Share 发布车位，只有 Client 落盘后的描述同步才会公开免费设置。放弃保存时可调用 `POST /v1/shares/free-access-intent/cancel`，用 action `share_free_access_intent_cancel_v1` 签名，payload 按 `shareId`、`intentId` 顺序序列化。重复取消成功，较新的预留照常生效。
- 已有 Router 记录时，公开免费预留附带 `currentShare`，包含 `configRevision`、`descriptorGeneration` 和 `freeAccess`。Client 用该快照核对从旧备份恢复的公开设置，并重新同步获准恢复的配置。
- Router 宣告 `shareSubdomainIntentV1` 后，Client 修改已有 Share 地址前调用 `POST /v1/shares/subdomain-intent`。签名 action 为 `share_subdomain_intent_v1`，payload 按 `shareId`、`subdomain` 顺序序列化，其中 `subdomain` 是包含 Client 后缀的完整地址标签。Router 预留新地址十分钟，原地址继续有效。Client 落盘后的描述同步与地址切换在同一事务提交。放弃保存时用 `POST /v1/shares/subdomain-intent/cancel`、action `share_subdomain_intent_cancel_v1` 和同样的取消 payload 释放预留。
  - 申请的地址与当前地址不同时，若这份分享还有租客，Router 返回 HTTP 409 和 `SHARE_SUBDOMAIN_HAS_TENANTS`，`details.tenants` 为租客数。按天订阅（含试用、待生效和整租）除 `ended` 外都计入，旧车位订阅除 `released`、`grant_failed` 外都计入。只挂售或只有 Token 市场买家不影响改名。拒绝时不预留新地址，原地址继续有效。此检查只在预约时执行。

旧 Server 不识别新的设置补丁时会明确拒绝。已有不带 `editContext` 的普通历史编辑仍按原契约处理。含 App 选择的历史编辑等支持独立 App 设置的 Client 领取。

### Responses WebSocket

统一 API 和直连 Share 允许在 `/v1/responses` 或 `/responses` 通过 GET 升级 WebSocket。握手校验密钥，直连同时检查 Share 权限和绑定。每个 `response.create` 使用新的请求编号，将顶层参数或 `response` 对象送进原有的 `POST /v1/responses` 流式流程。Router 从每个完整 SSE 事件提取 JSON 并发回一个 WebSocket 消息。每轮重新验证身份、路由、权限、并发和计费。统一入口的一次请求只更新时间戳一次，在 Share 权限检查时复核密钥仍有效。

同一连接一次只允许一轮生成。并发提交第二轮会返回 409 `response_in_progress`，已接受的一轮继续执行。`response.cancel` 或断开连接会释放该次请求。每条入站消息上限为当前请求体上限与 8 MiB 中较小者，单次写出超时 30 秒。

- 两轮之间默认等待 300 秒（`TOKENSWITCH_ROUTER_PROXY_RESPONSES_WS_IDLE_TIMEOUT_SECS`，30–3600 秒），到期发送正常关闭帧。收到文本或二进制消息、生成结束时重新计时。生成期间暂停空闲计时。Router 在空闲和生成期间每 30 秒发送一次 Ping，Ping 和 Pong 都不会延长等待时间。
- 每个 Router 实例默认最多同时保持 64 条连接（`TOKENSWITCH_ROUTER_PROXY_RESPONSES_WS_MAX_CONNECTIONS`，1–4096）。统一入口和直连 Share 共用限额。每位用户最多占四分之一，向上取整，至少 1 条。鉴权通过但没有用户 ID 时按客户端 IP 计数。超限时在升级前返回 HTTP 429。
- 空闲连接不占用 Share 并发或账号名额。`generate:false` 只做预热，输入和内存租约最多保留 120 秒，紧接的同模型请求可以引用一次。引用有效预热 ID 时，模型不符或 `input` 不是数组会返回 400。
- 预热 ID 未知、已用或过期，或 Client 找不到 `previous_response_id` 对应的历史时，返回 409 `previous_response_not_found`，`error.param` 为 `previous_response_id`。连接保持可用，调用方可去掉该 ID 并重发完整历史。其他 409 不表示历史丢失。

Router 剥离外部的 `x-tokenswitch-responses-websocket`，在内部转为 POST 的请求上写入值 `1`，让新版 Client 对每一轮执行供应商的 WebSocket 开关。该标记只用于限制功能，无授权作用。Router 到 Client 每轮仍发送一个签名 HTTP POST 并接收 SSE，是否复用到上游的连接由 Client 决定。需同时升级 Client 才能执行该开关。

#### 连接协商、续接与停止

升级成功时返回实际的 `X-Codex-Websocket-Max-Message-Bytes`，取 Router 请求体配置和 8 MiB 中较小者。合并本地预热后再次检查大小。上游限制由 Client 按实际握手和最终帧另行检查。预热响应的本地 ID 只能用于该连接，不能发送给上游。

当前安装的健康检查成功且只返回一个 `x-tokenswitch-internal-responses-session: v1` 时，才向该物理隧道发送可选的 `responsesSession`。V2 的签名覆盖连接号、路由代次、递增轮号及可选的 `interruptRequest`，沿用原来的身份、目标、时效、请求号和正文摘要。未协商时省略整个字段。外部请求不能用头部授予能力。旧服务器仍可处理完整请求。要升级现有安装，先升级 Client，再升级 Router 并完成隧道协商。

直连和统一入口都在每轮复核授权。使用上轮 ID 的增量只允许原 Share、安装和路由代次。统一入口在新连接的首轮无法确认旧 ID 归属，直接返回 409。直连可以向握手时已确定的 Share 请求校验。其他 ID、模型变更或目标消失时返回 409，调用者应去掉父 ID，发送完整历史。带上文 ID 的续接始终留在原目标，名额满时返回原来的 409。

未带上文 ID 时，Router 或 Client 在发往上游前拒绝并发请求，统一入口可以换下一份 Share（见 9.2）。Client 在开始回答前用 HTTP 明确表示没有这个模型或打不开这段对话时也可以换。发给 Client 后遇到 502、超时或断线，即使还没收到首个事件也不重放。收到首个事件后不再切换。上游可能已经产生用量，先核对请求记录。

`response.cancel` 可省略 ID，携带时必须匹配活动响应。`response.interrupt` 只接受该响应 ID 和 `mode=discard_partial_items`。Router 通过签名的 `POST /_share-router/responses/interrupt` 在原 Client 上定位同一轮。请求正文只包含 `response_id`，控制操作使用新的请求号，`interruptRequest` 指向生成请求号。控制通道只转发真实确认，生成终态仍从原 SSE 传递。不支持时返回 `interrupt_not_supported`，确认丢失返回 `interrupt_acknowledgement_missing`。不能据此认定上游停止或免费。当前仍为单流，不开放 steer。

#### Codex 配置与验证

直连 Share 的连接弹窗通过 `GET /v1/shares/:share_id/responses-websocket` 检查访问权限和当前绑定。Client 的签名健康查询还需确认 Codex OAuth、两个开关和非零空闲池容量。满足条件时配置及复制内容都在对应供应商段生成 `supports_websockets = true`。统一入口无法确认全部目标时沿用 HTTP 配置。已有 CLI 配置需手动更新，回滚时删除该行并重新启动会话。

Share 请求详情用本机单调时钟分别显示收到响应头、created、首个文本或工具参数、终态的累计耗时。中间一跳为签名 HTTP/SSE。上游模式来自 Client 内部标记，缺失时显示未确认。Router 按 Share 和请求编号关联最近一小时内最多 4096 条记录，重启后清空。计费日志不依赖这些临时数据。仅握手和本地预热不调用模型。真实两轮验证需显式确认费用。

跨仓回归使用本地 Client 的 lib 测试二进制。运行 `cargo test --lib --no-run` 构建 Client 测试后，在 Router 仓库运行以下命令。用刚构建的可执行文件路径设置环境变量。

```sh
TOKENSWITCH_CLIENT_TEST_BIN=/path/to/target/debug/deps/tokenswitch_client-HASH \
  cargo test --bin tokenswitch-router -- --ignored responses_paired_loopback --nocapture
```

该测试在回环地址串联 Router、Client 和模拟上游，直连及统一入口各测两个 URL，每条连接执行 20 轮，含工具回传和本地预热。生产启用前仍需另行核对真实账号的可用性、延迟和费用。

### 供应商模型策略与 Share 请求准入

Client 在已绑定的供应商上发布 `modelPolicyScope`、`modelPolicySource` 和 `modelPolicy`。同一 Bundle 的全局规则适用于支持该模式的接口，独立规则按 App 生效。模板锁定透传的接口也可以配置名单。Router 的 Share 编辑器按签名绑定的 Bundle ID 分组。每个接口行显示 Owner 的开放选择和供应商的有效策略。全局共用在组内编辑一份策略，独立模式在接口行内编辑。只读及离线视图显示 Client 最近上报的值。每个 Bundle 复用一个 Client 表单，共用同一份供应商草稿、控制台票据和工作区权限。供应商按自身版本保存，再独立提交 Share 设置补丁。

浏览器内嵌协议保留 `cc-share-model-policy-v1` 通道。Router 通过 `policyLayout=interfaces` 请求组合视图。支持该视图的 Client 发送 `requestInterfaces`，Router 回复 `interfaces`，其中 `apps` 按 App 提供已绑定的 `providerId`、Share 草稿选中值 `enabled`、开关锁定状态 `locked` 及 `providerDisabled`。Client 核对 Bundle 的接口身份后，通过 `state.layout=interfaces` 确认接管这组行的展示。Client 点击开放开关时只发送 `setInterface` 意图。Router 检查绑定、权限和整条 Share 至少保留一个接口，再更新草稿并回送状态。父子窗口核对消息来源窗口、origin、Share 与 Bundle，询问和保存的回执分别绑定各自的请求 ID。仅当 Client 声明 `state.review === true`，且该供应商模型有改动或分享有接口从开变关时，Router 才在授权用量确认和写入前并行发送 `{type:"review",requestId,closing}`，其中 `closing` 是本次关闭的 App 数组。Client 只读查询当前分享，回复 `{type:"review",requestId,notice?}`。可选的 `notice` 含标题 `title`、影响列表 `lines` 和补充说明列表 `details`，均为纯文字，每段最多 1000 字，两列表合计最多 20 行。Router 合并有效提醒供用户确认。未声明能力则跳过询问，读不到、出错或 10 秒未回复均视为无提醒，原 `save` 流程不变。旧版 Client 回送普通 `state` 时由 Router 自行展示开关，旧版 Router 未请求组合视图时由 Client 仅展示策略字段。

透传可包含 `requestFilter`，例如 `{"mode":"passthrough","requestFilter":{"mode":"allowlist","models":["gpt-5"]}}`。编辑时默认显示黑名单；两种名单留空都会省略规则，表示全透传。在线协议中，省略规则和空黑名单均允许所有 ID，显式白名单至少包含一个 ID。模型 ID 去除首尾空白、区分大小写、精确匹配，每个最多 256 字节，每份名单最多 100 个不同 ID，禁止通配符和控制字符。Gemini 的资源路径使用 `models/` 后的 ID。固定上游使用 `{"mode":"single","upstreamModel":"…"}`。名单在模型别名和上游映射之前执行。

Client 对模型限制返回 HTTP 403、`x-tokenswitch-error-code: provider_requested_model_filtered`、`x-tokenswitch-error-scope: provider` 和 `x-tokenswitch-upstream-sent: 0`。最后一个标记表示该模型请求尚未发往供应商。Router 收到完整标记后继续尝试同一路由的候选，熔断器保持中立。目录按各合格目标的实际规则裁剪。WebSocket 建连后的拒绝通过当前连接中的错误事件报告。

Router 心跳公告 `shareProviderModelFilterV1`。Client 改动已绑定 Share 的规则前，通过签名的 `POST /v1/shares/model-filter-intents` 一次预留受影响的 Share。已有有效租约允许等效或放宽的模型集合。预留期间报价与下单返回 `share_model_filter_sync_pending`。收到已接受的 descriptor 并核对本机持久化规则后，Client 带预留回执确认。若 Client 重启，`shareProviderModelFilterPendingV1` 触发对账，需要时重新发布。健康刷新独立于策略发布。新租约按 App 冻结 `requestFilter` 与 `legacyBlockedModels`。

现有 Share 黑名单继续执行。Owner 可以撤销单项，或通过 `GET /v1/shares/:share_id/requested-model-blocks/:app/preview` 预览迁移。在 Client 发布覆盖旧列表的透传规则后，通过原 PUT 接口提交 `expectedRevision` 和 `migration: {app, token}`。Router 在同一事务复核绑定、策略版本、影响范围及旧规则，成功后移除该 App 的历史名单。普通 Share 保存独立于历史名单。

### 7.1 Share Market managed grants

内建 Share Market(`src/share_market.rs`,`/v1/share-market/*`)在租用/回收时不直接改 Server 本地文件,而是经 pending Share edit 下发 **managed grant** 操作:

| 字段 | 含义 |
|---|---|
| `patch.managedGrant.action` | `upsert` 授予拼车位 / `revoke` 回收 |
| `patch.managedGrant.entitlementId` | 稳定 entitlement ID,与订阅绑定 |
| `patch.managedGrant.policy` | 拼车位并行/Token 限制、周期及显式 `allowedApps`(upsert 必填) |
| `patch.managedGrant.durationSeconds` | 有固定服务期限时的相对时长；Server 在应用授权时按 `appliedAtMs` 写入绝对 `expiresAt`，policy 本身不得携带 `expiresAt`；revoke 不得携带 |
| `patch.managedGrant.termination` | 协商 `shareTerminationV1` 后，仅 revoke 可带的原租约结算 fence，详见下文 |
| Server 落库 `userGrants[].manager` | 固定为 `routerShareMarket` |

Server 要求:

1. 普通 `share/settings` 入口拒绝带 `managedGrant` 的补丁。
2. pending-edit 应用路径接受 managed grant,写入/移除 `routerShareMarket` grant。
3. 普通用户编辑不得修改或删除 **仍为 active** 且 `manager=routerShareMarket` 的 grant。撤销后的 tombstone（`active=false`）保留作历史/用量 deprecated 标记，不再占用该邮箱；普通编辑可将同一邮箱写成新的 Manual `shareto`。不得把 tombstone 重新点亮为市场授权；再次出租仍只走 `managedGrant.upsert`。
4. edit-ack(`POST /v1/shares/edit-ack`)成功后,Router 将订阅从 `grant_pending` 推进到 `active_free` 或 `active_postpaid`,或完成 revoke 后释放座位。

#### Share 月租与加量包

Router 在心跳能力中提供 `marketRentalV2`。Client 确认一次性试用能力、此独立能力与已启用的终止用量归档后，在 `supportedUserTokenPeriods` 加入 `billingMonth`。该周期仅用于市场月租，UTC 毫秒锚点取首次正式生效时间，短月取当月最后一天，后续恢复原日号。试用转正会更换锚点，连续续租保留锚点，付费中断后重新起算。

新版合同的 `managedGrant.rentalV2` 和对应 `marketEntitlements[id].rentalV2` 为真。原协议省略新字段。加量操作沿用有序 upsert，附带 `addon` 并保持原授权策略。Client 在 `marketEntitlements[id].addons[]` 返回同一包，字段包括 `id`、`unit`、`base`、`amount`、`period`、`periodStartMs`、`endMs`、`appliedMs`、`used` 和 `settled`。数量为无符号十进制字符串，单位为 `tokens` 或 `picos`。下发时生效时间和用量为零、结算标志为假。已签名的授权快照决定是否扣款，最终用量确认后才能结算。详见 [月租套餐和加量](../share-market/rental-plans.md)。

#### Share 立即退租的最终消费回执

`shareTerminationV1` 是独立能力，不可从 reader v10 或 `marketTrialV1` 推断。heartbeat 的 capability 缓存仍须绑定 Router URL、installation，最多有效 300 秒。协商后，SQLite **committed** Server 才能在权威读取和常规 Share 同步中附 `terminationArchiveSinceMs`（UTC 毫秒）。归档起点是持久化能力的真实起点，不能回填到付费周期之前；旧 Router 必须省略该字段。该能力变化进入静态描述符指纹。发布顺序为 Router → Server，与普通设置补丁的升级顺序独立。

`managedGrant.termination={terminationId,cutoffAtMs,periodStartMs,periodEndMs,policy}`，policy 是原租约冻结的执行额度，而非管理员当前展示价目；只允许 revoke，满足 `0 <= periodStartMs <= cutoffAtMs <= periodEndMs`。Server 先持久化原 entitlement 撤权，并保留 pending ACK 标记，直到原操作的成功 ACK 被 Router 接收。

带 `terminationId` 的撤权通过待处理编辑投递。Server 通过签名的 `POST /v1/shares/edit-ack` 交付最终消费回执。历史编辑若已标为 applied 但缺少回执，Router 会再次投递原编辑，保留相同的操作 ID 和截止时间。父 Client 租约等所有子车位完成撤权和结算后才清理工作区。

父租约的退租记录保留原截止时间。计算子车位的回执时，将该时间限制在车位自身的付费周期内。若父租约在车位付费开始的同一秒结束，子车位可能只有零长度的已服务区间。

applied ACK 必须带 `terminationReceipt={terminationId,entitlementId,shareId,email,operationId,cutoffAtMs,periodStartMs,periodEndMs,revokedAtMs,archiveSinceMs,quotaUsedBeforePeriod,windows}`。`windows=[{startsAtMs,endsAtMs,used}]` 是不重叠且排序的执行额度窗口；累计额度使用付费周期边界。`used`、`quotaUsedBeforePeriod` 均为规范十进制字符串：Token 模式为数量，美元模式为已结算 USD picos，**都不是钱包金额**。前者只汇总本周期截止前正式付费的请求，后者是更早付费请求的累计消耗，用于累计额度的期初剩余额度。

独立归档保留每次 admission 的 request、原 entitlement、邮箱、阶段、开始时间、修订及最终状态，不依赖有限展示日志或 Share 内 38 天保留窗口。必须排空所有原 entitlement 的请求，包括试用和截止附近竞态；USD 读取执行 ledger 的全部已结算尝试，缺价格／未结算／不确定不能当作零。只有具备最终失败且零消费凭据的未执行请求才能证明零值。

等待期间返回 rejected ACK，`errorCode=market_termination_pending,retryable=true`。这表示操作可能已在 Server 撤权，**不能**删除 Server 的原操作回放记录，或使 Router 改写同一 operation 的 expectedRevision。Router 保持原 pending edit 和 dispatched operation 重试；成功回执按原 installation、edit revision、operation、租约、计费区间验证并不可变落库。普通描述符缺 grant 或 Share 删除不能替代回执。Server 在活跃市场授权或该成功 ACK 未确认期间拒绝删除 Share，错误码 `tokenswitch_share_market_settlement_pending`。

Server 发出最终 applied ACK 前须将其写入绑定原 Router URL／installation 的持久化 outbox。重启后即使 Router 已不再返回该 pending edit，仍重放原 ACK；Router 幂等确认后，先持久化清理 Server 的 pending 标记，最后删除 outbox。不能仅靠内存中的 HTTP 成功结果解除或永久遗留删除门禁。

最终回执确认后，安全回收和财务结算是独立提交点：财务异常保留已确认撤权及原负债，不阻止车位复用，不允许责任裁决绕过资金对账。钱包资金、额度折算、补偿比例、争议及成熟期仍只由 Router 管理，完整规则见 [Share 退租](../share-market/share-market-immediate-termination.md)。

一个拼车位授权整个 Share,不出售单一 App。报价会冻结当时全部已启用 App 的供应商与模型条款(`service.apps[]`),租客不能再通过 `requiredApp` 收窄授权；该旧请求字段仅作为兼容输入保留并被忽略。Router-managed grant 对三个核心 App 显式下发 `allowedApps=[claude,codex,gemini]`,Server 再以目标 App 当前是否已绑定且启用作为实际可调用边界，因此 Share 后续启用的核心 App 无需重建租约即可使用。升级前的单 App 活跃 grant 通过幂等 upsert 原地扩权,不 revoke、不暂停服务或账单；迁移时已经在途的 v1 初次授权或恢复授权可完成一次旧范围确认，但不会标记为扩权完成，下一轮立即原地扩权。v2 租约不接受该兼容行为。

用户“已消耗 Token / 周期起点”重基线可由 Server Provider 或 Router owner 编辑入口显式提交 `userUsageEdits`；Router Share Market grant 仍只读。重基线变化会带来新的 descriptor generation，普通请求 usage 计数不会触发同步风暴。

浏览器侧 HTTP 契约(用户 Session):

| 方法 | 路径 | 用途 |
|---|---|---|
| `GET` | `/v1/share-market/listings` | 公开 catalog(含商品准入与可用性计算后的 `canRent`) |
| `POST` | `/v1/share-market/listings` | 添加 Share 挂牌(1–20 座位) |
| `DELETE` | `/v1/share-market/listings/:id` | 停止挂售；空闲车位报价 revision 递增，未提交 quote 立即失效 |
| `POST` | `/v1/share-market/listings/:id/reopen` | 原子恢复原 listing，可修改并重新发布旧车位，同时添加新车位 |
| `GET` | `/v1/share-market/owned-shares` | 「添加 Share」候选与挂售状态(`canCreateListing`、`activeListingId`、`reopenListingId`、`hasActiveRentals`、`expiresAt`、`appCapabilities`) |
| `POST` | `/v1/share-market/listings/:id/seats` | 为 active listing 添加拼车位；兼容旧调用方在 closed listing 上添加并恢复 |
| `PATCH`/`DELETE` | `/v1/share-market/seats/:id` | 编辑/删除空闲座位 |
| `POST` | `/v1/share-market/seats/:id/quote` | 冻结车位及 Share 全部已启用 App 的服务条款 |
| `POST` | `/v1/share-market/seats/:id/rent` | 租用 |
| `POST` | `/v1/share-market/subscriptions/:id/release` | 租客归还 |
| `POST` | `/v1/share-market/subscriptions/:id/force-revoke` | Owner 强制回收,可同时拒绝该买家后续 Share 租用 |
| `GET` | `/v1/share-market/subscriptions/:id/value-usage` | 当前付费账期的 API 等值估算；仅该租约买家或卖家，所有响应 `private, no-store` |
| `GET` | `/v1/share-market/me/rental-history?page=N` | 卖家「我的挂售」底部的租用历史：调用者自己车位上已结束(`ended`)的租约，每页 5 条；只返回白名单字段(Share、车位、租客邮箱、起止时间、计价)与 `incomeUnits`(Provider 净收入 + 提前终止补偿，证据缺失为 null)，`private, no-store` |

`alreadyListed` 作为兼容字段,在当前 owner 有 active listing 或 Share 仍有非终态订阅时为 true；新 UI 以 `canCreateListing`、`activeListingId` 与 `reopenListingId` 决定动作。只要存在未删除的 closed listing,`POST /listings` 返回 `share_market_reopen_required` 及原 `listingId`,不得创建重复 listing。

恢复请求至少包含一个 `existingSeats[]` 或 `newSeats[]`。旧车位项提交 `seatId`、当前 `offerRevision` 和完整 `seat` 条款；只有 `disabled`、未退休、无当前订阅且属于该 listing 的车位可重新发布。Router 使用 Immediate 事务校验 owner、Share 状态/归属、公开免费策略、待应用编辑、Client contract 版本、Token 周期、Share 并发上限、付费资料、20 车位上限及其他 active listing,再统一更新旧车位、插入新车位并激活原 listing。任何失败都会完整回滚。进行中的租约既不阻止恢复,也不会被恢复操作修改。

停止挂售是幂等且可逆的。首次停止将 `available` 车位改为 `disabled` 并递增 `offerRevision`,同时把该 listing 下所有 active rent quote 改为 `expired`；重复停止不会再次递增 revision 或重复写审计事件。恢复旧车位时再次递增 revision,因此停止前生成的 quote 即使仍在客户端内存中也不能在恢复后提交。

**美元等值车位**：车位条款可用 `valueQuota={limitUsdMicros,tariffPolicyId:"api-equivalent-v1"}` 代替 `tokenLimit`（二者互斥，共用 `tokenPeriod`，同样不接受 `accountReset`），表示按请求时模型 API 标价折算的用量上限，不是租金或钱包余额。发布、加车位、编辑、恢复与报价含美元车位时，Router 先经 `/_ctl/preview_value_quota` 确认该 Share 的金额能力（存储、价目、文本运行时）全部就绪，且 Server 在 `checks[]` 中声明 `{"code":"market_seat_quota","ready":true}`；否则返回 409 `share_market_value_quota_unavailable`（`details.reason` 为未通过的检查或 `server_upgrade_required` 等）。额度与条款一起冻结到报价和 Subscription（`value_limit_usd_micros`），报价时的已发布价目修订只记录审计（`valuePricingRevision`），执行始终使用 Server 当前已确认价目。旧式计时试用先执行冻结的试用 Token cap，结束后切换为车位额度；新的一次性试用按下文跟随车位单位，普通周期额度同时生效。金额模式下买家并发为 `min(parallelLimit,4)`，单个已准入请求可能小幅超出（软上限）。

**试用跟随单位**：`GET /v1/market-trials/policy` 与 Owner 的 `GET/PUT /v1/admin/market/trial-policy` 增加 `shareValueUsdMicros`（规范非负十进制 micros，默认 `"1000000"` 即 US$1；上限 `"1000000000000000"`）。旧管理客户端 PUT 省略此字段时保留当前值，不覆盖回默认。美元车位的 `trialValueLimitUsdMicros` 覆盖该默认，省略／null 继承，`"0"` 仅按时长；不得同时携带 `trialTokenLimit`，Token／无限量车位不得携带美元试用覆盖。0 小时关闭试用；所有规则变化仅作用于新报价，旧快照与合同不重写。

- `trial` 冻结条款保留 v1，增加可选 `valueAllowanceUsdMicros`、`valueBudgetUsdMicros`、`valueInherited`、`unitLocked`。美元条款成对出现，Token 额度为 0；旧 Token 快照继续按原语义解析。首次有试用时长的合同锁定「买家 + Provider + Share」的预算单位；改租另一单位只给剩余时长，报价标记 `unitLocked=true`，不得领第二份预算。旧请求迟到结算耗尽原单位预算时，Router 对账同样结束已切换单位的时间试用。
- 有正金额预算的美元试用额外要求 Server preview 声明 `{"code":"market_trial_value","ready":true}`；缺失返回同一 409、`details.reason=server_trial_upgrade_required`，不静默降为时间试用。`market-value-quota-readiness` 的 `valueTrialReady` 与基础 `ready` 分开。纯时间、免费和旧冻结 Token 试用不要求该新增声明。
- managed grant／`marketEntitlements` 增加可选 `trialValueAllowanceUsdMicros`、`trialValueLimitUsdMicros`，正金额成对且 `limit <= allowance`，与 Token 试用字段互斥；entitlement 另带单调 `trialValueUsedPicos`（默认 0，零时省略），和 Token 共用 `usageRevision`。转 paid 操作不再下发预算，但 Server 保留原冻结字段，迟到 trial 请求仍计入原预算；不能改单位、用户、scope，不能从 paid 回 trial。
- Server 在同一 SQLite IMMEDIATE 事务中检查周期额度、当前试用合同和原 scope 的累计预算，扣除各自已结算与在途预占，按最小剩余量预占；重试不重复预占。Market 周期账本 scope 带 `entitlementId`，新合同不混入旧合同（包括同毫秒及迟到结算）；普通授权 scope 保持不变。试用累计索引跨合同保留，不依赖可裁剪请求日志。结算水位持久镜像，启动／清扫器补偿恢复，较低修订不能重新开放预算。
- 时长或预算耗尽沿用 trial → activating → paid：先冻结首期资金、确认付费授权生效后才扣款；资金不足安全撤权。Subscription 的 `trial` 返回可选 `valueAllowanceUsdMicros`、`valueUsedUsdMicros`、`valueRemainingUsdMicros`；已用向上、剩余向下取整至 micros，不把金额用量误显示为钱包扣费。

**折扣与价值估算**：标称折扣 = 30 天租金 / 30 天满额 API 价值；day ×30、week／sevenDays ×30/7、calendarMonth／thirtyDays ×1，lifetime、免费或 Token 车位不显示标称折扣。旧日租按日价 ×30。BigInt 计算，正租金不显示 100% 免费；比例不低于 100% 时只中性说明，不显示折扣徽标。它不是实际使用折扣或收益承诺。

`value-usage` 仅估算当前钱包日历月账期，从 `max(periodStart,paidStartedAt)` 到 `min(now,periodEnd,endedAt?,releasedAt?)`（结束／释放时间存在时截断，避免计入后续租用），以 Router 保留日志和同源模型目录计价（按窗口末端有效价，不是每个请求的 Server 冻结执行价）。返回 `subscriptionId`、`periodStart/End`、`rentMicros`、`valueUsedMicros`、`ratioBps`、`pricedCoveragePercent`、`pricingRevision`、`pricedAt`、`partial` 及可选 `reason`（`trial`／`no_paid_period`／`no_usage`／`unpriced_usage`）。有用量但均未定价时不伪造 0；超保留期／部分未定价标记 partial。当前 grant 被停用或移除不抹掉冻结区间里的保留记录。买卖双方界面始终标注“估算”，不参与 Server 权威额度、扣款、退款或 Provider 结算。

免费和付费拼车位都可通过 `serviceDurationDays` 设置 `1..=365` 天固定服务期限；省略或传 `null` 表示无固定期限。`tokenLimit` 与 `valueQuota` 均省略时 Router 忽略提交的 `tokenPeriod` 并归一为 `lifetime`；只有设置 Token 限额或美元等值额度时才校验该 Server 支持的周期。报价参数在租用时冻结到 Subscription；固定期限从 Server 首次应用该 managed grant 时开始计算：Router 只下发相对的 `durationSeconds`，Server 以 `appliedAtMs + durationSeconds` 写入绝对 `expiresAt`，Router 在 edit-ack 中校验一致后冻结到 Subscription。授权下发前的等待不消耗期限，账单暂停不顺延。Router 在到期前 24 小时写入一次 `service_term_expiring`，到期后终止付费合约并根据控制操作是否可能已送达选择直接释放或安全 revoke；付费尾段会精确结算到 `expiresAt`，账务与 Share worker 的先后顺序既不会漏计也不会越界计费。`grant_pending`、活跃、账单暂停、恢复中及控制失败状态均不得在到期后重新获得访问，回收失败时也不会把座位提前恢复为可租。

### 在线 Client Market 购买与控制协议

卖家向 `POST /v1/client-market/online/installations/:id/preflight` 提交 `{paid}`。响应的 `blocker` 表示当前出租方式下第一个需要处理的原因，可上架时为 `null`。`probeStatus` 的 `skipped`、`unreachable`、`completed` 分别表示未开始远端检查、未收到有效响应和收到检查结果。预检使用独立限时 challenge，`countryCode` 来自本次出口回调。检查结束后释放 challenge。

无论所选价格，`paidReady` 和 `paidBlocker` 均说明当前账号的收费资格。预检不会认领供应商身份。已验证邮箱的设备所有者首次收费时可调用 `POST /v1/client-market/online/installations/:id/verify-provider` 认领自己的供应商身份，成功返回 `{"paidReady":true}`，重复调用不会创建第二个身份。验证和正式上架分别提交。上架时 Router 重新核验设备和收费条件，已知阻塞通过 `CLIENT_LISTING_BLOCKED` 的 `details.reason` 返回。

公开库存使用 `GET /v1/client-market/online/listings`。有登录态的卖家在 `POST /v1/client-market/online/installations/:id/listing` 提交 `cyclePriceMinor`（USD 分）、可选 `freeDays`、`trialHours`（免费试用小时数，0–720）和 `acknowledged`。同一路径的 GET 仅限卖家读取 `state`、`hostSyncState`（`confirmed` / `pending` / `waiting_reconnect` / `after_rental`）、下架时间和真实命令发送次数；运行记录回收后仍可读取。DELETE 幂等完成市场下架并返回 `unlisted`，不依赖 Client 在线。已有租约继续履约和结算，本机解除挂售锁作为独立意图协调，不能覆盖租约控制命令。POST 返回 `locking` 表示上架意图已记录，最终状态通过库存读取。出口探测以一次性 challenge 向 Router 回调，过期、复用和与上架项不匹配的回调均无效。

列表的 `state` 表示挂售生命周期，`availability` 表示设备能否交付。公开挂牌的设备返回 `available`、`occupied`、`offline`、`upgrading`、`switching`、`upgrade_required` 或 `unavailable`。卖家还能看到上架过渡 `locking`；旧 `unlocking` 迁移为 `unlisted` 并保留本机同步意图。已下架且无在租订单的设备从当前挂售列表移除；在租下架仍保留租约详情。未释放租约或待完成的退租结算记为占用。空闲设备只有在十分钟内确认隧道断开时才记为离线，升级与切换取自同一时限内的签名回执。可租还要求租赁能力、签名独占能力及有效的健康探测。自租能力 `ownerRental` 单列，只对本人下单生效。

买家带上架项 `revision` 和 `autoRenew` 请求 `POST /v1/client-market/online/installations/:id/quote`，在 120 秒内用 `POST /v1/client-market/online/quotes/:id/commit` 确认告知。报价不占库存，提交时重新检查准入、库存、版本与钱包。付费报价冻结首期供应商佣金。报价后试用额度重置或剩余时长改变，首次提交返回 409，买家需重新报价。已成交的报价仅供原买家重放，返回原 `leaseId` 与当前状态。租约管理链接使用 `/client-market/?view=catalog&scope=mine&recordId=<id>`。旧租约 ID 在当前买家的进行中和历史记录内解析。历史分页响应中的 `currentIndex` 提供当前租约摘要，按租约 ID 与在线工作区合并。Share 租约使用 `/share-market/?view=catalog&scope=mine&subscriptionId=<id>`，详情按买家身份校验。

支持自租的 Client 在签名控制通道的 check、status、command 响应中返回布尔值 `ownerRental: true`。自租还要求支持独占管理。新上架、新报价与首次成交都要求签名状态声明 `exclusiveManagement: true`。Router 按每次响应更新此能力。登录买家与上架卖家的用户 ID 相同时，报价冻结 `selfRental: true`、公开月租 `listingPriceMinor`、成交月租 `cyclePriceMinor: 0`、`freeDays: null`、零试用和关闭自动续费。自租独占工作区，使用滚动免费授权，无钱包合约、分佣或免费额度消耗。租约域名按原买家授权。租期内所有身份的物理控制台与 Web Terminal 一律关闭。退租后仍需完成清理才能重新出租。

新租约的初始状态为 `starting`。工作区就绪后进入 `active`。租户通过 `GET /v1/client-market/online/leases` 读取域名、授权到期时间与访问记录。默认最多返回 200 条，当前租约优先。工作区启动页使用 `?current=true` 读取该买家的全部未释放租约。附带 `focus=<leaseId>` 时也返回该买家指定的已释放记录。窗口票据的目标是本次 `leaseId`，每次验证买家身份、域名版本、租约状态及有效期。租户的 Share 位于 `{slug}--{leaseAlias}`，由当前工作区账号持有。

卖家可对上架或尚未送达的本机同步意图调用 `POST /v1/client-market/online/installations/:id/retry`，重新调度同一序号。

卖家登录后可通过 `GET /v1/client-market/online/seller-inventory` 查看当前上架项和自己售出的租约。`items` 包含 ID、名称、状态、本期月价、仅卖家可见的租户邮箱、已付租期结束时间和可选的 `terminationId`。`listingId` 指向该卖家仍可管理的物理上架项。买家租约投影还包含 `createdAt,activatedAt,cyclePriceMinor,country,autoRenew,paidThrough,holdStatus` 及访问事件的 `count`。开通成功的站内通知以租约为单位幂等投递。响应顶层的 `rentalRecord` 是卖家自己的公开出租记录，结构见下文商店字段；读取失败时为 `null`。

**Client 月租价格与到期收回**

金额为美元分，租约中的日期为 Unix 秒。卖家库存、租客列表及个人租约详情以合约 `cyclePriceMinor` 显示本期价格，无合约时读取原报价。付费月租可返回 `nextPriceMinor`、`followingMonthAt`（再下一期起点）和 `priceChange`。后者为空或包含 `priceMinor,version,agreedAt,effectiveAt,effectiveSequence`。版本是不透明字符串。涨价需要同意，`agreedAt` 为空且已到下一次扣款要用新价时，`nextPriceMinor` 和 `nextChargeAt` 为空。`endingAt` 给出租约将结束的时间。

| 请求 | 权限与效果 |
| --- | --- |
| `PATCH /v1/client-market/online/installations/:id/listing` | 卖家提交 `cyclePriceMinor,freeDays,trialHours,title`。附带 `priceChange:{leaseId,expectedVersion,effectiveAt}` 时，同一事务内把新月租用于指定租约。首次改价传空版本。服务端重算生效时间，涨价不足七天顺延一个月。免费、自租、未付首月、退租中或收回中不可改。 |
| `POST /v1/client-market/online/leases/:id/price-change/withdraw` | 仅卖家可提交 `{priceMinor,version}` 撤回。修改已同意的报价只能调低。每次修改金额都须重新确认涨价。 |
| `PUT /v1/market-wallet/contracts/:id/renewal` | 仅买家可提交 `{expectedPolicy,autoRenew,priceChange:{priceMinor,version}}`。同意时传 `autoRenew:true`，原设置为 `automatic` 时也可同意。原设置为 `manual` 且有待生效价时，重新开启必须携带该报价。传 `false` 关闭续费并撤销同意。版本、金额或日期已变化时返回 409，刷新后再确认。 |
| `POST /v1/client-market/online/leases/:id/reclaim` | 卖家提交 `{mode,reason,note,denyFutureAccess,unlistAfter}`。新增 `period_end`，只接受还剩超过 72 小时的付费月租。存为 `notice`，`reclaimEffectiveAt` 为本期结束时间，同时关闭续费并撤回改价。`notice` 和 `immediate` 保留原规则。 |
| `POST /v1/client-market/online/leases/:id/reclaim/cancel` | 卖家在收回前取消，恢复原自动续费和试用后选择，已撤回的改价不恢复。 |

涨价通知 `client_price_increase` 必达，降价和撤回使用 `client_price_changed`。同意或反悔给卖家站内通知 `client_price_decision`。未同意时到期提醒 `client_lease_expiring` 携带 `term=price`。到期未同意的结束原因是 `client_price_unconfirmed`。涨价后租客主动退租时，预览的 `priceWaiver` 表示免补偿，结束原因是 `client_price_increase`。

退租先调用 `POST /v1/client-market/clients/:leaseId/termination-preview`，再向 `POST /v1/client-market/online/leases/:leaseId/end` 提交 `{previewId,reason,claim}`。回执中的 `terminationId` 定位唯一的赔付、争议和审计记录。确认后公网访问立即失效；处于 `ending`、`cleaning` 的 installation 继续被原租约占用。历史事件和回执保留，Client 证明已恢复 owner 工作区后才能再租。

Router 的 Clients 卡片和抽屉向所有查看者展示完整 owner 邮箱和当前未释放租约的 `tenantEmail`。只有有效租约的买家可取得工作区入口。Dashboard 的 `rental.migrationRequired` 和买家个人租约详情的 `rental.migrationRequired` 表示该笔进行中的租约仍在使用管理版本 1。迁移成功且 Client 支持升级时，买家可以用 `POST /v1/client-market/online/leases/:leaseId/upgrade` 提交 UUID 格式的 `operationId`，使用 `GET .../upgrade/status?taskId=...` 查询自己的任务。新租约从版本 2 开始。重新提交同一操作返回原任务。租约升级采用既有发布校验，并在替换前验证候选程序支持独占管理。

原买家可在撤权前向主域 `POST /v1/client-market/online/leases/:leaseId/backup`。Router 经租户窗口授权向当前 Client 请求导出，在返回前复核租约，仅以 `application/zip` 附件返回工作区备份。下载使用 `private, no-store`。备份成功与提交退租是两个独立操作。

**租户工作区搬家**。先发布 Router，再发布 Client。新版 Client 在 `/_ctl/market/status` 增加 `workspaceMoveV1: true`、`moveAccounts`、`moveProviders`、`moveShares`。未声明能力时禁止搬家。Router 核对当前运行的租约、买家和窗口状态。目标为空才允许写入。

- 买家通过主域 `GET /v1/client-market/online/moves` 查看自己的工作区能力和进度。加 `?progress=true` 只取进度。向 `POST /v1/client-market/online/leases/:id/move` 提交 `{"oldLeaseId":"…"}`，路径中的编号是目标租约。开始后返回搬家编号 `id`。确认启用前可以调用 `POST /v1/client-market/online/moves/:id/cancel`。
- 新版工作区备份在原文件之前放入一个 Stored 格式的 `workspace.json`。浏览器校验文件名、长度和 CRC，向 `POST /v1/client-market/online/leases/:id/import` 只发送这一项的原始 JSON。版本为 1，内含 `leaseId`、`accounts`、`activeCodex`、`providers`、`shares`。Router 核对原租约已释放、两份租约同属买家，Client 再校验格式和引用。旧版备份无法导入。

以下三个 POST 仅由 Router 通过当前租户窗口发起。每次重试都要重验租约和买家，查询参数为 `moveId` 和窗口所属的 `leaseId`。相同编号重放不会重复创建资源。Router 只在内存中转交最多 8 MiB 的工作区数据，数据库仅保留任务元数据、状态、时间、回执映射和固定错误码。日志、报错和通知不得带入请求或回包内容。

| 窗口路径 | 处理及回执 |
| --- | --- |
| `/web-api/market/move/hold` | 旧 Client 单独持久化停用标记，拒绝新调用及使用账号的后台任务，等待在途任务最多 60 秒。没有在途回答的 WebSocket 连接会立即关闭。成功后返回与备份相同的 JSON。 |
| `/web-api/market/move/import` | 新 Client 原子写入空工作区并保持停用。回执含新旧 Share 编号、地址前缀、重新授权标志和需登录的账号序号。空请求体可查询同号回执。Router 持久化回执后以空请求体和 `activate=true` 确认启用。 |
| `/web-api/market/move/release` | 旧 Client 恢复接单，新 Client 仅清除同号、尚未启用且内容未变的写入。记录取消编号以拒绝迟到的请求。 |

旧机停用失败、数据超限或新机明确拒绝时，Router 负责恢复旧机。新机无回应时先查询同号回执，不自动恢复旧机。确认未收到数据时重新请求旧机，备份导入则由买家重新上传。买家取消时 Router 先请求旧机恢复，再持续请求新机清理。启用后旧机保持停用。只有新租约在搬完前结束，并且新工作区已删除，或撤权且授权到期超过 1 小时，Router 才恢复旧机，因为那时登录凭据只剩旧机一份。Router 重启后继续未完成的步骤，等新 Share 绑定后在同一事务内更新买家的路由、限定 Key 和完成状态。启用满 10 分钟仍未绑定的 Share 在结果中标记 `pending`，它的旧路由和 Key 不变，其余照常完成。旧租约没有绑定过的 Share 也只搬不改指向。租约撤权后由原租约清理流程接管其工作区。

Client 在 installation 心跳中声明 `marketLeaseV1: true`。Router 通过绑定 installation 的 HMAC 通道发送以下 POST 请求。

| 路径 | 输入和结果 |
|---|---|
| `/_ctl/market/check` | `{challenge}`。检查工作区和 Share 状态，经业务出站代理回报出口，返回硬件、版本和可选的 `aiReach`。 |
| `/_ctl/market/command` | `{sequence,action}`。操作为 `list`、`unlist`、`begin`、`extend`、`fence`、`clean`、`cancel` 或 `return`。begin 的 grant 包含 `leaseId,buyerId,tenantEmail,alias,expiresAt`。`alias` 是 `rent-<20 hex>` 别名，或在实体子域租约中就是该 Client 自己的隧道子域；Client 只接受这两种形式。完全相同的命令可重放，每个 installation 拒绝落后或同序号冲突的命令。 |
| `/_ctl/market/status` | 返回 `sequence,listedOwner,grant,runningLease,switching,fenced,cleanupSafe,events` 和版本。每批最多 1024 个事件。Router 事务落库后用 `{leaseId,received:[eventId,...]}` 确认该批；重复投递和重复确认均幂等。可传 `hardware:true` 刷新资源。返回 `exclusiveManagement,upgradeBusy,awaitingReturn`，以及 `physicalHostLease: true`（Client 能把自己的子域交给租户；缺省为 false，Router 退回 `rent-` 别名租约）。清理后仍保持本机锁，Client 确认 `return` 后 Router 完成释放，再发送匹配的 `releasedLeaseId` 解除本机锁。丢失的确认可在下次探测重试。 |
| `/_ctl/market/upgrade`、`/_ctl/market/upgrade-status` | 空闲安装校验 owner 和升级委托。租期内校验签名、租约 ID、买家 ID、租户邮箱和有效期。升级任务带租约前缀并强制完成重启，状态及日志按租约隔离。 |

新维护回执使用 `tenant_upgrade`、`tenant_auto_upgrade`、`tenant_restart`、`tenant_rollback`。历史卖家协助和终端回执沿用原有分类及去重键。迁移 0129 将既有租约标记为管理版本 1。Router 封锁其物理公网窗口，保留原买家的有效工作区。旧程序按原规则处理宿主本机访问。首次原位迁移须先更新宿主 Client。Router 核对签名回执的序号、独占能力、租约、别名、租户邮箱、回执中的买家 ID（若有）、运行工作区及授权截止时间。只有租约仍有效且工作区未封锁、未切换时才原位写入版本 2。原租约 ID、账务及清理流程继续使用。已成交的旧报价仍可重取原回执，未成交的旧报价须重新获取。

租户工作区启动后，Client 发往 Router 的签名请求使用 `lease_<leaseId>_<32位随机十六进制串>` 作为 nonce。下划线符合 installation 请求已有的 8–128 个 ASCII 字母、数字、连字符和下划线约束。Router 用租约 ID 核对请求所属工作区，原工作区的延迟请求不能修改下一份租约的 Share。

选购卡片以 `registeredAt` 复用 Clients 页的运行时长口径，从 installation 首次接入 Router 起计算。

选购卡片的 `onlineRate24h` 来自最近 24 小时 installation 隧道健康检查。它是有健康记录的分钟数占所有已观测分钟数的百分比。无样本返回 null，同时提供 `observedMinutes24h` 和按 1440 分钟计算的 `observationCoverage24h`。硬件快照每小时刷新。

当前前端请求 `GET /v1/client-market/online/listings?includeAvailableHours24=false`，响应省略旧字段并跳过对应聚合。省略参数或传 `true` 时，仍返回整数 `availableHours24`。它统计最近 24 个已结束的 UTC 小时中，至少有 10 个不同五分钟时段探测成功的小时数，没有成功小时返回 0。

Router 每五分钟主动探测，在 UTC 自然小时的 12 个时段里取得至少 10 个成功才将整小时计为可用。首尾按相交时段的 5/6 向上取整，缺失样本计失败。服务在某个时段中途开始或结束、而该时段的探测落在窗口之外时，这个时段既不计成功也不计入分母；窗口短于一个时段时沿用最近一次探测结果。弱网或离线时保留清理意图；Client 在本地授权到期时独立封锁访问。Server、账务和公网路由均使用 Unix 秒的授权截止时间。

开启自动续费的付费月租，授权截止时间为本期结束后再加 2 小时，用于完成续费扣款并下发 `extend`；续费失败或已关闭自动续费时，合约状态变化会立即结束租约。退租截止 24 小时后，若第三方车位已结清而 Client 仍未交回清理回执，Router 先按原规则完成退款或解冻，退租事件记为 `settled_without_cleanup`；上架项仍保持占用，直到 Client 交回清理回执。

`GET /v1/client-market/online/listings` 只向卖家本人返回物理子域名和完整出口 IP。其他访问者看到的 `label` 为 `client-<installation 前 8 个字母或数字>`。他们的 `egressIp` 对 IPv4 返回前三段加 `.xx`，对 IPv4 映射的 IPv6 地址按 IPv4 处理，对其他 IPv6 地址返回规范化的 `/64` 网段。缺失或无法解析时返回 `null`。

每条上架项带卖家的 `rentalRecord`，游客与登录用户相同，只含数字：

| 字段 | 含义 |
|---|---|
| `everRented` | 是否曾租给他人，不限 90 天 |
| `rentals`、`active` | 最近 90 天内有服务的租约数，其中正在出租的数量 |
| `reclaimed`、`violationClaimed` | 卖家中途收回的次数，其中卖家称租客违规的次数 |
| `longestDays`、`medianDays` | 已结束租约的最长和中位天数，不足 2 次、3 次时为 `null` |
| `medianReclaimHours` | 中途收回前已用小时数的中位数，不足 2 次时为 `null` |
| `frequentReclaims` | 是否经常收回，由 Router 判定 |

旧 Router 没有此字段，读取失败时也会省略，页面隐藏对应内容。[统计口径](../client-market/client-market-online-client-leasing-plan.md#卖家出租记录)

#### Client 出口访问模型服务

先发布 Router，再发布 Client。上架预检、发布和每小时出口复查仍只发送 `{"challenge":"…"}`。Client 先完成出口回调，再与硬件采集并行检测两家服务。检测沿用模型请求的出站代理，匿名 GET 两家的 `/v1/models`，不带凭据，不跟随重定向，每家限时 3 秒，最多读取 16 KiB。检测失败不影响出口与硬件检查。

Client 只回传分类，例如 `"aiReach":{"openai":"unknown","claude":"blocked"}`。判定同时要求 HTTP 状态和错误体字段。

| 服务 | `ok`，HTTP 401 | `blocked`，HTTP 403 |
|---|---|---|
| OpenAI | `error.type=invalid_request_error` | `error.code=unsupported_country_region_territory` |
| Claude | `error.type=authentication_error` | `error.type=forbidden` 且 `error.message=Request not allowed` |

其余回应、验证页、超时和连接失败均为 `unknown`。Router 只采纳本次成功量到出口 IP 的结果，旧 Client 缺项或非法值按该服务 `unknown` 处理。

目录 `/online/listings`、租约 `/online/leases`、预检 `/online/installations/:id/preflight` 和个人详情 `/me/rentals/:id` 的当前 `rental` 均在 `/v1/client-market` 下。它们返回相同的公开结构，时间为 Unix 秒，过期和缺失由 Router 统一处理。详见[选购与复查规则](../client-market/client-market-online-client-leasing-plan.md#48-模型服务可用性)。

```json
{"aiReach":{"openai":{"state":"unknown","checkedAt":null},"claude":{"state":"blocked","checkedAt":1798329600}}}
```

#### Client 租约的出口变化与免费退租

成交时，Router 在租约上保存已验证的出口 IP、国家和 Claude、OpenAI 各自的状态。续租和修改挂售条款都保留这份记录。迁移 0219 用当前挂售值回填尚未截止的租约，从升级后开始计算，不追溯历史。

仅对正在付费、尚未截止的有效租约逐小时复查。自租、试用和免费租约不参与。

- 国家和 IP 都与成交时不同，连续两次小时复查确认后可免费退租。首次换 IP 仍通知租客。缺少国家、同国换 IP、同一 IP 重新标注国家均不成立。
- 每项服务单独计算。成交时为 `ok`，随后从首次 `blocked` 到最新一次 `blocked` 满 48 小时才成立。检测失败、缺项、`unknown` 或相邻两次结果间隔超过 24 小时会中断计时。超过 24 小时未更新的结果失效。
- 租客租约、个人详情的 `rental` 和卖家挂售行返回可选的 `change`。例如 `{"country":{"from":"JP","to":"SG","pending":true},"services":["Claude"]}` 表示国家待复查，Claude 已满足免费退租条件。没有国家变化时 `country` 为 `null`，没有符合条件的服务时 `services` 为空数组。
- 条件成立时，双方各收到一次 `client_lease_changed` 站内通知和邮件。邮件不含完整 IP。租客链接打开退租预览，卖家链接定位挂售。换回原国家或服务恢复 `ok` 后，对应资格取消。只对已通知的变化发送 `client_lease_restored` 站内通知。

退租预览的 `outageWaiver` 表示停机豁免，`changeWaiver` 仅含已确认的变化。恢复后，原预览在同一账期和规则版本下仍有效 120 秒（从打开预览起算）。租客确认后按原流程退回全部剩余租金，补偿为零，不产生赔付争议。多项同时成立时，退租记录的 `reason` 依次优先取 `client_outage`、`client_country_changed`、`client_ai_blocked`。退租记录、双方历史详情和站长审计保留 `changeWaiver`，旧记录可缺省。

### 7.2 Share / Client Market 统一准入

准入按 share/free、share/paid、client_host/free、client_host/paid 隔离。免费默认 blacklist，付费默认 whitelist；关系支持邮箱预授权，首次使用绑定已验证用户。每个作用域可设置 inherit / allow / deny。准入不创建信用或债务，余额是否足够由钱包报价与提交事务判断。

| 方法 | 路径 | 用途 |
|---|---|---|
| GET | /v1/market-access/dashboard | 策略、关系与规则 |
| GET | /v1/market-access/inbox-summary | 待处理申请数量 |
| PUT | /v1/market-access/policies/:product_kind/:pricing_kind | 更新准入模式 |
| POST | /v1/market-access/counterparties | 添加邮箱关系 |
| PUT | /v1/market-access/counterparties/batch | 原子更新多名买家及其规则 |
| PUT | /v1/market-access/counterparties/:id | 更新关系或撤销 |
| POST | /v1/market-access/requests | 创建准入申请 |
| POST | /v1/market-access/requests/:id/approve | 批准商品准入 |
| POST | /v1/market-access/requests/:id/reject | 拒绝申请并记录原因 |
| POST | /v1/market-access/requests/:id/cancel | 买家取消申请 |

写入要求 expectedRevision，批量冲突整体回滚。审批不接受旧 creditLine 参数。Session 与 scoped API Token 继续按 read/write 隔离。
`GET/PUT /v1/account/provider-contacts` 只供卖家本人管理业务联系方式，不含收款账户、二维码或密钥。买家只能在自己的订阅或租约中读取卖家填写的内容，不附带卖家账户邮箱。

- 每日额度的买家订阅列表和详情返回 `seller: { contacts, installationId }`。Client 买家租约 `GET /v1/client-market/online/leases` 返回 `sellerContacts`，沿用租约中的 `installationId`。该编号指向提供服务的 Client 公开聊天室。未填写或数据损坏时联系方式为空数组，仍可留言。
- 从等待开通起可见，包含试用和到期不续。服务结束后保留 14 天，Client 按停止服务时间计算。每日额度有未处理完的申诉时延至申诉处理完毕。超期省略整个 `seller` 或 `sellerContacts` 字段。自租 Client 不返回 `sellerContacts`。
- 旧车位仅在买家自己的订阅中保留联系方式，结束后同样保留 14 天。卖家挂售、站长视图、选购目录、供应商页、排名、拼团、Token 市场、通知和公开聊天室均不返回这些联系方式。

### 7.2.1 Market Provider identity 与排名 API

这里的 Market Provider 是 Router 市场供应商主体，不是 Share descriptor 中的 upstream Provider 配置。公开身份使用稳定 opaque `mp_*` ID；Host/Share/资金 alias 只在 Router 内部归并。身份冲突不得按邮箱或显示名猜测，公开 wire 不得返回 canonical email、Router user ID、supplier user ID、余额、信用或合同金额。

| 方法 | 路径 | 契约 |
|---|---|---|
| `GET` | `/v1/market-providers` | 公开最新完整排名和库存快照。inventory 新增 dailyShareCount、dailyAvailableCount、tokenShareCount、hasTokenMarket。hasShareMarket 包含每日额度和旧车位。支持强 ETag 和公共缓存 |
| `GET` | `/v1/market-providers/:id` | 公开供应商详情。dailySupply 列出每日挂售和可买状态，Token 只给数量。实时库存覆盖快照，保留旧车位和 Client 地区分组 |
| `GET` | `/v1/account/market-provider` | 登录用户自己的 Provider 资料、当前排名条目与门槛 |
| `PUT` | `/v1/account/market-provider/display-name` | 修改公开名称（`{displayName}`，空字符串恢复默认） |

v3 按服务质量、有效选择、履约、供给广度分别计 45%、30%、15%、10%。正式排名至少需要 3 位独立买家和 7 个观测日。跨市场买家去重，试用和自购不计。每日额度须有实际交付，Token 须在两个不同的 UTC 日付费使用。每日额度履约只计付费基础期次，失败只计设备拒绝或超时。Share 观测和请求按挂售时段及安装归属去重。TTFT 和 TPS 仅作展示，官方标记与探索位不影响名次。

一个 generation 只有在完整 entries 与 `published` 状态同事务提交后才可见。`building` 或 `failed` generation 不得替换 last-good；超过 30 分钟只标记 `stale`，不能用不完整新数据覆盖。没有任何已发布代次时端点返回 503。推荐模式由 `TOKENSWITCH_ROUTER_MARKET_PROVIDER_RECOMMENDATION_MODE=off|shadow|on` 控制，默认 `shadow`；Share/Client 响应携带 `recommendationMode`，只有 `on` 改变推荐顺序，显式价格、空闲和可用率排序不受推荐模式影响。

所有供应商共用一份平台余额，不提供分户资金汇总。完整算法和运维边界见 [docs/market/provider-ranking.md](../market/provider-ranking.md)。

### 7.3 平台钱包与商品生命周期

Share 与 Client Host 付费报价冻结商品条款及资金需求。提交只接受当前钱包报价，余额竞争或报价过期要求刷新，不回退到商家直付。报价不冻结资金；提交在 Immediate 事务内创建唯一合同并冻结开通款。远端服务确认后才扣款，不确定失败保留 hold，清理确认后幂等结算与释放。

月租取消仅关闭续费并保留当期服务，试用、按秒和暂停服务走立即清理。续费通过 GET/PUT /v1/market-wallet/contracts/:id/renewal 管理，校验 buyer 与 expectedPolicy。试用 Share 也返回买家私有 walletContract，公开投影清除钱包合同与争议信息。Client 改挂售价默认只影响新报价。另选当前租户的新月租时，先按上表确认，扣款成功后才更新合约。

Host 历史从月租扣款与按秒 posting batch 计算 chargesMinor、refundedMinor 与 netChargesMinor，履约分账不重复计入消费。未履约款只回平台余额，不提供现金退款。卖家收入满 7 天自动入余额，冻结部分等解冻后到账，无提现或手动转入 API。

卖家收入接口仅供登录用户读取本人数据。金额为整数字符串，1 美元等于 8,640,000 单位。

- 同一结算状态下，`GET /v1/market-provider-finance/holds` 各项 `heldUnits` 之和等于 `GET /v1/market-provider-finance/me` 的 `summary.restrictedUnits`。明细保留 `reasonKind`、`reasonRef`、`providerUserId`、`lots`、`heldUnits`、`createdAt`。同一笔旧收入有多个有效冻结原因时，只计入最早的一条。站长的查询仍列出所有原因。
- `reasonKind=claim` 每条未结申诉一项，返回 `market`（`share` 或 `token`）、`claimId`、`label`、`day`、`problem` 和 `stage`。日期为从 1970-01-01 起的 UTC 日序号，对应每日额度的服务日或 Token 下单日。金额扣除已退部分和服务费。仅 `stage=seller` 返回 `deadlineMs`。卖家拒绝或直接交站长时为 `stage=owner`。
- 无未结申诉的冻结 Token 订单按 Share 合并为 `review`，`label` 显示 Share 子域名，`lots` 为订单数。多种限制只计一次。每日额度冻结找不到申诉时归入 `other`。响应不含买家邮箱、买家编号、申诉正文、内部备注、核对分类或操作人。
- `GET /v1/market-provider-finance/days` 的每个来源项也返回 `restrictedUnits`、`pendingUnits` 和 `unlockAt`（待到账部分最早到账时间，无则为 `null`）。`state=restricted` 仍表示存在冻结部分。用冻结额和 `netUnits` 判断是否整笔冻结。Token 收入按 UTC 结算日汇总。
- 直接交站长的新申诉向账号正常的卖家发送一次 `share_daily_claim` 或 `token_claim` 通知，`stage=manual`，链接到 `/account/provider-settings/?tab=income`。通知只说明冻结净额和处理人，不设回应期限，不计卖家待办，不补发历史通知。

GET /v1/market/config 返回 currency、usdCnyRateMicros、fxRateSource、fxRateSourceTimestamp、fxRateFetchedAt 和 fxRateFresh，设置 no-store。汇率每 15 分钟更新，记账始终为 USD。

旧商家支付模块、路由、环境变量和页面已经删除。历史数据库记录仅保留审计证据，不自动迁为钱包资金。详见 [清理契约](../history/market-wallet-retirement.md)。

### 7.4 Market 系统事件与 Client 公开聊天室

Share Market、Client Market 和统一账务不创建商品级聊天室。Router 只按 `installation.id` 建立唯一 Client 公开房间；Share Market 表格和 Client Market Provider/租客入口均解析到对应 `GET /v1/chat/clients/:installation_id/room`。同一 Client 的多个 Share 必须返回同一个 room ID。

关键业务事件与原业务写入处于同一 libSQL 事务,先进入 `client_chat_system_outbox`,再由后台幂等物化为系统消息。Share 服务启停、到期、供应商变更、离线/恢复；挂牌、拼车位、租用、授权、回收；Client 开通、清理开始/成功/失败、强制释放均属于该事件流；资金和私有争议信息使用独立通知，不进入公共聊天室。系统消息自动关注 Owner、Provider、租客和 actor,产生未读,但不触发真人聊天提醒邮件。

`share_provider_changed` 只在应用新增、移除或绑定的供应商编号改变时发送，每个 Share 每个配置版本最多一条，按应用排序的 `changes` 仅含 `app`、`change`（`added`、`removed` 或 `switched`）和可确认的公开类型名 `from`、`to`。缺少非空 `changes` 数组的旧消息保留在库中，列表、翻页、预览和房间时间跳过它们，最新序号和已读位置仍按全部消息计算。

事件 payload 的公开字段限于商品、卖家公开邮箱与脱敏服务状态。新事件和历史消息都不公开业务联系方式、买家身份、钱包余额、付款 reference、凭证、私有争议或原始诊断。商家支付方式及收款图片资产 API 已移除。历史消息保留审计记录，读取时继续执行公开投影及凭据过滤。API Key、OAuth/Session token、Cookie、Authorization、密码、secret、私钥和 SSH/lease 凭据不得进入事件 DB、API、日志或 UI。后端入 outbox 前拒绝敏感字段和带凭据 query/userinfo/fragment 的 URL，错误文本命中凭据片段时整体替换为固定占位；Web UI 继续独立执行字段、文本和 URL 二次过滤。

### 7.5 Client 自升级状态与 rollout circuit

Server 使用 installation Ed25519 身份向 `POST /v1/installations/upgrade-task-report` 上报升级状态，签名 action 固定为 `installation_upgrade_task_report_v1`。canonical payload 顺序为 `taskId`、`status`、`restartPending`、`logs`、`targetCommitId`、可选 `failure`、`restartAfter`、`updatedAt`；为了兼容旧 Server，`failure` 不存在时不得序列化该字段，原有签名串保持不变。

`failure` 包含 `failureCode`、`stage`、可选 `exitCode` 与 `diagnostic`。Client 仅在 `status=failed` 时发送。原因码只接受小写 ASCII、数字与下划线，code/stage 最长 128 字节，diagnostic 必须非空且最多 4096 字节。失败诊断不合法时 Router 返回 400。旧 Client 可能在恢复成功后仍附带旧诊断，Router 按原文验签并保留报文大小限制，签名上报和 Client Web 对账都丢弃非失败状态的诊断。按时间顺序接受同一 `taskId` 从 `failed` 到 `success`，同时清空已存诊断。迟到的 `running` 不能覆盖终态或清除失败诊断。

上报失败时 Client 从 2 秒开始指数退避，最长 5 分钟。收到 400、409 或 422 时直接等待 5 分钟。新任务或报告内容变化会重置退避并在下次轮询立即上报，单独修改 `updatedAt` 不触发重报。

Router 在向 Client 发起目标 commit 可确定的升级前检查历史失败。同一目标（完整 SHA 与至少 7 位的大小写不敏感前缀视为同一 commit）在至少两个不同 installation 上出现同一种确定性原因时返回 `409 Conflict`（code=`CLIENT_UPGRADE_ROLLOUT_CIRCUIT_OPEN`）并打开 rollout circuit。当前确定性集合只有：

- `startup_contract_preflight_failed`：staged binary 的只读启动契约预检失败。
- `replacement_exited`：替代进程或服务在健康检查完成前已明确退出。

`upgrade_failed`、`resource_preflight_failed`、`health_check_timeout` 等不进入熔断计数。熔断按目标 commit 隔离，不影响其他 release；Router Web 收到该 409 后禁用当前 installation 的连续重试。

Router Web 只把进行中的任务写入 `sessionStorage`（`tokenswitch_router_client_upgrade_v3:`）。刷新时只发现运行中的任务。当前标签页对有任务 ID 的失败每分钟复查一次，成功时沿用正常完成流程，失败时不重复弹窗。在线 Client 换到不同提交后，页面仍可静默清除旧尝试。熔断引起的 `retryBlocked` 保留到离开该标签。

所有者和租户读取任务时，如果已报告的程序提交匹配失败任务的目标，或 Client 在失败后明确上报 `updateAvailable=false`，Router 返回 `success`、`restartPending=false` 并省略 `failure`。该展示规则保留原任务和熔断证据。缺失的更新状态和升级前报告的「无更新」不能覆盖新的失败。

---

### 7.6 Router 本机升级进度与中断

本机管理员接口独立于上一节的 Client 升级上报：`POST /v1/admin/upgrade` 返回 `{taskId,task}`，`GET /v1/admin/upgrade/status?taskId=...` 返回 `{task}`（不传 ID 发现最近任务，无任务为 `null`），`POST /v1/admin/upgrade/cancel` 接受 `{taskId}` 并返回任务。接口均要求管理员会话；状态读为 `no-store`。任务状态为 `running/cancelling/restarting/success/failed/cancelled/interrupted`，阶段独立，`canCancel` 由 Router 计算。

管理员通过 `GET /v1/admin/upgrade/settings` 读取本机共享的升级下载设置，通过 `PATCH` 更新速率分组 `rate: {value,unit}`、代理分组 `proxy: {mode,customUrl}` 或空闲等待分组 `idle: {minutes}`（1–1440 或 `null`，单独存放在 `upgrade-idle-settings.json`，共用 revision）。弹窗固定使用十进制 MB/s，提交时将限速换算为整数 B/s，例如 1 MB/s 对应 `{"value":1000000,"unit":"B/s"}`。留空使用 `null`。两组可一起提交，校验通过后原子写入 Router 数据目录。各浏览器打开弹窗时读取最新值。

带下载设置的 UI 使用 `POST /v1/admin/upgrade/start`，请求 JSON 接受可选正整数字段 `maxDownloadBytesPerSecond`、HTTPS 下载前缀 `githubProxyBaseUrl` 和空闲等待 `idleMinutes`。设置了 `idleMinutes` 时，下载和校验完成后进入可中断的 `waiting_idle` 阶段，优先等经 Router 代理的 AI 请求连续空闲 N 分钟再安装重启。等待满 `max(10, N)` 分钟仍未满足时，快照记入 `idleWait.relaxedAt`，此后只要没有进行中的 AI 请求就安装。等待没有总时限。`POST /v1/admin/upgrade/skip-idle-wait {taskId}` 跳过等待（非等待阶段返回 `409 UPGRADE_NOT_WAITING`）。任务使用提交时的选项，返回值、鉴权和维护锁与默认接口相同。旧 Router 不支持此路径时，前端提示版本不支持。主机和速率进入任务日志与审计。代理使用随二进制发布的 Sigstore 证明，在执行前校验发布者和暂存文件摘要。下载状态按 revision 推送，只有开始与完成产生常规下载日志。

`GET /v1/admin/upgrade/stream?taskId=...&afterSeq=...` 发送 `log/state/done`，日志 `id=<taskId>:<seq>`，支持同任务的 `Last-Event-ID`。state 含 revision、不重复日志正文；广播只是唤醒，快照负责历史及 lag 补发。重启交接的 state 发出后结束旧 SSE，由浏览器轮询新进程，避免流阻塞优雅退出；仅任务终态发送 done。浏览器按 taskId、revision、seq 合并，不能让旧任务或迟到读请求回退结果。

取消与进入安装共享互斥、持久化边界：先接受取消则绝不安装，先进入安装则返回 `409 UPGRADE_NOT_CANCELLABLE`；旧任务 ID 取消返回 `409 UPGRADE_TASK_CHANGED`，冲突服务操作返回 `409 SERVICE_OPERATION_IN_PROGRESS`。成功须由另一实例在实际执行目标 binary 且服务就绪后确认，安排重启只返回 `restarting`。候选 `build-info` 要求 `upgradeProtocolVersion=1`，未知协议在替换前拒绝。任务和有界日志保存在本地数据目录；关闭只记录浏览器账号与任务 ID，不删除后端结果。[完整契约及恢复边界](../operations/router-upgrade-progress-and-cancellation.md)

## 8. 探针:`/_share-router/*`

Router 经隧道拉取 share 侧运行时数据。Server 需实现:

| 路径 | 用途 |
|---|---|
| `GET /_share-router/health` | Share 路由检查（`src/share_route_probe.rs`）和 Client Web 路由检查（`src/client_web_probe.rs`） |
| `GET /_share-router/request-logs` | 请求日志拉取 |
| `GET /_share-router/share-runtime` | share 运行时状态(额度、用量、模型健康) |
| `GET /_share-router/model-catalog` | 已绑定 Share 的模型目录，签名覆盖完整查询串 |
| `POST /_share-router/model-health` | 单 Share、单 App 实时模型探测；Server 保留,当前 Router 不再调用 |
| `POST /_share-router/model-health/batch` | 模型健康批协议 v1,仅用于滚动升级回退 |
| `POST /_share-router/model-health/batch-v2` | 当前模型健康批协议 v2;同一 installation 最多 256 个目标 |

校验方式与第 7 节相同(同一 HMAC 契约)。Router 经 Share 子域名发起拉取,Server 从已验证 IngressContext 的 `shareId` 注入 `x-tokenswitch-share-id`。`request-logs` 与单目标 `model-health` 以该头为准,`request-logs` 携带的 `shareId` query 必须与之相同;`share-runtime` 在多 Share Server 上使用 `shareId` query;batch 端点从签名 body 的 `targets[] { shareId, appType }` 取目标,不依赖单 Share header。v2 body 还必须携带 `contractVersion=2`;Router 仅在 v2 返回 404/405 时回退 v1,其他协议错误不得静默降级。

### 8.1 连通性与模型健康是两套信号

Router 每 30 秒对 Share/Client 隧道调用一次 `GET /_share-router/health`。这只验证隧道和 Server HTTP 控制端点的**连通性**,结果进入 route/share health 时间线,不消耗模型请求,也不计入模型健康热力图。

Share 的公网检查限时 5 秒，成功时还要确认当前转发连接收到签名请求的成功响应。公网超时、连接失败、响应异常或无法确认响应来源时，Router 使用新签名和 nonce 直连同一 SSH 转发，限时 2 秒。两次检查均失败才判定隧道异常。直连成功时，首次公网异常记为 `unknown` 待复核，同一连接连续两轮公网异常且直连成功才记为 `unhealthy`。公网成功后立即恢复。换代时丢弃旧连接在途结果，Share 检查不会主动摘除隧道。

Router 读取凭据等待超过 1 秒、凭据不可用、回包迟到，或检查收到 204、400、409、413、422、429 时，本轮结果为 `unknown`。这类记录不计入在线率或观测覆盖率。控制台和 Share 详情的 `healthChecks` 只包含最近 10 分钟的已确认结果，服务可用性沿用其中最后一次结论。同期最新尝试另见 `routeHealth`，字段包括 Unix 秒 `checkedAt`、`status`、公开原因分类 `reason` 和窗口内连续失败数 `consecutiveFailures`。待复核的首次公网异常计为一次，其余未确认结果中断计数。若未确认期间仍有已确认的失败影响可用性，`previousFailureReason` 保留该次原因。卡片的账号颜色采用模型健康状态，侧栏的模型检查记录来自 `recentModelHealthChecks`，模型返回 HTTP 200 仅说明相应模型请求成功。

模型健康按 UTC 半小时槽运行,每个完整监测日固定 48 槽。Router 的模型健康后台任务也每 30 秒唤醒,用于在启动、短暂故障或多实例接管后及时领取当前槽；`share_model_health_slots` 的 `(share_id, slot_start)` 主键和 claim token 保证同一 Share 每个半小时最多保留一个有效投影。目标先同步资格 epoch,实际轮到 installation 分块执行时才 claim；claim 会原子校验 epoch 仍覆盖当前槽,槽结束后不再领取排队目标。pending claim 超过 10 分钟后才允许接管,覆盖单批次 7 分钟总预算及持久化余量；`outcome=unobserved` 的控制面失败可在当前半小时内立即重新领取,真实 Provider `success`/`failure` 不可覆盖。每个活跃 Share 只选择一个已启用且携带可执行 `modelProbe` 的 App,优先级固定为:

1. Codex → `appType=openai`
2. Claude → `appType=anthropic`
3. Gemini → `appType=gemini`

Server 与 Router 内置相同固定顺序,不能人工选择。选择仅限 Share 自身已启用、有非空有效绑定且携带当前 API 类型可执行探针的 App；没有探针的高优先级 App 会被跳过,但限流、额度不足和健康失败不切换 App。Router 的调度与资格 epoch 共用同一选择函数。三者均不可测试时关闭当前资格 epoch,不会用硬编码请求补位。Router 先按 installation 分组,最多并行处理 16 个 installation；控制路由优先使用 installation 的 Client 隧道,再回退最多两个当前在线的 Share subdomain。同一 installation 内的 256 条分块保持顺序,每个已 claim 批次的全部 v2 路由尝试和可选 v1 回退共享 7 分钟总预算,且最晚不得超过槽结束后 5 分钟。v1 没有 canonical observation 幂等保证,因此每批最多回退一次；模糊传输失败记为 monitoring gap,不经另一 Share 路由重复消费模型请求。Server 在 batch 内按 Provider runtime 分组,最多并行探测 3 组,完成后按 App/Provider key 确定性排序。单个目标已删除、禁用、绑定失效或不再是自动代表接口时 Server 省略该结果；单个 Provider 组执行异常也只省略该组,不得让其他 Provider/Share 连带失败。Router 只把对应缺失目标记为 monitoring gap。

`cycleId` 是确定性的 `utc-{slot_start}`。Server 按 Provider 运行时去重执行,一次实际探测可以投影到多个 Share；相同 cycle 的 HTTP 重试复用 health fingerprint 完全相同且内容稳定的 Provider 结果。Router 主调度,Server 自己的半小时 Provider scheduler 兜底,最近 45 分钟已有相同 health fingerprint 的 Router cycle 时跳过对应 Provider。本地先执行时,Router batch 在同一 Provider 锁内复用同 UTC 槽、同 fingerprint 的原始 scheduled 结果,保留测试时间、状态和重试次数；手动测试和确认结果不替换已固定的 cycle 结果。本地日志来源仍为本地,Router cycle 投影记录不会把原始来源伪造成 Router 实测。Server 有活跃 Share 的 Bundle 不再额外检查 Share 未使用的代表接口,无活跃 Share 时按同一优先级检查 Bundle 的一个代表 App。旧 `testApp` 仅供兼容,不控制自动调度。既有同接口重试与瞬态失败确认可能额外发起请求；该策略不承诺消除上游全局限流。历史其他 App 的健康记录不删除。

**请求验证代替探测**（迁移 173，`src/store/request_health.rs`）。经过 Share 并真正到达上游的任一成功请求都是该 Share 的健康证据：不限 App、模型、绑定账号和调用方，用户请求、Router 连接测试和 Server 手动测试都算；模型目录、健康端点、`count_tokens` 等本地应答不算。成功指 2xx 且流正常结束（Router 代理观测为 `completed`/`success`，或非流式响应完整发出；Server 同步日志须非 pending/interrupted、流状态为完成且 `serviceTerminal` 若存在为 `success`）。证据有两个来源：Router 代理在请求结束时直接记录（`router_proxy`），以及 Server 签名同步的 Share 请求日志（`server_log`，覆盖 Router 看不到逐轮结果的 Responses WebSocket 等）。

- 本槽内第一次成功即把该槽写成 `outcome=success`、`reason_code=request_verified` 的槽位，对应 observation 的 `evidence_kind=request`，并记录 `evidence_source/evidence_request_id/evidence_app_type/evidence_model`。observation 的 App、Provider、模型和 fingerprint 字段沿用该槽 epoch 的探测目标，以便现有 epoch 匹配；真实请求的 App 与模型只在 `evidence_*` 列中，展示时必须注明「请求验证」。
- 已判成功的槽不再被 claim，之后的上游失败也不重开该槽。请求在探测进行中关闭该槽时保留原 claim token：探测结果回来后不改槽位结论，但其 observation 记入 `superseded_observation_id` 作为历史，并使 epoch 视为已探测。本槽探测已失败、之后又出现成功时同样改判为成功，原失败 observation 记入该列并随保留期保存。Server 日志晚到时，上一槽在结束后 15 分钟内仍可被改判。请求 observation 按容量池与槽共享（与探测 observation 同口径），供应商排名不会因同一账号下的多个 Share 重复计数。
- 调度：epoch「已预热」（有任一探测 observation，含被改判的失败，或请求证据曾达到 3 次）时，Router 等到 `slot_start + TOKENSWITCH_ROUTER_SHARE_HEALTH_PROBE_DEFER_SECS`（默认 1200，上限 1380）仍无成功才 claim 探测；未预热的 epoch 立即探测。`TOKENSWITCH_ROUTER_SHARE_HEALTH_REQUEST_EVIDENCE=false` 关闭请求槽位并恢复槽开头探测，冷启动展示计数仍保留。
- 冷启动展示：epoch 未预热、已预热但没有当前槽位证据（未写槽、过期或等待中），或 Share 没有可执行探针时，`modelHealthStatus` 改由最近 65 分钟内的成功请求决定：1–2 次为 `degraded`/`request_warming`（黄），3 次及以上为 `healthy`/`request_verified`（绿），`source=request`，`recentResults` 为计数，`checkedAt` 为最近一次成功；`appType/model` 仍为代表探测目标（以便卡片按当前 fingerprint 匹配），只有无探针的 Share 显示请求的 App 与模型。计数按 epoch（无探针时按 Share `config_revision`）隔离，配置切换即清零。用户请求失败不会把卡片变红。
- 请求验证槽位计入 24 小时时间线（公开原因 `request_verified`）、SLA 日历和供应商排名，与成功探测同口径。

v2 每条结果必须携带 `observationId`、`outcome`、`failureDomain`、`reasonCode`、`evidenceScope=provider_runtime` 与 `evidenceVersion=2`。`observationId` 是 installation、cycle、App、Provider 和 health fingerprint 的稳定 SHA-256；Router 会重新计算,并严格匹配 App、Provider、`requestedModel`、`actualModel`、模型策略和 health fingerprint。`actualModel` 在固定上游策略下是固定上游模型,在透传策略下是 probe 的 wire model。一次 Provider observation 只写入 `share_model_probe_observations` 一次,各 Share 槽只保存其投影。相同 ID 的状态、时间、模型、延迟或故障分类发生漂移时整笔投影回滚。

故障域固定为:上游/网络/限流属于 `upstream`,账户额度阻断属于 `quota`,鉴权、模型名和 Provider 协议配置属于 `provider_config`,隧道与控制请求属于 `control_transport`,Router 编解码/校验/持久化属于 `router_monitor`,无法稳定分类才使用 `unknown`。前三类是已实际观察到的上游侧失败；后两类没有观察到 Provider,必须写成 `outcome=unobserved` 并计入 monitoring gap,不得伪装成上游失败。v1 回退结果标为 `share_legacy`/`evidenceVersion=1`,继续展示但不得用于供应商信誉、SLA、退款或结算。

每次监测配置的有效期由 probe epoch 精确表达,包含 App、Provider、容量池、测试模型、模型策略和 health fingerprint。启用、暂停、恢复或配置切换均开启/关闭 epoch；当前槽已经被领取时,切换从下一槽生效。完整资格日分母为 48；首次启用日、暂停日和恢复日仅计算实际落在 epoch 内且已经开始的槽。Share 运行前、暂停窗口和未来槽不进分母。

点击卡片后按需请求 `GET /v1/shares/:share_id/availability`。返回 `slotMinutes=30`、与列表同口径的 `summary` 和按时间升序排列的 48 个 `slots`。每个时段包括 Unix 秒 `startAt` 和 `state`。正常与慢响应成功分别为 `success`、`degraded`，模型失败与确认离线分别为 `failure`、`offline`，监测缺口为 `gap`，监测范围外为 `inactive`。仅最后两类不进入可用率分母。按记录提供代表模型 `model`、Unix 秒 `checkedAt`、公开原因分类 `reasonCode`、HTTP `statusCode` 和正值 `latencyMs`，不返回原始错误或供应商账号。界面按浏览器本地时间展示时段。

Dashboard Share、Share 直达页和 Share Market listing 共用只读字段 `availability24h`。它描述代表接口的历史抽样可用性，不能推断所有接口、模型或某次请求一定可用。只复用已有周期探测与请求验证槽位，手动测试不进入历史统计。窗口按 UTC 半小时对齐，当前槽取得最终模型成功或失败时纳入，否则取此前 48 个已结束槽。窗口内仅纳入落在资格 epoch 的时段，且仅采信同一 Share、同一 epoch 的结果。配置切换保留旧时段并标记 `mixedEpoch`，`probeApp/probeModel` 显示最近的探测配置。

- `expectedChecks` 为应测时段 E。模型探测成功 S 含慢响应成功，失败 F 包含鉴权、配置、额度等已确认失败。
- 缺少模型结果的已结束时段，至少有 24 个有效隧道观测分钟且其中至少 90% 明确为 `route_offline`，才记为确认离线 R。其他缺失记为监测缺口，不把控制面故障归为模型失败。
- `observedChecks` 为 S + F + R，`monitoringGapChecks` 为 E 减去已观测时段。服务可用率 `rate` 为 S / (S + F + R)，模型成功率 `modelSuccessRate` 为 S / (S + F)，已验证可用率 `verifiedRate` 为 S / E，服务覆盖率 `coverageRate` 为 (S + F + R) / E。各比率按 0 到 100 返回，分母为零时为 `null`。
- `consecutiveFailures` 按最近配置的相邻模型失败槽计数，可跨越 24 小时。缺口、配置变化或成功会中断计数。`latestCheckedAt` 使用 Unix 秒，`latestReasonCode` 只返回公开分类，省略原始错误。
- 至少 24 个已观测时段且覆盖率不低于 90% 时 `sufficientCoverage=true`。市场可用率排序优先当前健康且样本充分的 Share，再按已验证可用率与观测数降序排列。当前不可用排在末尾。该投影不参与路由、下架、签约或结算。
- Share 的 `onlineRate24h` 和 listing 的 `reliability.onlineRate24h` 仍表示隧道在线率。含当前分钟在内的最近 1440 分钟按每分钟最后一次有效观测统计，忽略 unknown。没有观测时以 `observedMinutes24h=0` 识别，界面显示「—」。Client 的在线率口径保持不变。

Dashboard Share 的 `outputTps10mByApp` 是 Share 总吞吐。按 App 汇总最近 10 分钟内完成的文本请求，用实测输出 Token 除以 600 秒，包含所有并发请求。进行中的请求完成后才计入，没有请求的 App 不出现。它显示在点击卡片「TTFT/TPS」后的弹窗里。卡片上的 TTFT 和 TPS 则是最近 10 次请求中单个请求的中位数。

Dashboard Share 与 Share Market listing 同时返回 Router 只读投影 `modelHealthStatus`，包含 `state`、可选的 `appType/model/healthFingerprint/checkedAt/staleAt/statusCode`、`reasonCode` 和最新优先的 `recentResults`。两处使用与自动调度相同的代表 App，不用 Share 主 App、信息最丰富的 App 或隧道在线状态代替模型检查。只读取匹配当前配置、当前资格 epoch、installation、容量池和模型的 v2 immutable observation：最近三次实际检查全失败为 `unavailable`（红），存在失败或 degraded 为 `degraded`（黄），已取得的最近检查全成功为 `healthy`（绿）。恢复时保留最近失败的黄色窗口，直到其退出最近三次；控制面 monitoring gap 与 pending 不算实际成功或失败。最新实际检查满 65 分钟、没有当前证据、配置已切换或不支持探针时为 `unknown`（灰），不得按缺失数据默认绿色。`checkedAt/staleAt` 为 Unix 秒；摘要不包含原始上游错误、账号或凭据。

该监测投影与 Server 的调度容错分开：首个瞬态 429 可以暂时保留调度资格，但检查仍为 failed，不可改写为 success。Router 的 runtime 摘要不能覆盖固定槽已有的 canonical 检查，也不能因省略对应模型而删除其状态；历史上被错误 runtime 摘要覆盖的检查展示按 immutable observation 还原读取，不改写原始证据。模型降级或待验证仅为 service readiness 提示，三次确认失败仍为 `provider_unavailable` 阻断提示；不引入新的调度或限流策略，不修改资金结算。

客户端、Share 直达页和 Share Market 另返回只用于卡片展示的 `liveModelHealthStatus`。它以 `modelHealthStatus` 为基线，可采用时间更新且匹配当前 installation、代表 App、Provider、模型策略、请求/执行模型、health fingerprint 和当前 epoch 的手动证据。`source` 为 `periodic`、`server_manual` 或 `router_connection_test`，可携带 `latencyMs`。手动结果有效期同为 65 分钟；配置切换、暂停/恢复后不能复用旧 epoch 的结果。新配置即使要到下一半小时槽才开始周期监测，也可先显示可信的手动验证结果。首次正常验证为绿，响应慢为黄，真实失败先黄；已有近期失败时，手动成功仅显示黄“恢复中”，重复点击不能清除恢复窗口或制造三个周期成功。更新的周期结果优先。周期统计、service readiness、调度及资金仍只使用各自原有证据，不读取该实时展示投影。

`GET /_share-router/share-runtime` 根对象新增可选 `manualModelHealth` 数组与 `modelHealthDegradedThresholdMs`（1000..30000，来自 Server 当前配置）。每条手动证据包含 `observationId/appType/providerId/healthFingerprint/requestedModel/actualModel/status/statusCode/latencyMs/checkedAt`，不含账号、凭据或原始错误。仅从当前配置已接受的真实 `tokenswitch-manual` 检查日志生成，发送最新结果及有效期内最新的非正常结果（去重，最多两条），不从调度容错后的 `healthy/available` 推断。Router 经受认证的控制 RPC 接收，幂等存入独立展示表，保留七天，不回填半小时槽。旧 Router 忽略这两个根字段；旧 Server 缺字段时新 Router 回退周期结果，不把旧摘要当作可信手动证据。Share descriptor 及其签名结构不增加字段。

`GET /v1/shares/:share_id/model-health-calendar?days=N` 返回 UTC 日历聚合,`N` 被限制在 1..400,Dashboard 默认读取 365 天。每个 active 日同时返回 eligible、completed、observed、successful、已确认上游侧失败、monitoring gap、成功率和覆盖率；成功率固定为 `successful / eligible`,覆盖率为 `observed / eligible`,缺失检查不能算成功。历史槽、canonical observation 与已结束 epoch 保留 400 天。日历与可用率时间轴对已存在的 Share 公开。可用率弹窗仅在展开历史日历后加载，默认近 30 天，可切换到 90 或 365 天。

Client 页和 Share Market 页的 Share 侧边栏使用同一个日历组件:日期方块按红、黄、浅绿、绿表达上游模型可用率,并显示月份横轴和星期纵轴。Tooltip 必须同时说明已观测数、确认的上游侧失败、监测缺口、覆盖率和同日配置切换；共享结果只标记“共享上游探针”,不披露其他 Share 数量。这一图表不能混用 30 秒连通率。

### 8.2 连接示例与手动测试

“连接”弹窗把手动操作明确标为**端到端连接测试**,对每个已启用 App 只显示一条 Server-authoritative 模型请求。配置了测试模型时，Curl 的 method、path、body、流式 header 和测试模型由对应 `appRuntimes.<app>.modelProbe` 生成。Router 的手动 `test-connection` 经公开 Share 路由执行这份 probe 并按 `responseMode` 校验 JSON 或 SSE 完成事件。半小时定时探针则由 Server 在内部对绑定 Provider 执行同一测试模型。两者共用模型/策略来源,但证据范围不同,前端和 Router 后端不得保留硬编码的 GPT、Claude 或 Gemini 测试模型表。

OpenCode Zen 在透传模式下允许省略 `modelProbe`。此时 Claude 和 Codex 可通过 `GET /v1/shares/:share_id/zen-test-probes?app=…` 读取仅供手动测试的模型。Client 控制台通过同源 `POST /web-api/router/share-connection` 的 `action=zenTestProbes` 读取。读取不发推理。Router 检查调用权、当前绑定、禁用规则与目录代次，使用签名的 `/_share-router/model-catalog` 和 `zenTestProbes=true` 获取 Client 生成的模板。响应为 `{providerId, choices:[{id, probe}]}`，禁止缓存。旧 Client、过期目录和空列表均不得触发自动测试。

用户选定后，Router 界面向原 `test-connection` 提交 `app`、`operation=zen_text` 和 `zenProbeId`。Client 控制台提交 `action=test` 和相同的选择标识。Router 重新读取并核验模板、应用、绑定和选择标识。无权限返回 403，选项失效或缺少测试模型返回 409。成功匹配后按原路由执行一次文本测试，沿用 SSE 终态判定和上游错误处理。可选模板仅接受 256 输出预算的单条用户文本。选择不会改动路由策略、周期性测试模型或共享健康状态。固定模型和显式测试模型继续使用原合约。回滚时可先在 Client 健康检查中为每个应用配置测试模型，再恢复旧版本。

DeepSeek Web 连接测试遇到 `deepseek_credential_invalid` 时，供应商管理员应在 Client 账号中心更新对应 Web Token。旧版 Client 可能将创建会话时的 40003 包装为 `tokenswitch_forward_failed`。Router 对这两种错误只展示固定的认证诊断和已识别的阶段，保留 HTTP 状态，不回显上游认证错误正文。连接测试和周期性模型检查分别记录，更新凭据后的模型检查仍沿用现有健康状态恢复规则。

OpenCode Zen 的个人请求记录按需读取。连接弹窗展开对应面板后调用 `GET /v1/shares/:share_id/zen-observations?app=codex&expectedProviderId=…&model=…`。应用支持 `codex` 和 `claude`。固定模式使用当前绑定的基础模型，透传模式使用所选目录项。控制台沿用登录身份。API 令牌需有 `share:read`，还要具备该 Share 的应用调用权。查询参数禁止传入用户身份。切换用户、绑定、应用或模型会丢弃旧响应。

Router 检查封禁、调用权、安装实例、目录代次、模型策略和模型禁用规则，再向 Client 签名发送 `POST /_share-router/zen-observations`。正文含 `shareId`、`actor`、`app`、`providerId`、`model`、`scope`。Router 从当前认证信息取得 `actor`。两端在返回前复核授权和绑定。每用户每 10 秒最多 6 次读取，最多 16 个并发控制请求，控制请求超时为 5 秒，回执上限为 32 KiB。

成功返回 `private, no-store`，默认正文为 `{version:1, app, model, windowMs:600000, observations:[…]}`。记录只包含最近请求的时间、客户端类别与可选版本、协议、操作、终态、原因、上游状态和尝试数、模型核验、首个输出耗时、可选等待截止时间与重试建议。时间戳均为 UTC 毫秒。调用程序仅为识别线索，标题与主对话可能同类。一次工具调用返回无法证明调用端已执行工具。个人结果不进入公共目录、健康日历和共享缓存。刷新只读内存记录，不触发模型调用。

新面板用 `Accept: application/vnd.tokenswitch.zen-observations.v2+json` 请求个人记录。Router 仅在收到此值时向 Client 请求 v2，也可接受旧 Client 返回的 v1。v2 的可选 `diagnostics` 包含上游协议 `wire`、固定原因 `reason` 和毫秒耗时 `runtimeMs`、`queueMs`、`headersMs`、`firstOutputMs`、`totalMs`。首语义事件与首次可交付输出分开记录。原因包含用量冲突、拒绝参数、上下文上限、工具冲突、纯推理空答、缺少终态等。Router 校验字段、枚举与时间范围，不转发上游原文。未采集值保持为空，读取时不补发测试。

无调用权返回 403，目录代次或绑定不一致时返回 409 并清空视图。旧 Client、控制链路故障或非法回执显示暂无诊断。空记录表示当前窗口没有证据。以上情况均保留连接、目录与原有测试方式。回滚可先撤下 Router 入口，再撤回 Client 记录和内部接口，原有模型绑定和上游冷却规则保持不变。

OpenCode Zen 的 Claude 连接配置从绑定 Share 的 `GET /v1/models?app=claude&expectedShareId=…&expectedProviderId=…` 读取。Server 返回的可选 `claudeCode` 包含 `{fixed, models:[{id,displayName,maxOutputTokens,effort}]}`，值来自同一目录快照和该 Provider 的实际模型策略。Router 使用当前用户的 Share API Key 请求，绑定和来源校验通过后才生成命令，命令从 `TOKENSWITCH_API_KEY` 读取凭据。缺少扩展、目录过期或无推荐模型时只提示配置不可用。Share descriptor 和 `modelProbe` 继续用原有版本，Claude Code 验证由用户在终端运行。

Codex CLI 同样从绑定 Share 的 `GET /v1/models?app=codex&expectedShareId=…&expectedProviderId=…` 读取可选的 `codexCli`，格式为 `{fixed, models:[{id,displayName,effort}]}`。命令选用目录里的实际模型 ID、HTTP Responses 和声明的推理档位，设置中性 verbosity 并关闭托管 Web 搜索。运行时从 `TOKENSWITCH_API_KEY` 取凭据。终端验证走实际 Codex CLI。

两份 CLI 清单均可增加 `alternativesV2`，与原有正档位 `models` 的模型 ID 互斥。每项包含 `id`、`displayName`、`mode`。Codex 的 `none` 显式关闭推理，`omit` 省略档位设置。两款 CLI 遇到 `unavailable` 均展示 `reason` 对应的工具、协议、输出上限或档位限制。该扩展不改变模型策略和请求过滤。建议先升级支持双读的 Router，再升级 Client。旧 Router 继续读取正档位与 v1 个人记录，旧 Client 缺少的备选项和阶段信息保持为空。

完整成功的文字连接测试可记为 `router_connection_test` 实时展示证据，慢响应阈值使用 Server 经控制面提供的配置；旧 Server 未提供阈值时，成功结果不提升实时健康状态。测试前后须核对配置 revision、epoch、绑定和健康指纹，配置或阈值已变化则不记入展示证据。只有当前代表 App 影响概览颜色，其他接口成功不证明代表接口正常。失败不按 HTTP 状态直接归罪 Provider：用户自身余额、授权、配额、并发及控制链路错误不写全局健康失败；仅明确归属于当前 Provider 的账号限流可写失败。媒体测试和外部“本地测试”不写文字模型健康。健康记录为 best-effort，不得阻断连接测试或把已完成推理变成失败。测试完成后刷新 Dashboard，不伪造前端成功颜色。

Responses 文字流测试仅在完整终态 JSON 证明 `status=incomplete`、`reason=max_output_tokens`、整数 `usage.output_tokens` 达到本次实际请求的正整数输出预算时，接受 `response.incomplete` 为连接成功；保留真实 `terminalEvent`。必须读完整条流，HTTP 错误、协议错误、读取失败、取消或后续失败均优先于成功。`[DONE]` 本身不能证明成功，也不要求 Responses 流包含它。该规则只用于手动连接测试，不修改生产代理的终态。

模型策略提示同样读取 Provider 投影:`passthrough` 明确说明模型名会透传到具体供应商,调用方应使用该供应商支持的模型名；`single` 明确说明任意请求模型都会映射到固定上游模型。已配置探测模型时，弹窗展示的“测试模型”、Curl 和半小时周期检查使用同一个 Server 配置来源。

Grok Share 的手动测试另支持 `image_generation`、`image_edit`、`video_generation`。媒体操作只允许 Codex binding，只在 `grokMediaPolicy` 对应权限开启时展示和执行；Router 使用固定安全 prompt、内置合法 1×1 PNG 和固定 6s/720p/16:9 视频参数。Router 发出的 dashboard 测试只有在 loopback peer、精确内部 User-Agent 和内部 marker 三项同时满足时才把签名 `IngressContext.isHealthCheck` 设为 `true`；公网同名 header 会被剥离，不能伪造 HealthProbe。

#### Free Share 用户黑名单

`freeAccess=true` 仍要求登录并使用调用者自己的 Router API Token。Router 以 Share ID 和用户 ID 保存永久限制。黑名单优先于普通授权，不能拉黑 Share Owner。直连和手动测试拒绝受限账号，错误码为 `share_user_blacklisted`（HTTP 403）。统一路由在主目标和候选的鉴权阶段跳过受限目标。Dashboard 为本人返回 `userBlocked=true`、`canConnect=false` 并隐藏上游账号身份。

- `GET /v1/shares/:id/protection` 对匿名访客公开当前有效黑名单和自动规则。公开信息包括完整邮箱、封禁时间、原因分类及触发统计。私人备注、已解除记录和其他请求日志的隐私规则保持不变。响应禁止缓存并标记为不索引。
- `GET /v1/shares/:id/protection/manage?period=24h|7d|30d` 仅 Share Owner 可读。返回使用用户、封禁历史、策略版本及最近 100 条操作和观察事件。
- 同一管理路径的 `POST` 支持 `block`（已注册邮箱及私人备注）、`release`（有效封禁 ID）、`preview`（过去 24 小时模拟）和 `policy`（携带当前 revision 保存）。Router 独立保存，Client 描述同步不会覆盖。关闭 Free 暂停公示和执行，恢复 Free 后原封禁继续生效。删除 Share 或更换 Owner 会清理旧配置和记录。
- 自动保护默认关闭。启用后默认豁免有效授权用户。仅计入该 Share 可归因到用户且已计数、未撤销的内容拦截。默认 24 小时内一次即永久封禁。撤销后标记待复核，只有 Owner 手动解除才能恢复使用。解除和保存策略均重置后续判断的时间起点。
- 日志规则对有变化的 Share 每五分钟至多评估一次。只统计成功、用量已观测且未经估算的普通文本请求。缓存规则还要求明确报告缓存统计。按用户、Provider、应用及模型分组，默认一小时内连续十次零命中、每次至少 4096 输入 Token、累计至少 10 万才触发。任意有效命中重置连续计数。同组近一小时没有其他用户命中时只观察。
- 低缓存命中率按 `sum(cacheReadTokens) / sum(inputTokens + cacheReadTokens)` 计算，默认 24 小时至少 30 次且低于 60% 时仅观察。高频请求默认仅观察，小时 Token 上限默认关闭。日志评估超过 5 万条时暂停本次判定，单轮涉及至少 5 名且不少于半数活跃账号的批量封禁转为复核。

### 8.3 Share 请求日志 usage 生命周期

Server 通过签名接口 `POST /v1/share-request-logs/batch-sync` 上送同一 `requestId` 的创建和终态记录。Token 数字字段为兼容字段，是否已经观测到真实 usage 必须由以下字段判定：

| 字段 | 语义 |
|---|---|
| `usageState` | `pending`、`observed`、`missing`、`parse_error`、`interrupted` 或媒体终态 `not_applicable` |
| `streamStatus` | 上游流终态或失败原因，例如 `completed`、`client_cancelled`、`timeout` |
| `usageRevision` | 同一请求内单调递增的 revision |
| `serviceTerminal` | 可选的签名终态。含 `outcome`、Unix 毫秒 `completedAtMs`，以及有明确来源时的机器码 `failureKind` |
| `requestKind` / `operation` | `text|image|video` 及具体入口，例如 `responses`、`image_edit`、`video_status` |
| `parentRequestId` | 视频状态查询关联创建请求；历史任务可为空 |
| 媒体字段 | `mediaTaskId`、`mediaStatus`、视频 duration/resolution/aspect ratio 和有界 `errorMessage` |

- `observed` 允许所有 token 字段都为 `0`；这表示上游明确返回零，不能等同于 unknown。
- `pending`、`missing`、`parse_error` 和 `interrupted` 的数字兼容字段即使为 `0`，Dashboard、ticker、吞吐量和统计采样也不得当作真实零 usage。
- `shareServiceTerminalV1` 通过 Router 的 Share capabilities 协商。Server 只在当前 Router 地址和安装身份的能力缓存有效且请求已经结束时附加 `serviceTerminal`。缺少能力时省略整个字段，旧 Router 可以继续验签。上报只携带分类、机器码和完成时间。
- Router 按 `requestId` 合并代理观测、签名 Share 日志和 Gateway 观测。终态优先于处理中，低版本重放不能覆盖较新的终态。代理亲自中止请求的超时、传输或协议故障会保留，即使 Server 随后记录到下游断开。
- `share_request_logs` 接受相同或更高的 `usageRevision`，同版本的 pending 重放不会覆盖已有签名终态。
- 旧 Server 未发送这些字段时，Router 按 `usageState=observed`、`usageRevision=0` 兼容；新 Server 必须发送明确状态。
- `agentKey` 只由 Router 写入：统一入口沿用 9.2 的 Agent 识别结果（Owner 模式为 `off` 时跳过检测，见 9.6），直连 Share 的请求按同一指纹规则尽力识别。它只用于首页地图 ticker 和请求日志展示，不参与选路、计费或容量统计（这些仍读应用族 `requestAgent`）。Server 上送的同名字段被忽略；识别不出时省略，前端不显示图标。
- Dashboard（`GET /v1/dashboard`）返回的请求日志和 `recentRequestEvents` 中，`userEmail` 只对管理员、该 Share 的管理者和请求者本人保留原值，其余访客（含匿名）看到 `r***r@example.com` 形式的掩码；`sessionId` 规则不变。
- `GET /v1/dashboard/my-requests`（须登录，否则 401；`no-store`）返回 `{recentRequestEvents}`：当前账号作为请求者的最近 100 条 AI 请求，结构同上，按请求 ID 合并已落盘日志（`user_email` 等于账号邮箱，不含健康检查）与内存中的实时事件（带本人邮箱，或已落盘为本人的请求）。首页地图的「只看我的请求」开关（仅登录可见，按账号记在浏览器）打开时随 Dashboard 刷新调用它（至多每 10 秒一次，失败时保留上次结果并提示），请求列表、飞线、国家圆点的脉冲和左上角的 in-flight 数都只算当前账号；其余统计、热度和国家面板仍是整个 Router。地图收起后的摘要栏没有该开关，始终显示整个 Router。经 Client gateway 转发的请求在进行中尚无请求者身份，写入日志后才出现在该视图，因此不计入飞线和 in-flight 数。
- `not_applicable` 不代表 token 为零；Image/Video 卡片不得渲染 token grid。`GET /v1/shares/:id/request-logs?requestKind=text|image|video` 在分页前过滤，并排除 `isHealthCheck=true` 记录。Dashboard 侧边栏按 Tab 读取同一接口，每个 Tab 只显示最近 10 条：文字 Tab 固定显示，图片和视频 Tab 仅在保留期内的日志中有过该类请求（含生图连接测试，不含健康检查和未调用的生图工具）时出现，以 `limit=1` 各查一次判断；Image Tab 可用同一个 canonical `requestId` 关联旧图片结果表中的受控预览 URL。
- `GET /v1/shares/:id/request-logs` 可组合 `requestId` 精确匹配与 `from`、`until` 两个 Unix 秒时间边界，按 `created_at` 取左闭右开区间。时间不能为负，提供两端时须满足 `from < until`。先按当前安装实例、Share、时间和既有条件筛选，再按创建时间及请求 ID 倒序分页。下一页沿用原筛选和返回的游标。接口只查 Router 本地保留的日志，继续隐藏会话 ID 并按访问者身份遮罩邮箱。无结果不能证明 Client 没有历史用量。
- Router 仍通过签名接口补拉。每页日志和游标在同一事务内提交，再次核对 Share 归属。导出序号只在同一安装实例内单调前进。跨安装实例或跨 Share 的请求 ID 冲突会拒绝整批。Router 的 `TOKENSWITCH_ROUTER_REQUEST_LOG_RETENTION_DAYS` 默认 30 天，确认收到某个修订不授权清除 Client 账本或原始证据。

#### 非流式文字请求实际能等多久

直连 Share 和统一网关对用户的非流式 JSON 文字请求采用相同的等待规则。仅适用于 `POST /v1/responses`、`POST /v1/chat/completions`、`POST /v1/messages`、Gemini 的 `:generateContent` 及已支持的等价路径。正文必须能在检查上限内解压并解析为 JSON 对象，且 `stream` 省略或为 `false`。显式要求输出图片、视频或音频的请求不适用。发往 Share 的请求和签名不变。

| 环节 | 时限和影响 |
| --- | --- |
| 工具 | 由工具自行设置，可能先断开。 |
| Cloudflare | 经过 Cloudflare 时，源站须在 125 秒内发出响应头，否则可能返回 524。发出响应头后能保持多久还需在实际域名验证。 |
| Router | 普通响应头等待由 `proxy_stream.response_header_timeout_secs` 设置，默认 120 秒。上述非流式请求取配置值与 600 秒中的较大值，仍受 `max_request_lifetime_secs` 限制。这个时限只用于兜底。 |
| Client | 默认 300 秒，卖家可调整。通常这一项决定实际等待时间。 |

Router 收完请求正文后，90 秒内拿到结果就返回原状态码、响应头和正文。仍在等待时，先发 HTTP 200、`Content-Type: application/json`、`Cache-Control: no-store, no-transform`、`X-Accel-Buffering: no` 和一个换行，之后每 15 秒发一个空格和换行。不带 `Content-Length` 或 `Content-Encoding`。工具应读完 JSON 并检查 `error`。成功时接上原 JSON，压缩过的先解压。失败时用原协议的错误结构正常结束，Gemini 的 `error.code` 为实际 HTTP 状态码。正文中途断开时不补写。空白不计首包或进度，不延长正文和总时限。

先发的 200 只用于保持连接。记录、计量、健康、故障、会话和路由结果都看实际回应。工具断开就停止等待，释放占用，记为 `client_left`。

#### 流式文字请求实际能等多久

直连 Share 和统一网关适用同一套规则。仅限用户发起的 `POST /v1/responses`、`POST /v1/chat/completions`、`POST /v1/messages` 及已支持的等价路径，正文中要有 `stream: true`。Gemini 流式、Token 计数、探测、规则测试、诊断、控制台测试、媒体接口、compact、取回和续流沿用原规则。Token 市场派单单独保活。

| 场景 | Router 等响应头的时间 |
| --- | --- |
| 直连 Share | 从收完正文起默认等330秒。 |
| 网关还有能用的备选 | 默认120秒，没回应就按原规则换下一份。 |
| 网关只有一份或已到最后一份 | 默认等到收完正文后的第330秒。如果原切换时限剩得更多，就按更长的时间等。 |
| 小于32 KiB的半开探测 | 最多30秒，也不能超过剩余时间。 |

排队等并发名额、等重启的时间不算进330秒。延长等待时，响应头和首事件分别取 `proxy_stream.response_header_timeout_secs`、`proxy_stream.first_event_timeout_secs` 与330秒中的较大值，仍受 `max_request_lifetime_secs` 限制。首事件从收到上游响应头起算。业务空闲和总时限不变。24小时持续推理仍取更长的600秒启动和900秒空闲时限。WebSocket 每轮按同一规则计时，沿用 Ping，不发注释，也不重放已发出但没有回应的一轮。

**Client 的首字时限默认300秒，卖家可改。Zen 默认120秒，旧版 Client 默认也是120秒。** Client 要等正文通过隧道、账号准备好才开始计时。直连和网关只有一份 Share 时，Router 多留30秒兜底，通常由 Client 先返回错误。等满后，Router 把 Client 的首字超时提示换成实际等了多少秒，保留原错误码。工具自己的时限也可能先到。

Router 收完正文后，第90秒仍没收到响应头时，先发 HTTP 200、`Content-Type: text/event-stream`、`Cache-Control: no-store, no-transform`、`X-Accel-Buffering: no`，第一段正文是 `: keepalive\n\n`。响应头早到时，收到的字节立即原样转发。只有开头事件时继续等内容。收完正文满90秒且连续15秒没有收到字节，才发第一条注释。例如第1秒收到开头事件后一直安静，第90秒发注释。如果开头事件在第80秒到，第一条注释就等到第95秒。

以下事件只算开头，SSE 注释行也一样。

- Responses 的 `response.created`、`response.in_progress` 和 `response.queued`。
- Messages 的 `message_start` 和 `ping`。
- Chat Completions 的 `delta` 只有角色或内容为空，且没有结束原因、工具调用或推理内容。

第一条注释发出前，收到其他事件就全程直通，包括错误、终止事件和无法识别或解析的事件。已经发过注释时，每静默15秒发一条，收到字节或发出注释就重新计时。注释只插在完整事件之间，终止事件后停止。注释不算首字、输出或进度，不延长时限。未经解压直接透传的压缩流不加注释。带 `image_generation` 工具的请求由 Client 保活，Router 只延长等待时间。

先发200后仍可换备选、等名额和等重启。真正的事件流接在注释后，压缩流先解压。最终失败、无法解压或成功响应不是事件流时，按协议发错误事件后结束。Responses 发 `response.failed`，Chat Completions 在错误后发 `[DONE]`，Messages 发 `event: error`。请求记录、指标、健康、熔断和会话粘性都看真实结果。工具断开时取消上游、释放名额，记 `client_left`。

**重复请求**　直连和统一网关的 Responses、Chat Completions、Messages 文字请求都适用，流式和非流式一起算。只认同一把 Key、同一域名和路径、解压后 JSON 内容相同的请求。忽略对象键的顺序、空白和顶层的 `stream`、`stream_options`。换模型、改内容或调整数组顺序都会重新算。正文解析不了就照常处理。Gemini、Token 计数、探测、测试、诊断、媒体接口、compact、取回、续流、WebSocket、Token 市场派单和已识别的 FreeHand 请求不参与。

从收完正文起，扣掉排队和等重启的时间，等了至少240秒，最后因没等到回答返回504，算等满一次。非流式请求等满后，Client 返回502、错误码为 `tokenswitch_forward_failed` 且消息以 `proxy upstream request failed: error sending request` 开头，也算一次。换备选的时间合起来算一次，同时发出的相同请求也只算一次。用户自己断开或 Router 自己提前超时（如30秒试探）时次数不变。成功、已经开始回答后中断或其他错误都会清零。

每次等满后记录保留60秒。连续等满两次后，60秒内再发同一个请求，Router 直接说明原因，不再发给 Share。流式返回 HTTP 200 和原协议的错误事件，非流式返回 HTTP 504 和 `x-should-retry: false`，错误码都是 `tokenswitch_timeout`。被拦的重试不会延长这60秒。到期后照常转发，重新计数。记录只放在内存里，只存哈希、次数和时间，重启就清零。

#### Token 市场保活

**Client 兼容说明**　建单前，Router 会等待在途请求释放余额或 Key 额度。HTTP 429 的 `token_market_balance_busy` 和 `token_market_key_busy` 均可按 `Retry-After` 重试，分别为 5 秒和 1 秒。`details.runningOrders` 给出占用数。收到 402 `token_market_key_limit` 时应等待额度重置或调整上限。旧版 Client 可沿用通用 429 处理。Share 按量继续沿用原 Share 拒绝格式。

Token 市场的买家 Key 和网页试用也从收完请求正文起算。四种接口的非流式请求按上述方式发送空白。建单前不先发 200，排队或等重启超过 90 秒时，建单后才开始保活。提前响应带上 `x-tokenswitch-order-id` 和已知的删减头。由 Share 转来的请求只由直连或网关保活一次。

Token 市场的 Responses、Chat Completions 和 Messages 流式请求在建单后，若到第 90 秒仍未收到上游响应头，先发 HTTP 200、`Content-Type: text/event-stream` 和一条 `: keepalive\n\n` 注释。响应头发出后，每静默 15 秒发一条注释，收到字节就重新计时。注释只在事件之间发送，终态后停止，不计首字或输出，不延长任何时限。Gemini 流式不发注释，也不提前发 200，因为 Google SDK 从缓冲区开头匹配 `data:`。

Token 市场先发 200 后若请求失败，工具应在 JSON 正文或对应协议的流式错误事件中读取原错误码。提示按 `Accept-Language` 返回，中文为“这次回答没有完成。是否收费以订单 {订单号} 为准：{订单页链接}”，英文为“This answer didn't finish. See order {id} for any charge: {link}”，默认用英文。已经开始转发 Share 的回答后，Responses 流中断按下文处理，Token 市场不再另发订单提示。是否能通过前置代理持续保持连接，仍需在实际域名验证。

#### OpenAI Responses 流中途失败

发出 HTTP 200 后，如果 Share 断线、首个事件超时、回答停顿过久、请求达到总时限或单个事件过大，Router 只发一个 `event: response.failed`，然后结束流。Token 市场提前发出 200 后等到请求失败，也用这个事件传递原错误码和订单链接。WebSocket 客户端收到的是同一份事件 JSON。

事件的 `type` 为 `response.failed`，`sequence_number` 是流中已见的最大序号加一，没有序号时从 0 开始。`response` 包含 `id`、`object: "response"`、`created_at`、`status: "failed"`、`model`、`output: []` 和 `error`。工具从 `response.error.code` 和 `response.error.message` 读取错误。Router 沿用流中已有的 ID、创建时间和模型名。缺少这些值时，分别生成新 ID、取当前 Unix 秒数和使用请求中的模型名。

Share 发来的 `response.failed` 只补缺少的字段，`error` 事件只补缺少的 `sequence_number`。事件名、原有字段和错误内容不变。字段齐全时按原字节转发。失败事件只收到一部分就断开或超时时，Router 丢弃这部分，改发自己的失败事件。

如果已经收到回答事件，连接正常关闭却没有结束事件，Router 补发错误码为 `router_upstream_stream_failed` 的 `response.failed`。记录仍按缺少结束事件处理，用量按原流计算。收到 `response.completed`、`response.incomplete`、`response.cancelled`、其他结束事件或 `[DONE]` 后不再补发。工具先断开或请求被取消时也不补发。发出 200 后不换 Share。

#### OpenAI Responses 的持续推理和后台续流

签名 Share 的原生 `POST /v1/responses` 若精确指向 `gpt-6.3-astra`，声明 `reasoning.experimental.persistent.deadline="24h"` 与 `clock`，且没有冲突的根推理档位、截断或多智能体设置，Router 将响应头等待时间提高到至少 600 秒。仅当 Server 完成模型和权限校验并返回成功响应与内部头 `x-tokenswitch-openai-persistent: 1` 时，首事件和流式空闲下限才分别提高至 600、900 秒。Router 删除外部传入和返回给调用方的同名头。总时限不变。统一网关不按这项声明延长时限，符合上表条件的非流式请求仍适用上表。

固定 OpenAI API Key 的流式后台任务支持 `GET /v1/responses/resp_…?stream=true&starting_after=8`。Router 将有效响应 ID 对应的 SSE 识别为 Responses 流，按协议识别进展与终态。`/cancel` 不参与此识别。Server 复核原调用者、Share、凭据和后台权限。恢复只读取原任务，原用量记录的终态修订最多生效一次。

#### OpenAI OAuth 图片记录与连接测试

心跳能力 `codexImagesV1` 允许 Client 向 `appProviders` 附加 `codexImagePolicy`。`api` 可为 `disabled`、`images` 或 `images-bridge`，`chat` 可为 `disabled`、`explicit` 或 `auto`，`driver` 表示兼容生图的文本驱动。旧 Client 未发送策略时不提供这些新测试。

绑定的 Codex 供应商已启用且带有图片策略时，Router 在浏览器的 `ShareView` 中返回 `codexImageTestModel`。生成和编辑测试显示该模型，兼容模式同时显示 `driver`，对话测试使用去掉推理后缀的 `modelProbe.wireModel` 作为初始值。透传时可以另选本次测试的文本模型，固定时锁定上游模型。旧 Router 缺少该字段时，页面省略图片模型名。该字段仅用于展示，不写入 Client 签名载荷。

请求日志批次按双方结构序列化后的 JSON 字节签名。含图片摘要时，新版 Client 将 `imageSummary` 放在记录首位。Router 也接受旧 Client 将该字段放在末尾的序列化顺序。两种格式都验证完整批次、时间和防重放随机数。Client 按请求编号和用量版本确认投递，失败时只写重试元数据，整批失败后退避。

请求主记录可带 `imageSummary`。其中 `entry`、`transport`、`trigger` 和 `action` 描述调用方式，`status`、`outputCount`、`referenceCount`、`width`、`height`、`format`、`bytes` 反映结果。可选的 `subscriptionCredits` 表示订阅积分估算。上游请求标识和订阅估算只向授权管理视图展示。摘要不承载提示词、图片、访问 URL 或凭据。缺少回执时保留未知，实际扣费仍从同一请求的计费明细读取。

`requestKind=image` 包含原有图片记录、实际执行的对话生图和带摘要的生图测试。`image-direct`、`image-bridge`、`image-chat`、`image-edit`、`image-test`、`image-failed` 在分页前过滤，下一页沿用筛选条件和返回游标。未完成筛选包括失败、取消、结果未知、测试未调用和旧版图片接口的 HTTP 错误。Dashboard 只使用 `image`，细分筛选仅供 API 调用。普通对话的 `declared` 和 `unused` 只保留在文本视图。对话图片在两处沿用同一请求 ID 和文本计量。

- 心跳额外声明 `codexImageHistoryV1` 后，Client 才在签名同步中发送新增的 `reason` 和 `observed` 摘要，确保旧 Router 重新序列化时仍可验证原签名。显式的签名补查请求可直接读取新版摘要。
- `trigger=observed` 表示 OpenAI OAuth 对话没有原始图片工具声明摘要，但 Client 已观察到图片工具调用、图片用量或实际输出。图片输入、函数名和消息文字都不足以确认生图。缺少成图证据时保留 `unknown`。测试被跳过时可附带受限的 `reason`，表示授权、美元额度、定价、近期验证、模型、推理强度或工具冲突等原因。
- 仅所有者可调用 `POST /v1/shares/:share_id/image-history/repair`，请求体为 `{"afterSequence":0}`。Router 以当前安装实例身份签名访问 `/_share-router/request-logs`，使用 `imageHistory=true` 在 Client 明细保留期内补查，每页至多 100 条候选。响应含 `changed`、`nextSequence` 和 `hasMore`。旧 Client 未回传 `imageHistory=true` 时拒绝更新。普通同步游标独立。所有者打开 Share 侧边栏且 Client 在线时，Dashboard 自动补查，每次最多 10 页，进度按 Share 和安装实例记在浏览器，下次接着查；失败时静默，不影响日志显示。
- 写入事务再次核对所有者和安装实例，只接受同一 Share、请求 ID、供应商、应用、创建时间和用量修订的非健康检查、已结束的文本请求。仅补齐缺少或标记未调用的图片摘要。重复补查不会新增记录、改变用量、触发结算、生成图片或恢复原图。Client 本地诊断和无回执记录不能导入 Share。

连接测试接受 `codex_image_generation`、`codex_image_edit`、`codex_chat_image`、`codex_chat_auto`。测试只使用已绑定的启用策略与当前用户令牌。自动测试不主动声明工具，`x-tokenswitch-image-trigger` 指示工具是否被添加。图片需完整解码才能通过，`response.bodyText` 只回显图片尺寸和字节数。这些付费请求不参与文本模型健康恢复。

对话测试接受 `chatProtocol` 和 `reasoningEffort`。缺省协议 `chat` 走 Chat Completions，`responses` 走 HTTP Responses。`lite` 只适用于自动测试，发送 HTTP Responses 和 `x-openai-internal-codex-responses-lite: true`。推理强度可省略或选 `low`、`medium`、`high`、`xhigh`、`max`。这些测试只验证 HTTP。Responses 必须返回成功终态和恰好一个可解码的完整图片结果。

心跳协商 `codexChatBridgeV1` 后，`imageSummary` 可携带 `chatProtocol`、`executionMode`、`conversationModel`、`reasoningEffort` 和 `downloadAvailable`。兼容生图的对话和生图驱动独立结算，共用一个用户请求 ID。原始调用者可通过 `GET /v1/shares/:share_id/chat-images/:request_id` 下载临时副本。Router 使用当前登录人的授权和令牌，走原 Share 的签名请求 `GET /v1/images/files/chat-<request_id>`。Client 再检查 Share、调用者和请求编号。仅返回图片并禁止缓存，副本最长保留一小时，容量不足可能提前失效。下载不会生成新图。

弹窗在用户确认后随本次请求发送 `imagePreview: true`，缺省为 `false`。Router 验证成功后可在顶层 `imagePreview` 返回一张重新编码的 JPEG 缩略图（data URI，最长边 160 像素，编码前的 JPEG 最多 48 KiB）。测试响应使用 `Cache-Control: private, no-store`，缩略图不写入请求日志。此选项不会开启所有者的 HTTP 预览窗口。当前标签页按登录会话、Share 和 `x-tokenswitch-request-id` 将测试结果与图片记录关联，最多暂存最近 10 次，每次最多 10 分钟，登录切换或页面刷新即清除。

Client 上报的 `imageSummary.status=completed` 表示上游已出图。HTTP 200 后若传输中断，连接测试仍返回 `success=false` 和 `Image response interrupted`，不返回缩略图，也不自动重试。普通请求记录保留原始 HTTP 状态和计费信息。仅凭旧记录无法推断 Router 是否完整收到图片。

Client 可通过 `/?tab=mine&focusKind=share&focusId=<share>&action=connect&imageTest=auto&imageProvider=<provider>&chatModel=<model>` 打开对应 Share。显式对话和自动对话分别使用 `imageTest=explicit|auto` 及 `chatModel`，生成和编辑分别使用 `imageTest=generate|edit` 及 `imageTransport=images|images-bridge`。Router 验证登录、访问权限、绑定的供应商和生图策略。链接中没有密钥、确认票据和图片。打开链接只预选测试，用户在弹窗确认后才调用 `POST /v1/shares/{id}/test-connection`。

四种生图测试均可传 `expectedProviderId` 和确认时的 `expectedImagePolicy`。如与当前绑定或策略不一致，请求在转发前被拒绝。仅对话生图两项接受可选的 `chatModel`，值为纯文本模型 ID。省略时沿用该 Share 探测配置的 `wireModel`，不传健康检查中的推理强度后缀。必须符合绑定供应商及运行时的固定模型与请求过滤策略。Client 在实际转发时仍会校验自动添加工具的条件及计价权限。

新增的 `POST /v1/shares/:share_id/image-previews` 接受 `{"enabled":true}` 或 `{"enabled":false}`，同路径 GET 返回剩余秒数和缩略图。仅限所有者，仅采集所有者本人后续 HTTP 请求。窗口不会自行开启；所有者打开有过图片请求的 Share 侧边栏时，Dashboard 自动开启，到期后在页面可见时自动续开，已取得的缩略图保留到侧边栏关闭。单次开启 10 分钟，保留最近 10 张、最长边 160 像素的内存缩略图。关闭或到期清除，重启不保留。超过容量、压缩响应、无内嵌图、WebSocket 等情形可能没有预览，均不影响正常输出和计费。Responses 的重复终态图片仅保留一份候选。Chat Completions 取最后一个图片增量，收到成功结束信号并正常读完后才解码。已有流式图片生成的历史预览沿用原权限和保留策略。

#### Share 异常请求

`GET /v1/shares/:id/recent-errors` 读取 Router 本地保留的、调用方认证成功后的 LLM API 非 2xx 响应快照。文本和图片共用时间线，包含控制台连接测试和 Router 本地推理错误。认证失败、健康探测和 HTTP 200 后的流中断不在此范围。该接口不写入请求计量日志。

| 请求 | 行为 |
|---|---|
| 无参数 | 兼容旧版，最多返回最新 3 条 |
| `view=auto` | 有权限时返回历史首页，其他用户返回最近 3 条 |
| `view=history` 或指定任一查询条件 | 每次校验历史权限。未登录返回 401，无权限返回 403 |
| `statusCode` | 精确匹配一个三位非 2xx 状态码，在分页之前过滤 |
| `limit` | 历史模式默认 10，允许 1–50 |
| `cursor` | 下一页用 `nextCursor`，返回已浏览页用该页的 `pageCursor`。保持相同 Share、归属和状态码条件。无效参数返回 400 |

- Router Owner 和 Router 管理员可查该 Share 保留期内的全部记录。当前 Share Owner 及该 Share 已生效且未到期的市场租户（`active_free`、`active_prepaid`、`active_postpaid`）可查当前归属期间所有调用方的记录。租户按登录账号 ID、安装实例和租约核对。公开调用权限、单独的手动授权、待开通、暂停或已释放的租约均不赋予历史查询权。
- 返回 `mode`、`canViewErrorHistory` 和按 `capturedAt`、`id` 倒序排列的 `errors`。历史响应附 `retentionDays`、`hasMore` 和可用游标，首次查询还附整个可见范围的 `availableStatusCodes`。最近 3 条模式不披露额外统计和游标。响应使用 `Cache-Control: private, no-store`。
- 仅 Router Owner、Router 管理员和当前 Share Owner 看到完整调用方邮箱。路径省略查询串，正文对已知凭据和联系方式脱敏，采集上限 8192 字节。截断标记为 `bodyTruncated`，SSE 响应仅记录 `sse_not_buffered`。不保存请求正文、认证头和 IP。
- 正文先遮盖密码、Token、Cookie 等敏感字段。其他位置保留合法的 RFC 3339 完整时间和 `2027-01-06 01:39 UTC` 这样的重置时间，前后不能紧挨字母、数字、`+` 或 `-`。单独的日期不放行。只有 `request_id` 或 `requestId` 的完整值可保留标准连字符 UUID。长错误码须与已知错误码表中的一项整词相等。旧快照中已打码的内容无法恢复。
- `TOKENSWITCH_ROUTER_SHARE_ERROR_RETENTION_DAYS` 默认 3 天，范围 1–365，重启后生效。查询立即排除过期记录，后台分批清理。升级保留原有快照，旧版本已删除的正文无法恢复。Share 删除时移除对应快照。归属变化隔离新旧记录，延迟写入需核对请求开始时的归属。

#### 管理端 LLM 指标

`/v1/admin/metrics/llm/snapshot`、`/v1/admin/metrics/series`、`/v1/admin/metrics/llm/top` 和 `/v1/admin/metrics/llm/failover` 共用以下约定。

- 可传相同的 Unix 秒 `end`，区间为 `[end - range, end)`。默认包含服务端当前秒。时长为正整数加 `s`、`m`、`h` 或 `d`，最大 366 天。序列请求的时间桶上限为 4,096 个，支持按 `domain` 选择 `llm`、`system`、`host`、`clock`、`router` 或 `clients`。各接口独立读取，刷新期间可能有新修订到达。
- RPM 统计窗口内开始的文本推理尝试，TPM 统计窗口内完成的实测 Token。完成时刻优先取因果明确的代理终止时间或签名终态时间，旧日志以开始时间加耗时推算。边界桶按 `bucketSecs` 实际覆盖秒数折算。长流的 Token 一次记入完成桶，无法据此还原流内每秒生成量。
- Share 仅计 `requestKind=text`、`usageState=observed` 且 `usageEstimated=false` 的实测用量。总量包含输入、输出、实测缓存读写。分项均为零且存在正的 `quotaTokens` 时保留实测总量，分项留空。缓存读写的兼容零值不进入缓存命中率。健康检查、非推理和媒体请求排除在文本统计之外。
- `usage` 给出 `confirmed`、`pending`、`estimated`、`missing`、`unknown`、有分项的 `breakdown` 和已确认合计 `totalTokens`。无实测时 `tpm` 和 `totalTokens` 返回 `null`，明确零值返回 0。部分覆盖时仅计算已确认总量。无分项时 `inputTpm`、`outputTpm` 返回 `null`。
- 错误率以可判定服务成功与失败为分母。流在 HTTP 200 后超时仍计服务失败。取消、策略拒绝、待定及未知单列。TTFT 仅统计成功完成的流，TPS 是单个请求的速度，用实测输出除以总耗时。上游可能攒好答案再一次发出，所以不按首 Token 之后的时间算。限流与本地并发拒绝互斥，趋势分别读取 `rateLimitPerMinute` 和 `concurrencyPerMinute`。
- `substitutionSuccessRate` 按请求模型名与实际模型名的差异统计。`retriedRequests` 和 `failoverSuccessRate` 按统一入口实际转发的重试组及最后一次可判定的服务结果统计，包含同模型跨 Share 重试。旧记录没有尝试组时不推断重试。独立快照和总览的 `inflight` 都是当前推理在途数。

**该命名空间对公网封闭**:`/_share-router/*` 的入站 GET 必须携带合法控制签名,否则返回 404(`authorize_internal_share_router_get`,`src/proxy.rs:8080`)。`/_ctl/*` 在 Gateway 与 Share/Client 入口一律 404,不经路由(`src/proxy.rs:2107, 4206`)。

---

### 8.4 Share 模型目录

Client 在已签名的 `share-runtime` 响应头中以 `x-tokenswitch-catalog-scope` 声明可共享目录版本。该值包含绑定、配置、供应商及账号身份代际的摘要。Router 经原 Share 隧道请求 `GET /_share-router/model-catalog?shareId=…&app=…&providerId=…&scope=…`，Codex 原生菜单另带 `version`。Client 校验控制签名、入口 Share 和绑定，使用 Share 所有者身份调用现有目录读取逻辑，回源完成时再次核对版本。供应商凭据只在 Client 使用。

Router 在完成身份、Key 范围、Share 授权和封禁检查后，让直连和单通配路由共用目录缓存。缓存按安装、Share、App、绑定、策略和过滤版本隔离。Codex 菜单按 Client 的 0.177.0 兼容边界分组。其他格式从各 App 的普通目录转换，见 9.2。携带 `expectedShareId` 或 `expectedProviderId` 时由 Client 校验绑定。没有可用缓存时也转给 Client。若 Client 返回 `quota_unavailable`，列表返回 `503 model_list_unavailable` 和 `Retry-After: 30`。响应按最终正文计算 ETag，支持 `If-None-Match` 和 304，缓存策略为 `private, no-cache`。

每个 Router 进程最多保存 96 个目录，每个响应上限 2 MiB、4096 条。同一目录同时最多一次控制回源，首次收到运行时版本后预热，缓存有效期 15 分钟，30 分钟没有访问后停止主动刷新。过期后再次访问时，在配置和权限仍有效的前提下可先返回一小时内的旧目录，由每 30 秒运行的后台任务刷新。刷新超时为 15 秒，失败退避依次为 30、60、300 秒。临时网络错误或 429、502、504 时，仅在版本仍有效的情况下允许使用一小时以内的快照。距运行时版本确认超过 11 分钟停止复用，权限和配置变更按 Router 已接收的最新状态判断。

Buddy 账号预览的版本变化随下一次签名运行时同步传递。仅当所有者手动刷新并符合回源间隔时，Router 在目录签名中加入 `refreshBuddy=true`。支持该参数的 Client 对精确绑定的 Buddy 账号重新校验主目录。常规读取、预热和 Zen 手动探针不附带此参数。其他供应商沿用原有策略。账号预览的对照模型及排除原因不进入 Share 目录。

浏览器通过 `GET /v1/shares/{shareId}/models` 读取公开的模型 ID 与能力摘要。匿名和无调用权限的访问只读缓存。所有者可用同路径 POST 请求刷新，最近 30 秒内刷新过的目录复用结果。弹窗只展示有证据的模型能力，市场还按发布策略过滤。目录查询不等于模型健康探测。Client 为普通模型列表查询保留请求审计，跳过推理用量终结，避免补写 `Unresolved route`。

## 9. 用户统一模型入口

每个 Router 区域保留 `api.<tunnel_domain>` 作为所有用户共用的可选推理入口。它与 `<share-subdomain>.<tunnel_domain>` 直连并存，不创建第三种 tunnel，也不改变 Server 协议。`api` 是 namespace 保留标签，不能被 Client / Share claim。

### 9.1 配置控制面

`GET /v1/me/model-routing` 与 `PUT /v1/me/model-routing` 只接受 Router 用户 Session，不接受普通 API Key 代替浏览器 Session。响应包含：

| 字段 | 语义 |
|---|---|
| `apiBaseUrl` | 当前区域统一入口，例如 `https://api.example.com` |
| `enabled` | 当前用户是否至少配置一条 route；它不是区域 host 的部署开关 |
| `revision` / `updatedAt` | 用户 profile 的乐观并发版本与最后修改时间 |
| `routes[]` | 当前映射（精确或 `*` 全量）及稳定 route ID / 时间戳 |
| `eligibleShares[]` | 当前用户可选的 Owner、有效 ShareTo 或 Free Share，以及其已开启 App、直连 URL 和在线状态 |
| `eligibleShares[].appCapabilities[].expiries` | 当前协议的到期预览。`*` 为账号额度，有差异时按已保存的请求模型名提供覆盖值。每项有 `known` 和相对排位 `rank`，数值越小越靠前，相同保留手排顺序，缺省按 0。可查看账号的用户另见 `nearFull`、可选的 `atMs` 及 `credits` 或 `percent`。时间为 Unix 毫秒，页面按浏览器本地日期显示。 |
| `eligibleShares[].maintenance` | 维护期间为 `true`，预览时排在最后。 |
| `eligibleShares[].myQuota` | 只对当前用户本人在有效期内、状态为 `active`、非整租的付费每日订阅返回。`subscriptionId` 是本人的订阅编号，`limitUsd` 是每日美元额度，`usedPicos` 是当天已用金额的十进制整数字符串（每美元 10¹²，未上报时为 `"0"`），`resetsAtMs` 是下一个 UTC 零点的 Unix 毫秒时间戳。用量达到额度或仍有有效的额度拒绝记录时，`exhausted` 为 `true`。该字段与账号官方限额窗口分开，不进入 `routeCooldowns`。 |
| `agentLayers[]` | 固定 6 项、按 `claude-code`、`codex`、`grok`、`agy`、`opencode`、`pi` 排序的 Agent 层：`{agentKey, routes[]}`。顶层 `routes[]` 始终只是默认层；旧客户端忽略此字段即保持原语义 |
| `agentDetection` | `{mode, ruleset}`：Owner 全局识别模式（`off` / `observe` / `route`）与当前指纹规则集版本 |
| `agentCapture` | 仅当 Owner 采集会话覆盖当前用户时出现，`{until}` 为采集结束时间（见 9.6） |
| `routeCooldowns[]` | 每项含 `routeId`、`targetShareId`、`appType`、`scope`、`reason`、`openedAtMs`、`remainingSecs` 和可选的 `window`（`5h`、`7d` 或 `both`）。账号级 `rate_limited` 可另带 `resetsAtMs`，表示本人收到的 `Retry-After` 对应的预计恢复时间（Unix 毫秒）。没有时间就省略，`remainingSecs` 仍只表示离下次尝试的秒数。Share 详情的 `gatewayCooldowns` 使用相同字段。`scope` 为 `account` 或 `route`，两级同时冷却时优先显示仍在拒绝的限流或离线。其余情况先看是否仍在拒绝，再取剩余时间较长的一层，同等条件取账号级。熔断的 `reason` 为 `rate_limited`、`unauthorized`、`offline` 或 `failure`，`remainingSecs` 为 0 表示冷却已到期，下一个请求会重试，`probing: true` 表示正有请求在试，其他请求仍被拒绝。只在正试时返回 `probing`。规则内的排后记录用 `scope: "route"`，`reason` 为 `unfinished`（最近没答完）或 `no_response`（最近没有回应）。排后期间仍可用，剩余秒数向上取整，到期不再展示。到期后正在试用的 `no_response` 显示本次等待的剩余秒数。同一目标有熔断时只返回熔断，页面优先显示离线。单个目标或全部排后时省略排后记录。数据来自当前 Router 进程，列表为空时省略。 |

`eligibleShares[]` 顶层的 `modelHealthStatus`、`liveModelHealthStatus` 与「全部」Share 卡片投影同一份 Share 级健康证据，路由中 Claude/Codex/Gemini 的账号背景统一采用该状态（live 优先，canonical 回退），状态文字标明 Share，详情保留实际观测 App、来源和时间；这不代表各协议均独立测试成功。`appCapabilities[]` 仍按协议投影账号信息，兼容字段 `healthFingerprint`、`modelHealthStatus`、`liveModelHealthStatus` 只包含与该 capability 的 App 和当前执行指纹匹配的证据，不跨协议伪造观测。未观察、指纹不匹配、过期时显示灰色；旧 Router 无 Share 级字段时，仅使用严格匹配的本协议证据。读此接口不启动探测，不修改探测记录，不扩大 Share 访问权限。

网关页（`/gateway/`）左侧把「默认规则」固定在最上方，下面默认依次显示 Claude Code、Codex、Grok 和 Antigravity。点「添加」可勾选或取消当前 Router 支持的工具，清单显示最近 15 分钟的请求数。新勾选的工具排在末尾。已保存或草稿中有单独规则的工具始终显示，未选过的自动补在末尾。隐藏当前工具会回到默认规则。工具可拖动排序，选择和顺序按工具键数组保存在浏览器的 `localStorage`（`tokenswitch_router_model_hub_tools_v1`），不提交到 Router，也不影响请求识别和选路。

右侧编辑所选层。每条规则最多 20 个 Share（1 个首选和 19 个备选）。从可搜索的清单添加 Share，移出首项由下一项递补。「按顺序」和「均衡分配」都能调整队列。桌面可拖动行内非控件区域，触屏用把手，键盘聚焦把手后按上下方向键。点名次可移到最前。均衡时新会话优先分给会话最少的可用 Share，失败后按保存顺序尝试其余 Share。

「先用快到期的」按新会话的顺序显示队列，仍可增删 Share，关闭拖动和点名次置顶。切回「按顺序」时恢复手排顺序。通配规则先展示账号额度，转发时结合实际请求模型选择额度池。预览使用当前账号可见性判断。Owner、已生效的 ShareTo 或租客、已登录的免费 Share 用户可见明细。账号不可见时仅返回相对排位和有无到期信息，同时省略原始 `quota`。购买者自己的 `myQuota` 独立展示。

保存过规则后，可在「测试」旁打开「改动记录」，只恢复当前工具或默认规则，也可选择全部工具，核对草稿差异并点击保存后生效。

Agent 层按协议选择「沿用默认规则」或「单独设置」，切到单独设置时复制当前默认规则作为起点（不带入已失去权限的 Share），切回即删除本层该协议的规则；沿用时只读显示默认规则。页面显示的「现在走哪个 Share」由已配置队列、在线状态、`routeCooldowns[]` 和 `myQuota` 在浏览器内推算，不发起请求。离线和熔断原因优先显示。队列里没有可用目标时，页面会说明仍会试哪份 Share。它必须在线、额度未用完，且只因规则失败或账号登录失败而冷却。额度用完的 Share 不标为当前使用，扩容链接打开本人订阅。推荐队列按个人额度和官方窗口中最低的剩余比例比较，用完的排最后。规则变更留在草稿中，显式保存后生效，保存前可逐条撤销；可配置有权限但离线的 Share，不按健康颜色自动重排。后台只在页面可见时每 15 秒刷新授权元数据，焦点恢复和路由测试完成也触发刷新；它不重新取 API Key、不覆盖未保存草稿。远端 revision 变动时阻止旧草稿保存并要求显式重新加载；切换账号或权限失效立即清空该会话缓存。页面只展示 Router 的识别结果（见 9.6），不提供任何手动声明 Agent 的入口，接入说明一律使用标准入口。

`PUT` body 是 `{ expectedRevision, routes }`，整组 routes 在一个 Immediate 事务中原子替换；revision 不匹配返回 `409 model_routing_revision_conflict`，不会部分保存。最多 100 条。每条 route 可选 `strategy: "priority" | "balanced" | "expiring"`，缺省为 `priority`（回包同样省略缺省值）。迁移 0241 保留 0175 的 `strategy` 约束，`expiring` 写为 `priority` 加 `expiring_first=1`。旧规则默认值为 0，回退到旧版时到期策略按手排顺序执行。映射键固定为 `(appType, requestedModel)`，其中 `appType` 只允许 `claude | codex | gemini`，模型名 trim 后长度为 1–200、禁止控制字符并按 Unicode 字符串精确区分大小写。同一键只能指向一个 Share。

**Agent 层**——`PUT` body 可选携带 `agentLayers: [{agentKey, routes}]`。携带时整体替换全部 Agent 层（每个 `agentKey` 至多出现一次，未出现的 Agent 视为无规则；层对象带其他字段（如旧版的 `enabled`、`strict`）返回 400），与默认层在同一事务内保存；不携带时只替换默认层，Agent 层的规则、route ID 与熔断状态原样保留。每层规则沿用默认层的键、校验和 `*` 语义，每层最多 100 条，所有层合计最多 500 条。未知或重复的 `agentKey` 返回 `400 model_routing_agent_invalid` `{agentKey}`，超过上限返回 `400 model_routing_layer_limit` `{agentKey, limit}`（合计超限时 `agentKey` 为 null）。审计快照在存在 Agent 层时记录 `{routes, agentLayers}`，否则仍是旧的 routes 数组。

**规则改动记录** 使用 `GET /v1/me/model-routing/history`。只接受 Router 用户 Session，管理员也只能读取本人最近 100 份快照。未登录或使用普通 API Key 返回 401。唯一可选参数 `before` 为正整数版本号，只取更早的记录，非法、重复或未知参数返回 400。响应带 `Cache-Control: no-store`。

响应为 `{versions: [{revision, createdAt, routes, agentLayers}], next}`，按 `revision` 倒序返回保存后的完整规则。`routes` 和 `agentLayers` 沿用 PUT 的输入格式，只含 Share 编号，不含 Share 名称或用户邮箱。旧数组快照视为默认规则，`agentLayers` 为空数组。损坏的快照会跳过。每页最多 100 份，快照合计约 2 MiB，单份超限也会返回一份。还有更早的记录时，`next` 为本页最后一个版本号，下一页传 `before=<next>`，否则为 `null`。

恢复前须保存或撤销未保存的改动。页面从当前 `eligibleShares` 取名称，按接口过滤失效目标，允许保留同一条规则中已有的目标，但失效的备选不能升为首选。整条队列都无法恢复时保留该规则的现状。保存仍用当前 `expectedRevision` 提交 PUT。

`POST /v1/me/model-routing/resolve` 是只读演练：body `{agentKey?, appType, model}`，按 9.2 的同一套分层规则返回 `{agentKey, appType, model, revision, strict, matched, matchedLayer, inherited, routeId, ruleModel, matchedWildcard, candidates[], error}`，`strict` 为 true 表示该 Agent 层在此协议下有自己的规则、不使用默认层。`candidates[]` 给出每个目标的 `position` 与 `status`（`eligible` / `last_resort` / `offline` / `circuit_open` / `missing` / `app_unavailable` / `unauthorized`）；未命中时 `error` 为对应 9.3 错误（如 `user_model_route_not_configured`）。预览同时检查账号级与规则级熔断。仍在冷却或探测已被占用时一般返回 `circuit_open`。队列没有 `eligible` 时，只因规则级 `failure` 或账号级 `unauthorized` 而被跳过的在线目标返回 `last_resort`，试算标题显示其中第一份。任一级限流或离线都不适用。它不转发、不登记最近结果、不领取半开探测，也不触发 fail-closed 错误。`POST /v1/me/model-routing/test` 可选携带 `agentKey`，测试该 Agent 请求实际命中的规则，响应附 `agentKey`、`matchedLayer`、`inherited`。

`requestedModel` 另接受保留值 `*`，表示该 `appType` 下**用户显式声明的全量路由**：任何未被精确映射命中的模型名都转发到该 Share。每个 `appType` 至多一条 `*`（由 `(appType, requestedModel)` 唯一键天然保证），`*` 与精确映射共用同一份 100 条上限。除恰好等于 `*` 外，`requestedModel` 不得包含 `*` 字符——`gpt-*`、`*-turbo`、`a*b` 一律返回 `400 user_model_route_model_pattern_unsupported`。Router 不提供前缀、后缀、通配段或正则匹配，`*` 是全量路由的唯一表示法。每次有效替换保存完整审计快照，并按用户只保留最近 100 个 revision，避免控制面反复保存造成无界存储增长。

创建或改变目标时，Router 要求调用方当前对 Share 具备 Owner、active 且未过期的 canonical `role=shareto` grant，或 Share 已开启 `freeAccess`，同时目标必须绑定并开启所选 App。原封不动保留的旧映射允许随整组草稿保存，即使其 Share 已删除、权限已撤销或 App 已关闭；这是为了让用户删除或修复其他映射，不代表失效目标仍可调用。Share 删除不会级联删除映射。

只改备选、不改首选同样必须校验每个新增备选的权限和协议。已保存的失效备选可保留或删除，不阻塞其他映射修复，但不能被提升为新首选；实际转发始终重新校验访问权并跳过失效备选。

### 9.2 推理与模型列表

统一入口使用有调用权限的 Key，依次读取 `Authorization`、`x-api-key`、`x-goog-api-key`。每次请求和 WebSocket 每一轮都重新检查。网关跳过 Key 不可用的 Share，模型目录也按相同范围筛选。

```text
Authorization: Bearer <router-user-api-key>
x-api-key: <router-user-api-key>
x-goog-api-key: <router-user-api-key>
```

公开 `GET/HEAD /v1/healthz` 不要求 Key。除 CORS `OPTIONS` 外，其余统一入口能力必须先通过 API Key 鉴权：

Share 直连 Host 的公开模型 API 与模型列表也提供无 Cookie 的 Bearer CORS；合法 OPTIONS 预检不要求 Key、不调用上游、不计量、不计入无效鉴权。实际请求仍检查 API Key 和 Share ACL，推理请求另做配额和计费检查，成功和错误响应均带跨域头。该能力不覆盖 Router 管理接口、`/_ctl/**`、`/_share-router/**` 或 Client Web。连接弹窗经用户确认（可按账号和目标站点记住选择）后，用 URL fragment 把 Share Chat Completions 地址、当前用户 Key 和测试模型传给外部本地测试站；配套工具以独立临时会话导入，不自动保存或调用模型，历史凭证脱敏。安全边界和两端发布顺序见 `docs/share/share-local-test.md`。

| App | 统一 Host 允许的完整推理路径白名单 | requested model 来源 | 模型列表 |
|---|---|---|---|
| Claude | `POST /v1/messages`、`POST /v1/messages/count_tokens` | JSON body 的非空字符串 `model` | `GET /v1/models[/<id>]`，按下文选择 Claude |
| Codex/OpenAI | `POST /v1/responses`、`POST /v1/chat/completions`、`POST /v1/images/generations` | JSON body 的非空字符串 `model` | `GET /v1/models[/<id>]`，按下文选择 Codex |
| Gemini | `POST /v1beta/models/:model:{action}`、`POST /gemini/v1beta/models/:model:{action}`、`POST /gemini/v1/models/:model:{action}`、`POST /v1/models/:model:{action}`；`action` 仅允许 `generateContent`、`streamGenerateContent`、`countTokens`、`embedContent`、`batchEmbedContents` | URL 中 `/models/` 后、动作冒号前的模型段做 UTF-8 percent decode 后得到的非空值 | `GET /v1beta/models[/<id>]`、`/gemini/v1beta/models[/<id>]`、`/gemini/v1/models[/<id>]` 或选中 Gemini 的 `/v1/models[/<id>]` |

**模型列表和单个模型**适用于 Share 直连、统一入口和单通配转发。只处理 GET，末尾斜杠可省略。读取目录免费，不占 Router 的推理并发，不计入调用次数、首次使用和可用率。Key 的当日消费上限和 Share 的每日额度用完后仍可读目录。回退到 Client 时保留其授权、绑定和并发校验。

- 三个 Gemini 专用协议路径固定使用 Gemini。`/v1/models` 按顺序检查明确的 `app=claude|codex|gemini`、非空 `client_version`（Codex）、`anthropic-version` 或 `x-api-key`（Claude）、`x-goog-api-key`（Gemini）。仅凭请求头推断且直连 Share 只开了一种接口时，使用该接口。明确指定未开的接口仍返回 403。
- 没有提示时，直连优先使用已开启的 Codex，统一入口优先使用有有效规则的 Codex。没有 Codex 时，若只有一种接口可选就用它。其余情况按 Codex 检查，直连未开时返回 403，网关没有对应规则时返回 404。接口选择不改变 Agent 指纹识别或规则分层。单通配转发沿用统一入口选定的接口。
- Claude 返回 `data[].id/type/display_name/created_at`、`first_id`、`last_id` 和 `has_more=false`，同时提供 OpenAI 的 `object` 和 `owned_by`。Gemini 返回 `models[].name`（`models/<id>`）、`displayName`、`supportedGenerationMethods`，已知上限时带 `inputTokenLimit` 和 `outputTokenLimit`。Codex 的 OpenAI 列表保留原字段并补齐 `owned_by`、`created`。带版本号的 Codex 清单保持原格式。`/v1/models?app=claude` 和 `?app=gemini` 在没有上述请求头时也返回 OpenAI 列表，没有任何提示、按唯一接口选中 Gemini 时同样如此。
- `limit`、`before_id` 和 `pageSize` 不截断列表。首次返回全部可见模型，带 `after_id` 或 `pageToken` 时返回空列表，不发下一页令牌。未知参数忽略。在列表地址后追加 `/<id>` 可读单个对象，ID 按 UTF-8 百分号解码，允许 `/` 和 `%2F`。带 `:action` 的路径仍走原有动作处理。不存在、被屏蔽或不符合过滤规则的模型均返回对应协议的 `404 model_not_found`。

**工具里的地址**可以填 `https://api.<域名>` 或 Share 的直连地址。工具不会自己加 `/v1` 时，在相应地址后补 `/v1`。统一入口和 Share 直连都会在识别 Agent 前改正路径。路径只改一次，结果必须能唯一对应上表中的端点。Share 直连先确认主机属于 Share；已经是标准路径时不多做查询。

- 少写一个 `/v1` 时补上，多写一个时去掉。例如，`/messages` 和 `/v1/v1/messages` 都按 `/v1/messages` 处理。
- Gemini 的 `/v1/v1beta/models/…` 和 `/v1beta/v1beta/models/…` 都改成 `/v1beta/models/…`。`/models/<模型>:<动作>` 补上 `/v1beta`，模型列表和单个模型的 `/models`、`/models/<模型>` 补上 `/v1`。
- 端点名前重复的斜杠合并成一个，例如 `//v1/messages` 和 `/v1//messages`。模型名中的斜杠、百分号编码和查询参数原样保留。

上述表格是穷举白名单，不是示例或前缀匹配规则。即使某条路径可在 Share 直连入口使用，只要没有列在这里，也不能经统一 Host 转发。地址写法不影响 Agent 识别、选层、鉴权或计费。像 `/v1/v1/v1/messages`、`/anthropic/v1/messages` 这样的路径在统一入口仍返回 404，不转发，也不写入请求记录。

Share 直连改正不了且不属于直连白名单的路径不转发。GET 和 HEAD 仍返回原来的 404 `non-api-path`。其他方法返回 404 JSON，错误代码 `user_model_route_path_unsupported`，`details.path` 是请求路径。提示说明地址填 `https://<Share 主机>`；工具不会自己加 `/v1` 时，填 `https://<Share 主机>/v1`。`/anthropic/v1/messages` 在直连上也按这个规则返回 404。`/v1/v1/v1/messages`、`/v1/embeddings` 这类以 `/v1/` 开头但认不出接口的路径，仍返回 403。

白名单只收录 Client 已支持、网关能从请求中确定模型名的推理接口和辅助接口。网关用模型名选择 Share。

- Claude 的 `count_tokens` 从请求体的必填字段 `model` 取模型名。Gemini 的动作接口从路径取模型名。
- 不收录模型名可省略或无法提取的接口，例如审核、`multipart` 音频和图像编辑。
- 不收录 Share 的 Web 路径和 `/_share-router/**` 控制接口。

**Agent 识别**只使用客户端原生指纹。鉴权通过后，Router 根据协议、路径模板、允许读取的请求头值及其他头的存在性进行匹配。多条规则同时命中时标记冲突，Agent 为空。无匹配或冲突的请求使用默认层。

已知 `agentKey` 为 `claude-code`、`codex`、`grok`、`agy`、`opencode`、`pi`、`codebuddy`、`workbuddy`、`freehand`。OpenCode、pi 等工具的指纹与接入方式见[网关 Agent 专门路由](agent-routing.md)。FreeHand 只有 OpenAI 兼容请求（Responses、Chat Completions、模型列表）能按指纹识别。

Owner 模式为 `route` 时，唯一匹配的指纹选择对应 Agent 层。`observe` 只记录识别结果，识别成功时实时路径显示 `observed: true`。`off` 跳过检测。后两种模式均走默认层。管理接口的规则测试可选择目标层，生成的 curl 只请求标准网关入口。

Router 先从协议路径确定 App，再用 `(user_id, agent, app, requested model)` 在单次查询内取唯一目标。先按协议选层，层规则是固定的，没有开关：

- 该 Agent 层在此 App 下有任意规则：只用本层规则，不回退默认层；
- 该 Agent 层在此 App 下没有规则，或未识别 Agent：使用默认层。

选定的层内按 `requested_model` 精确相等的映射优先，其次是该 App 的 `*` 全量路由。Agent 层有规则却未命中时直接返回 404 且 `details.strict` 为 true。Agent 请求使用默认层时记为继承（`inherited`）。

优先级是静态的、一次查询即定终局的确定性选路，不是失败后的回退：高一级命中时低级不参与，未命中时也不存在“先试再退”的过程。各级都没有映射直接失败。

无论命中哪一级，转发给 Share 的模型名**恒等于**客户端请求的模型名——Router 不改写请求体中的 `model`，由目标 Share 自行决定固定上游或继续透传。除用户显式写入的 `*` 记录外，绝不做模型改写、系统推断的默认 Share、按在线状态选 Share、前缀/后缀/正则/大小写不敏感匹配。`*` 命中的请求与精确命中走完全相同的 Share 存在性、App 开启状态、用户 ACL 与活动路由校验，同样 fail closed。找到映射后仍在当前数据库快照中对队列里每个目标重新检查 Share 存在性、App 开启状态和用户 ACL，转发前再确认该目标 Share ID 的活动内存路由，最后把请求交给既有 `proxy_handler`（队列语义见下文“候选切换”）。后者会再次执行 Share edge ACL、并发、请求体限制、IngressContext、流式生命周期和响应清洗。

**候选切换（failover）**——每条路由可携带用户显式配置的有序目标队列（首选位置 0，备选位置 1..=19）。按队列顺序检查资格、模型禁用、熔断和隧道在线状态。首选与备选被删除、撤权或 App 关闭时均跳过，不授权列表外目标。尚未发出保活响应时，真实响应 401/403/408/429/500/502/503/504/520–524/529 可继续搜索后续候选，不包含 501/505。实际转发收到 2xx 响应头就锁定 Share。此后即使回答失败也不中途切换、不拼接、不重放。2xx 正文结果只影响之后的请求，不计入熔断，也不改变探测和重置。计算 Token 数（Claude `count_tokens`、Gemini `countTokens`）时照常切换 Share，响应不改变账号或规则的熔断状态，不占用冷却到期后的试探名额，也不计入站长的切换次数，隧道离线和额度耗尽仍照常记录。

**并发名额已满**——车主、被授权的人和长租买家发文本推理请求时，还有备选就马上换。只剩最后一份 Share 时，才排队等总并发名额。固定会话遇到 529 在原处重试时不排队。按日包月的买家有备选时仍最多等 2 秒再换。

只有 HTTP 409 且唯一的 `x-tokenswitch-error-code` 是 10.2 表中的五个并发错误码之一，才换下一份 Share。Router 和 Client 都在发往上游前拒绝，不启动切换计时。Share 总并发满时，如果 `x-tokenswitch-upstream-sent` 重复或不是 `0`，就不换。只看响应头，不读正文。缺少错误码或其他 409 直接返回。非流式和流式生图也在向工具发送响应头前切换。接手成功后，会话留在接手的 Share。

**没有这个模型**——统一网关实际转发推理请求后，只有 HTTP 400、403、404、422 且符合以下任一条件，才判为这份 Share 没有请求的模型。审核等请求级拒绝、额度用完和内置工具被拒仍按原规则处理。

- `error.code`、顶层 `code`、`error.subreason` 或 `x-tokenswitch-error-code` 等于 `invalid_model`、`model_not_found`、`model_not_supported`、`model_access_denied`、`model_not_in_accessible_catalog` 之一，且 `error.param` 缺省、为 `null` 或为 `model`。
- 400 的 `detail` 以 `model is not supported when using Codex with a ChatGPT account.` 结尾。
- 404 的 `error.type` 为 `not_found_error`，且 `error.message` 以 `model:` 开头。
- 404 的 `error.status` 为 `NOT_FOUND`，且 `error.message` 以 `models/` 开头并包含 `is not found for API version`。

**打不开这段对话**——统一网关实际转发推理请求后，只有 HTTP 400 且 `error.code`、顶层 `code` 或响应头 `x-tokenswitch-error-code` 等于 `invalid_encrypted_content` 或 `conversation_history_unreadable` 才切换。只认错误码，不看文字。两种拒绝同时命中时按打不开对话处理。

这两种拒绝共用一次正文读取。只读取没有 `Content-Encoding` 的 JSON 正文，最多 64 KiB，最多等 1 秒。超限、超时或读取出错时放弃判断，保留已读内容、错误和剩余流。其他文字不参与匹配。未命中时沿用原处理，普通 400、404、422 不换，普通 403 仍可换。

命中后只在当前精确规则或「其余模型」规则的队列里继续，沿用切换时限和候选检查。即使是 403，账号和规则两级熔断也都记中性，不因此排后。会话照常固定到接手成功的 Share。没有可用备选时按下文的队列结束规则返回响应。`invalid_encrypted_content` 仍提示用户新开一段对话，其他响应沿用原处理。直连单份 Share、按量继续和 Token 市场不受影响。

**额度用完**——HTTP 403 只有一个 `x-tokenswitch-error-code` 且值为 `value_quota_exhausted`，同时 `x-tokenswitch-upstream-sent` 缺省或为 `0` 时，照常尝试下一份 Share，账号和规则两级熔断均记中性。其他 403、429 和账号限额仍按原规则处理。只有其他 Share 都未能接手且没有一份并发名额已满或排队超时，才尝试已获授权的按量继续。

Router 按用户和 Share 在进程内记录 Client 的额度拒绝、网关已有的提前额度拒绝和因额度等待按量继续的尝试。断线引起的按量继续不记。记录只影响顺序，不能据此拒绝请求，也不按上报用量预判。记录最多 16384 条，定期清理，重启清空。

- 付费每日订阅记到下一个 UTC 零点。候选中有记录时，一次查询核对当前订阅编号和每日额度。订阅更换、失效或额度变化立即作废。
- 其他额度最多记 5 分钟，有更早的重置时间就提前失效。UTC 每天前 10 分钟收到的拒绝最多记 2 分钟。
- 拒绝之后实际发出的请求收到 2xx 时清除记录。此前已发出的请求即使较晚返回成功也不清除。计算 Token 数的请求不消耗额度，成功也不清除。

**队列顺序与会话粘性**——会话键只决定同一条规则里先用哪份 Share，不参与 Agent 识别、选层、鉴权或计费。目标返回 2xx 或重定向响应头后，同一会话优先使用这份 Share。切换成功后会话留在新的 Share，首选恢复也不主动切回。计算 Token 数时优先沿用会话已固定的 Share，即使换到备选也不会新建、更改或延长会话绑定。

**固定会话遇到过载**——会话已固定的 Share 排在第一位，队列里还有别的 Share 可试时，网关收到这份 Share 的 HTTP 529 后，最多在原处重试两次。这样，短暂过载恢复后，对话还能沿用原账号的缓存。优先顺序和均衡分配都适用。新会话、没有可用备选、请求没发到 Client、计算 Token 数、WebSocket、冷却探测、冷却中转发和已经发出保活 200 的请求都不这样重试。

从网关收到请求起，只有前 15 秒内可以重试。第一次等 1 秒，第二次等 3 秒，每次随机多等 0% 到 25%。如果 `Retry-After` 要求等得更久，就按它等待。超过 5 秒或带有 `x-should-retry: false` 时不在原处重试。等待期间不占用探测名额，工具断开就停止。等完重新检查会话、在线状态、冷却、模型禁用、维护和并发名额。如果另一条请求已把会话固定到别的 Share，就直接去那一份。原 Share 不能再发或两次重试后仍返回 529，就试下一份。收到其他状态码时按原有规则处理。

Router 先查请求头 `x-claude-code-session-id`、`claude-code-session-id`、`session_id`、`session-id`、`x-session-id`、`x-codex-session-id`、`x-conversation-id`、`conversation_id`。再查正文 `prompt_cache_key`、`conversation_id`、`metadata.session_id`、`metadata.sessionId` 和含 `_session_` 的 `metadata.user_id`。最后依次查请求头 `x-session-affinity`、`x-grok-session-id`、`x-grok-conv-id`。不采用 `x-client-request-id`。

没有标识且 `tools` 是非空数组时，取第一条带文字的用户消息。Messages 和 Chat Completions 查 `messages`，Responses 查 `input`（字符串直接用），Gemini 查 `contents`（省略角色也算用户）。只拼接文字，忽略系统提示、缓存标记、图片、文件和工具结果。`previous_response_id` 非空或 `thread.type` 为 `continue` 时不推算。标识和开头文字分别用不同前缀与用户 ID 一起做 SHA-256，不保存原文，也不写入日志。

同一用户的两段对话开头完全相同时，会优先用同一份 Share，不影响回答。工具若总用固定开头，对话会集中到一份，满了照常换下一份。压缩历史后如果开头变了，按新会话处理，此时缓存也要重写。

会话空闲 1 小时过期，停机时间也算在内。最多保留 16384 个会话，每用户最多 2048 个。达到用户上限先淘汰该用户最久未用的会话，否则达到总上限时淘汰全局最久未用的会话。保存规则时移除已删除的规则和目标对应的会话。

请求只访问内存。记录有变化时，后台每 30 秒最多原子替换一次 `data_dir/gateway-sessions.json`，文件权限为 `0600`。正常停止时等 HTTP 请求收尾再保存，强制停止可能丢失最近 30 秒的变更。文件只含版本号和每条记录的规则 ID、会话摘要（SHA-256 前 16 字节的十六进制）、内部用户 ID、Share ID 和最后使用时间（Unix 毫秒）。不保存会话原文、邮箱或 Key。

启动时只恢复用户与规则主人一致、Share 仍在该规则队列里的有效记录。未来时间按刚使用处理。按最后使用时间恢复顺序和每份 Share 的会话数，仍遵守两个上限。文件缺失、超过 8 MiB、不是普通文件、格式错误或版本未知时从空开始。单条记录损坏只跳过该条。读写失败不影响转发，写失败后下次再试。熔断、排后和额度记录仍在重启时清空。

`strategy: balanced` 时，新会话优先去活跃会话最少且未熔断的可用目标，并列时轮转。无法取得会话键的请求在可用目标间轮转。只把本次选中的目标提到队首。若需切换，其余目标仍按保存的相对顺序尝试。`priority` 时新会话从首选开始。

`strategy: expiring` 时，已固定的会话仍优先使用原目标。新会话和无会话请求按下列规则排列整个接续队列，无会话请求不轮转。

- 只用状态为 `ok`、最近 24 小时查询的账号额度（含空 scope）和匹配请求模型族的额度。已过期的额度忽略。百分比窗口相互嵌套，取长窗口中最晚的重置时间和该窗口剩余百分比。单独的 5 小时窗口无法确定作废时间。任一适用百分比窗口已用至少 95% 时标为快满，含 5 小时窗口。
- 每个 credits 包单独计算。剩余量须大于 0.5 credits 且大于整包的 0.5%。以 `resetsAt` 和 `expiresAt` 中较早的有效日期为准，忽略没有日期的包。选最早到期的一包及其剩余量。有长窗口重置时间时优先用长窗口。
- 可用目标中快满的排后。同组内有日期的排前，作废时间按小时向下取整，早的优先，同一小时按手排顺序。不可用目标按手排顺序附在后面。
- 仅在此策略、未固定且至少两个目标时，从只读连接批量读取额度。规则与修订号共同标识缓存，保存 30 秒，最多 1024 项。读取失败或等待超过 200 毫秒就沿用手排顺序。

先按会话粘性和规则策略排序，并将 WebSocket 续接限定在原目标。随后按正常、最近没答完、最近没有回应、额度用完的顺序分组。每组保留原有顺序，只有第一名变化才取消本次的粘性优先。只有一个目标或所有目标都被排后时保留原顺序。维护排后最后执行，优先级最高。

**最近没答完的 Share**——按规则 ID 和 Share 记录没答完和没有回应。两种情况只影响后续请求的顺序，其他目标离线、冷却或失败时仍可尝试它。

- **没答完**（`unfinished`）只看实际转发后收到 2xx 的请求。10 分钟内连续两次没答完才排后。上游报错、等待内容超时、协议错误、传输错误（含非流式正文中断）算没答完。Responses 和 Messages 流结束却没有结束事件也算没答完。
- 正常答完或收到明确的 `response.incomplete`（如达到输出上限）立即清零。工具断开、请求错误（含审核拦截、额度或并发限制）、取消、请求中断、达到最长时限和其他协议缺少结束事件均不加也不清。每次请求只记一次。计算 Token 数的请求和未经解压直接透传的事件流不参与。
- **没有回应**（`no_response`）只看实际转发的流式请求。上述流式文字请求还有可用备选时，默认等满120秒。最后一份默认由 Router 在第330秒兜底，原切换时限更长时按实际时限等。Client 的默认300秒首字时限通常先到。只有等满仍未收到响应头，且带有内部标记 `RouterHeaderTimeout`，才计一次。网关收到的正文小于 1 MiB 时一次就排后，达到 1 MiB 时可能是上传慢，10 分钟内两次才排后。非流式请求需要等完整回答，即使等满延长的响应头时限也不排后。首次发送前就耗尽等待预算、因探测或剩余预算缩短到不足120秒的等待、取消、隧道断开、上传失败以及 Client 或上游返回的 504 都不计入。工具先断开不计入这条记录，另按下面的规则处理。
- **到期试一次**只用于没有回应。到期后第一个实际发给该 Share 的请求占用试用机会，时长等于该次响应头等待时间，其间其他请求先用别的。占用到时自动失效，取消或断开无须释放。收到任何响应头就清除记录，之后的 2xx 正文按没答完的规则重新计算。计算 Token 数的请求既不占用试用机会，也不清除记录。超时前发出的请求即使迟到成功也不能清除记录。再次等满仍没有回应就重新排后。WebSocket 发出后没有回应时不重发，新一轮按新顺序选，带上文的续接留在原目标。
- **等不及先停止**只影响被停止的那段对话。上游还没发响应头时，即使 Router 已发保活注释，用户停止也算等不及。Router 按规则、Share 和会话记下这次停止，同一段对话之后先用别的 Share，备选答上后由会话粘性留在备选。其他对话、其他规则和其他用户的顺序都不变，也不写入「没有回应」记录、不动试用机会和熔断、不计入 Share 的失败数，规则页不显示。没有会话标识的请求不记。只记网关收到的正文小于 1 MiB 的流式请求，排除 Gemini 接口和计算 Token 数的请求。等待时间从发给这份 Share 时算起，不含排队。

  | 已等待 | 对这段对话的影响 |
  | --- | --- |
  | 不到 30 秒 | 不记 |
  | 满 30 秒，不到 60 秒 | 10 分钟内两次才排后 5 分钟 |
  | 满 60 秒 | 一次就排后 5 分钟 |

  同时断开多个子任务只算一次，第二次必须是在第一次记下之后才发出的请求。第一次短等待之后，这段对话只要从这份 Share 收到响应头就清掉。已排后的，只有排后之后发出的请求收到响应头才清掉。所有 Share 都要排后时保持原来的顺序，只有一份时照常发送。保存规则后旧请求不能再写入。最多 16384 项，重启清空。
- 两种原因首次排后均为 5 分钟，期间迟到的失败不续时。到期后再次发生，依次排后 10、20、30 分钟，最长 30 分钟。到期后一小时内没有新的结果就忘记这次退避。状态仅在当前进程保存，最多 16384 项，定期清理，重启清空。保存规则时同步移除已删除的规则和目标。`saved_route` 测试沿用同一流程。

**切换时限**——并发名额已满和排队超时都不启动计时。已经开始切换时，排队等名额的时间也扣掉。其他实际转发的回应首次触发切换时开始计时，后续候选共用一个响应头等待时间。在原 Share 重试时，从第一次收到 529 就开始计时。等待和重试都占用这段时间，换到备选时不重新计时。普通请求默认 120 秒。上述非流式 JSON 文字请求的首选很快失败时，备选共用延长后的响应头等待时间。每次转发只能用剩余时间。

上述流式文字请求还有可用备选时，响应头默认等120秒。离线、熔断、冷却、额度用完或没有这个模型的备选不算。并发名额暂时用满的备选仍然算。切换后按上面的规则决定要不要排队。遇到529要在原 Share 重试时，仍要求备选有空位。最后一份取原切换剩余时间与距第330秒的时间中较长的一个。比如首选用掉120秒，最后一份通常还能等210秒。排队和等重启不占这330秒。提前发200和注释不影响切换。

剩余不足 10 秒时不再转发，剩余目标记 `budget_exhausted`。流式请求小于 32 KiB 时，半开探测最多等待 30 秒。更大的请求需要先穿过隧道，沿用正常响应头时限，始终受本轮剩余时间限制。除上述判断模型拒绝所需的有限读取外，收到上游不可切换的响应头（包括 2xx）即锁定目标。流式正文中断不切换、不拼接、不重放。上游可能已经部分执行失败尝试，用量按实际 Share 链路计量。

实际转发后收到 HTTP 400 或 403、`x-tokenswitch-error-scope: request`，并且错误码为 `tokenswitch_devin_content_policy_blocked` 或 `tokenswitch_devin_tool_configuration_rejected` 时，Router 返回该 Share 的响应，记录请求级拒绝并将熔断结果记为中性。Claude Messages 对明确的请求拒绝使用 400，OpenAI 接口和旧版 Client 使用 403。模型权限错误 `tokenswitch_devin_model_access_denied`、原因未明的 `tokenswitch_devin_upstream_forbidden` 及账号会话失效的 `tokenswitch_devin_upstream_unauthenticated` 按各自的 403 或 401 执行候选切换。流已开始时，Router 在 Anthropic 和 OpenAI 错误终帧中识别同样的请求级信号，用于服务统计。

Router 到 Client 的连接断开、取消、隧道响应头超时、签名入口拒绝，以及 Client 标明的上传超时、读失败或解码失败，均不增减账号和规则两级失败计数。流式请求等满时限没有回应时，两级熔断仍记中性，按上面的规则排后。Client 通过内部头 `x-tokenswitch-internal-ingress-error` 标记上传阶段，公众请求无法注入该头。单独出现的上游 408、503、504 仍参与规则熔断。

熔断分两级。账号级按用户、协议和 Share ID 记录，同一用户同协议的所有规则共享。401 立即开启登录失败冷却（`unauthorized`）。账号级 429 带 `Retry-After` 时立即限流（`rate_limited`），不带时连续 3 次才开启。持续离线或路由已消失连续 3 次开启离线冷却（`offline`）。规则级按路由 ID 和 Share ID 记录，未列为中性的 403、408 和 5xx 连续 3 次开启失败冷却（`failure`），普通请求收到这些响应视为账号可达。普通成功响应两级都记成功。

同一请求在原 Share 重试时，熔断只按最后一次实际转发的结果记一次。中间的 529 记中性。如果等完不能再发，按最后一次 529 记一次规则级失败。

未实际转发的本地拒绝、除 401/403/408/429 外的请求侧 4xx，以及实际转发后标为 `busy` 或 `own_limit` 的名额或额度占用，两级都记中性。并发名额已满的 409（包括普通排队超时）和按日包月排队超时的 429 释放探测许可，继续尝试下一份。其他 409 不切换。额度暂被占用的 429（`value_quota_busy`）即使带 `Retry-After` 也不触发账号限流，切换、返回和按量继续条件不变。模型禁用在队列层跳过，底层再次检查。隧道已登记且重连未满 30 秒时跳过并保留探测机会。启动后 90 秒内，网关先试在线候选。没有可用目标且尚未转发时，最多等 15 秒，停机前在线的候选有一个回来就重新鉴权和选路。每个请求只等一次，等待不记熔断失败。

普通转发先检查账号级再检查规则级。任一级拒绝时先跳过，规则级仍拒绝时放回账号级探测许可。默认冷却 60 秒，`Retry-After` 支持秒数或 HTTP 日期，最长 1800 秒。到期只放一个半开探测，探测失败立即重新开启，按连续失败探测次数翻倍，最长 30 分钟，成功后清零。取消、超时或中性结果释放该次许可。会话已有健康粘性目标时不探测其他目标，粘性目标冷却中时按新会话重新分配。一个请求实际探测一份后，其他到期探测延至队尾，期间不占许可。离线或本地拒绝未实际发出，不占这一次。普通结果写入时在同一把锁内核对配置。规则级要求规则版本与目标仍然匹配，账号级要求该用户仍有规则列出该目标。保存规则不清除账号级状态。

**保活后不重发**——已经发出保活 200 后，Router 等满、连接断开或收到 408、429、5xx 等失败时就返回这次的错误，不再尝试备选、冷却中的 Share 或按量继续。只有明确未生成内容的拒绝仍按原规则处理，包括名额已满、排队、额度用完、没有这个模型或打不开对话。请求没有发到这份 Share（如转发前已断线）时，也照常试下一份。熔断仍按实际结果记账。

**没有其他 Share 可用时**，普通队列和延后探测都走完后，先按本次队列顺序尝试因规则级 `failure` 或账号级 `unauthorized` 而跳过的在线 Share，再考虑按量继续。任一级仍在按 `rate_limited` 或 `offline` 拒绝时都不转发，这一层到期且没有请求在探测后不再阻止。即使到期探测已被占用，并行请求也可以各自转发。这些转发不占探测许可，按本次请求的响应头时限等待，受剩余切换时间和保活后不重发规则限制。带上文 ID 的 WebSocket 续接只试原 Share，发出后不重放。`saved_route` 测试走同一队列。

这种转发收到 2xx 时只关闭发出时看到的冷却。两级分别比对冷却编号，写入时还要核对规则版本和目标。401、403、408、5xx、取消、隧道断开或响应头超时都不改变原冷却，也不累计退避。冷却到期后由正常探测照旧翻倍。发出前冷却已被其他请求关闭时，按普通转发记账。带明确等待时间的账号级 429 仍改记为 `rate_limited`。

**Claude OAuth 手动重置与统一入口**

- 对经过验证的 Share 推理请求，Client 可在 429 响应中附带内部头 `x-tokenswitch-internal-claude-limit`。共享窗口的格式为 `<5h|7d|both>:<observedMs>:<binding>`。本地拒绝沿用原始观测时间。`model` 表示由 Client 按实际模型或独立容量池冷却，`request` 表示请求权益受限。后两者在统一入口的两级熔断中均记为中性。Router 仅对 Claude 路由采用此分类，并从外部响应中剥离该头。缺失或无效的标记沿用普通 429 策略。
- Router 验证安装签名、Share 归属、描述版本和对应的 Claude OAuth 绑定。配额须可用，查询时间晚于重置，重置发起至签名最多 30 分钟。回执须覆盖被拒的所有共享窗口，对应 `5h`、`1w` 账号额度均须低于 100%。只有整批事务提交后，才将同一 Share、相同绑定、观测时间早于本次重置的账号限流提前转为半开。重复回执无法再次放行。认证、离线、其他窗口及独立规则冷却各自保留。
- 下一次符合条件的真实请求或 `saved_route` 测试可领取唯一探测许可。成功后关闭熔断，明确的账号限流、认证失败、离线或 403、408、5xx 等探测失败重新退避。请求级拒绝和被取消的探测不确认恢复。旧版缺少绑定或恢复证据时，保持原有冷却与到期探测。

内存熔断状态最多 16384 个键；纯成功请求不建记录。Closed 空闲一小时清除；Open/HalfOpen 必须空闲及冷却结束均满一小时，且无在途许可才可清除。每 10 分钟清理，满额先清过期键，不驱逐有效状态；仍满时新键暂不跟踪并限频告警。保存成功后只移除删除规则/移除目标的键，单纯调序保留；旧 revision 回包不能复活配置已移除的键：Router 在内存中记录每条规则当前 revision 与目标，结果按内存判定，不再查库。重启清空，跨实例不共享。

队列最多 20 个目标，`testCapabilities.maxAttempts` 为 20。已保存规则的测试总时限仍为 30 秒。除固定会话遇到 529 时的两次重试外，每个目标每次请求最多实际转发一次。普通转发和图像流式提交都在发送点记账。每次实际转发都写入 Share 请求记录和 LLM 指标，沿用同一尝试组，编号依次递增。

`attempts` 按实际执行顺序记录，每份 Share 只留一项。因本人收到的上游 429 而暂停、最终未尝试的 Share 记为 `outcome="breaker_open"`、`reason="rate_limited"`，没有转发状态码，不计一次转发。旧记录可能没有 `reason`。在原 Share 重试后，`retries` 表示额外转发的次数，没重试时省略。`durationMs` 从第一次发出算到最后一次收到响应，包含中间的等待。延后探测或冷却中转发时，移除原来的 `breaker_open`，在末尾记录 `response` 和真实状态码。时间不足时剩余目标记 `budget_exhausted`。

收到 2xx 或不可切换的响应（如普通 400）就直接返回。尚未发出保活响应时，普通队列、延后探测和冷却中的尝试都走完后，只要有一份并发名额已满或排队超时，就返回其中最后一份的响应，不转按量付费。后面的 502、限流、打不开对话或没有模型等可切换失败都不能盖掉它。并发 409 的状态码、响应头和正文原样保留。按日包月排队超时沿用原有的 429、`Retry-After: 5` 和拒绝汇总。

没有并发名额已满或排队超时时，已同意的按量继续仍按原条件优先处理，购买失败保留原来的拒绝提示。普通队列默认返回最后一次真实响应。冷却中转发得到可切换的失败时，默认保留已有的真实响应。若默认响应允许在 60 秒内重试，就保留它。原 Share 的 529 也参与选择。否则优先原样返回最近一份允许在 60 秒内重试的真实响应，包括冷却中转发得到的响应。请求记录的 Share 和位置随响应一起选取，`attempts` 和拒绝汇总仍按实际尝试顺序记录。

真实响应须来自上游，状态码为 408、429、500、502、503、504、520–524 或 529，没有 `x-should-retry: false`，且 `Retry-After` 缺省或不超过 60 秒。卖家登录失效、账号限额重置时间未知或超过 60 秒、断线、隧道中断和 Router 等待超时均不算。若没有这样的响应，但有在线 Share 因冷却跳过，剩余冷却不超过 60 秒且本次未发现卖家账号限额或登录失效，则按其中最短的等待返回冷却 503，记录中的 Share 和位置留空。两者都没有时沿用默认响应。以上选择不增加转发、等待或按量购买。

没有真实响应且仍有未禁用目标离线或限流时返回 503，只有模型禁用及资格失效时返回模型禁用 403，全部资格失效时保留首选原错误。精确规则耗尽不跨到 `*`。模型列表透传与旧版 primary 测试仍只用首选。

**上游限额提示**。网关只根据当前用户在这个协议下通过这份 Share 收到的 429 解释账号级限额。单份 Share 的首次拒绝和后续冷却都写明“X 已达到上游限额”。有时间就写预计恢复的 UTC 时间，否则写“上游没说什么时候恢复”。主人和直接受邀者已有的有效官方限额提示优先。买家的提示不引用卖家上报的账号信息。

统一网关命中规则后，只有本次所有失败都属于以下五种原因时才推荐其他 Share。判断覆盖全部尝试，包括汇总未列出的第四份及以后各份。只推荐当前用户拥有或获授权、支持该协议、现在可用且与某份失败 Share 同供应商的 Share。排除这条规则的首选和所有候选。其他失败、重启重连、没有合适的 Share 或查询超时均保留原提示。

网关和规则页都按 Share 上报的 `providerIdentity` 匹配供应商。双方的 `category` 都不能是 `custom`，且 `familyId` 必须相同。即使 `market_source` 的 `profile` 是 `codex.custom_http`，上报的官方身份仍可匹配。为兼容旧版，网关允许两边都缺少 `familyId` 时匹配，规则页会跳过缺少 `familyId` 的 Share。

| 失败原因 | 有推荐时的提示 |
| --- | --- |
| 上游限额 | 保留恢复时间或时间未知的说明，替换“查看状态” |
| 本人或受邀账号达到官方限额 | 保留恢复时间，替换“查看状态” |
| 卖家账号达到官方限额 | 保留退款说明。有“按量继续”时保留原文和链接，另起一行推荐，否则替换原链接 |
| 设备断线 | 保留断线及适用的按分钟退款说明，替换“换一份或查看状态”。主人调用自己的 Share 时写“你自己的设备断线了，这份 Share 连不上”，替换启动 Client 的建议 |
| 本人额度用完 | 保留扩容、调高上限或联系主人的原文和链接，另起一行推荐。全部 Share 额度用完时也这样处理 |

多份失败的汇总用推荐句替换“查看你的 Share”，保留原因和恢复时间。推荐句为“你的 claude-five 现在可用，打开链接加到规则里：URL”或“Your Share claude-five is available now. Add it to the rule: URL”。默认规则的链接为 `/gateway/?protocol=claude&add=claude-five`，命中工具单独规则时为 `/gateway/?protocol=claude&tool=claude-code&add=claude-five`。

推荐的 Share 子域名放在 `details.alternative`。替换时 `details.url` 和已有的 Codex 提示头使用新链接。另起一行时保留原来的 `details.url` 和提示头，新链接放在 `details.alternativeUrl`。没有推荐时不添加这两个推荐字段。

直连 Share 地址时，只有上游限额会提示另一份可用的 Share，例如“你的 claude-five 现在可用，可以改用它的地址。查看你的 Share：URL”。链接仍指向原状态页，不含 `add`，也不要求用户修改规则。

`add` 只给网关页面提供一个优先推荐的子域名，限 1 到 63 个 ASCII 字母、数字或连字符。Codex 提示头里的链接若超过 240 字节，先完整去掉 `&add=…`，正文和 `details.url` 保留完整链接。登录并加载规则后，页面定位到相应工具和接口，展开有 Share 但都不可用的规则，滚到提示处，清除 `protocol`、`tool` 和 `add`。每条规则按当前草稿独立判断，有一份还能回答就不提示。页面只从本人拥有或获授权、支持该接口且在线的 Share 中推荐，排除已在该规则中、冷却、本人额度用完、维护和自定义来源的 Share，供应商的 `familyId` 须与规则中的某一份相同。符合条件时优先推荐链接指定的那份，否则静默忽略，依次按回答模型相同、剩余额度多、名字靠前选择。

打开链接保留已有草稿和规则版本。点“加到后面”才把推荐的 Share 追加到草稿。沿用默认规则的工具显示“加到默认规则”，保存后所有沿用该规则的工具都会受影响。只有用户保存后改动才生效，网关不会自动使用规则外的 Share。

多份 Share 逐项说明原因，例如“studio-pro 达到上游限额；grok-heavy 断线”。规则失败仍写“暂时不可用”。最多列出前三份，更多时附总数，只补充最终回复对应 Share 的恢复时间。最终为上游 429 时保留原协议的错误结构，原消息脱敏后放到 `details.upstreamMessage`。并发占满、排队超时等忙碌回复、等待不超过 60 秒的上游回复、非 JSON 和流式正文原样保留。已用 SSE 注释发出 200 后才收到的 JSON 拒绝，由原协议的错误事件带出提示。

**限额加断线时让 Codex 停下**。Codex 对 503 共请求 30 次，每次按 `Retry-After: 5` 等待，约两分半后才显示原因，而且不认 `x-should-retry: false`。统一网关识别到 Codex 且使用 Responses 接口时，如果规则里每份 Share 都短时间用不了，就把最终的 503 改为只有限额时用的 `429 usage_limit_reached`，附 `x-codex-promo-message`，不带 `Retry-After`。断线的 Share 可能比限额先恢复，所以也不带 `error.resets_at`。Codex 收到后立即停下并显示原因和推荐。条件是规则里只有下面两种 Share，且两种都有：

- 因上游限额在冷却，恢复时间在 60 秒以后；没给恢复时间的，剩余冷却超过 60 秒。
- 隧道已连续断开至少 120 秒。

每次请求都重新判断。刚断线、断线后连上又断、Router 刚启动、隧道状态不明，或有一份因其他原因不可用，都保留 `503` 和 `Retry-After: 5`。断线的 Share 在 120 秒内回来时，Codex 会自动继续。未识别的工具不变。只改发给 Codex 的回复：选路、冷却、健康判断和计费不变，请求记录仍是 `503`，错误代码和正文文字不变。

**整条规则短时间用不了时让 Claude Code 和 OpenCode 停下**。规则里每份 Share 都满足上面两类条件之一，且至少一份隧道已连续断开至少 120 秒时，也包括整条规则只有一份已断线 Share 的情况，统一网关给最终的 503 带上内部定局标记。Claude Code 调用 `POST /v1/messages` 时仍收到 503 和原正文，但去掉 `Retry-After` 并加 `x-should-retry: false`；它立即停下并显示原因。OpenCode 不认这个头且会重试每个 503，因此它发起推理时改用现有的 400 `invalid_request_error` 改写，正文文字、错误代码和 `details` 保留。只有断线、没有上游限额的 Codex 请求不变，避免误显示用量限额。只改发给这两种工具的回复：请求记录仍是 `503`，选路、冷却、健康判断和计费不变。买家开了按量续用、这次向 Token 市场购买却没有成功时，Codex、Claude Code 和 OpenCode 都不提前停下，仍收到 `503` 和 `Retry-After: 5`。

冷却仍按原来的时长和顺序重试。网关单独记住上游 `Retry-After` 给出的恢复时间，不受 30 分钟冷却上限影响。再次尝试收到 429 时，有新时间就更新，没给时间就保留尚未到期的旧时间。成功或改为其他原因后清除。冷却回复仍为 `503 user_model_route_target_unavailable`，时间已知时附 `details.resumesAt`（Unix 毫秒），`details.retryAfterSeconds` 和 `Retry-After` 取剩余冷却和距恢复时间的较大值。已知恢复时间超过 60 秒时附 `x-should-retry: false`，未知时不附。Responses 沿用原有协议，短等待保留 503 和 `Retry-After`，长等待返回 429、`error.type=usage_limit_reached` 和包含 Share 名称的 `x-codex-promo-message`，已知时间时 `error.resets_at` 用 Unix 秒。WebSocket 首条错误沿用同一提示。

实时 metrics 可选导出 `modelRouteFailoverTotal` 与 `modelRouteFailoverWindowCount`；后者为实例内最近约 10 分钟的一秒桶有界窗口。可切换失败后，实际向另一份 Share 发出请求才计一次切换。在同一份 Share 上重试不增加切换次数，也不计入切换告警。并发名额已满和排队超时不算失败，换下一份不计入；资格失效、模型禁用、熔断或离线跳过不增加计数。它不保证备选成功，continuedSearch 仍独立表示继续搜索事实。窗口达到 20 次产生 Router Owner 聚合告警（15 分钟防抖），不含用户/Share/模型；恢复仅表示滚动窗口低于阈值。历史 metrics 没有该进程计数字段，显示未知。转发尝试的最终服务结果另按上述管理端 LLM 指标统计。

模型列表分两种模式，取决于该用户在该 App 下的路由配置形态。这里的“配置形态”指该请求所属 Agent 的**有效规则集**：该 Agent 层在此 App 下有任意规则时只含本层规则；否则（含未识别 Agent）为默认层该 App 下的全部规则。

**有效规则集为空**时（例如刚获授权、从未配置模型路由的用户），这个入口在该 App 上没有任何可路由目标。模型列表不返回空列表，而是返回与推理相同的 `404 user_model_route_not_configured`，`details` 含 `appType`（按 Agent 层选路时另含 `agentKey` 与 `strict`），不含 `requestedModel`。空的 200 列表会让 Codex 等 CLI 只报“没有可用模型”，无从判断原因。用户拥有 Share 授权不会产生隐式路由，直连该 Share 的模型列表不受影响。

推理或模型列表返回上述 404 时，若用户有权选择该协议的 Share，`details.eligibleShares` 给出数量，`message` 引导用户到站点的 `/gateway/` 配置规则。数量按协议绑定和访问权限统计，不要求此刻在线，也不表示某个模型一定可用。没有可选 Share 时保留原文并省略该字段。

[每日订阅](../share-market/daily-quota.md#接入与首次请求)的「统一地址」取自 `GET /v1/me/model-routing` 返回的 `apiBaseUrl`。买家点加入或确认合用后，页面通过原有 PUT 提交 `expectedRevision` 和完整默认层 `routes`，仅追加对应协议的 `*` 目标，省略 `agentLayers`。发生版本冲突时基于新版本重算并重试一次。该入口不改变精确匹配、会话粘滞或故障转移顺序。

**透传模式**——当该 App 下**有且仅有**一条 `*` 全量路由（没有任何精确路由），且该目标 Share 通过与上一段**完全相同**的实时校验时，这个入口在该 App 上就是目标 Share 的纯转发层。此时模型列表请求按推理请求同样的方式改写 Host 并交给 `proxy_handler`，按第 8.4 节读取目标 Share 的真实目录，并应用 Router 模型限制。客户端因此拿到与直连该 Share 完全一致的响应，包括供应商自有字段。目标 Share 离线或隧道重连时，返回的错误也与直连该 Share 时一致。

Codex CLI 在模型目录 URL 上追加非空的 `client_version`，通过 `models[].slug` 选择模型。生成的连接配置显式指定与推理同源、同协议路径的 `model_catalog_url`，例如 `https://<统一入口>/v1/models`。连接示例使用 `web_search = "disabled"`，纯文本 Share 可直接完成 CLI 请求。需要托管搜索时，可在 Share 已授权该能力后启用。单通配可获得绑定 Share 按策略发布的菜单。直连 Share 的地址为 `https://<Share 主机>/v1/models`。省略版本的 OpenAI SDK 请求仍读取 `data[].id`。

**合成模式**——其余所有情况（存在精确路由，或没有 `*` 路由，或 `*` 目标未通过实时校验）。此时没有任何单一上游能代表这个入口，Router 使用供应商兼容 envelope，按下列规则枚举并去重后按名称升序：

1. 对于精确路由，有合格目标时，至少一个目标的已发布供应商规则与历史 Share 限制同时允许该 ID，目录才收录它。暂无合格目标时保留用户自己配置的名称。
2. 对于 `*` 路由，合并首选和备选中所有合格 Share 的成功或降级探测模型，各自按供应商规则和历史限制裁剪。已配置精确路由的 ID 始终由精确路由决定。

保留值 `*` **绝不出现在模型列表中**——它不是可调用的模型名，客户端不得将其选中。第 1 类是用户自己写下的字符串，不泄漏任何信息；第 2 类属于目标 Share，因此撤权、关闭该 App 或删除 Share 后必须立即从列表中消失。第 2 类同时是尽力而为：目标从未被探测时该部分为空，列表可能只含第 1 类甚至为空，这不是错误，也不影响 `*` 路由对任意模型名的实际转发能力。合成模式下的列表不汇总 Share 的完整上游 catalog，也不代表目标此刻在线。

Codex 目录请求带非空 `client_version` 时，透传模式将原查询交给绑定的 Share。合成模式将同一可见模型集合返回为 Codex CLI 需要的 `models`，以 `slug` 表示模型名。合成条目采用标准 Responses 能力。普通 Codex 模型列表使用 OpenAI 的 `data` 结构。

两种模式下真正调用都始终按上一段重新校验并 fail closed。模式的选择只取决于路由配置形态，不取决于目标此刻是否在线——透传模式不会因为目标离线就退回合成模式，否则同一份配置会因为上游抖动而返回两种语义不同的列表。

选中 Share 后，请求与直连走同一 Share 数据路径。Server 和日志不获得独立的“统一入口资源”身份；请求记录、usage、并发、地图归因、模型健康、限额及市场账务仍落在目标 Share。首页地图和 Share 侧边栏因此保持 Share 粒度。

### 9.3 错误、Host 隔离与 CORS

统一入口的错误 JSON 保留顶层 `message`、`code` 和 `details`，响应带 `x-share-router-error: true`。路由选择层同时提供 OpenAI 兼容的 `error.message`、`error.type` 和 `error.code`。目标 Share 一旦选中，真实上游响应和既有 Share 本地错误继续按第 10.2 节原样返回。

为让工具立即显示拒绝原因，Router 只在发出回复前按唯一匹配的工具指纹调整明确拒绝。统一入口和直连 Share 使用相同规则。

- Codex 调用 `POST /v1/responses` 或其 `/compact` 接口时收到 400 和原 `message` 纯文本。Responses WebSocket 握手探测（`Probe`）遇到明确拒绝的 401、403、429 时也这样返回，例如 Key 错误、没有使用权或 Key 达到每日上限。普通 GET、成功升级的 101 和连接数上限的空正文 429 照旧。升级后，只有本轮尚未发出事件时才将拒绝事件的 `status` 改为 400。
- OpenCode 发起推理时，Router 只将带 `x-should-retry: false` 的明确拒绝 429、503 改为 400。503 还须带超过 60 秒的 `Retry-After`。Responses、Chat Completions 和 Anthropic Messages 同时将 JSON 的 `error.type` 改为 `invalid_request_error`，避免工具按原错误类型继续重试。Gemini 错误没有 `type` 时将 `error.status` 改为 `INVALID_ARGUMENT`，数字 `error.code` 改为 400。其余字段和值均保留，包括顶层 `type`、`code`、`message` 和 `details`。缺少 `error` 对象、错误类型不是字符串或缺少对应协议所需字段时，整条回复照旧。整条规则短时间用不了且至少一份断线时，最终 503 不按上述等待条件判断，同样按上一段改为 400。
- Claude Code 调用 `POST /v1/messages` 时，Router 对自己生成且带 `x-should-retry: false` 的明确拒绝只把 404 改为 403，让工具显示原提示，正文和全部响应头保持原样。整条规则短时间用不了且至少一份断线时，最终 503 按上一段保留状态码和正文，只去掉 `Retry-After` 并加 `x-should-retry: false`。

Codex 和 OpenCode 改写正文时去掉 `Retry-After` 和旧的 `Content-Length`，保留错误码头。Token 市场只处理 Codex 买家的 401、402、403。指纹未知或冲突、检测关闭时的回复均保持原样。上游原始回复、60 秒以内的限流、并发占满、排队超时、不符合上述条件的离线、卖家账号登录失效及已发保活的回复也照旧。请求记录、统计和熔断仍用原状态码。

统一入口、直连 Share 和 Token Market 的密钥错误都提供 `error.message`。统一入口另带 `details: {}`。OpenAI 返回 `error.type`（`authentication_error` 或 `rate_limit_error`）、`error.code` 和 `param: null`。Messages 返回顶层 `type: "error"` 以及相同的错误类型和代码。Gemini 的 `/v1beta/` 路径返回数字 `error.code` 和 `error.status`（`UNAUTHENTICATED` 或 `RESOURCE_EXHAUSTED`），稳定字符串代码仍在顶层。

密钥错误响应带 `Cache-Control: no-store`、`x-share-router-error: true`、`x-tokenswitch-error-scope: router`，以及与顶层代码相同的 `x-tokenswitch-error-code`。直连 Share 还保留 `x-share-router-error-reason`，缺少密钥时为 `missing-router-api-token`，其余为 `invalid-router-api-token`。账户密钥见 `/account/security/`，市场密钥见 `/token-market/`。

| HTTP | 稳定 code | 条件 |
|---:|---|---|
| 401 | `api_key_missing` | 缺少 API Key，不消耗查验额度 |
| 401 | `api_key_ambiguous` | 仅 Token Market，发送了多个凭据头或同一头重复出现 |
| 401 | `api_key_wrong_type` | 市场密钥和账户或 Share 密钥用错入口 |
| 401 | `api_key_expired` | Key 已到期 / Key expired |
| 403 | `api_key_share_restricted` | 直连目标或网关整个队列超出可用范围 / No allowed Share for this request |
| 429 | `api_key_daily_limit` | 到达每天上限，`details.resetAtMs` 为下次 UTC 零点。停止自动重试 / Daily limit reached. Wait until the UTC reset. |
| 401 | `api_key_revoked` | 密钥哈希精确命中已撤销记录 |
| 401 | `api_key_invalid` | 其他无效凭据，包括已被覆盖、无法再匹配的旧密钥 |
| 429 | `api_key_attempts_limited` | 同一地址的不同错误密钥耗尽查验额度。陌生密钥按 `Retry-After: 3` 重试，过去一小时成功且仍在缓存的密钥继续正常查验。见[限流与封禁手册](../operations/runbook-share-client-bans.md) |
| 403 | `user_api_token_scope_forbidden` | 统一入口的账户 Key 没有调用权限 |
| 404 | `user_model_route_path_unsupported` | 网关没有这个地址。提示会显示路径的前 80 个字符，不含查询参数，并建议把工具里的地址填成网关入口。工具不会自己加 `/v1` 时，填网关入口加 `/v1`。提示按 `Accept-Language` 显示中文或英文，未指定时同时显示英文和中文。`details.path` 保留完整路径。 |
| 405 | `user_model_route_method_not_allowed` | 推理路径不是 POST |
| 408 | `user_model_route_request_body_timeout` | 请求体读取超时 |
| 413 | `user_model_route_request_body_too_large` | 命中 Router 对应请求体上限 |
| 400 | `user_model_route_request_body_read_error` / `user_model_route_request_body_invalid_content_length` | 请求体截断、读取失败或长度不符，不伪装成 413 |
| 400 | `user_model_route_request_body_invalid_content_encoding` | 压缩数据损坏或超过允许的解压窗口 |
| 415 | `user_model_route_request_body_unsupported_content_encoding` | 需要检查 JSON 时遇到不支持或多层 Content-Encoding |
| 503 | `user_model_route_request_body_memory_budget_exhausted` / `user_model_route_request_body_decode_capacity_exhausted` / `user_model_route_request_body_decode_timeout` | Router 入口资源不足或解压超过预算，附 `Retry-After: 1`；不得归因 Share、切账号或触发其熔断 |
| 422 | `user_model_route_model_required` | 无法取得非空 requested model |
| 400 | `user_model_route_model_pattern_unsupported` | 配置的模型名含 `*` 但不等于 `*`；Router 不支持模式匹配 |
| 404 | `user_model_route_not_configured` | 按 9.2 的分层顺序都没有映射，或模型列表请求时该 App 的有效规则集为空。`details` 含 `appType`，推理请求另含 `requestedModel`；按 Agent 层选路时另含 `agentKey` 与 `strict`（该 Agent 层在此协议下有规则却未命中时为 true）。有可选 Share 时另含数量 `eligibleShares` 和指向网关页的消息 |
| 403 | `share_requested_model_blocked` | 队列中所有未失效目标都禁用了该模型，且没有离线或熔断的目标 |
| 403 | `user_model_route_unauthorized` | 首选的用户权限已失效，且所有备选也都失效；只要有一个目标仍有资格就不返回该错误 |
| 409 | `user_model_route_app_unavailable` | 首选不再绑定或开启该 App，且所有备选也都失效 |
| 503 | `user_model_route_target_unavailable` | 首选 Share 已删除且所有备选失效，或剩余可选目标都离线或限流且没有可返回的真实响应。没有可在 60 秒内重试的真实响应时，符合上述短冷却条件的 Share 也可触发此错误。仅有规则失败或账号登录失败冷却的在线目标仍会尝试。有熔断记录时附 `Retry-After`，`details` 提供 `reason=breaker_open`、`scope`、`cause`、`window`、`targetShareId` 与 `retryAfterSeconds`。按最早可重试的候选计算，最少 1 秒。车主和车主直接授权的人（不含市场买家）遇到官方限额用完而冷却的在线 Share 时，提示会写明限额用完和预计恢复时间，`details.resumesAt` 为该时间的 Unix 毫秒数。`Retry-After` 取恢复时间与冷却结束时间中较晚的一个，超过 60 秒时附 `x-should-retry: false`。恢复时间未知时只说明限额用完，等待时间仍按冷却计算。 |

Host 判断必须精确匹配 `api.<tunnel_domain>`（含配置中的端口语义），`nested.api...`、后缀拼接域名或不同端口都不能进入该分支。该 host 不提供 Dashboard、Session 控制面、Share Web、Client Web、`/_ctl/*` 或 `/_share-router/*`；未知路径不得落回静态 UI/catch-all。

所有统一入口实际响应带 `Access-Control-Allow-Origin: *`、`Cache-Control: no-store` 并暴露公开 request/error headers。`OPTIONS` 无需 Key，返回 `204`、`GET, POST, OPTIONS`，并回显浏览器请求的 `Access-Control-Request-Headers`；不启用 credentialed cookies。DNS/证书必须覆盖 `api.<tunnel_domain>`，部署约束见 [README.md](../../README.md)。

入口请求体由统一 collector 读取一次并复用于模型路由、模型封禁检查和转发。默认首字节/有效数据空闲/上传总时限分别为 30/30/300 秒；旧 `REQUEST_BODY_TIMEOUT_SECS` 仍是总时限别名，新 `REQUEST_BODY_MAX_DURATION_SECS` 优先。入口错误的 `details.phase` 区分 `first_byte_timeout`、`idle_timeout`、`hard_timeout` 等；`requestId` 与响应 `x-tokenswitch-ingress-request-id` 对应，`upstreamSent: false` 表示尚未发送到 Share。

需要读取 JSON model/stream 时支持单层 `gzip`、`deflate`（zlib）和 `zstd` 的有界检查视图，保留原始 wire bytes、Content-Encoding、Content-Length 参与转发和 IngressContext 签名；图片 stream 提交沿用显式 JSON 重写路径，对重写后的内容签名。HTTP/1.x 对未读完 body 的早退响应关闭连接；HTTP/2 不发送 `Connection: close`，不关闭其他流。升级、观测及验收说明见 [入口上传超时运行手册](../operations/runbook-ingress-body-timeouts.md)。


#### Share 直连与统一入口的拒绝提示

编程工具读 `error.message` 即可看到原因和下一步。HTTP 响应按 OpenAI、Anthropic 或 Gemini 的格式返回，顶层保留 `code` 和 `message`。`details.url` 是完整网址。公开在售、本人拥有、获准使用或买过的 Share 可带 `details.shareName`，值为子域名。Responses WebSocket 在原有错误帧中返回相同提示。`Accept-Language` 以 `zh` 或 `en` 开头时只返回对应语言，其他情况在同一行先写英文再写中文。

| HTTP | 错误代码 | 原因和下一步 |
|---|---|---|
| 504 | `share_response_timeout` | Router 等满响应头时限。显示 Share、这次的等待上限和可能产生用量的提醒，链接到「我的 Share」。保留原因头 `upstream-response-header-timeout`。已发保活 200 时只在正文中返回错误。 |
| 403 | `share_subscription_ended` | 订阅已结束，显示 UTC 日期。仍在售时打开该 Share，否则打开 Share 市场。 |
| 403 | `share_trial_ended` | 试用已结束，前往购买。 |
| 403 | `share_app_mismatch` | 请求接口与 Share 支持的接口不同。在「我的 Share」查看接入方法。 |
| 403 | `share_rented_whole` | Share 被整租，去市场选其他 Share。 |
| 403 | `share_not_purchased` | 没有使用权。仅公开在售时链接到该 Share。未购买的私有 Share 只提示没有使用权。 |
| 403 | `value_quota_exhausted` | 额度用完。保留原始 `details.resetsAt`。每天额度订阅可直接打开该订阅扩容。自设上限和受邀使用的提示见下文。 |
| 403 | `SHARE_CAPABILITY_DISABLED` | 请求带了网页搜索、生图等内置工具，而这份 Share 没有开放。含联网搜索的每日额度可直接使用搜索，仍不含生图。这时提示只说明其他工具不可用，不再让买家关掉搜索。未开放搜索时，Codex 默认每次都带网页搜索，提示在 `config.toml` 加 `web_search = "disabled"`，其他工具提示关掉内置工具。 |
| 503 | `share_account_unavailable` | 买家已通过鉴权，卖家账号暂时不可用且未接上按量继续。中断成立前带 `Retry-After: 5`，成立后带 `x-should-retry: false`。仅付费按日订阅显示退款和接续设置链接。 |
| 503 或 403 | `share_offline` | 重启重连超时或等待已满返回 503。平时卖家设备断线，每天额度订阅显示按分钟退款说明和订阅链接。主人调用自己的 Share 时，提示在自己的机器上启动 Client，不提退款，链接打开首页上的这份 Share。带每日上限的 Key 仍返回 403。 |
| 404 | `share_address_unknown` | 地址写错或 Share 已删除，打开「我的 Share」核对。 |
| 404 | `user_model_route_not_configured` | 有可用 Share 时提示到统一网关配规则。若 `details.strict` 为 true，提示该工具的单独规则未包含这个模型，可以补上模型或沿用默认规则。没有可用 Share 时提示去市场购买，最近 30 天有同接口订阅结束时显示名称和日期。 |

只有每天额度订阅沿用原提示，显示当天额度、UTC 时分和扩容链接。所有没有每天额度的用户（包括试用用户、整租用户和市场租客）都能看到完整的 UTC 重置日期和时间，例如「demo 的额度已用完，2027-01-06 01:39 UTC 重置（还有 5 天 2 小时）。」剩余时间满 24 小时显示天和小时，不满 24 小时显示小时和分钟。已到重置时间只写日期和时间，未提供重置时间就省略整段时间说明。

- 车主看到「这是你给自己设的上限，可以调高」，手动受邀用户看到「需要更多额度，请联系主人」。已结束的试用、订阅或租约不影响这两种身份的提示。两种提示都把 `/?limits=<Share 编号>` 的完整网址单独放在下一行。编号不合规时沿用原链接。
- 首页确认 `limits` 有效且用户未登录时，自动打开一次登录框，关闭后保留参数。登录并加载 Share 列表后定位卡片。仅 `canManage` 为真时打开设置并滚到用户上限。找不到卡片时显示原有提示。处理后移除 `limits`，刷新或后退不会再次弹出设置。
- 没有每天额度且订阅、试用或租约尚未结束时，提示仍以「查看状态」或「View status.」结尾，原链接紧随其后，不换行。没有授权或无法判断身份时也提示「查看状态」。

尚未发出保活响应时，这些响应保留原有的 `x-share-router-error` 和 `x-share-router-error-reason`，带 `x-tokenswitch-error-code`、`x-tokenswitch-error-scope: share` 和 `Cache-Control: no-store`。除断线、卖家账号暂时不可用和等待响应头超时外还带 `x-should-retry: false`。统一入口已配置的目标失效时沿用上表中的路由状态和错误代码。全部尝试都因额度用完而失败时，沿用最后一份的额度提示、重置时间和对应链接。其他多份 Share 均失败的情况最多列出三份及各自原因，并链接到「我的 Share」。路由和按量续用结束后才生成提示。除额度错误和 `SHARE_CAPABILITY_DISABLED` 外，有效订阅买家遇到卖家侧 401 或 Client 同时报告账号认证失败的 403 时，Router 也会改写响应，不转发上游原文和响应头。买家 Key 错误、身份要求、滥用拦截、入口签名错误、模型限制、内容审核、工具权限和买家额度仍按原规则处理。其他上游错误在保活前原样返回。保活后保留符合该协议的错误 JSON，纯文本等其他格式改为该协议的错误提示。卖家错误记录保留脱敏后的原始响应。

### 9.4 模型路由测试与最近结果

Share 卡片与「连接」中的 `gatewayCooldowns[]` 只显示当前登录用户对可连接 Share 的统一入口熔断冷却，字段与 `routeCooldowns[]` 相同，不含 `unfinished` 和 `no_response`。「连接」模型测试直接访问 Share，成功仅说明所测模型的直连可用。要验证 Claude Code 使用的规则和熔断状态，可选择相同 Agent、协议和模型执行 `saved_route` 测试。

`GET /v1/me/model-routing` 通过 `testCapabilities` 协商测试能力。没有能力字段时，前端仅发送旧的 `{appType, requestedModel}` 首选测试请求，不自动降级或重放诊断请求。`POST /v1/me/model-routing/test` 的 `mode` 缺省为 `primary`；`saved_route` 必须带 `expectedRevision`，并与生产请求共用候选执行器和熔断状态。版本校验和选路读取同一快照，冲突返回外层 409，不调用上游。saved_route 每用户每实例 60 秒最多 3 次，限流返回 429 和 `Retry-After`，最多保留 4096 个窗口。

旧两字段 primary 请求（无 `mode`、无 `expectedRevision`）的所有带错误码的失败——包括 403/404/409/503 选路错误和响应头超时——仍沿用旧形状：外层 200、`success=false`、`code` 为原错误码（超时为 `user_model_route_test_timeout`）。saved_route 或携带 `expectedRevision` 的 primary 按下表返回外层状态。GET 与 PUT `/v1/me/model-routing` 响应都带 `Cache-Control: no-store`。诊断限流在 Key 读取及请求构造成功后、候选执行前占用；开始执行后的失败不退额度。

新形状测试请求（saved_route，或带 `expectedRevision` 的 primary）的外层错误：

| HTTP | code | 场景 |
|---|---|---|
| 422 | — | `saved_route` 缺少 `expectedRevision` |
| 409 | `model_routing_revision_conflict` | 已保存 revision 与 `expectedRevision` 不一致；`details` 含两者，不调用上游 |
| 429 | — | saved_route 诊断限流，附 `Retry-After` |
| 504 | `user_model_route_test_timeout` | 30 秒总时限内未拿到响应头；`details.incomplete`、`details.mayHaveUsage` 为 true |
| 403/404/409/503 | 同 9.3 推理错误表 | 选路失败；primary 模式报告首选自身的错误 |

测试使用正常用户 Key，正常计量；三个协议都设置 32 个输出 token 上限，这不是总用量或费用上限。测试从 API 执行开始共享 30 秒绝对 deadline，覆盖认证与用户查询（包括等待 Store 锁）、选路、Key 获取、候选转发和正文读取。等待响应头超时返回 504，并标注 `incomplete`、`mayHaveUsage`。正文预览至多 16 KiB，`bodyState` 区分 complete/truncated/read_error/timeout；只有 HTTP 2xx 且正文完整才标记 success。正文超时保留已有响应头和预览。网络失败不自动重试。

`routeRecentResults` 是当前实例每条规则最近一次观测，最多 4096 条、保留一小时。普通请求仅记录响应头事实，诊断另记录正文读取状态。请求开始序号、账号及配置 revision 的内存代次隔离迟到结果，配置保存清理旧结果。进行中的请求不清空上一条已完成观测；新请求取消也不允许更早请求覆盖它。过期由服务端判断，客户端时钟不参与。继续寻找候选（continuedSearch）与返回备选响应头（usedBackup）均不代表完整调用成功；重启清空，多实例记录不完整。没有记录显示未知，不推断备选已接管。

### 9.5 网关请求记录（只读）

`GET /v1/me/model-routing/traffic?after=<cursor>&instance=<instanceId>`，Session 鉴权，`Cache-Control: no-store`，实现在 `src/model_route_traffic.rs`。

**记录范围** 包括本人经统一入口发出、且已解析出请求模型的推理请求和仅计算 Token 数的请求。每次执行记一条事件，同一请求的重试和切换都在这条记录里。不记录直连 Share URL、模型列表、`/test` 诊断，也不记录认证、路径、请求体或缺少模型等更早的拒绝。站点内容审核或规则解析阶段被拒的请求记为已结束的事件，带 `statusCode` 和 `errorCode`，没有 `routeId`。请求页按错误码区分审核未通过、没有匹配的规则、权限撤销、接口不支持和 Share 不可用。

**实时记录** 在进程内按结束时间保留 15 分钟，进行中的请求可以跨过窗口。每人最多 200 条，满时先移除最早的已结束请求，全部进行中才移除最早的进行中请求。全站最多 20,000 条，满时移除事件最多的用户的最早一条。最多记录 4,096 个用户，满时不再接纳新的实时列表。重启会清空实时记录，各实例互不可见。

**历史记录** 在指标开启时写入独立指标库的 `gateway_requests` 表，实现在 `src/metrics/gateway_requests.rs`。每次拒绝或请求真正结束时入队一次。队列最多 4,096 条，满时丢最旧的。后台每秒取一批，最多 500 条，失败后退避 1 至 60 秒重试。正常停止在原有写入完成后最多再用 1 秒写完队列，强制退出可能丢失未写入的记录。升级前的请求不补录。

每分钟按结束时间清除超过 7 天的记录，再按开始时间保留每人最新的 10,000 条，最后按结束时间保留全站最新的 200,000 条。每批最多删除 1,000 条，每轮最多 20 批，超出部分留到下一轮。管理员清空指标也会清空这张表和待写入的历史记录。

表中保存自增序号 `seq`、用户编号 `user_id`、毫秒时间 `started_ms` 和 `ended_ms`、工具键 `tool`、是否有失败 `trouble`、是否换过 Share `switched`、结果 `outcome` 和事件 JSON `event`。`outcome` 为 0 时不计入成功率，1 为成功，2 为失败。写入时用实例标识和请求序号去重。历史记录不含请求或回答内容、密钥、IP、邮箱、国家、Token 数或费用。

**事件字段：**

- 实时 `sequence` 与 `routeRecentResults` 共用同一个请求序号。历史 `sequence` 是 `h` 加指标表的自增序号。
- 历史事件可带 `shareNames`，按 Share 编号映射到写入时取得的子域名或名称。受名称缓存影响，正常情况下新记录最多晚 5 分钟显示改名后的名称。跳过的 `unauthorized`、`missing` 不查名，查不到时省略。查名失败时沿用缓存的旧名称，没有旧名称则省略。页面依次使用当前名单、记录里的名字、编号。
- 规则：`appType`、`requestedModel`、`routeId`、`revision`、`matchedWildcard`。
- 仅计算 Token 数的请求返回 `tokenCount: true`。字段缺省时，请求页不显示这条说明。
- Agent：`agentKey`（识别出的 Agent，仅观察时也填写）、`variant`、`conflict`、`matchedLayer`（`agent` / `default`，未命中规则时为 null）、`inherited`、`ruleset`、`observed`（指纹识别出 Agent 但 Owner 模式不是 `route`，未参与选层）。旧 Router 不返回这些字段，客户端按缺省值（null / false / `none`）解析。
- 进度：`startedAt`、`phase`，以及最终 `statusCode`、`errorCode`。
- 可选的 `answerEnd` 说明回答如何结束，保留原状态码。`upstream_error` 表示回答到一半失败，`timeout` 表示等待内容超时，`connection_lost` 表示和 Share 的连接断开，`ended_early` 表示协议错误或缺少必要的结束事件。这四种都算请求和 Share 失败。
- 收到 2xx 后，`rejected` 表示回答里报错、请求被拒绝，只算请求失败。`too_long` 表示回答达到时长上限而中断，算请求和 Share 失败。两者都不增加或清除「没答完」记录。
- `client_left` 表示工具先断开，包括等待响应头时。断开本身不算请求失败或卖家故障，不计入成功率分母。前面已失败的尝试仍保留原结果。答完或无法判定是否答完时省略 `answerEnd`。`incomplete`、`interrupted`、`cancelled` 等流结束信号不生成该字段。缺少该字段时，页面沿用阶段和状态码判断。
- 落点包括 `targetShareId`、`position`、`continuedSearch`。路径 `attempts` 最多 20 项。排队等空位时不显示当前 Share。实际发出后，`phase` 仍为 `routing`，路径保留前面的尝试，末项为正在等待的 Share，`outcome` 为 `waiting`。收到最终响应后用完整路径替换。
- `attempts[].answerModel` 仅在转发时该 Share 为当前接口设置的固定模型与请求模型去掉首尾空白后不同时记录，旧记录缺少此字段时不按当前设置推断。
- 等响应头时工具断开，`phase` 变为 `interrupted`，`answerEnd` 为 `client_left`。末项改为 `outcome: "response"`，省略 `statusCode`，`durationMs` 从发给该 Share 算到断开。等待和断开是同一次转发，不增加该 Share 的失败数。非流式、Gemini 和很快停止的请求也这样显示。
- `attempts[].reason` 可选。Router 等待响应头超时为 `no_response`，保留 `statusCode: 504`，计入该 Share 的失败数。请求页按这一步的 `durationMs` 显示等待秒数。非流式请求和缩短等待的尝试也标明原因，Client 或上游返回的 504 不标记。
- `quota` 表示额度用完（403），`tools` 表示不提供请求里的内置工具，`rejected` 表示上游拒绝了请求本身，`own_limit` 表示用户同时发出的请求已达上限。这四种尝试和状态码为 400、413、422 的尝试均不计入 Share 失败数。原因不明时省略 `reason`，旧记录仍可按状态码判断。
- `no_model` 表示没有这个模型，`history` 表示打不开这段对话。最后一次尝试也标明原因。请求页和测试抽屉仅在后面还有尝试时加「，换下一个」。这次尝试不计入 Share 失败数。仅因此切换后成功的请求不出现在「只看有失败的」中，整条请求最终失败时仍显示。
- `busy` 表示正忙、没有空位。收到正忙响应（`outcome: "response"`）算 Share 失败。排队后仍未发出（`outcome: "busy"`）可带 `own_limit` 或 `busy`，和其他跳过项一样，不计入 Share 的转发数和失败数。
- 耗时：`headersMs`（到最终响应头）、`durationMs`（到正文结束）。

整条请求按最终结果计算成功率。最终失败仍计入成功率分母，并出现在「只看有失败的」里。仅因请求本身或额度问题换到下一份 Share 并成功的请求不进入失败筛选。

新增原因仅供页面显示，不改变路由决策或工具收到的响应。事件不含正文、Key、IP、邮箱或上游错误内容。

**阶段（`phase`）：**

- `routing`：正在尝试候选。
- `streaming`：最终响应头已返回，正文仍在传输。
- `complete`：Router 看到正文正常结束。
- `interrupted`：正文出错，或调用方在结束前断开。

阶段只前进不回退。`complete` 只说明字节流正常结束，不保证模型输出完整。Router 在发出终帧前记录回答结果。工具收到失败事件后立即断开时，`phase` 可为 `interrupted`，`answerEnd` 仍保留失败原因。为跟踪正文结束，Router 用一个仅透传数据帧的包装体替换最终响应体，状态码、响应头和数据都不变。

**实时增量读取** 返回 `{ instanceId, cursor, reset, windowSeconds, perUserCapacity, history, events }`。`history` 为 `on`（已开启）、`failing`（最近一次写入失败，尚未恢复）或 `off`（指标关闭）。旧 Router 缺少这个字段时只显示实时记录。每次写入（创建、收到响应头、正文结束）都会推进全局版本号。

- 返回 `reset: true` 和该用户的全部事件：首次读取、`instance` 与当前进程不一致、`after` 无法解析或大于当前版本（进程已重启），或 `after` 早于该用户的淘汰标记。已结束的事件被容量淘汰时，标记为它最后一次变化的版本：已读到它的客户端可以继续保留这条事实，到本地窗口过期自然移除。未结束的事件被容量淘汰或因超时（3 小时）清理时，之后不会再更新，标记会推进到新版本，所有可能还显示它“进行中”的客户端都会重置。用户的记录整体清空后，这个标记仍然保留。
- 其余情况只返回版本号大于 `after` 的事件（包括阶段推进），客户端按 `sequence` 合并。

客户端应先用 JSON 结构判断是否为该接口：旧 Router 对未知路径返回前端页面，不是 404。

**历史查询** 使用 `GET /v1/me/model-routing/requests?range=24h&tool=codex&trouble=1&limit=50`。同样要求 Session 并返回 `Cache-Control: no-store`。只按 Session 的用户编号查询，管理员也只能看本人。未登录返回 401，未知或不合法的参数返回 400。

- `range` 必填，`24h` 和 `7d` 按开始时间计算。可选 `tool` 为工具键或 `unknown`，未识别或指纹冲突都归入 `unknown`。可选 `trouble=1` 只看有失败的请求。筛选覆盖整个时段。
- `limit` 默认 50，允许 1 至 100。按开始时间、序号依次倒序。下一页把上页的 `next` 作为 `before` 传入，格式为 `开始毫秒:序号`，不包含游标所在的记录。
- 每页返回 `available`、`events`、`next`（没有下一页时为 null）和 `oldestAt`（本人仍保留的最早开始时间，UTC，无记录为 null）。事件字段与实时记录一致，只有已结束的请求。
- 首页另有 `summary` 和 `tools`。`summary` 按筛选结果给出 `total`、计入成功率的 `ended`、成功的 `succeeded` 和转发超过一次的 `switched`。跳过的 Share 不算转发。`tools` 按工具键给出所选时段内的条数，不受工具或失败筛选影响。
- 读取超出 2 秒会中断。读取失败或指标关闭返回 HTTP 200 和 `available: false`。历史页读取失败时显示实时列表和重试按钮。能读取但 `history` 为 `failing` 时保留已有记录并提示写入延迟。两个历史时段都只手动刷新，工具清单和规则编辑器继续使用 15 分钟的实时记录。

### 9.6 Agent 识别模式与识别审计（Owner）

以下接口只接受 Router 管理员（Owner）Session，响应带 `Cache-Control: private, no-store`，设计见 `docs/history/model-hub-agent-routing-plan.md` §4.6、§10。

- `GET /v1/admin/agent-detection` 返回 `{mode, version, updatedBy, updatedAt, ruleset, counters, activeCapture}`。`counters` 是本实例自启动以来的计数，`byAgent` 各项为 `{agentKey, detected}`，各 Agent 命中数之和加上 `unidentified` 和 `conflicts` 等于 `total`，只在内存中，重启清零。`PUT` body `{mode, expectedVersion}`；版本不符返回 `409 agent_detection_version_conflict`，未知模式返回 `400 agent_detection_mode_invalid`。模式变更由各实例定期重新加载。
- 采集会话：`GET/POST /v1/admin/agent-detection/captures`、`POST …/captures/{id}/stop`、`DELETE …/captures/{id}`。同一时间至多一个进行中的会话（`409 agent_capture_active`）；会话按时长（15–1440 分钟）、签名上限（100–5000）或手动停止结束；进行中不可删除（`409 agent_capture_still_active`）。
- 签名与打标：`GET …/captures/{id}/signatures?verdict=&agent=&offset=&limit=`、`PUT …/signatures/{signature}/label`、`POST …/captures/{id}/labels`（批量，全部成功或全部失败）。标签带乐观版本，冲突返回 `409 agent_capture_label_conflict`。`POST …/reevaluate` 用当前规则集重算已存样本；`GET …/fixtures` 按 `tests/fixtures/agent_detect/` 格式导出已打标样本。

采集在请求路径上不访问数据库：请求头经内存快照判断后脱敏，送入有界通道，由单一写入任务每秒批量落库；通道满只增加丢弃计数，不影响转发。只存脱敏后的请求行与请求头：凭据头只留头名，网络来源头整个丢弃，识别白名单头保留原值（最多 512 字节），其他头只存值的形态。不存请求体、IP、查询参数值或响应。会话结束 30 天后连同样本删除。采集覆盖的用户在 `GET /v1/me/model-routing` 中看到 `agentCapture.until`。

---

## 10. 身份注入:IngressContext

浏览器使用 host-only 的独立随机会话 Cookie，不把可充当 Bearer 的 access token 放入 Cookie；私有控制面 API 限 Router 主 Host。财务写入要求原登录设备对精确请求签名，高危操作要求按请求输入登录密码确认（迁移 121 取代 Passkey），首次转给新收款人 24 小时后到账且可撤回；迁移 114 会撤销所有旧登录并清除刷新宽限。协议、恢复与验收见 [钱包安全与异常恢复](../wallet/market-wallet-security.md)。

Router 的 Share/Gateway 转发剥离客户端 `authorization`、`x-api-key` 等凭据头，并注入签名身份上下文。所有隧道路由（含 Client Web）剥离 Cookie，上游 Set-Cookie 不回传浏览器，见 `src/proxy.rs`。

结构见 `src/ingress_context.rs` 中的 `IngressContext`，包括`signatureVersion`(=2)、`protocolEpoch`、`routerId`、`routeId`、`installationId`、`targetLaneId`、`publicHost`、`shareId`、`requestId`、`userEmail`、`userRole`(`owner` / `admin`)、`userCountry`、`isHealthCheck`(仅为 true 时出现)、`method`、`pathAndQuery`、`bodySha256`、`issuedAtMs`。结构拒绝未知字段。

v2 把上下文绑定到本次请求:`method` 为大写方法,`pathAndQuery` 为以 `/` 开头、不超过 16 KiB 的原始路径与查询串,`bodySha256` 为转发 body 原始字节的小写 hex SHA-256。Share 路由的 `routeId` 为 `share:{shareId}`,Client Web 为 `client:{installationId}`。

签名以 `control_secret`(至少 32 字节)为密钥做 HMAC-SHA256,输入为 `tokenswitch-router-ingress-v2\n{PROTOCOL_EPOCH}\n{encoded_context}`。上下文 JSON 与签名都用 base64url 无填充编码（见 `src/ingress_context.rs` 的 `sign`）。

Server 侧必须:

1. 校验签名,并校验 `method`、`pathAndQuery`、`bodySha256` 与实际请求一致
2. 校验 `routerId`、`installationId` 与本地绑定一致,`routeId` 与 `shareId` 对应
3. **校验 `issuedAtMs` 新鲜度**:允许 `server_now - issuedAtMs <= 30000ms`,同时只允许 `issuedAtMs - server_now <= 5000ms`;两个边界值本身有效
4. 按 `routerId + installationId + requestId` 拒绝重放。缓存保留到 `issuedAtMs + 35s`,最多 16384 项,满时拒绝
5. 剥离客户端自带的所有 `x-tokenswitch-*` 头,再由已验证的上下文重新注入

Server 只在 2026-09-08 00:00 UTC(`V1_COMPAT_UNTIL_MS`)之前接受无请求绑定的 v1 上下文。此后 v1 一律以 `v1_compatibility_ended` 拒绝。

**签发时间按目标 Client 的时钟计算。** Router 按 `installationId` 在内存保存最近 5 分钟的偏差，最多 4096 台，满时淘汰最久未更新的一台。偏差为 Client 时间减去 Router 收到请求的时间，单位为毫秒。申请租约、续租和激活隧道时，Router 在等待主库锁前取接收时间，等签名和 nonce 都通过后才采纳。网络延迟会让 Client 显得更慢，因此取窗口内最大的偏差。

偏差绝对值大于 2 秒且不超过 60 秒时，`issuedAtMs` 等于 Router 当前时间加上该偏差。绝对值不超过 2 秒时沿用 Router 时间。超过 60 秒的样本丢弃。并发读写样本时会等待缓存锁，锁内只做内存操作。样本缺失、缓存锁中毒或计算异常时沿用 Router 时间。所有入口签名都遵循这一规则，包括图片、WebSocket 回合和中断、Client 连接鉴权与升级。控制请求的 `x-ctl-*` 签名和 Token 市场派单时间保持原样。

时钟差只来自这台 Client 自己验过签且通过 nonce 检查的请求，或它自己通过隧道返回的时间类拒绝应答。公网请求的 `x-tokenswitch-internal-*` 头会被剥离，不能提供样本。偏差只影响发给这台 Client 的 `issuedAtMs`。签名格式不变，新鲜度和重放窗口仍由 Client 按自己的时钟计算，窗口长度不变。

这个窗口要求 Router 和 Server 主机都保持可信 UTC 时间,但不能通过简单扩大窗口掩盖校时故障。Router 使用外部 HTTPS Date 仲裁观测主机偏差:本机慢 15/25 秒分别告警 warning/critical,本机快 2/4 秒分别告警 warning/critical,为接收边界保留余量。Router 进程不负责改系统时间。

Server 拒绝带 ingress 的请求时仍返回空正文 `401`,并仅向 Router 附加以下内部诊断头:

| Header | 内容 |
|---|---|
| `x-tokenswitch-internal-ingress-error` | 稳定原因码；时间类为 `expired` 或 `future_timestamp`,请求绑定类为 `method_mismatch`、`path_mismatch`、`body_digest_mismatch`,重放类为 `replayed_request_id`、`replay_cache_capacity`,其余为签名、签名版本(含 `v1_compatibility_ended`)、身份、epoch、字段或配置契约错误 |
| `x-tokenswitch-internal-ingress-age-ms` | 仅时间类错误存在,值为 `server_now - issuedAtMs`,可以为负数 |
| `x-tokenswitch-internal-ingress-server-time-ms` | 仅时间类错误存在,Server 校验时的 Unix 毫秒时间 |

收到目标 Client 的 `401`，且原因为 `expired` 或 `future_timestamp` 时，Router 用 `x-tokenswitch-internal-ingress-server-time-ms` 减去收到应答的时间。差值有效就清掉这台 Client 的旧样本，直接采用新值。没有有效时间和其他拒绝原因都不更新偏差。

Router 剥离上游响应中的 `x-tokenswitch-internal-*`。代理将时间类拒绝映射为 `503 ingress-clock-skew` 并附 `Retry-After: 5`。本次不自动重发，下次签名使用更新后的时间。其他明确的入口拒绝映射为 `502 ingress-contract-rejected`。普通业务 `401` 保持原样，不根据空正文或 URL 猜测原因。

滚动发布必须先部署剥离/识别这些内部头的 Router,再部署发送诊断头的 Server；回滚先 Server 后 Router。

### 10.1 请求体上限声明:`x-tokenswitch-ingress-body-limit`

与签名上下文同批注入,但**不参与签名**:值是十进制字节数,等于 Router 为本次请求命中的档位上限(普通 / 视频 / 图片,见 `src/proxy.rs` `proxy_request_body_limit()`)。

Server 侧契约:生效上限取 `min(本地上限, 声明值)`。因此该头无需签名——伪造只能把上限压低(伪造者自伤),抬不高 Server 的本地配置;Router 还会通过 `is_internal_share_context_header()` 剥离来自公网的同名头,Server 看到的值只可能由 Router 写入。

两端可独立升级,任意顺序:

- 旧 Server 不认识该头 → 沿用自身硬编码上限,行为不变。
- 旧 Router 不发送该头 → 新 Server 回退到历史默认值(普通 2 MiB / 视频 32 MiB / 图片 48 MiB)。

Server 的本地上限默认取 Router 允许的最大档位,使 Router settings 成为默认的唯一天花板;Server owner 可用 `requestBodyLimits` / `TOKENSWITCH_{,MEDIA_,IMAGE_}REQUEST_BODY_LIMIT_MB` 主动收紧。

#### Share 隧道内的请求体传输

- 仅在激活或周期性的签名健康 GET 成功时读取 `x-tokenswitch-internal-tunnel-body`。只认单个 `zstd-v1`，缺失或重复会关闭压缩。能力按 SSH 隧道代次隔离。公网请求和模型响应无法开启它。
- 对非市场、无 `Content-Encoding` 的 Claude Messages POST（`/v1/messages` 和 `/claude/v1/messages`），在 32 KiB 至 10 MiB 范围内可尝试 zstd 单帧压缩。仅在至少节省 12.5% 时使用。最多并行两次压缩，输出和工作空间计入请求体内存预算。缺少能力、内存或并发槽、压缩超过 500 毫秒或收益不足时直接发送原文。发送前选定一次编码，发送后不尝试用另一种编码重发。
- 压缩帧使用实际传输长度作为 `Content-Length`。v2 上下文可选字段 `tunnelZstdBytes` 记录原文长度并参与签名，`bodySha256` 始终绑定原文。Client 在读取正文前登记防重放 ID，在解码后验证原始正文并恢复长度。原文和传输长度均受 10.1 上限约束。旧版任一端在没有协商的情况下沿用原始报文。
- Share 上传的首字节与数据空闲上限均为 30 秒，只有非空数据能延续计时。Client 的绝对时限至少为 120 秒，仍受 Router 独立响应头时限约束。上传超时返回 408，通道读失败或压缩帧异常映射为 502，正文超限保留 413。
- Router 状态的 `proxyRequestBody` 提供压缩次数 `tunnelZstdTotal`、预计节省的字节 `tunnelSavedBytesTotal` 和隧道失败次数 `tunnelTransportErrorsTotal`。联合 Client 上传计时与 SSH 通道打开超时指标区分传输异常和模型响应。

### 10.2 推理身份与本地并发错误

- Direct Share 与统一模型入口都使用 Router API Token 解析出的规范化邮箱作为 `IngressContext.userEmail`；统一入口选中目标后不创造另一种终端用户身份。
- Gateway 请求不会伪造终端用户邮箱；Router 仅注入 `dataSource=gateway`、Share/route/request identity 和可信地域字段。不得把 Gateway owner email 当成终端用户身份，也不得只在 Router 做授权后向 Server 签发空用户身份。
- Gateway 不伪造终端用户邮箱。非免费 Share 缺少 `userEmail` 时由 Server fail closed,返回 `tokenswitch_user_identity_required`；`/_share-router/*` 健康探测不进入 Share 用户授权与并发校验。
- Router 必须剥离调用方提供的 `x-user-email` / `x-user-country*` 等旧身份头；Server 推理上下文只接受签名上下文重新注入的 `x-tokenswitch-user-*` 头。
- Email grant 的 `parallelLimit` 由 Server 统一执行,并在同一 Share 下跨 Claude、Codex、Gemini Surface 共用。Router 的 email inflight 仅用于观测,不得成为第二套授权或限额权威。

Share 总并发满了，车主、被授权的人和长租买家的文本推理请求可以排队。直连直接等。统一入口还有备选就先换（见 9.2）。`TOKENSWITCH_SHARE_QUEUE_MS` 默认 30000 毫秒，设为 0 就不等。每人每份 Share 最多等 8 个请求，每份 Share 最多等 64 个，和按日包月合计。能用空位的按日买家先拿，其他人按入队顺序拿。新请求不能插队。

排队时不占名额，不发响应头。断开就离队。拿到名额后重新检查 Key、权限、策略、模型限制和线路。免费 Share、Token 市场派单、`gateway` 转发、图片、内部请求、探测、模型列表和控制台测试不排队。总并发不限或停用时也不排队。

普通请求排过队，Client 却仍返回 409 时，Router 只在唯一的 `x-tokenswitch-error-code` 是 `tokenswitch_share_concurrency_limit_exceeded` 且 `x-tokenswitch-upstream-sent` 缺省或为 `0` 时重发。依次等 200、400、800 毫秒，保留名额，每次换请求编号并重新签名。三次后还满，就返回最后的 409。

本地并发名额已满，没排队或等到时限仍没空位，返回 `409 Conflict`。不加 `Retry-After`。请求尚未发往上游，错误详情固定为 `retryable: true`，Anthropic 另带 `x-should-retry: true`。`429` 通常表示上游限流、RPM/TPM 或时间窗口配额。按日包月排队超时仍返回 `429` 和 `Retry-After: 5`。

一个 Share 只绑定一个供应商,对外只有 Share 总并发与用户并发两层上限,同时生效,以较小的为准。供应商账号默认只计数不限流,只有平台强制(DeepSeek 网页账号为 2)或 Client 运营者手动配置时才会出现 `provider_account` 冲突。旧版 Client 仍对受管账号默认限 8。

| 稳定错误码 | scope | 执行方 |
|---|---|---|
| `tokenswitch_user_concurrency_limit_exceeded` | `user` | Server email grant |
| `tokenswitch_share_concurrency_limit_exceeded` | `share` | Router / Server Share 池 |
| `tokenswitch_provider_account_concurrency_limit_exceeded` | `provider_account` | Server Provider account |
| `tokenswitch_free_share_ip_concurrency_limit_exceeded` | `free_share_ip` | Router 免费 Share IP 池 |
| `tokenswitch_image_concurrency_limit_exceeded` | `image` | Router 图片任务池 |

所有本地推理错误返回 `x-tokenswitch-error-code`、可用时返回 `x-tokenswitch-error-scope`，并同时返回 `x-tokenswitch-request-id` 与 `x-request-id`。OpenAI/Codex 使用 `error.message/type/code/param/details`；Anthropic 使用 `type=error`、`error.type/message/code/details` 和 `request_id`,本地并发错误附 `x-should-retry: true`；Gemini 使用 HTTP `409`、RPC `ABORTED` 与 `google.rpc.ErrorInfo`。并发详情只公开锁内捕获的 `current/limit`,不得包含用户邮箱。

请求审核由 Router 在鉴权之后、占用并发槽和转发之前执行,覆盖 Share 直连、统一入口(每请求一次)、图片提交和 Gateway(`src/request_moderation/hook.rs`,迁移 0154)。命中时 Router 直接返回 `400`,不发给 Server,统一入口也不切换候选或计入熔断。响应带 `x-tokenswitch-error-code: tokenswitch_content_policy_blocked`、`x-tokenswitch-error-scope: router`、`x-share-router-error: true` 与 `Cache-Control: no-store`。正文按调用协议组织:Claude 与 OpenAI 为 `invalid_request_error`,Gemini 为 `INVALID_ARGUMENT` 加 `ErrorInfo`。`details` 含 `category`、`categoryName`、`requestId` 和 `upstreamSent: false`。规则见 [请求审核方案](../routing/router-request-moderation-plan.md)。

Router 原样转发 Server 的公开错误头与响应体,不得按状态码重写真实上游错误。指标只在稳定本地错误码匹配时记为 `concurrency_limited`;普通 `409` 仍按上游错误处理。

---

### 10.3 上游策略反馈

Server 在已验签的 Share 响应上使用可选内部头 x-tokenswitch-internal-policy。先剥离上游同名头和重复值，再仅从本地识别的结构化结果写入单值。Router 在隧道响应侧读取，不把该头或其他内部头传给公网客户端。该头不改变用量凭证或上游实际发送状态。

| 头值 | 含义 |
| --- | --- |
| cyber_policy、content_policy_violation、safety_violation、moderation_blocked、prompt_blocked、grok_content_policy | request_policy_rejected |
| content_filter | response_content_filtered |
| refusal | model_refusal |
| ambiguous_rejection | ambiguous_rejection |

Router 只接受成功状态或 400、403、422 中的单一白名单值。缺失或未知的头保持原行为，旧版 Devin 具备明确 request 作用域的内容错误仍可识别。已提交的流不能再修改头。Router 复用 SSE 解析器识别结构化字段，不缓存完整回复，不扫描自然语言。Server 单独处理其上游 WebSocket 的本轮终止和健康归因。仅有流内信号时，已按 HTTP 头记录的成功不回写为失败。历史 Server 未转发的私有拒绝原因无法补齐，混合部署应先升级 Router。

## 11. 边界策略

Client web 隧道上的路径可达性(`src/proxy.rs`):

| 路径 | 策略 |
|---|---|
| 静态资源、登录 / OAuth 回调 | 公开 |
| `/web-api/*` 其余路径 | 要求 owner / admin 身份(`is_client_web_auth_required_path`,`proxy.rs:8279`) |
| `/api/*`、`/v1/*` | **不经 client web 隧道暴露**(`is_allowed_client_web_path`,`proxy.rs:8258-8268`) |
| `/_ctl/*` | 公网一律 404 |
| `/_share-router/*` | 需控制签名 |

Share 直连隧道另有独立白名单:`/v1`、`/v1/`、`/v1beta`、`/v1beta/`、`/gemini/v1/`、`/gemini/v1beta`、`/gemini/v1beta/`、`/_share-router/`(`is_allowed_direct_share_api_path`,`proxy.rs:8238-8247`),并要求带 `share:invoke` scope 的 Router API token。

流式管理接口必须使用 `Authorization` 头,不接受 query-string token。

---

## 12. 协议严格性

- **Epoch 不匹配硬失败**,不降级
- Client installation 注册只接受 `register_installation` 规范串;auth device 注册只接受 `register_auth_device` 规范串
- 注册字段全部必填且拒绝未知字段,不存在注册 proof 版本字段、无签名注册或旧签名串分支
- Client installation 注册响应必须包含 `controlSecret`;Server 不接受缺少该字段的成功响应
- Share descriptor 同步:Server 优先调用 `POST /v1/shares/descriptor-batch-sync`;收到 404 时回落至 `POST /v1/shares/batch-sync`,并剥离 `descriptorGeneration` / `descriptorFingerprint` 字段。两条路径都对请求体 `ops` 原文验签;`POST /v1/shares/sync` 对 `share` 原文验签
- `POST /v1/shares/claim-subdomain` 的新请求签 `claim` 原文；`claim.shareSha256` 必须是同一请求中 `share` 原文的 lowercase SHA-256。Router 暂时兼容没有 digest 的旧 claim，以及直接签 `share` 原文的更旧请求
- `POST /v1/shares/edit-ack` 对 `{"ack":<请求体 ack 原文>}` 验签，包含 `ack.currentShare` 时不得重序列化 descriptor
- 上述 Share sync/claim/edit-ack 控制请求为兼容旧 Server 可省略 `protocolEpoch`；一旦出现就必须是当前 epoch 的非空字符串，`null` 与错误 epoch 都拒绝
- Share descriptor、其嵌套权威对象和 batch operation 都拒绝未知字段；变更必须先部署 Router。独立协商的可选字段使用 heartbeat 中对应的能力位，其余契约扩展提升 `contractVersion`。Server 的 `shareSha256` 请求必须同样遵循 Router-first 发布顺序

## 13. Share v10–v14 额度与媒体工具权限

此功能与钱包、充值、市场租金完全独立。完整实现规格和真实灰度门槛见 [实施计划](../history/share-user-value-quota-implementation-plan.md)。当前只声明本地／夹具验证；真实转发面保持 `live_pending`。

### 13.1 不可变执行价目（由模型价格自动派生）

Router 从随版本发布的 `pricing/model-prices.json` 读取 LiteLLM 派生价。已知 Share 和 app 时，按实际绑定的 provider 识别供应商。编程套餐按 profile 或 family 区分，不能只看共用的 `claude` 类型。供应商键只用短名，例如 `codebuddy_oauth`。同一供应商的国内站和国际站共用同名模型的价格，自定义来源统一用 `custom_http`。Token 市场的准入键仍用原短名，自定义来源对应 `router_verified`。

查价先用站长为该供应商和模型设置的手填价或锚定价。按量渠道如 OpenRouter、Bedrock、OpenCode Zen 接着查本渠道的 LiteLLM 条目。仍无结果时按模型名匹配。订阅类跳过渠道价，无法识别供应商的请求直接按模型名匹配。每个精确候选先取查询时刻生效的同名价格，再查派生别名。站长给别名本身定价时，按名查价和执行快照都用站长价。覆盖到期或取消后恢复别名。Share 主人的价格只补缺价。历史展示沿用窗口末价格，恢复自动会保留旧设置的有效区间。

**供应商定价接口**

以下接口与 `/v1/admin/model-prices` 共用 Router 管理员鉴权。模型名去掉首尾空白并转为小写，费率响应单位为微美元／百万 Token。

| 方法与路径 | 约定 |
| --- | --- |
| `GET /v1/admin/supplier-model-prices` | 返回目录 `revision` 和 `suppliers`。按供应商短名分组，列出列表时间、陈旧状态和模型，不返回 `site`。每行有 `status`（`manual`、`anchored`、`auto`、`unpriced`）、`priceKey`、`ratesMicrosPer1m`、`settingRevision`、`anchorMissing`、`quotaConflict`、`requests7d` 和缺价建议 `suggestion`。 |
| `GET /v1/admin/price-entries?q=deepseek%20flash&limit=20` | 仅搜索 LiteLLM 条目，空格分词全部命中，优先精确名和首选原厂条目。返回 `entries`。 |
| `PUT /v1/admin/supplier-model-prices` | 请求带 `supplier`、`model`、`expectedRevision`（初次为 `null`）。`kind=anchor` 带 `priceKey`，按原价跟随全部档位。`kind=manual` 带 `rates`，使用管理员价格的美元小数字符串，允许全零。 |
| `DELETE /v1/admin/supplier-model-prices` | 请求带 `supplier`、`model` 及当前 `expectedRevision`，恢复自动匹配。两种写操作都返回更新后的模型行，版本冲突返回 409。 |

锚定时和重载目录时保存完整费率。条目消失后沿用最后的价格并置 `anchorMissing=true`。私有历史键不进入公开目录、模型别名、候选建议或执行快照。建议需管理员明确接受才会生效。请求量按日志去重和修订，保留 30 个 UTC 日，首次在后台分批回补近 7 天。近 7 日含今天。

**Client 候选列表**

Router 通过安装隧道以与 `/_share-router/health` 相同的安装级签名请求 `GET /_share-router/supplier-models`。响应含 `schemaVersion=1`、`revision` 和 `suppliers`。各组带 `familyId`（缺 family 时用 profileId）、`providerType`、`site`、`fetchedAtMs`、`stale`、`truncated`、`models`。模型只取 `id` 和可选的 `displayName`。可选的 `site` 只校验 `cn` 或 `intl`，随后丢弃。同一 Client 的同名供应商按模型 ID 取并集。自定义来源不参与上报。

独立任务并发 2，在线约每 6 小时错开拉取，重连后尽快刷新。以 `ETag` 和 `If-None-Match` 协商，304 保留原列表。403 或 404（包括签名失败）静默退避 6 小时。响应限 1 MiB、64 组，每组最多 1,000 个模型，逐项校验。有效响应按安装整体替换，删除安装时清理。已出租或锁定的 Client 返回空数组，只清该安装的候选。候选和倍率不参与定价、额度派生或市场准入。

**额度兼容**

每日额度和美元额度沿用只含模型名的 v1/v2 快照。若已知使用该名称的供应商费率完全一致，且全局按名查不到价格，Router 把价格副本写入全局 `models`。其他差异只覆盖绑定对应供应商的安装，移除同名别名，保留资源价。一个安装内同名不同价时按标准档输出价较高者执行，输出价相同优先较低输入价，并标记 `quotaConflict`。被覆盖的 Share 主人价保留为 `shadowed`。内容相同的快照共用修订，没有价差的安装沿用全局版本。

价格、选择和资源映射变化时发布。后台每 15 秒检查安装绑定的供应商集合、绑定声明的模型、近期使用和启用商品提供的模型与供应商组合。额度、健康信息和请求次数变化不会触发推导。写入前复核这些输入，变化时保留上一版并立即重试一次，后续由后台继续重试。

`scripts/pricing/derive-model-prices.mjs` 保留所有渠道条目。没有同名模型键时，才为路径末段生成精确别名。优先使用非地区路径。仅有地区条目时，至少两个地区属于同一渠道且完整费率和阶梯一致才生成别名。优先选有正价的原厂条目，否则按标准基础档的输入、输出、缓存读取三项相同分组，取条目最多的组。有正价时排除三项全零的条目。并列时依次优先有缓存读取价、含大渠道的组。组内优先大渠道，最后按计价键升序决定。大渠道为 `azure_ai`、`dashscope`、`tencent`、`together_ai` 和 `bedrock`。长上下文等其他档位沿用入选条目。可用 `node scripts/pricing/derive-model-prices.mjs --from-catalog pricing/model-prices.json` 离线重算别名和修订。

别名变化会改变快照修订。Client 激活新修订后，新请求采用新价。已计费的请求保留原金额。Share 用量汇总和健康记录保留请求中的模型名，公开用量占比按读取时解析出的键合并。

对于支持 30 分钟和 12 小时缓存写入的 OpenAI 型号，Router 按精确价格键识别。在派生价格缺少长时价且短时价等于输入价的 1.25 倍时，用输入价的 2.5 倍补全长时价。显式自定义价格原样保留。执行快照继续用 `cacheWrite5m` 和 `cacheWrite1h` 承载短时和长时价。应先让新 Router 发布该快照并等待生效，再升级 Server。跨协议传输不增加新的 Token 桶。

文本执行价目由模型价格派生；v2 资源价与精确映射由 §13.4 的管理接口维护。文本来源为「设置 → 市场与计费 → 模型价格」页的价目（LiteLLM 派生行 + 管理员在该表为未定价模型或覆盖填写的价格），在某一时刻冻结成快照。Router 在启动及每次价格变更（`reload_pricing_catalog`）后派生快照；内容修订变化时写入并发布——首个价目立即生效，替换已有价目时生效时间为 now+60s，便于已连接的 Server 先安装和 ACK。同一内容修订的首次生效时间不可变。派生规则与价格显示一致：每个模型按显示所用回退链（同 tier 的 base → standard 同上下文 → standard/base）物化全部 `standard|priority|flex` × `base`（及有阈值时的 `long`）行；额外支持独立的 `ultrafast/base|long`，仅在同模型存在显式 ultrafast 价格时输出，可回退到同 ultrafast 的 base，禁止回退到 standard、priority 或 owner 通用文本价格；未提供此档位价格的旧模型仍正常派生；`contextInputBasis=rawInput`（与显示一样计入缓存输入判定长上下文）；缺 1h 缓存写价时 1h 与 5m 同价、`cacheWritePolicy=both`；单个非法模型行跳过并记日志，不影响其他模型。被替换超过 30 天的修订其 `payload_json` 压缩为 `{}`，行保留以满足 ACK 和 Share 绑定引用。

快照 schema v1 使用 `currency=USD`、`tariffPolicyId=api-equivalent-v1`、准确 `models` 和显式 `exactAliases`。费率是整数微美元／百万 Token 的十进制字符串；`null` 为不可用，不是零价。模型和别名唯一；最多 10,000 模型、40,000 别名、4 MiB（当前完整 LiteLLM 目录约 2.2 MiB）。修订为规范字段顺序及排序 map 序列化的 SHA-256；测试向量见 `tests/fixtures/share-value-pricing-v1.json`。模型解析与显示相同：先原样，再按显示的身份剥离（`anthropic.` 等厂商前缀、`publishers/…/models/` 路径、`-thinking`／`-latest`／`[1m]`／Bedrock `-v1:0`、日期戳、`claude-sonnet-4.8` 写法）逐个候选匹配精确别名或模型键。未定价模型不可被美元额度用户调用，需在模型价格表定价。本节接口请求体上限 256 KiB；价目只在 fetch 响应中由 Router 下发。

兼容发布顺序：先升级 Server，使其支持 `ultrafast/base|long` 的验证、准入和结算，再升级 Router 并启用显式 Ultrafast 价格。旧 Server 会拒绝包含新档位键的执行快照；没有独立价格时不发布该档位行，不能用已有档位补价。

Server 使用通用 installation Ed25519 envelope（`protocolEpoch/installationId/timestampMs/nonce/signature`，同 §3 签名串）调用：

| 路径 | action | 签名 payload |
| --- | --- | --- |
| `POST /v1/shares/value-pricing/fetch` | `share_value_pricing_fetch` | `{}` 或 `{knownRevision}` |
| `POST /v1/shares/value-pricing/ack` | `share_value_pricing_ack` | `{revision,storageSchema:3}` |
| `POST /v1/shares/value-pricing/active` | `share_value_pricing_active` | `{revision,storageSchema:3}`；需协商 `valuePricingActivationV1` |
| `POST /v1/shares/:share_id/value-quota-watermarks` | `share_value_quota_watermark` | `{shareId,status}` |

**签名 payload 规范化**：上述四个 action 的 payload 是请求体中除 envelope 五个字段外的全部字段，签名串中的 `<payload_json>` 必须是其**规范 JSON**：所有层级对象的键按 UTF-8 字节序排序、无任何空白、数字与字符串按 serde_json 默认格式输出。Router 将收到的 payload 解析为 JSON 值后重新序列化验签（Router 的 serde_json 未开启 `preserve_order`，输出即为排序形式），因此请求体线上的键顺序和空白无关，但 Server 必须对规范形式签名。双仓共用夹具 `tests/fixtures/share-value-signed-payload-v1.json`（`canonical` 字段）。Router 先在不持有写锁的情况下读取 installation 公钥并完成时间戳、Ed25519 验签与 payload 校验，再在 IMMEDIATE 事务中复核公钥、消费 nonce 并执行；nonce 防重放语义不变，验签或校验失败不消耗 nonce。

旧 fetch payload 允许 `{}` 或 `{"knownRevision":"<rev>"}`；v11 可另带 `supportedTariffPolicies` 显式选择资源价目（§13.4），其他键 400。Router 的发布修订是全局唯一的（不按 installation 区分），ACK 按 `(installation, revision)` 记录。`knownRevision` 等于当前发布修订**且**本 installation 已有该修订的 ACK 行时，只返回 `{"unchanged":true,"revision":"<rev>"}`，不构造、不序列化快照；本 installation 没有 ACK 行时返回完整清单（与无 `knownRevision` 时相同），以便 Server 重新安装并重新 ACK。旧 Router 对 `knownRevision` 返回 400 时，Server 回退为 `{}` 重新 fetch。ACK 幂等：同一 `(installation, revision)` 重复 ACK 返回成功，但保留首次 `acknowledgedAtMs`。

fetch 返回 null 或 `{installationId,revision,effectiveFromMs,snapshot}`。Server 校验绑定、大小及散列后立即安装到 committed SQLite 并 ACK，即使 `effectiveFromMs` 在未来；未来生效的价目由 Server 在 `effectiveFrom` 到达时激活，此前继续使用已激活的旧修订。无快照时不开启美元模式。断连时继续使用最后确认的本地快照，不能接受无法核验的新修订。调价只作用于新准入请求；历史使用量保留冻结修订和费率。

到期激活不依赖下一次 heartbeat：Server 每秒本地检查一次；准入 IMMEDIATE 事务再次检查到期排期，并在同一事务选择／冻结执行修订。重启、断连和并发激活均从本地 committed SQLite 收敛；已有 attempt 的幂等重放仍用原冻结修订。ACK 只证明安装成功，不证明正在执行。Router heartbeat 增量声明 `valuePricingKnownRevisionV1` 和 `valuePricingActivationV1`；协商后一并上报当前实际 active revision。Router 只接受本 installation 已 ACK 且 Router 时钟已过生效时间的 signed active 回执，按签名时间拒绝旧报告覆盖新证据。旧 Server 不发回执时只显示“激活未确认”，不阻止已有有效快照运行；旧 Router 不支持该能力时 Server 不调用新端点。部署顺序为 Router → Server。

Router 每 15 秒重试执行价目发布失败，并检查目录内未来价格代际是否到期；保留原 60 秒缓冲，不假定“保存成功”即“Server 生效”。价格保存响应附 `executionTariff={state,revision,effectiveFromMs}`，`state=pending|published|unknown`。迁移 0106 仅新增发布进度及 activation receipt 表，不改钱包、金额配额、历史 ACK 或计费记录。

健康接口增加 `serverTimeMs`、`publication.state` 及 `delivery={expectedInstallations,acknowledgedInstallations,activatedInstallations,unconfirmedInstallations}`。统计对象为有 Share 的 active installations；只有回执匹配最新发布修订、回执和 heartbeat 均在 180 秒内才计为已激活。无回执、离线或过期均不推断已激活。模型价格页自动轮询（页面隐藏时停止、账号切换清除、次数有界并可手动重查），仅依据 Router 时钟区分待生效／待 ACK／待确认／部分及全部激活。

### 13.2 精度、准入和动态水位

预览与用户主动保存 USD 策略增加 `model_price_coverage`：对启用且已验证的 Single 模型绑定，检查实际 upstream model 在当前激活快照的 standard tier 中可定价；排期含价但未生效时返回 `reasonCode=tariff_not_effective`。Passthrough 无法静态枚举，标 `scope=request_time`，每个请求仍检查实际模型与 tier。缺价拒绝新的 USD 编辑，不阻断与策略无关的后台保存，不重置原授权。预览最多推进已到期的本地价目元数据，不写配额／用量。

发送前的 `price_unavailable` 错误附 `reasonCode=model_unpriced|tier_unpriced|tier_unknown|tariff_not_effective`、有界的 `model/tier`、`activePricingRevision/pendingPricingRevision/effectiveFromMs`。OpenAI／Anthropic 放在 `error.details`，Gemini 放在 `ErrorInfo.metadata`；未知字段可忽略。人类可读消息不重复错误码，也不含完整 payload／凭据。日志记录 request/share 与修订事实及 `upstream_sent=false`，不记录请求内容。

额度 `limitUsdMicros` 必须大于零且最多 `1000000000000000`。累计量使用整数 picos 字符串，`1 USD=10^12 picos`；每分类贡献直接为 `tokens × rateMicrosPer1m`，不先截断成美分。cache write 只有合并量时使用已证明的两档最高价并标记 `conservative`；没有可信上界则不可用。

Server 在发给上游前用 SQLite IMMEDIATE 事务检查额度。已用达到额度时拒绝新请求。若仅因 `spent + pendingRisk >= limit` 被挡住，返回可重试的 `value_quota_busy`。文字预占参考同一买家、授权和模型近期用量，按次费用全额预占。已放行的请求可以跑完，超出部分由卖家承担。普通授权的 Token 和 USD 模式共用可选的 `parallelLimit`。编辑器留空保存为 10，选「无限制」时省略字段，API 缺省为无限制。USD 只数当前窗口仍在跑的请求。请求结束即还名额，等回执时剩余预占最多保留 60 秒。完整收到无用量、无输出的 4xx 或 529 时立即释放预占。市场托管 USD 车位沿用 §7.1 的并发规则。

**单位无关事实**：所有生成持久记录不含正文的模型、tier、Token 分类、资源与结果事实。Token 模式有价时可选冻结金额，缺价不影响 Token 请求；缺历史不能按零处理。v12 转换后的 Token grant 保留 `quotaConversionId/valueMetering`，计量起点只能向历史扩展。旧无 marker 的非 USD binding 仍按旧规则丢弃。USD 及保留的转换 binding 继续校验价目 ACK，丢失时返回 409 `value_pricing_ack_missing`，Server 重 ACK 后只重试一次。

**启用规则**：普通授权的单位、USD 周期或 anchor 改动必须使用 §13.5 签名预览，保存立即承接当前窗口消费与在途风险。只改同窗口 USD 额度直接生效，消费不重算。缺历史或无法证明在途上界时拒绝转换。旧 `pendingValueQuota` 继续按原时刻后台激活，主动替换排期走 v12；新建 Share 的初始兼容初始化与市场托管合同保留原规则。

**按结果结算**。Server SQLite v11 在准入时固定 `settlement_version`。历史 v1 尝试沿用原价目和中断估算。v2 对明确未发出的请求或执行前拒绝结算 $0，完整回执按冻结价目计价。中断、超时或结果不明时仅入账可归属的 Token 与资源，剩余预占进入 60 秒回执等待期并占用该用户的并发名额。期限到达后释放风险，保留尚未核实标记。迟到的真实回执按原请求、尝试和周期修订，金额可以上调或下调。

所有 Registry 支持转发的 Profile/Driver 均可配置美元额度；凭据种类（API Key/OAuth/Coding Plan/Web Session）不作为白名单。当前 Server Registry 为 39 families、91 Profiles、28 Drivers，Custom HTTP 展开 99 对；运行面以 Server 权威 Registry 为准，静态策略清单不代表真实验收。文本继续使用 v10/v1，资源价卡仍使用 v11/v2；采用 v13 后，执行权限另由 §13.6 独立策略管理。

每次真实生成先持久准入，再发送。HTTP/SSE、WebSocket response.create、HTTP fallback、Cursor 内部生成和 Codex 内部摘要使用独立 attempt，连接恢复不重复创建生成。重试前先保存已有证据并同步结算旧 attempt，新规则将未知部分计入临时风险，下一次生成仍检查可用额度及并发。实际模型解析与 exact alias 独立于凭据，不以订阅积分换算美元。原始上游模型、tier、Token 与资源在协议转换前采集，合成模型不能冒充上游证据。


`status` 包含 `email/policyEpoch/windowId/windowStartsAtMs/resetsAtMs/meteredFromMs/activePricingRevision/usagePricingRevisionsDigest/usageWatermark/limitUsdMicros/observedPicos/manualOffsetPicos/usedPicos/pendingRiskPicos/meteringStatus/syncedAtMs`。窗口跨策略 epoch 聚合，不按 epoch 归零。`meteringStatus=observed|conservative|pending|blocked|scheduled`；`unavailable` 仅表示该行不可读。`scheduled` 仅在当前策略不是金额模式、且有待生效金额策略时出现（此时 `limitUsdMicros=null`）；金额策略正在执行时 Server 报告真实当前状态，即使另有待生效的新金额策略。待生效字段（`pending*`）始终由 Router 从已存 descriptor 补充，不在水位 payload 中。Router 对未知取值不拒绝水位，而是按 `unavailable` 存储并记 warn。Router 对每个 `(Share, 用户)` 只保留当前窗口一行：新窗口行写入后删除旧窗口及其他 installation 遗留行；状态接口只读取当前窗口。删除 Share 或清理 installation 时同时删除其投影与 ACK。Server 水位保活间隔 45 秒（心跳 60±6 秒）；Router 健康接口将 180 秒未确认的当前窗口投影计为 `staleGrants`。动态水位不更改静态配置、generation 或 fingerprint。Router 校验当前 installation/grant/epoch/窗口和价目 ACK，旧水位幂等返回较高已确认水位；相同水位不能改变金额，更高合法修订允许金额下降。Server 如收到超出本地真实水位的 ACK，冻结该 scope 并要求恢复核对。

失败、499、504 和取消仍计已观测使用量；未确认结束、缺量或模型不符时依结算版本保留风险及审计状态。Server 代理错误码：

| code | HTTP | 含义 |
| --- | --- | --- |
| `value_quota_exhausted` | 403 | 已用达到额度，带 `resetsAt`（lifetime 无） |
| `value_quota_busy` | 429 | 名额满、剩余额度被预占或多次中断后用量未确认。可重试，`Retry-After` 等在跑请求时为 10 秒，等预占释放或计数回落时为 2 至 60 秒 |
| `price_unavailable` | 503 | 当前执行模型／档位无有效价目 |
| `quota_unavailable` | 503 | 存储、覆盖、ACK 或计量能力不可用 |

控制面版本冲突使用 `quota_revision_conflict`（409）。都不等同钱包不足。

原生 Gemini 的执行模型取自真实 URL，而非客户端 JSON `model`。上游响应模型证据与用量原子落盘；流式分片中的矛盾模型不能被后续正常帧抹去。响应模型与执行模型不同，仅冻结快照明确声明的 exact alias 可证明同一身份，不使用同族／日期后缀猜测。异常响应依准入版本处理，新版在回执等待期保留风险。

Gemini 的金额模式仅覆盖 `generateContent`／`streamGenerateContent`；辅助 `countTokens` 不生成金额 attempt；embedding、batch 等未覆盖动作在金额预占和发网前返回 `quota_unavailable`，不改变旧 Token 模式的可用动作。

### 13.3 公开额度摘要、私有明细与校准

`GET /v1/shares/:share_id/user-limit-status` 允许匿名读取有效授权的用量、限额和周期。美元额度行在原字段之外返回 `valueQuota.limitUsdMicros`、`valueQuota.usedPicos` 和 `valueQuota.stale`，金额均为十进制整数字符串。进度按 `usedPicos / (limitUsdMicros × 10^6)` 计算，周期与重置时间沿用行上的 `tokenPeriod`、`windowStartsAt` 和 `resetsAt`。Router 只采用 Server 上报且匹配当前授权、计量起点和周期的已用额度。缺少匹配记录时省略 `usedPicos`，界面显示待同步。超过 180 秒未更新的当前周期用量标记为 `stale: true`。仅有待生效美元策略的 Token 行继续显示当前 Token 额度。

金额在邮箱脱敏前逐行匹配。访客看到全部脱敏邮箱，登录用户可见自己的邮箱，Share 所有者和管理员沿用原有邮箱可见范围。响应使用 `Cache-Control: private, no-store`。Share 查看弹窗仅允许登录者展开自己的明细。模型用量、人工调整分项、在途风险和计价修订仍由鉴权接口提供。

以下浏览器接口都要求登录并返回 `Cache-Control: private, no-store`：

| 接口 | 访问范围 |
| --- | --- |
| `GET /v1/shares/:share_id/value-quota-status` | Share Owner / Router Owner，当前授权用户投影 |
| `GET /v1/me/share-value-quotas?shareId=…` | 仅当前用户自己的投影；每行自包含 |
| `POST /v1/shares/:share_id/value-quota-preview` | Share Owner / Router Owner；`expectedConfigRevision` + `policies`，经 `/_ctl/preview_value_quota` 只读取得权威预览 |
| `POST /v1/shares/:share_id/value-usage-edits` | Share Owner / Router Owner；`expectedConfigRevision` + `edits`，经 `/_ctl/edit_value_usage` 执行独立金额校准 |
| `GET /v1/shares/:share_id/market-value-quota-readiness` | Share Owner / Router Owner；`{ready,valueTrialReady,resourceReady,checks}` 或 `{ready:false,reason,checks}`，与发布／编辑／恢复／报价美元车位时的同一就绪门槛；旧响应可省略 checks |
| `GET /v1/admin/share-value-pricing/health` | Router Owner；启用／待生效／遗留绑定（`shadowGrants`，仅统计尚未被新 descriptor 覆盖的旧 shadow 绑定）／延迟及价目 ACK 数，无用户邮箱 |

成功与错误响应（含 401/403/404 与提取器拒绝）一律带 `Cache-Control: private, no-store`。两个状态接口的 `items[]` 在 `status` 字段之外附加 `tokenPeriod`、`pendingLimitUsdMicros`、`pendingTokenPeriod`、`pendingEffectiveFromMs`（无排期时为 null），因此前端无需授权对象即可展示 `limitUsdMicros/usedPicos/pendingRiskPicos/windowStartsAtMs/resetsAtMs/meteredFromMs/meteringStatus/syncedAtMs` 与排期。当前策略非金额模式、只有待生效金额策略且尚无当前窗口投影的有效授权，返回仅由已存 descriptor 构造的最小行 `{email,meteringStatus:"scheduled",tokenPeriod,pendingLimitUsdMicros,pendingTokenPeriod,pendingEffectiveFromMs}`；用量、窗口、`limitUsdMicros` 与 `syncedAtMs` 字段缺省，绝不伪造 $0 用量。

预览增量字段：`capabilityReady` 表示基础设施能力，`ready` 同时要求所提交用户策略的历史覆盖可用；不能用单个用户的历史缺口禁用整个 Share 的单位选择。`checks[]` 逐项包含 `{code,ready}`：`router_protocol`、`sqlite_authority`（附 `state=committed|prepared|shadow_verified|unavailable`）、`metering_storage`、`acknowledged_tariff`、每个绑定各一项 `text_surface`（附 `app/profileId/driverId`）。Router 另加 `tariff_published` 及本 installation 的 `pricing={publishedRevision,effectiveFromMs,acknowledgedAtMs,version}`。失败检查可带可选 `blockedBy`（另一检查的 `code`），表示它只是该根因的后果：Server 在存储未提交时给 `acknowledged_tariff` 标 `sqlite_authority`，否则在协议未协商时标 `router_protocol`；Router 在未发布价目时给仍无 `blockedBy` 的失败 `acknowledged_tariff` 标 `tariff_published`。UI 只把无 `blockedBy`（或其阻塞项本身已就绪）的失败检查当作需处理的根因。该最新发布信息与 `activePricingRevision` 分开：新价待生效或待确认不作废旧的有效快照。能力不满足时返回全部检查和空 `rows`，不查询用户窗口；revision 冲突仍为 409。旧 Server 缺检查字段时 UI 保持关闭并提示升级。

控制连接失败与 Server 5xx 统一为安全 `quota_unavailable`（503）；预览与金额校准对 Share 离线／无 installation 绑定一致返回 `readinessCode=quota_server_offline`，缺少控制凭据或 Server 401/403 为 `quota_control_unauthorized`。`details.readinessCode` 区分 `quota_server_offline|quota_server_timeout|quota_server_upgrade_required|quota_control_unauthorized|quota_server_invalid_response|price_unavailable|quota_unavailable`。Server 的 4xx 客户端错误原状态透传，`code` 取白名单 `invalid_policy|quota_target_invalid|quota_revision_conflict|value_quota_not_active|value_quota_busy|quota_target_not_found`（未知码按状态回落：404→`quota_target_not_found`，409→`quota_revision_conflict`，429→`value_quota_busy`，其他→`invalid_policy`），`details.reasonCode` 取 Server 的 `details.reasonCode`（仅小写 token），缺省时无码 400 为 `invalid_policy`、其他为该 `code`；`quota_revision_conflict` 另带 `previewRequired:true`。带 JSON 错误体的 404（未知 Share／用户）透传为 404；空体的路由级 404/405 才视为旧 Server（`quota_server_upgrade_required`）。错误消息由 Router 生成，不转发上游正文、凭据或网络细节。预览响应须匹配请求的配置版本。配置、账号或 Share 变化后取消／忽略旧检查；后台检查不覆盖显式策略预览。

市场就绪诊断和普通预览共享 `checks`：`text_surface`／`model_price_coverage` 可带 `app/providerId/profileId/driverId/model/scope/reasonCode/effectiveFromMs`。`runtime_unsupported` 表示未覆盖执行路径；`model_unresolved` 表示模型仍为不透明别名，不应提示用户只改价格。固定模型提前验价；Passthrough 仅声明 `scope=request_time`。市场响应匹配 Share 配置 revision，checks 类型、数量和字段长度均校验，仅透传诊断字段白名单，不传凭据或上游正文；`reason` 仍保留兼容旧客户端，失败不可因通用成功标志被忽略。

金额校准为独立 `set|clear`，携带 grant revision、windowId、observed watermark、operationId 和审计原因；set 不得低于真实观测，clear 仅清人工偏移。批量全成或全败。金额校准永不返回 500：前置条件失败为 400/409（`quota_target_invalid`、`quota_revision_conflict`、`value_quota_not_active`），未知 Share／用户为 404，存储不可用为 503；成功响应 `items[]` 中不可读的行带 `error:{code}`，Router 原样转发。`set` 同时是对账（reconcile）操作：Server 先收敛已超过请求最大超时加余量（与 sweeper 同一阈值）仍未结算的 attempt（较新的在途 attempt 保持预占）、重建检查点，并清除该 scope 的阻断／restore fence；`expectedWatermark` 不再要求精确等于当前水位，幂等只依赖 `operationId`，且 `target >= 当前已观测`。旧 Token `usageRebase/userUsageEdits` 不承载金额；活跃市场 managed grant 仍只读。原公开用量 API 不附加私人金额策略；客户端切账号清理响应，超过 180 秒标注同步延迟，缺状态不显示伪造的零。

新增普通授权的**初始已用金额**与上述即时校准是不同操作。新版预览增加构建能力 `checks[]={code:"value_usage_initialization",ready:true}`；仅同时满足新用户、无任何历史用量／人工补录／恢复 fence、USD 策略当前立即生效时，该用户行返回 `canInitializeUsage:true` 和绑定的 `windowId`。能力缺省时不得发送初始化字段，不能仅凭 reader v10 推断支持。

初始化随普通 `ShareSettingsPatch.userValueUsageInitializations` 保存，形如 `{"new@example.com":{"targetPicos":"123456789123","windowId":"Day:…:…","reason":"Verified opening usage"}}`。金额为规范非负 picoUSD 整数字符串（此例为 $0.123456789123，最高 $1,000,000,000）；UI 留空或零不发送补录。非零金额须审计原因（最多 1000 UTF-8 字节），批次最多 500 个用户。必须同时提交对应新用户的 USD policy；不能与同用户的 Token `userUsageEdits` 混用。已有、已撤销、市场托管或曾有请求／保留汇总／金额历史的用户不能初始化；待下一周期生效时不能提前初始化，切换单位也不清零历史。

Router 仅在包含初始化时，为 `editContext` 加入可信 `actor`（实际登录用户，忽略浏览器提供值）；普通旧补丁不发送该新增键。Server 本地管理补丁使用本地 Owner 身份，原生 `save_provider_bundle_share` 使用已认证操作人／本地 Owner，不能由表单伪造。原生命令携带同名初始化 map 与稳定的 `valueUsageOperationId`，已有 Share 的 config CAS 规则不变。新授权、初始金额偏移、审计、水位、整份 Share 与幂等回执在同一个 SQLite IMMEDIATE 事务提交；外层取消不补录，任一步失败全部回滚这些内容，提交后响应丢失可原样重试且不重复补录。相同操作 ID 的不同 payload 拒绝；窗口变化必须重新预览。能力／绑定准备不属于金额提交，失败时可能保留安全 coverage 证据，但不能留下部分授权、金额或保存回执。

编辑弹窗区分“当前周期已消耗额度”和新用户可选初始金额：已有用户读取权威状态，未知或待生效不伪造零；可展开独立“立即校准”，明确不随外层 Share 保存／取消回滚。金额输入保留完整 pico 精度；只展示的格式化金额不得作为编辑值回填。初始化不从旧 Token 用量反推、不修改钱包、租金或市场账本。

Server 金额检查点和幂等身份不依赖 Router 30 天请求日志。托管恢复在覆盖数据库前写独立 restore fence；旧窗口证据不全则拒绝金额模式，不能删安全标记或通过切换单位重置真实用量。新旧二进制降级前必须撤销／切换并确认所有金额策略与在途数据；不允许旧版本忽略字段变成不限额。

#### 同一水位的额度明细和中断减免

登录用户读取自己的 `GET /v1/shares/:share_id/value-quota-breakdown?email=…`。Share 管理者也可读取其授权用户。Router 经安装签名的 `POST /_ctl/value_quota_breakdown` 获取同一事务中的 status 和逐模型 rows，复查 grant、installation、entitlement、真实周期与价目 ACK 后保存快照。响应使用 `private, no-store`。每一行的 `confirmedPicos`、`legacyEstimatePicos`、`conservativePicos`、`partialPicos` 合计归入 `observedPicos`；再加 `manualOffsetPicos` 等于 `usedPicos`。`pendingRiskPicos` 独立列出。数值均为十进制 picoUSD 字符串。

同一水位直接读取本地快照。安装离线且 Router 已收到更新水位时，可以返回同一授权和窗口的上次完整快照，标记 `stale: true` 并保留原时间。旧 Server 仅有总额，缺失的明细显示为不可用。展开的请求日志参考价继续使用原日志口径。

管理者通过 `POST /v1/shares/:share_id/legacy-quota-credit` 提交 `{email}` 可预览当前普通授权窗口内、仍有对应日志的旧版文本取消尝试，每批最多 100 笔。回执提供请求 ID、尝试 ID、原入账、新金额、总差额和 `previewDigest`。显式提交 `{email, previewDigest, reason}` 后，Server 在一个写事务中复核窗口、操作者、原行和冻结价目，并持久化逐笔减免回执。重复提交相同操作可取回原回执，复核时条目发生变化须重新预览。市场合同不参与政策减免。

### 13.4 v11 资源计量与双价目

纯文本保留 `api-equivalent-v1`。资源授权显式选择 `valueQuota.tariffPolicyId="api-equivalent-v2"`，含 active 或 pending v2 的 descriptor 必须使用 contract v11。Router heartbeat 声明 `resourceValueQuotaV2`（reader ≥11）；Server signed fetch 才可添加 `supportedTariffPolicies:["api-equivalent-v1","api-equivalent-v2"]`。旧请求继续下发 schema 1/v1，协商后下发 schema 2/v2。签名 payload 仍覆盖全部非 envelope 字段；列表最多 8 项。能力按签名时间保存，旧请求不得覆盖较新的声明。v2 ACK/active 要求 `storageSchema>=5` 且 installation 已声明资源能力，未协商不下发新合同。

v2 快照沿用不可变 hash 与金额算法，仅给每个模型增加 `resources:{"<dimension>[/qualifier]":"<picos per native unit>"}`；v1 不允许资源价且空映射省略，旧 canonical hash 不变。资源单位包括 image.output（张）、video.output_millisecond、audio.input/output_millisecond、image/audio.input/output_token、context.cached_token 和 tool.web_search/web_fetch/file_search/code_execution/computer/mcp（次）。只允许已声明维度，最多 64 项；quantity 为 u64，rate 为整数十进制字符串（最高 i64::MAX），乘加检查溢出。qualified key 先查精确值，再查管理员明确配置的 base fallback；缺价不等于零价。模型可只有资源价格，此时文本操作仍拒绝缺失文本档位。

资源计数保存来源、estimated、`resource-bounds-v1` 版本；计划来自最终实际操作。图片按数量/尺寸/质量，视频按毫秒/分辨率；音频与内置工具优先使用协议事实。精确 audio 组成从 aggregate 文本 Token 中扣除一次，长上下文档位按原始完整 context 判定。缺细分、协议计数不稳定或缺失结果使用明确标记的 conservative bound；估算计数取观察量与请求界限的较大值，可信完整证据才可下调。发送后发现正数量但缺价的资源时保留预占和原始证据，隔离该用户窗口等待对账。不能宣称所有 Driver 都提供精确音频/工具用量。未新增独立 audio 转发入口。

异步视频创建时持久关联 task/scope/request/attempt，轮询不再预占新生成，而是幂等修订原生成。有效 pending task 免普通过期扫描，任务过期保守结算；迟到可信完成仍可修订，完成不能被迟到失败回退。市场 entitlement 隔离和一次性试用消费下界保留。

资源价格管理仅 Router Owner 可用，响应 private/no-store：`GET/PUT /v1/admin/resource-prices`。PUT 为 `{expectedRevision,settings:{models,exactAliases}}`，整数 CAS 冲突返回 409，文档大小上限 1 MiB，模型 10000、alias 40000，编辑与 actor 写入独立审计历史。模型映射与两个价目从当前目录派生并原子发布，旧 alias 删除不得生成中间残留快照。替换已有价目仍留 60 秒安装窗口。

Router migration 111 同时保存 v1/v2 发布指针、永久资源修订标记及 installation 能力；历史快照正文清理后，资源修订仍要求 schema 5 的 ACK/active。Server schema 5 保存异步关联；既有文本价格、授权与市场租约不自动升级。市场 seat/subscription 冻结 tariffPolicyId，报价、租用、续约、试用转换不得重新采用后来编辑的策略。资源未协商、价目未激活/ACK、模型未解析、资源缺价分别诊断为 resource_upgrade_required/model_unresolved/resource_unpriced 等原因。旧 Router 能力丢失时隔离受影响 Share，不能阻塞同批其他 Share 或将新合同静默切回 Token。

原资源计量交付的验证记录保留；2026-11-17 独立能力实施已实际运行本地 Rust 回归与组件/浏览器验证，结果见能力实施文档。99 对真实验收仍均 live_pending。部署 Router → Server，确认协商与 active receipt 后显式启用资源策略；存在 v2 合同或 schema 5 数据时不得直接降级到旧二进制。

### 13.5 v12 普通授权即时单位转换

Router reader ≥12 与 heartbeat `quotaUnitConversionV1` 同时满足才启用。Server 缓存能力绑定 Router URL / installation，最长 300 秒；带 `quotaConversionId` 的 Share descriptor 必须 v12，能力丢失隔离该 Share，不影响同批无关 Share。Marker 为非空、最长 128 字节的 Server operation ID；不得用于市场托管授权，不得同时保留待生效策略，必须有完整 `valueMetering`。转换后的 Token binding 不清理，origin 不得向前移动。默认普通 descriptor 仍为 v7，旧 v10/v11 USD / resource 合同继续读取。

只读 `POST /v1/shares/:share_id/value-quota-preview` 沿用 owner 权限与 `{expectedConfigRevision,policies}`。单位或 USD 窗口变更的每用户 row 额外返回：

- `conversionRequired/sourceUnit/targetUnit/conversionCredential/credentialExpiresAtMs/calibrationRequired`。
- `windowId/windowStartsAtMs/resetsAtMs/meteredFromMs`，`usedPicos/pendingRiskPicos/remainingPicos`，`observedTokens/effectiveTokens/pendingTokens/remainingTokens` 与 `tokenLimit/limitUsdMicros`。
- `coverage`：完整性、缺事实数量、Token / 请求对账量、准备进度、冻结迁移价目及原始金额状态。无法读取 / 证明时金额为 null，界面显示未知。

`reasonCode=history_incomplete|history_preparing|pending_evidence_missing|conversion_upgrade_required|blocked_needs_reconcile|ready`。历史准备是单独显式写接口：`POST /v1/shares/:share_id/quota-history-prepare`，body `{expectedConfigRevision,emails,restart?}`，owner 权限，转发签名 `/_ctl/prepare_quota_history`。Server 每用户每页最多 500 条日志或 facts，回复 `{shareId,configRevision,items:[{email,preparation:{state,processed,pricingRevision}}]}`；游标持久保存，幂等恢复。Server Web 对应 `prepare_share_quota_history`。预览不能暗中补价。

凭据最长 15 分钟且不跨窗口结束，HMAC 绑定当前 scope / 配置与 grant revision / 源目标 policy / 窗口与账号 cycle revision / origin / 人工调整身份 / 迁移与 active 价目 / 到期。消费水位不参与 CAS；保存时并入最新消费。旧金额保留原价，只有从未入账的事实可冻结迁移价目。AccountReset 按 source / epoch / bucket 与周期边界取数，禁止跨账号或使用混源 calendar 汇总。

设置 patch 新增 `userQuotaConversions:{[normalizedEmail]:{credential,targetUsedPicos?,targetUsedTokens?,reason?}}`，须匹配同批普通 active policy edit，并带原有 `editContext.operationId/expectedConfigRevision/actor`。两种校准单位互斥，不得给该用户混发 Token usage edit；市场授权拒绝。来源人工调整无跨单位映射，或资源 / 保守金额无天然 Token 对应时，必须输入目标已用及审计原因。目标不得小于预览真实观测；offset 按预览观测计算，后续消费仍叠加。正反映射只应用一次。

Server schema 6 在同一 SQLite IMMEDIATE 事务重验历史与窗口，写策略、binding / Token baseline、金额调整与映射、完整转换回执及永久 settings receipt；失败整个批次回滚，提交后发布内存。准入共享短提交 gate，发网上游不持 gate。保存期间已准入的生成按原窗口、attempt 与冻结价结算；可证明的在途风险转换为目标风险，无法证明则拒绝。切回 Token 后其准入也扣除在途 Token。目标额度低于已用可保存，剩余为 0，新生成立即拦截。

同步 apply response 和异步 Share edit ACK 新增 `quotaConversions:[]`、`valueQuotaStatuses:[]`，空数组省略以保持旧签名。每个 receipt 包含 `operationId/email/sourceUnit/targetUnit/windowId/meteredFromMs/effectiveFromMs/targetLimit/status/committed`。`status` 为提交时 USD 状态（Token 目标为 null）；独立当前状态允许后续使用。Router 必须验证完整、无重复、同 operation 的 receipt 批次，并在单一事务内保存 descriptor、迁移 112 的 receipt 镜像、当前窗口水位和 applied edit；旧窗口延迟回执只归档，不能覆盖新策略。

owner 读取现有 settings edit 结果时追加 `quotaConversions`，用于响应丢失后恢复。Server `/_ctl/quota_conversion_receipt` 与 Web `get_share_quota_conversion` 接收 `{shareId,operationId}`，返回 `{committed,settingsReceipt,quotaConversions,valueQuotaStatuses}`；回执查询绑定当前 Router / installation / Share。永久回执独立于 4096 条内存 settings cache；同 operation 同 fingerprint 重放只返回已有结果，不同 fingerprint 拒绝。scope、证据及回执独立于报表 retention、普通撤销和 Share 替换，不可为重获额度而清除。

控制面错误 `QUOTA_CONVERSION_*` 映射为类型化 409，包含 stale / invalid credential、revision / window / operation conflict、history / pending evidence missing、calibration required / below observed、restore fenced、managed read only 或 Router upgrade required。保留当前策略与编辑草稿，补配置 / 历史或重新预览后重试。恢复 fence、来源缺证据和不可证明历史不能由浏览器提交的“0”解除。


### 13.6 v13 独立扩展能力与计量覆盖

协议 reader ≥13、`shareCapabilityPolicyV1` 和 committed SQLite 三者就绪后，Server 才接受策略采用或修改。缓存按 Router URL / installation 隔离，300 秒有效。普通旧 descriptor 继续 v7；存在 `capabilityPolicy` 时必须 v13，采用后不得丢字段或降级。Router migration 117 保存策略镜像；Server 核心 schema 8 追加能力证据、续接、异常隔离及永久设置回执，不修改原 Token/USD 账本。

`capabilityPolicy={version:1,allowedOperations:[],operationBindings:{},coverageAcknowledgements?:[]}` 独立于额度单位。ID 为 `image.generate`、`image.edit`、`video.generate`、`audio.generate`、`tool.web_search`、`tool.web_fetch`、`tool.file_search`、`tool.code_execution`、`tool.computer`、`tool.remote_mcp`。目录不是所有 Driver 的支持承诺；可选项从当前编译 Registry Driver / transport / Provider 开关推导。未实现的 hosted computer / remote MCP 不可通过确认开启。本轮没有新增上游专用接口。

新建 Share 和新导入 Share 默认显式空集合；旧字段缺省为 legacy，升级不自动采用。已有 Grok 显式许可只为同一 Grok 运行时生成可审查迁移草稿。grant `allowedOperations` 缺省继承、`[]` 明确关闭、列表只能收窄。owner 自己调用同样执行能力检查。新增运行时不继承授权；binding 是 App 加不含凭据的 Provider/Profile/Driver、模型/媒体策略、endpoint、账号身份 generation、目录和估算器版本的 SHA-256。

只识别真实协议控制字段、最终执行模型和操作；不扫描 prompt、function schema 或历史生成结果。图片、文件、音频和视频理解输入继续可用；客户端 function/custom、Anthropic computer/bash 等不视为供应商执行工具。OpenAI image tool action=auto 或缺省可能生成或编辑，需两项许可；明确 generate/edit 只需对应许可。Gemini 请求图片输出且带图片素材需生成及编辑许可，显式 responseModalities=[TEXT] 允许 image 模型仅做理解。未知 hosted 控制字段在发网上游前拒绝。

| 私有管理接口 | 用途 |
| --- | --- |
| `POST /v1/shares/:share_id/capability-preview` | Share / Router owner，只读实际能力、覆盖与确认预览 |
| `POST /share-api/share/capability-preview` | 独立 Share 管理页，同一管理身份边界 |
| Server `/_ctl/preview_share_capabilities` | 已有控制签名包裹的只读查询 |
| Server Web `preview_share_capabilities` | 现有管理员会话下同一域服务 |

输入为 `{expectedConfigRevision,policy?,policies?,replacePolicies?,shareTokenLimit?}`；输出含配置 revision、规范化 policy、逐绑定/操作 `rows`、`blockers`、`requiredAcknowledgements`、15 分钟 `previewCredential`、`recentUsage` 和 `incidents`。执行支持/不支持/未知与可拦截性分开；定价区分 priced / explicit_free / missing；数量估算与预占软上限明确展示。查询不触发上游请求。响应 private/no-store，浏览器在解析前后检查登录身份，并拒绝旧 Share / revision 的迟到或非法响应。

显示诊断追加 `displayVersion:2`，不升级 v13 写协议。每个 row 增加 `implemented`（Driver 是否实现）、`providerEnabled`（Provider 配置是否开启）、`accountSupport:supported|unsupported|unknown`、`unavailableReason:driver_not_implemented|provider_disabled|runtime_unavailable|account_unsupported|null`、`requiredProviderOption`、`providerLabel`、`modelScope:fixed|request`、`pricingCoverage:base_rate|parameter_rates|request_dependent|missing|tariff_unavailable`。缺少运行时的 App 在 `unavailableBindings:[{app,reason:"runtime_unavailable"}]` 报告。协议目录不等于当前可执行集合，旧 row 的 `execution:unsupported` 不能被解释成账号明确不支持。显示事实不参与计价或替代准入校验；实际模型和参数仍逐请求校验。

界面只展示可配置或已保存选择的操作；需要 Provider 开关的操作折叠显示。账号未知保持待验证，不触发付费探测。保存前重新取得签名预览，只有迁移、当前绑定重新授权或新增未覆盖条件才弹确认。同原因/单位可以合并展示，但 `acceptUncovered` 必须保留每一个 Server 条件标识。新增 App 不复用已有 App 的重新授权。

普通用户在用户授权编辑中选择跟随 Share、指定子集或禁用；Share 收窄时同事务收窄普通用户，市场合同保持只读。已存在的延迟额度策略在仅修改能力或采用资源价目时保留激活时间、原金额/Token 上限及已用量，预览与提交同时检查当前和未来的覆盖条件；显式单位转换仍走 v12 签名转换，不因能力策略绕过。

设置 patch 带 `capabilityPolicy` 和 `capabilityConsent={credential,acceptUncovered:[]}`，复用 `editContext`。Server HMAC 绑定 Share、配置 revision、完整策略、目标用户策略和价目修订；重新预览不同风险，不能复用旧确认。服务端写 actor/time，与用户额度、配置及永久回执同一 SQLite 事务提交；保存失败整批回滚，operation 重放先检查永久 fingerprint，不重新消费过期预览。不同 payload 冲突，已删除 Share 不得重建。

有限 Token 额度不自然覆盖媒体/hosted tool 原生单位：只扣真实 Token，owner 必须按 scope/unit/operation/runtime 对未覆盖部分明确确认。USD 新选能力使用内部 v2 资源价卡，新草稿默认 `unpricedUsage=reject`；显式旧 zero 保留。reject 缺价不能被确认豁免；zero 只将缺价维度记为未定价，文本和其他有价维度照常扣减。显式资源零价合法。无限额展示为无限额，不能声称额度覆盖。确认不承诺上游执行上限，也不等于真实供应商账单。

每次真实生成先按当前策略与实际执行指纹重验，再记录 request/attempt 能力证据，最后才进入原有金额准入。HTTP/SSE、WS response.create、fallback、内部生成均遵循此顺序；已准入请求仍按冻结价和原窗口结算。关闭能力不取消既有异步任务，旧任务查询不产生新生成。WS 保守合并连接内工具状态，每轮重新检查；previous_response_id 按 Router/installation/Share/用户/App/binding 恢复 24 小时上下文，缺失、跨 scope 或不透明 cachedContent 返回冲突，不能把省略 tools 当作无工具。

Server 保存最多 30 天的能力 admission 及 24 小时续接索引；缺失资源量保留原保守风险，即使响应已给出 ID。用量发现未计划的正资源维度时，在同一用量事务记录 incident，隔离该 scope/binding 的后续准入。管理预览显示证据；修复控制路径并升级 Driver/目录版本或修正绑定后重新预览采用新指纹，旧证据和消费不删除。

近期金额明细读取 attempt 冻结价及 revision，区分估算、未定价、部分计费；owner / 无 USD ledger 时金额缺省显示未知，不能伪造零扣减。普通用户只读取个人有效操作集合，不获得其他用户的确认或运行时指纹。

v13 Share Market 席位报价冻结 schema 3、`allowedOperations:[]` 与 `measurementPolicy=text-tokens-v1`。市场授权不继承卖家个人授权。旧活动合同集合未知时禁止直接采用新策略，须先结束合同或按既有流程迁移。

每日额度的挂售和订阅分别保存 `allowWebSearch`。新挂售仅在 Client 已声明支持、账号能搜索且生效价目能给出统一正价时默认开启。旧挂售默认关闭。试用、拼团交付和整租跟随挂售。卖家打开时给已有买家补发同一订阅的授权，沿用已用额度、并发和到期时间。关闭只影响新订单与续订，订阅的 `renewal.allowWebSearch` 表示按当前条款续订是否含搜索。

市场授权的操作列表只能为空或 `["tool.web_search"]`。Client 在每次请求时核对 App、当前账号和模型资源价，不要求与购买时的账号指纹相同。请求执行中仍校验本次绑定。Codex Responses 的 HTTP 和 WS 使用各自的精确资源价，按回执的搜索次数扣费。Claude Messages 按 `server_tool_use.web_search_requests` 计次。两者沿用美元额度预占和结算。整租没有每日额度上限，仍要求有单价。

错误为 `SHARE_CAPABILITY_DISABLED` 403、`CAPABILITY_REQUEST_INVALID` 400、`CAPABILITY_NOT_SUPPORTED` 422、`CAPABILITY_EXECUTION_QUARANTINED` 503；`CAPABILITY_CONTEXT_REQUIRED`、`CAPABILITY_STATE_CHANGED`、`CAPABILITY_UPGRADE_REQUIRED`、`QUOTA_COVERAGE_REQUIRED`、`CAPABILITY_PREVIEW_EXPIRED`、`MARKET_CAPABILITY_CONFLICT` 为 409。价格/额度错误保留既有语义。

上线顺序 Router → Server → 协商/存储/价目核对 → 逐 Share 预览采用；不能把安装新版等同采用完成。保留兼容 v13/schema 8 的执行版本用于回退，不得删字段降级或恢复旧库抹去新消费。真实供应商验证、生产采用和灰度对账仍为 live_pending。

### 13.7 v14 具名授权的媒体生成与工具

v14 由 `shareGrantCapabilitiesV1` 协商。Server 对具名授权保存批准的操作与入口身份，额度策略没有执行权限权威。新建授权默认全关。公开免费访问只提供已认证调用者的基础模型交互，市场权限由原冻结合同决定。v14 描述符不接受旧 `capabilityPolicy`。Router 迁移 119 防止已升级 Share 降回旧权限语义。

`userGrants[email].policy.allowedOperations` 在 v14 投影具名授权的保存意图，`effectiveOperations` 投影当前入口仍有效的子集。非管理者只获本人投影。两项均不是普通额度写入的权限来源。授权写入使用 `grantCapabilityEdits[email]={expectedRevision,operations,reconfirm?}`，可和普通 `userGrantEdits` 同事务。缺键不修改，`operations:[]` 明确撤销。新操作或显式重新确认使用当前服务端验证的全部入口。保持开启的旧项沿用已批准入口。

授权查询使用 §13.6 的同一控制通道，输入 `{expectedConfigRevision,grantCapabilityEdits:{},subject}`，以 `displayVersion:3` 返回可配、已选和是否需重新确认。最终预览省略 subject，携带授权差量、额度差量及目标总 Token 上限。新增 Token 未覆盖条件统一确认一次，随设置提交准确条件和短期签名。Router 与 Server 都重验版本。永久回执与策略、额度转换和初始水位同一事务落盘。

两个 Router 设置入口可在请求外层携带 UUID `operationId`。Router 绑定安装实例、Share、管理者、配置版本和原请求内容，并核对已有编辑后再检查配置冲突。响应丢失时以相同 ID 和内容恢复原操作，修改草稿后改用新 ID。`patch.editContext` 仍由 Router 生成。

普通实际美元额度的未来尝试固定拒绝缺价。实际模型、档位和执行参数必须由当前价目覆盖。明确零价允许。Token 和无限额的美元估值证据不参与准入定价。历史记录继续使用原实际结算、回执和在途保护，读取时区分扣额、仅估值和不确定。授权改动保留额度周期和历史消费。

管理者在请求详情按需读取 `POST /v1/shares/:share_id/request-metering` 或独立域名下 `POST /share-api/share/request-metering`，输入 `{requestId}`。结果绑定 Share、安装实例及尝试，并使用 private/no-store。授权预览不读取请求记录。

发布先提供 v14 Router reader，再升级 Server 的权威 SQLite schema 10。旧具名有效操作只迁移已有证据的入口，公开权限不会继承。先在副本核对权限差集、旧合同、已用额度和在途回执，再恢复真实流量。

## 14. Router 节点发现

首次初始化节点发现时，具有规范公网 HTTPS 域名的 Router 默认「公开加入」。后台确认本站域名解析出的地址均为公网地址后，自动联系种子 `https://sgptokenswitch.cc` 和 `https://ustokenswitch.cc`。localhost 模式或没有规范公网 HTTPS 域名的部署默认「关闭发现」。已有发现配置的 Router 启动时读取已保存的参与方式。Owner 可在「设置 → 站点访问 → Router 节点发现」切换为「仅浏览」或「关闭发现」，也可重新公开加入、设置公开名称、补充种子或屏蔽域名。

| 路径 | 用途 |
| --- | --- |
| `GET /v1/federation/directory` | 供页脚和官网读取的本地快照。顶层含 `version`、`generatedAt` 和 `regions`。每项含 `peerId`、`origin`、`name`、`official`、`isSelf`、`listed`、`validUntil`。时间为 Unix 秒。本站始终有一行供页脚定位，公开消费者只使用 `listed` 且未到期的记录。 |
| `GET /v1/market-guide` | 公开的本站市场向导，按游客可见的库存和价格汇总。 |
| `GET /v1/market-network` | 公开的[其他站在售概况](../market/market-guide.md#其他站在售概况)，只读取有效目录中的其他站。关闭发现或本站公网地址未验证时返回空列表。 |
| `GET /v1/healthz` | 新版始终返回 `federationVersion: 1`，包括关闭参与和数据库降级时。浏览器读不到旧版跨域 404 时，可用原有健康响应结构识别旧版默认种子。 |
| `GET /v1/federation/self.json?challenge=…` | 公开加入的 Router 对 32 个十六进制字符的随机挑战签名。`ready` 使用本机数据库健康快照。返回 410 表示本站未公开参与，503 表示本机公网地址尚未通过检查。 |
| `GET /v1/federation/peers.json` | 返回 `origins` 和 `withdrawals`，两者各最多 16 项。地址来自最近直接验证的公开邻居，混合新节点和随机样本。 |
| `POST /v1/federation/announce` | `{"kind":"join","origin":"https://example.org"}` 只进入有界候选队列。`{"kind":"leave","withdrawal":{…}}` 携带本人签名的退出声明。返回 202 表示已接收。 |
| `GET /v1/regions` | 为旧消费者返回 `{name,url}` 数组，包含本站和动态目录中已验证可用的官方站点。官方项保留原有的简称、域名格式和相对顺序。社区站点的完整目录使用 `/v1/federation/directory`。 |
| `GET /v1/admin/federation` | 管理员可查看本站策略、种子、身份指纹和各节点的来源、状态、错误及探测时间。节点的 `autoRecoverAt` 是预计可自动确认新身份的 Unix 秒，无预计时间时为 `null`。 |
| `PUT /v1/admin/federation`、`POST /v1/admin/federation/identity` | Owner 可用 `expectedRevision` 更新策略，或执行 `rotate`、`accept`。确认冲突还需指定域名和当前冲突指纹。 |

**身份。** 发现使用独立 Ed25519 密钥。公钥和签名采用小写十六进制，`peerId` 为 32 字节原始公钥的 SHA-256 小写十六进制摘要。规范地址为无路径的 HTTPS origin，使用 443 端口。签名输入是依次列出下列字段的紧凑 UTF-8 JSON 数组。接收方校验签名、规范地址、版本、回访挑战和时间。在签名时间上允许 90 秒时差。

| 消息 | 依序签名的数据项 |
| --- | --- |
| 身份回访 | `"tokenswitch/federation/probe/v1", version, origin, publicKey, name, revision, ready, challenge, issuedAt` |
| 密钥轮换 | `"tokenswitch/federation/rotate/v1", origin, old, new, revision`。新旧密钥各签一次，保留最近八次轮换证明。 |
| 退出 | `"tokenswitch/federation/leave/v1", origin, publicKey, revision, issuedAt`。只接受已固定公钥的更新序号，声明可转发十分钟。再次公开需更高序号及新的直接回访。 |

**发现和摘除。** 初始候选来自两个默认种子和 Owner 配置的额外种子，后续候选来自加入公告或已验证邻居的推荐。各站直接回访并验证随机挑战。新旧版本混用期间，默认种子的身份端点返回 404 且本机从未固定其公钥时，可用旧版 `/v1/healthz` 确认可用性，供导航使用。交换邻居地址需要签名身份。官方域名标记用于命名和排序。

后台约每分钟验证活跃节点并交换少量地址。单次失败会复查，连续三次失败或最近一次成功满五分钟即从可选列表隐藏。返回有效签名且服务降级时立即隐藏。失败探测逐步退避到约一小时。普通失联节点（包括官方域名）七天后清理。默认种子和 Owner 当前配置的额外种子持续重试。最近 1024 个退役身份保留域名绑定和序号供再次入网校验，身份冲突保留到复核。第三方推荐不延长有效期。各 Router 根据自己的观测判定离线。新环境在全部种子失效时可填写一个已知成员地址入网。

**身份冲突。** 缺少有效轮换证明时，首次观察到新公钥的时间存入 `conflict_since`。升级前的冲突从下一次成功回访开始计时。新公钥再变时重新计时，原公钥重现或冲突解除时清零。中间回访失败不重置计时。只有内置官方域名在满 72 小时后再次通过同一新公钥的签名回访，且该公钥未绑定其他地址时，才自动执行 Owner 确认流程。确认后仍需重新探测通过才会列入目录。社区站点需要 Owner 手工确认，屏蔽期间不确认。

**访问范围。** 发现端点由 Router 主域名提供。出站客户端只连接当前 DNS 解析中已验证的公网地址，保留原域名的 TLS 校验，禁用代理和重定向。后台限制并行数、请求时间和应答大小，公告按来源及全局限流。目录最多保留 128 项，为默认种子和 Owner 配置的额外种子预留容量。社区目录提供导航，安装脚本来源由官网自行维护。官网只汇总可用官方站点的用量和地图数据。

**持久化与恢复。** 设置、私钥和单调序号保存在数据目录的 `federation-v1/<origin的SHA-256>/identity.json`，已固定的对端身份和探测结果保存在同目录的 `peers-<revision>.json`，均使用 0600。整目录一起备份。探测只更新对应代的对端文件。策略变更先写新一代对端状态，再原子替换身份文件。文件损坏时停止发现并保留原件，Router 其余服务继续启动。域名变化使用该域名自己的身份。发现和缓存操作均在业务数据库之外执行。

**从旧静态清单升级。** 旧版官网从 Router 的公开分支读取 `regions` 文件。先发布改读两个种子目录的官网，再将删除该文件的改动合入 Router 的公开分支。两个种子都运行旧版时，新官网只列出通过旧版健康检查的种子。优先升级种子，其他公开参与的 Router 被种子发现并验证后即可出现在官网。

Router 首次载入旧缓存时，仅由原清单引入的非种子地址退出探测队列。已固定的身份和签名退出序号归档，待复核的密钥冲突留在管理页。对端再次公告、被邻居推荐或被 Owner 指定后，本站重新回访并校验身份。

### 公开 OpenAI Images 的按张价格

固定 API Key 使用公开 Images 接口时，`gpt-image-2.6-flare` 和 `gpt-image-2.6-sunburst` 分型号配置。资源价格编辑器可为任一型号添加 `image.output/1024x1024/medium`，每单位是一张输出。留空会跳过该型号。已有记录保留原价。美元限额要求对应精确型号的正价，两个型号及订阅图片模型互不代用。管理员应按自己的输入、编辑和输出成本定价。这一设置不授予 OAuth 能力。

### Claude 联网搜索

资源价目 v2 为有文本价格的 `claude-*` 模型补上 `tool.web_search` 默认价，每次 0.01 美元（每千次 10 美元）。管理员可在「资源价格与模型映射」修改或停用 `claudeDefaults`。已配置的模型单价优先，含显式零价。v1 价目不变。

### OpenAI OAuth 托管工具的软限额

Router 以 `codexHostedToolsV1` 宣告支持，支持该策略的 Server 在签名 fetch 的 `supportedTariffPolicies` 中携带 `codex-hosted-tools-v1`。使用 v2 价目的原有 revision、ack 与生效点。个人 USD 授权按最终模型或显式 exact alias 的精确正价结算。所有单价为每单位整数 picoUSD，示例中的 `http` 可按实际入口替换成 `ws`、`images-bridge` 或 `images`。搜索只支持前两种。

管理员可在「资源价格与模型映射」设置 `codexDefaults`。推荐单价用于 Share 内部美元折算，不能据此推算 OpenAI 订阅账单。直接生图绑定 `gpt-image-2`，兼容及对话生图和网页搜索绑定有文本价格的 GPT-5、GPT-6 执行模型。文本用量另计。开启默认价不会给用户添加权限，也不会修改供应商开关。

| `codexDefaults` 字段 | 推荐值（美元） | 适用范围 |
| --- | --- | --- |
| `imageOutput` | 0.20 / 张 | 一次最多 1 张 1024 × 1024 中等质量图片 |
| `imageReference` | 0.10 / 张 | 编辑另计 1 张可测参考图，每边不超过 1024 像素，允许同尺寸蒙版 |
| `webSearch` | 0.03 / 次 | 每轮最多 2 次，按实际搜索次数结算 |
| `fileSearch` | 0.01 / 次 | 仅用于新增索引授权的价格草稿，不会覆盖已有索引 |

接口使用正整数 picoUSD 字符串传递以上四个单价。未配置过 OAuth 专用行的安装默认启用。已有 `codex-v1` 手工行或旧配置不足以容纳默认项时，需管理员明确启用。管理接口返回当前设置及 `recommendedCodexDefaults`。修改时沿用版本检查。旧编辑器省略该字段时保留已有定价和关闭选择。

Router 启动同步和改价时从文本价目重新生成 v2 快照，v1 文本价格不变。每条默认单价配有同一模型、同一路径的 `<dimension>/codex-bounded-v1/<path>` 零值标记。Client 只对已强制限制次数和规格的图片、网页搜索请求认可该标记，仍核对实际绑定、模型、通道与授权。旧 Client 不识别该标记，继续要求手工核实。手工配置的同名精确项总是优先，填 0 禁用该项，正价需单独核实绑定。删除手工行会重新采用已启用的默认价。关闭默认价后仅保留手工行。管理员无法直接写入两类保留标记。

文件搜索需从 Share 用户的文件搜索明细复制范围和绑定标识，在「授权文件搜索索引」中指定已有索引、实际模型和允许的通道，确认后加入草稿并保存。浏览器在本地计算索引摘要。新增授权不会允许其他用户、索引、模型或通道使用该价格。美元限额下禁止供应商代码执行，因为上游无法确认容器计费周期。资源请求在授权、定价及余额检查通过后可执行完毕，超出余额的部分由分享方承担，余额归零后拒绝新请求。

| 维度示例 | 一单位 |
| --- | --- |
| `tool.web_search/codex-v1/http/web_search` | 一次实际搜索。支持的 preview 及日期版本会在出站前统一为 `web_search`。单价应覆盖未包含在文本回执中的检索成本。 |
| `image.output/codex-v1/http/gpt-image-2/1024x1024/medium` | 一张实际输出。 |
| `image.output/codex-v1/http/gpt-image-2/reference/high/mask` | 一张有同尺寸蒙版的参考图。可选 `low` / `high` 和 `plain` / `mask`。单价覆盖这个档位的像素上限。 |
| `tool.file_search/codex-v1/http/<scope>/<store>` | 一次完成的文件搜索调用，按调用 ID 去重。管理员为相应授权提供已有索引并承担存储费。 |

文件搜索的 `scope` 取 UTF-8 编码的 Share ID、单个换行、规范化小写授权邮箱的 SHA-256 前 32 个小写十六进制字符。`store` 取原始 `vs_…` 索引 ID 的完整 SHA-256 小写十六进制。可在本地生成价格键：

```python
from hashlib import sha256

def file_search_key(share_id, email, store_id, transport="http"):
    scope = sha256((share_id + "\n" + email.lower()).encode()).hexdigest()[:32]
    store = sha256(store_id.encode()).hexdigest()
    return f"tool.file_search/codex-v1/{transport}/{scope}/{store}"
```

手工核实设置 `hostedToolVerifications[]` 的每项含 `model`、精确的 `resource` 和授权预览给出的 `binding`。该标识同时绑定 installation 和运行时指纹。管理员在核实该模型、入口和规格的执行上限后填写。发布时用保留键 `<dimension>/codex-verified-v1/<sha256(binding + LF + resource)>` 和字符串 `"0"` 编码这项独立声明，沿用既有 v2 读取器。这些元数据不能作为单价或通配授权。撤销核实记录、移除费率和调整费率均生成新的快照。

请求明细的 `grossPicos = settledPicos + absorbedPicos`。`quotedPicos` 是工具及适用文本的冻结估价，`fallbackPicos` 是当前已计量但仍待真实回执替换的估算部分。`pendingRiskPicos` 是在途占用。Model breakdown 的 `absorbedPicos` 可省略或为零；已观察实扣与人工调整仍使用原有 watermark 等式。用户限额以 Server 的事务结算为准。给有吸收金额的原周期提额时，已吸收金额不再占用新额度。

### Share Contract v15、v16 与站内按量订单

支持 `tokenMarketExecutionV1` 的双方在每个静态来源的 `execution` 中签入 Driver 契约版本 `revision` 和可接收的买家入口 `apis`。Router 对照 Client 导出的矩阵检查 Profile、Driver、协议、版本、实际绑定类型和模型策略。缺失声明只保留原已支持的操作。升级不自动扩大授权。Client 在生成请求发出前按最终模型和出站路径复核一次性许可。

新交易在 Share v16 上协商 `tokenMarketV2`、`tokenMarketSourceV1`、`tokenMarketListingV1` 和 `shareGrantCapabilitiesV1`。v15 的市场角色或旧版来源声明无法单独证明挂售。普通 Share 授权表只读展示市场身份，Client 本地编辑和普通 Router 编辑禁止写入。卖家在市场勾选商品后，由 Router 在专用操作的 `editContext` 中传入 `tokenMarketEmail` 和 `marketTargets`。每项限定供应商、API、模型、绑定及是否跟随该入口的后续模型。Router 收到匹配的 Client 授权和操作回执后才激活挂售。

卖家单独同意联网搜索时，挂售操作的 `editContext.marketWebSearch` 为 `true`。Client 保存到本地 `TokenMarketConsent.allowWebSearch`，缺省关闭。`marketTargets` 的格式不变。保留范围的编辑沿用原许可。换号、撤销或下架后旧许可失效。Client 根据已签名正文判断搜索意图，发出前再次核对本地授权、实际绑定和工具字段，只放行一个有次数限制的原生搜索工具。

Client 在已签名静态描述中提供 `marketSource.version=2`。首个 App 和 `interfaces` 中的其他 App 分别声明实际 profile、driver、protocol、provider 和绑定摘要。`listing` 识别本次市场操作，`consent` 对应这次安装上的授权生命周期。运行时展示更新不能覆盖静态来源。摘要不包含原始凭据。身份、安装、所有权或账号池变化需要重新确认。

订单使用签名 IngressContext v2，`tokenMarket.executionVersion=3`。外层 `requestId` 为尝试 ID，`userEmail` 为市场授权邮箱。签名绑定 Share、安装、方法、路径、正文摘要、时间和完整市场上下文。`tokenMarket` 记录 `orderId`、`buyerScope`、`model`、`providerId`、`providerType`、`app`、`pool`、`configRevision`、`grantRevision` 和 `expiresAtMs`。`tokenMarket.admission` 指定供应商、绑定、授权及适用的核验编号和截止时间。Client 根据签名路径确定买家 API，普通调用省略市场对象。

Responses 和 Chat Completions 各自使用 Codex 绑定，Messages 使用 Claude，Gemini 使用 Gemini。Router 保持请求协议，Client 可以复用现有适配。Client 在入口和出站前分别核对 API、绑定、授权范围、模型和截止时间。支持已验收的文本生成、内联图片和 PDF 输入、调用方执行的函数工具，以及单独授权的 Messages 和 Responses 联网搜索。计量回执按原尝试、App、API 和模型核对。具体限制见[站内 Token 市场](token-market.md)。

时段挂售复用 v16 的签名字段。Router 保存私有时区和规则，Client 只收到每次尝试的 `tokenMarket.expiresAtMs`，取原订单截止与本次连续有效窗口结束的较早者。Router 在发送许可事务中复核版本和窗口。Client 在入口和实际向上游发送前都检查，等于截止点即拒绝。签发时刻加本次接收后经过的单调时间构成校时下界。该期限不改变响应读取、用量核验、审核和入账期限。

Client 只有能确认尚未发往上游时，才可用内部错误头报告 `token_market_permit_expired` 或 `token_market_clock_skew`。Router 在本地拒绝或得到可信未执行证明时可在原订单预算内重新选池，不记卖家故障。普通 HTTP 错误、上游同名头、正文或结果不明都不能单独证明未执行。Client 在发送前发现绑定、授权或执行能力已变化时报告 `token_market_refused`，按绑定变化处理。已经开始的请求继续走原订单合同。

协商新版的市场日志增加 `marketObserved`。位 0 至 3 分别表示普通输入、输出、缓存读和缓存写的计数是否由本次计量明确提供，区分实际零值和旧数字字段的缺省值。普通 Share 和旧协议省略该字段。核验范围仅限匹配实际尝试、安装、Share、供应商、市场角色和模型的报告。

市场请求可携带以下可选的 Client 内部响应头。兼容既有 v15 隧道，无需新增授权。Client 先删除上游同名响应头，再用本机观察结果填写。Router 只从市场隧道读取，转发前剥除全部 `x-tokenswitch-internal-*`。缺失、重复或格式错误时按无该信号处理。信号不参与签名回执、用量计费或权限授予。

| 响应头 | 值与范围 |
| --- | --- |
| `x-tokenswitch-internal-market-load` | `当前占用/并发上限`，如 `7/8`。两个无符号整数，上限为正数。只报告有独立账号并发上限的受管来源。新版 Client 默认没有此上限，不发送该头，Router 按 Share 总并发计算容量。作用域来自本次尝试绑定的安装、池、Share 与配置版本。没有账号标识或上游凭据 |
| `x-tokenswitch-internal-market-error` | Client 本地生成的结构化推理错误码或入口容量拒绝码。用于区别授权、Share、账号、安装和模型过滤。Router 独立判断能否安全重试，不能仅凭上游错误正文或资源不足错误重放请求 |
