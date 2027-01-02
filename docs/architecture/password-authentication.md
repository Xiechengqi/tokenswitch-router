# Router 密码登录与本机密码管理

## 用户流程

Router 默认使用邮箱验证码登录，也可以选择密码登录。密码是可选项，不替代邮箱所有权验证；未注册或尚未设置密码的邮箱都会得到同一条提示：

> 当前用户不能使用密码登录，请使用验证码登录后，再设置登录密码。

未设置密码的用户，每次真正完成验证码登录后会自动打开一次设置弹窗，可以「稍后设置」。刷新页面、切换页面、后台读取 Session 或轮换 Token 不会再次弹出。设置入口始终在右上角用户菜单中；设置后入口变成「修改登录密码」。登录回跳会等待已打开的登录／密码弹窗完成或关闭。

设置规则：

- 使用 6–128 个 Unicode 字符，不允许控制字符或全空白密码，最多 512 个 UTF-8 字节；不强制大小写、数字、符号组合。网页、API 和 CLI 使用相同规则，CLI 交互输入前显示长度要求。
- 保留首尾空格，支持长口令和粘贴。网页密码输入框直接显示输入内容，新密码需输入两次。
- 用邮箱验证码登录后 10 分钟内，可以直接设置或修改密码。「忘记密码」也走这条路径。服务器按原登录时间判断，刷新会话和用验证码改密都不会延长这段时间。
- 其他会话（包括刚用密码登录、切换来的账号和旧会话）设置密码前要验证邮箱。已有密码时可输入当前密码，也可以选「忘记了？用邮箱验证码」。
- 选择邮箱验证后，核对打码的邮箱，点击「发送验证码」，输入六位验证码，再点击「保存密码」。重发失败时，之前的验证码在过期前仍可用。填写期间超过 10 分钟，页面会保留新密码并提示补充验证。
- 邮件未配置或发不出去时，已有密码的用户仍可用当前密码。首次设置需要验证但收不到验证码时，请稍后重试或联系站长。站长可使用本机 CLI 设置。
- 改密会立即撤销此前所有浏览器 access / refresh token，包括 refresh 的 30 秒并发宽限。网页改密只为当前设备签发替换会话；CLI 改密不签发会话。
- 不改变角色、账号禁用状态、API Token、Share 授权、租用或钱包资金。密码登录不会创建用户、验证邮箱或解除禁用。

每次设置或修改登录密码，本人的铃铛都会收到一条安全通知。首次设置和修改的标题不同。本机 CLI 操作会注明由站长在服务器上修改。通知链接到账户安全页（`/account/security/`）。如果不是本人操作，请立即用邮箱验证码登录并重设密码。

网页和本机 CLI 都在改密事务中写入一条必达的 `login_password_changed` 事件。入队失败时整笔改密回滚。首次设置与后续修改分别提示，邮件和已启用的 Telegram 共用双语文案及账号安全链接。外发失败不影响已提交的改密。输错密码不会触发通知。

账号在一台没登录过的设备上登录时，本人会收到一条必达的 `login_new_device` 通知，写明设备、国家或地区、登录方式和时间，链接到 `/account/security/#devices`。用密码登录时铃铛、邮件和已启用的 Telegram 都会收到，同一用户 24 小时内最多外发 5 条，多出的只进铃铛。用邮箱验证码登录时只进铃铛，因为本人刚收到过验证码邮件。第一次注册登录、同一浏览器再次登录（包括普通「退出登录」之后）、切换账号、刷新和改密都不提醒。被「退出」或「退出其他设备」踢掉的设备再次登录时按新设备提醒。设备记录或通知写入失败只记日志，登录照常成功。

「账户 → 安全 → 已登录的设备」列出仍登录着的浏览器，可以单独退出，也可以退出其他全部设备。退出后，该设备上这个账号的访问令牌、刷新令牌（含 30 秒并发宽限）、切回资格和已打开的 Client 网页窗口立即失效。API Key、Share、租约和该浏览器里的其他账号不受影响。发现不认识的设备时，先退出它，再修改登录密码。接口见[协议文档](protocol.md#已登录的设备)。

登录密码也用于确认钱包中的高风险操作（首次转给某人、≥ 500 美元的转账、卡密交付或导出、Owner 财务写入），见[钱包安全](../wallet/market-wallet-security.md)。新设置的密码立即可用于确认，没有冷却期。确认使用与登录相同的持久化尝试预算。

凭据表只保存 Argon2id 哈希。通知载荷只含来源、是否首次设置、改密后的认证版本和时间，绝不包含密码、哈希、会话号或 IP。新设备通知的载荷只含设备名、国家代码、登录方式、时间和是否外发。设备名由 User-Agent 归纳成「Chrome · Windows」这类固定写法，不保存原始 User-Agent 和 IP。日志、审计和 CLI 输出不记录密码。

升级前排入 `auth_password_notifications` 的邮件由原任务继续处理。新改密只写 `market_notification_outbox`，避免重复发信。迁移 121 以前密封的密码在投递时也不会写入邮件。旧队列的加密内容用独立的 XChaCha20-Poly1305 密钥绑定改密事件和收件邮箱。成功、永久失败、过期或被新密码取代后清空载荷。停机期间的清理会在重启后继续，历史备份和收件端邮件不在清理范围内。

旧队列的密钥位于 `<TOKENSWITCH_ROUTER_DATA_DIR>/password-notice-key`，首次需要时原子创建，Unix 权限 `0600`。必须连同数据库妥善保护和备份。存在待发送密文时密钥丢失不会静默重新生成。新改密不依赖此密钥。

## API Key 与登录

「账户 → 安全」的 [API Key 列表](../market/account-market-ux.md#账户安全与-api-key) 需要已登录的账号。注册、密码登录和验证码登录都不会创建管理 Key。工具 Key 只能调用允许的 Share 与统一网关，不能进入 Client 控制台、修改 Share、访问市场与钱包或管理其他 Key。Share 子域名可以跳转主站登录管理，原管理 Key 仍可用于解锁。

Sign in under **Account → Security** to manage keys. Login creates no management key. A tool key can call allowed Shares directly or through the gateway. It gives no access to settings, the Client console, markets, wallets or key management.

## 同一浏览器切换 Router 账号

点击右上角头像，选择「添加账号」，通过邮箱验证码或密码登录。成功后新账号成为当前账号。菜单列出最近用过的三个其他账号，点击邮箱就能切换。「管理已登录账号」可以查看全部账号，也可以单独移除。每个浏览器最多保存 10 个账号，重复登录同一邮箱只更新原记录。

**仅在可信设备上添加账号。** 能使用此浏览器的人也能切换到保存的账号，包括管理员。切换会同步到此浏览器的所有同源 Router 标签页。请先保存其他标签页中的草稿。原账号的独立和内嵌 Client 窗口、终端会失去原会话授权。切换不会取消租约、修改 Share 或轮换 API Token，也不影响其他设备的登录。

- 「退出当前账号」会移除当前账号。如果还保存着其他账号，页面让你自己选择，不会自动登录另一个账号。
- 「退出所有账号」需要确认，范围是当前浏览器的此 Router 站点。共用设备用完后应选择这一项。
- 账号的刷新期限到期、密码在其他设备被修改或会话被撤销后，选择该账号会预填邮箱，仍需重新登录。清除站点数据会失去已保存账号的快切能力。
- 已认领的 Client 先检查当前账号的权限。必要时可以从本机已登录账号中选择，也可以重新登录。首次认领、拒绝安装和旧 Client 的密码管理入口始终要求交互登录。

账号列表和切换凭据的约束见[协议中的浏览器账号管理](protocol.md#浏览器账号管理)。

## 本机 CLI：所有已有用户均可设置／替换密码

以下命令只供 Router 部署管理员使用，不是 Router HTTP 管理 API。Router owner、Provider 和普通用户使用同一套命令；不要求原密码，也不依赖邮件渠道可用。

### 在线管理（默认，推荐）

在 Router 所在主机上，以 root 或 Router 服务进程的系统用户执行，使用部署时的同一配置文件：

```bash
tokenswitch-router user password status --email user@example.com --env-file /path/to/router.env
tokenswitch-router user password set --email user@example.com --env-file /path/to/router.env
```

`set` 会先展示目标 Router、数据库、用户和已有密码状态，要求确认，再用无回显方式输入两次新密码。不存在的用户直接报错，不会顺便注册账号。

自动化可通过标准输入传递密码，必须同时使用 `--yes`：

```bash
secret-tool lookup service router-login user user@example.com |
  tokenswitch-router user password set --email user@example.com \
    --env-file /path/to/router.env --password-stdin --yes
```

示例中的 `secret-tool` 仅表示从受控密码源读取，可替换为自己的 Secret Manager。不要把明文密码放进命令行、shell 历史、环境变量或日志。CLI 不支持 `--password 明文`。stdin 最多读取 1024 字节，仅剥除末尾一个 LF 或 CRLF，不 trim 密码空格。

命令在发送设置请求前打印操作 UUID。若超时或连接中断，不要立即再次重置，更不要自动改用离线写入；先查询操作结果：

```bash
tokenswitch-router user password result --operation-id OPERATION_UUID --env-file /path/to/router.env
```

查到结果代表该操作已提交，输出的是该用户当前凭据状态，不包含密码或 hash。其他重置可能已使当前版本高于原操作版本；原操作版本记录在 `auth_password_events`。查不到时再运行 `status`，结合审计后决定是否重试。

在线通道固定为 `<TOKENSWITCH_ROUTER_DATA_DIR>/admin/user-password.sock`，目录 `0700`、socket `0600`；双方检查系统 UID，服务端仅接受 root 或自身 UID。连接数、请求字节数和处理时间均有限制。不会开放 TCP 管理端口。拒绝不安全的目录权限、符号链接或同名普通文件，不会覆盖它们。

### 离线救援（必须显式选择）

Router 已停止时：

```bash
tokenswitch-router user password set --email user@example.com \
  --env-file /path/to/router.env --offline
```

离线模式仍要求 root 或数据目录所属系统用户，且数据目录和数据库必须已经存在、不能是符号链接。取得与 Router 启动相同的独占进程锁后才操作数据库；Router 正在运行时直接拒绝。不会自动初始化空库、运行迁移或创建用户。

首次升级到支持密码的版本，先正常启动 Router 一次以安装 migration 90，再使用离线命令。若数据目录／数据库在配置中使用相对路径，执行命令时必须与服务使用同一工作目录；生产建议使用绝对路径。以不同系统用户执行时，也必须明确选中部署配置，不能误用该用户默认数据目录。

支持项目已有 local / Turso 数据库模式；Turso 仍需要远端可用，不允许断网写入，也不能用其他实例绕过单个可写 Router 的部署约束。没有邮件配置时变更照常提交，通知留在 outbox，启动且邮件恢复后在投递窗口内尝试发送。

## 安全、事务和限流

- Argon2id v19：64 MiB、3 次迭代、1 lane、每次独立随机盐。只存 PHC hash；最多同时执行 2 个计算任务，阻塞任务取消前也持有内存预算。
- 未配置密码和未知账号均执行同成本 dummy 验证，不提供公开密码状态查询接口。已配置账号输错密码／禁用／未验证邮箱返回统一错误。
- 登录使用 auth device Ed25519 签名，action 为 `auth_password_login`，绑定完整邮箱、密码、时间和 nonce。nonce 独立于验证码请求记录，不能重放。只允许可信浏览器 Origin，非浏览器签名客户端可省略 Origin。
- 网页改密只接受有效 Session 的显式 Bearer，并校验浏览器来源。Cookie、开发模式或 API Token 都不能代替。服务器检查新密码、版本和所需验证，提交时再次检查会话与版本。当前密码在数据库锁外核对。
- 密码登录与网页改密共用 15 分钟内的尝试上限。邮箱与来源 IP 组合为 10 次，同一邮箱跨 IP 为 100 次，每 IP 60 次，每设备 20 次，Router 全局 2000 次。记录持久化，重启不清零。改密请求的字段组合有误、新密码不合规、版本不符或缺少验证时不计次。通过这些检查后在 Argon2 计算前占一次，验证失败也计次。计算繁忙返回可重试的 `503`。
- 验证码登录不占密码尝试次数。用验证码改密占一次密码尝试，并沿用登录验证码的发码限制、有效期和输错次数。输错单独计次。验证码错误或当前密码错误返回 `403`，次数耗尽返回 `429`，页面不会刷新会话并自动重试。
- 网页和 CLI 在同一事务内核对版本、提升 `users.auth_version`、替换密码哈希、撤销全部旧 Session、写一条审计和一条通知。网页还在该事务内签发替换会话，使用验证码时一并作废该码。任何一步失败，整笔回滚，正确的验证码仍可在有效期内使用。
- Session 解析和 refresh 在写事务中向权威数据库检查版本。Turso 不能用尚未同步的本地副本继续接受已经撤销的登录会话。
- 网页密码请求固定到发起时的登录上下文；普通 token 轮换可以继续，但其他标签页切换账号、重新登录或主动退出后，不会以新会话重试旧改密请求，也不会用旧响应覆盖新登录。
- 邮件因发信配置或额度问题被明确拒绝时，通常 10 分钟后重试，补发窗口最长 24 小时。详见[通知投递规则](../wallet/market-financial-session-notifications.md)。
- 每个渠道投递前都会核对 `users.auth_version`。再次改密后，旧事件尚未发出的邮件和 Telegram 停发，铃铛保留每次记录。已经开始的外部投递无法撤回。
- 旧任务的邮件最多尝试 6 次，最长保留 12 小时。再次改密会作废旧队列中尚未完成的邮件。

## 验收与运维

```bash
cargo test --locked password_auth::tests
cargo test --locked user_cli::tests
cargo test --locked session_
cargo test --locked auth_code_verification_
cargo test --locked schema::tests
npm --prefix frontend run test:auth-password
npm --prefix frontend run test:auth-password-browser
```

浏览器测试使用本地静态导出、mock API 和真实设备签名，不截屏、不发邮件、不改生产用户。密码、安全通知和 CLI 测试均已加入 CI。发布后无需强制已有用户立即改密：原 Session 与 API Token 保持原行为，只有用户主动设置／重置密码时才撤销其旧 Session。
