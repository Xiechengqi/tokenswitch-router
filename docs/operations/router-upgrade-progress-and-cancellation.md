# Router 升级进度与中断

适用于管理员在运维页发起的 Router 本机升级。

## 界面与交互

Operations → 服务中的升级在「版本」卡片下方显示独立浅色面板，取消旧的深色日志弹窗。日志区固定高度（窄屏 200px、640px 起 280px）并独立滚动，不随顶部提示、下载进度或底部错误信息伸缩；面板总高由状态、日志和操作三段自然叠加。只有下载阶段显示实际下载量和已知的下载百分比，不将阶段序号伪装成整体完成比例。用户向上阅读时暂停自动滚动，可点击「回到最新」。

确认升级时可展开「高级设置」。下载限速固定使用 MB/s，1 MB/s = 1,000,000 字节/秒 = 8 Mbps。留空表示不限速，支持最多 6 位小数，例如输入 `0.5` 表示每秒 500,000 字节。GitHub 下载代理默认直连，可选择 `https://sina.dev` 或自定义 HTTPS 前缀。自定义地址可带端口和子路径。

每次打开弹窗都会从当前 Router 读取设置。有效改动自动保存，取消本次升级也会保留已保存的设置。所有管理员在不同浏览器看到相同的限速、代理选项和已保存的自定义地址。已有 KiB/s 和 MiB/s 限速按原字节数换算显示，例如 256 KiB/s 显示为 0.262144 MB/s。确认升级会先等待设置保存，再使用弹窗中显示的选项创建任务。读取或写入失败时，弹窗显示错误并提供重试。连接到尚无设置接口的旧 Router 时，弹窗会提示选项仅用于本次升级。

「空闲后升级（分钟）」留空表示直接升级（默认）。填写 1 到 1440 的整数分钟后，任务仍先下载并完成全部校验，然后进入「等待空闲」：只有在最近 N 分钟内没有 AI API 请求开始或结束、且没有进行中的 AI 请求时才安装并重启。计入的只有经 Router 代理的 AI 请求（Share、gateway、模型路由、图片生成），不包括 Dashboard 轮询、Router 自己的健康探测、Client 控制台和聊一聊。长流式请求从它结束时开始计时。Router 进程刚启动时按「刚有活动」处理，因为它不知道重启前的流量。

等待没有超时。等待期间任务可以中断（清理暂存文件、保留当前程序），面板显示进行中的请求数、最近一次请求时间和预计安装时间（空闲时最多约 5 秒、有请求进行时最多约 30 秒更新一次），并提供「立即升级」：确认后跳过等待马上安装重启，写入审计 `service.upgrade.skip_idle_wait`。等待期间升级任务未结束，重启和回滚仍被服务操作锁拦住，需要先中断或立即升级。判定空闲到重启之间约 1–2 秒，此间到达的请求由既有的 30 秒优雅退出接住。

服务端将设置原子写入 `data_dir/upgrade-download-settings.json`（权限 `0600`）。空闲等待单独写入 `data_dir/upgrade-idle-settings.json`（`{"minutes":N|null}`，同样 `0600`），共用前者的 `revision`：下载设置文件拒绝未知字段，若把新分组放进去，回滚后的旧版本将无法读取设置、升级弹窗打不开。第一次使用沿用不限速、直连。速率和代理分组更新，两位管理员同时调整不同组时都会保留，同一组以最后一次成功写入为准。正在进行的任务继续使用启动时的配置。版本卡片的直连 HEAD 探测独立于升级任务。

成功下载只写开始、完成两条下载日志。开始行显示配置的限速，完成行记录大小、耗时和平均速率，两处速率均使用 MB/s。下载中的字节数及已知百分比仍随快照更新。中断或失败记录原因和已下载字节。历史日志保留原始条目。

页面挂载、刷新及重新可见时查询最近任务。运行中始终显示；结束后保留结果和日志，并出现「关闭」。浏览器仅在 `tokenswitch_router_upgrade_dismissed_v1:<accountId>` 中记录该账号关闭的任务 ID，不保存日志或凭据。其他账号和新任务不受影响，同账号标签页同步关闭记录。最近任务在下一次升级开始时被替换，不提供无限增长的历史列表。

升级完成不强制刷新页面；版本卡片重新读取实际运行信息。前端资源更新继续使用现有 `UiUpdateNotice` 提示。用户刷新后从后端恢复未关闭的升级窗口。服务完全不可达时无法重新加载网页，已打开页面保留进度并重连，服务恢复后可再次刷新。

## 状态与持久化

`src/admin/upgrade_task.rs` 保存任务状态和有序日志；`src/admin/upgrade.rs` 执行下载、校验、安装、重启和恢复。状态为：

| 状态 | 意义 | 可关闭 |
| --- | --- | --- |
| `running` | 准备、下载、校验、计算指纹或安装 | 否 |
| `cancelling` | 已接受中断，正在停止并清理 | 否 |
| `restarting` | 等待目标进程接管或确认就绪 | 否 |
| `success` | 新实例已运行目标程序且服务就绪 | 是 |
| `failed` | 升级执行、清理或持久化失败 | 是 |
| `cancelled` | 中断结束且暂存文件已清理 | 是 |
| `interrupted` | 原进程意外停止，未完成升级 | 是 |

阶段独立为 `preparing/downloading/hashing/validating/waiting_idle/installing/restarting/verifying/complete`；`waiting_idle` 只在设置了空闲等待时出现，可中断，步骤号与 `validating` 相同。journal 落盘时该阶段一律记为 `validating`（接口和页面仍显示 `waiting_idle`），任务在该阶段结束时也改记为 `validating`：即使等待中进程停止、手动换回不认识 `waiting_idle` 的旧版本，旧版本也能读取 journal，并和新版本一样把未完成任务记为中断、保留当前程序。任务快照另含可选的 `idleWait: {minutes,since,inFlight,lastActivityAt,readyAt,skipped,finished}`，旧版本读取时忽略。空闲窗口自然满足后 `finished=true`，此后「立即升级」返回 `409 UPGRADE_NOT_WAITING`，不会把自动安装记成管理员跳过；后端计算 `canCancel`，前端不得仅凭阶段名称自行授权。`binaryReplaced` 区分替换前失败和替换后恢复失败，淘汰“一切失败都未替换二进制”的文案。

最近任务写入 `data_dir/upgrade/current.json`，目录为 `0700`、新文件为 `0600`。临时文件写入、文件 fsync、同目录 rename、目录 fsync 后才发布新快照。任务和日志同一快照提交，避免状态与日志序号不一致。日志保留最近 1000 条，每条消息最多 1024 字符；journal 读取和写入均限制为 8 MiB。传输中至多每秒发布一次字节状态，只递增 revision。下载结束、阶段切换和结果立即落盘。日志使用 `seq`，快照使用 `revision`。落盘失败时内存快照的 `revision` 仍会递增并被浏览器看到，因此新进程加载 journal 时把 `revision` 抬到不低于当前毫秒时间戳，保证恢复后发布的状态不会被已打开页面当作旧状态丢弃。

落盘失败时停止替换前的执行，并禁止新升级、重启和回滚，保留实时故障提示；不得因为任务“失败”就绕过持久化故障。损坏或未知版本 journal 只隔离维护动作，不阻塞 Router 为已有用户提供服务。排查服务日志、保留故障文件并恢复正确状态后重启，重新核对 journal。不要通过删除业务数据库或更换 Client 身份处理此问题。

## 中断边界

准备、下载、程序自检、`build-info`、`check-db`、哈希计算和等待空闲可中断；数据库检查继续使用既有兼容检查，不执行业务 schema migration。下载的请求等待、流读取和文件写入监听取消信号；检查子进程取消或超时时显式 kill 并 wait，`kill_on_drop` 作为兜底；哈希分块读取并监听取消信号。

接受取消和进入 `installing` 使用同一任务锁，均先持久化再发布。取消先成功则禁止进入安装；安装先成功则返回 `409 UPGRADE_NOT_CANCELLABLE`。整个备份、替换和重启交接阶段不可中断。只有停止完成并清理暂存文件后才写 `cancelled`，清理失败写 `failed` 并保留具体诊断。

中断请求与新任务的发布还通过 registry 锁串行化，旧任务的重复取消不能覆盖新任务 journal。重复取消同一已中断任务返回现状，不重复改写。升级、重启、回滚共享服务操作锁，任一任务进行中均拒绝冲突操作；安排重启后继续保留本进程的维护锁定。

“立即中断”指请求送达并被接受后立即触发停止，不等待下载或校验自身的超时；网络不可达、内核 I/O 及进程回收不具备毫秒级完成保证。离开页面、关闭订阅及前端请求超时不会取消服务端任务。

## 安装与重启确认

升级目标为固定官方 GitHub 仓库 `latest` 下的 Linux AMD64 程序。直连走 GitHub HTTPS。选择代理时，Router 在完整官方 URL 前加上所选前缀，先读取同名的 `.sigstore.json` 签名证明，再下载二进制。证明和程序均计入限速。重定向最多五次，接受原 HTTPS 源和官方 GitHub 发布资产主机。若代理尚未同步证明，任务在请求二进制前结束。管理员可以等代理同步后重试，也可以在新的升级任务中选择直连。

Router 使用内置的 Sigstore 公共信任根离线验证 GitHub Actions OIDC 签发者和本仓库 master 发布工作流的精确身份。签名声明绑定文件名、大小、SHA-256 和工作流运行序号。正式构建拒绝低于自身运行序号的代理发布物。执行任何候选程序前先核对暂存文件的 SHA-256，镜像更新期间遇到文件与证明不一致可稍后重试。经过兼容自检的摘要也用于重启后核对运行程序。候选的 `build-info` 须声明 `upgradeProtocolVersion=1`。

不限速的二进制下载保留 180 秒总时限。限速下载按已消费字节的目标耗时或实际节流等待（取较大值）延长总时限，支持未报告 Content-Length 的传输。建立连接最多等待 10 秒，响应头与等待读取数据各有 30 秒期限，主动限速等待可随时中断。

旧程序先复制到同目录暂存备份，文件 fsync 后原子覆盖 `.bak` 并同步目录，再原子覆盖安装目标；不再先将安装路径移走。大文件备份放入 blocking worker。替换事实与重启交接先写 journal，再创建既有 systemd/nohup 重启子进程；成功创建子进程只表示 `restarting`。

新实例启动后读取 journal，以 `/proc/self/exe` 的 SHA-256 核对实际运行程序，而非只检查已经被替换的安装路径。还须满足实例 ID 已变化；HTTP 和 SSH 监听均绑定并启动之后，由本进程无代理 loopback 探测确认：HTTP 健康检查报告数据库可用，SSH 端口返回 `SSH-` 标识（仅端口已绑定不算，内核 backlog 也会完成 TCP 握手），再持久化 `success`。相同 binary 的升级同样需要实例变化。过去已经结束的任务不会因一次普通启动被改写成成功。

若原进程安排重启后仍存活 300 秒，则由该原进程记录明确的重启失败。原进程已经消失时，浏览器不能仅凭连接超时推断成功或失败。新进程最多等待 300 秒确认就绪，超时则写入 `failed`（保留 `binaryReplaced`，错误中说明未就绪的是 HTTP/数据库还是 SSH），并解除服务操作锁。等待期间页面提示检查服务日志并继续重连。替换后安排重启失败会保留 `.bak` 和实际替换状态。管理员可查看诊断后重启，或在兼容性检查通过后回滚。

## 回滚前检查

升级确认框会提醒管理员，新版本如果改了数据库，升级后就不能回滚。新程序首次启动时，已有本地业务库需要改动才会先尝试备份。失败会告警，升级继续。页面回滚只交换程序。需要恢复旧数据时先停服务，用新程序执行 `restore-db`，再换回旧程序并启动。详见[数据库备份与恢复](runbook-database-backup.md)。

公开接口 `GET /v1/admin/version` 保留 `rollbackAvailable` 和 `rollbackPath`。只有管理员请求才启动预查并可能收到 `rollback`。备份的 `build-info` 可读时，附带 `version`、`commit` 和 `buildTime`。构建信息缺失不影响兼容性判断。

| `rollback.state` | 页面行为 |
| --- | --- |
| `ready` | 显示目标版本和构建时间。服务空闲时可点回滚，第一步确认目标，第二步确认当前程序将成为备份。 |
| `incompatible` | 禁用回滚。旧程序打不开当前数据库，请等修复版发布后再升级。有升级前备份时另给出恢复说明。 |
| `check_failed` | 禁用回滚，提示刷新后再试。 |
| `missing` | 禁用回滚，提示未找到备份。 |
| 缺少 `rollback` | 显示正在检查，禁用回滚，3 秒后再请求一次。旧 Router 也可能缺少这个字段。 |

同一进程按 `.bak` 的修改时间和大小复用结果，并发请求共用一次检查。检查失败后下次重新查。预查和最新版本查询并行，预查最多等 3 秒。超时或请求断开后后台继续检查并回收子进程。备份路径放在默认收起的「详情」中。

`POST /v1/admin/rollback` 取得服务操作锁后，每次都重新执行备份的 `--help`（5 秒）和只读 `check-db`（30 秒）。只有通过后才互换文件、安排重启并记录 `service.rollback`。检查被拒绝时两个文件及其权限都不变，不安排重启，立即释放锁，并在 `service.rollback_refused` 中记录错误码。页面展示上表对应的提示，原始错误放在「详情」中。

- `409 ROLLBACK_DATABASE_INCOMPATIBLE` 表示旧程序以非零状态退出，且报告数据库版本过新、历史版本不符或校验和不同。
- `409 ROLLBACK_CHECK_FAILED` 表示无法启动检查、超时或出现其他错误。没有跳过检查的选项。

## 浏览器协议

下列升级接口要求管理员会话，状态响应禁止缓存。

| 接口 | 请求／响应 |
| --- | --- |
| `GET /v1/admin/upgrade/settings` | 读取本机共享设置，返回 `revision`、`rate: {value,unit}`、`proxy: {mode,customUrl}`、`idle: {minutes}` |
| `PATCH /v1/admin/upgrade/settings` | 管理员提交一个或多个完整分组。`idle.minutes` 为 1–1440 的整数或 `null`（直接升级）。弹窗以整数 B/s 保存限速，`null` 表示不限速。代理模式为 `direct/sina/custom`。可附带 `expectedRevision`，版本过期时返回 `409 UPGRADE_SETTINGS_CHANGED` 和当前版本。成功后返回新的设置和版本 |
| `POST /v1/admin/upgrade` | 默认直连、不限速，兼容无请求体调用，返回 `{taskId,task}` |
| `POST /v1/admin/upgrade/start` | JSON 可选字段 `maxDownloadBytesPerSecond`（1 到 9007199254740991 的整数）、`githubProxyBaseUrl`（HTTPS 前缀）和 `idleMinutes`（1–1440），返回同一任务结构 |
| `GET /v1/admin/upgrade/status?taskId=...` | 返回 `{task}`；不传 ID 发现最近任务，无任务为 `null`，旧 ID 为 404 |
| `POST /v1/admin/upgrade/cancel` | 请求 `{taskId}`；返回已接受的任务状态，或明确冲突 |
| `POST /v1/admin/upgrade/skip-idle-wait` | 请求 `{taskId}`；仅 `waiting_idle` 阶段有效，返回任务；否则 `409 UPGRADE_NOT_WAITING`，旧 ID 为 `409 UPGRADE_TASK_CHANGED` |
| `GET /v1/admin/upgrade/stream?taskId=...&afterSeq=...` | SSE `log/state/done`；日志 ID 为 `<taskId>:<seq>`，支持同任务的 `Last-Event-ID` |

SSE 在读取快照前订阅唤醒信号，每次从 journal 内存快照按序补发。broadcast 只作唤醒，不作为日志权威，因此订阅时序或接收 lag 不丢失保留范围内的日志。`state` 不重复携带日志正文。前端合并轮询与 SSE 时按任务、revision 和 seq 去重，不让迟到的旧查询回退结果或覆盖下一轮任务。凭据轮换后重新读取会话 token 建立订阅；登录上下文变化时取消旧请求并丢弃旧回调。

进入重启交接时发送最后的 state 并结束旧 SSE，浏览器改为轮询状态，避免该流拖住旧进程的优雅 HTTP drain；这不是任务终态，也不会解锁服务操作。新进程仍在验证时可重新订阅，确认后按正常终态处理。

## 验证

`cargo test --locked --bin tokenswitch-router upgrade` 覆盖下载、中断与安装边界、任务互斥、journal 恢复、共享设置的管理员鉴权和并发写入。前端使用 `npm run test:router-upgrade` 验证输入与状态合并。运行 `npm run build` 后，`npm run test:router-upgrade-browser` 用本地模拟 API 检查中英文确认、桌面和窄屏、设置保存重试、跨浏览器加载及旧后端响应。

发布作业对本次最终产物执行 `tokenswitch-router verify-release-attestation ASSET PROOF`，成功后上传这一对文件。该命令也可在本地使用，仅校验证明和文件。
