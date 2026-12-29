# 业务数据库备份与恢复

恢复会把整站的业务数据退回到备份时间。**这之后的充值、订单和出租记录都会丢。** 支付平台、已投递的邮件、Client 和用户手里的卡密不会随之退回。先封住对外入口，保留原库和对账证据，核对完再放行。

## 平时保留什么

在「运维 → 服务与版本 → 数据库备份」查看时间、压缩后大小和份数。「立即备份」生成的是手动备份，单独留最近 3 份，多点几次不会挤掉每日备份，也不推迟当天的每日备份。详情列出文件路径，网页不提供下载。Turso 模式由 Turso 备份和恢复，本手册的命令只适用于本地库。

- 以服务账号的 `TOKENSWITCH_ROUTER_DATA_DIR` 为准。默认业务库是该目录里的 `tokenswitch-router.db`，可用 `TOKENSWITCH_ROUTER_DB_PATH` 单独指定。备份始终在数据目录的 `backups/`，目录权限 0700，文件 0600。
- 文件名如 `20261229T040000Z-daily-0230.db.zst`。时间为 UTC，末尾数字是备份内的数据库版本。启动 10 分钟后开始检查，距上份每日备份满 24 小时再做，留 7 份。手动备份的文件名带 `manual`，留 3 份。已有库需要升级时先留一份 `before-migration`，留 3 份，同一数据库版本只留最新一份，所以反复升级失败不会挤掉升级前的那份。新站和普通重启跳过。升级前备份会延长启动，失败时继续升级，务必确认有可用副本。
- 备份盘至少留出业务库大小的两倍再加 1 GiB。失败先查空间、写权限和 Router 日志。检查失败时保留旧文件，先核查库和磁盘。状态在 `backups/status.json`。失败后每小时重试，升级后的重试只能保存当时的数据。启用指标时，启动满一小时且超过 48 小时没有成功备份，或升级前备份失败，会产生 `database_backup_stale` 警告。无法读取状态时先排除权限、目录链接和文件损坏，不能据此判断已恢复。
- 只含业务库。指标库、服务器日志、配置和密钥都要单独管理。放在同一台机器上的副本也会随机器损坏而丢失。

### 复制到别处

1. 选用详情里已经完成的 `.db.zst`。保留原文件名。只复制成品，勿复制正在使用的数据库、旁文件或点号开头的临时文件。
2. 将另一台机器的受保护存储挂载到独立目录。以下变量分别指向成品完整路径和已挂载的私有目录。每次使用新的目标目录，确认挂载有效，避免写回本机。

   ```sh
   umask 077
   install -m 600 -- "$BACKUP" "$DEST/"
   cmp -- "$BACKUP" "$DEST/$(basename "$BACKUP")"
   zstd -t -- "$DEST/$(basename "$BACKUP")"
   ```

3. 同批保存数据目录里的 `market-payment-master-key`、`token-market-master-key`、`request-moderation-master-key`。放进另一个受限的加密保管位置，权限 0600，按备份日期标记版本。若配置了环境变量，另存对应的 `TOKENSWITCH_ROUTER_{MARKET_PAYMENT,TOKEN_MARKET,REQUEST_MODERATION}_MASTER_KEYS` 或单数 `_MASTER_KEY`，保留解开历史密文所需的所有版本。换机且旧库里还有待发的旧版改密邮件时，另带 `password-notice-key`，见[密码登录](../architecture/password-authentication.md)。勿打印、提交或发送密钥内容。依据为 `SecretRing::load` 和三个模块的 `KeyRingSpec`。
4. 定期在隔离目录演练，指定独立数据目录和数据库路径，禁止对外收发请求。只用可信副本和匹配的程序，核对时间及业务记录。压缩校验不能证明业务数据正确。

## 离线恢复

1. 确定故障时间和最后一份正确备份，记录其 UTC 时间。封住公网、Client 接入和自动重启，隔离支付、通知等外发流量。先收集备份之后的独立记录，停服务。下例适用于默认 systemd 单元，其他部署使用原管理方式。
2. 使用与服务相同的账号、工作目录和环境，核对数据目录、业务库真实路径、运行模式和密钥版本。保留当前程序及未改动的原库、同名 `-wal`、`-shm` 和日志。目标盘须能同时容纳旧库与完整解压后的新库。换机时先准备好真实库目录和密钥。
3. 使用支持这份数据库版本的程序执行恢复。将 `BACKUP` 设为选中的成品路径。

   ```sh
   systemctl stop tokenswitch-router.service
   tokenswitch-router restore-db "$BACKUP"
   tokenswitch-router check-db
   ```

   确认前会打印要替换的数据库路径。它和服务实际使用的路径不一致时请取消，先改对账号、工作目录或环境。程序取得数据目录的 `tokenswitch-router.lock`，先在真实库目录解压，检查完整性和数据库版本，继承现有库的所有者和权限并同步到磁盘。确认打印的备份时间及损失范围后输入 `y`。无终端时需显式加 `--yes`，只用于已确认时间和路径的自动化。拿不到锁、检查失败或取消时不替换当前库。启动服务前先读下节。
4. 如需退回改过数据库的升级，**停服务 → 用新程序执行 `restore-db` 恢复本次升级前备份 → 换回对应的旧程序 → 用旧程序执行 `check-db` → 再启动**。保留新程序直至确认旧程序可用。切勿在恢复后先用新程序启动服务，否则它会再次升级数据库。网页回滚只换程序，见[回滚前检查](router-upgrade-progress-and-cancellation.md#回滚前检查)。
5. 继续隔离对外流量，执行 `systemctl start tokenswitch-router.service`。服务启动即可能运行对账、通知和租约任务。按下文分阶段放行并记录每项差异。

### 中断和留旧文件

`database_restore::finish` 在确认后写入真实库旁的 `<库名>.restore.json`，再按主库、`-wal`、`-shm` 的顺序给现存文件各加 `.before-restore-<UTC时间>` 后缀，最后换入新库。原路径是链接时，链接保持不变。留旧文件不会自动删除。保留同一时间的整组文件，尤其不要把旧 `-wal` 放在新库旁边。

停电后保持配置和挂载不变。使用支持恢复标记的程序启动，或再执行恢复命令。两者都会先运行 `database_restore::resume`，在打开业务库前完成已确认的替换。若再次出现确认提示，那是新的一次恢复，已经续做成功时请取消。确认前中断会在库旁留下 `.<库名>.router-restore-*.db`，下次启动或恢复时自动清掉。**标记仍在时不要切到不认识标记的旧程序。**

报告标记错误、文件缺失或冲突时保持停机。先核对挂载、链接、权限和标记所列文件，保全目录原状。不要删除标记、创建空库、单独挪回旧库或手改文件身份。找回原始文件后重试。无法还原这组文件时，保留故障目录，在独立的新目录用已核实的成品和密钥恢复，完成检查后再切换服务配置。

## 恢复到旧数据后会怎样

按下表顺序排查。时间范围从备份开始到停机，先用保全的旧库副本、商户流水、邮件记录和 Client 侧记录逐项比对。不能仅凭恢复后的库判定一笔外部操作从未发生。

| 顺序与检查对象 | 风险和站长操作 | 代码依据 |
|---|---|---|
| 1. 登录和密钥 | 恢复后撤销记录和账号认证版本一并退回。备份时有效、此后撤销且仍未过期的登录或刷新凭据可能再次有效。备份后新发的可能失效。先复核管理员、封禁、密码变更和设备，重新撤销风险会话。Share API Key 的撤销、到期与日限额，Token 市场 Key 的撤销、轮换及认证版本也会退回。核对并重新吊销或轮换，不要只改密码。 | `revoke_session_by_access_token`、`get_session_by_access_hash`、`get_refreshable_session_by_refresh_hash`、`resolve_session_by_access_token`、`lookup_key_for_request`、`share_keys::lookup`、`token_market::inference::{principal,verify}` |
| 2. 卡密 | 备份时已有且后来用掉的卡可能又能兑换，旧的持有人、挂售和冻结状态也会回来。备份后生成的卡可能查不到。先暂停相关交易，按卡编号核对已发放、转手、冻结和兑换记录，隔离有疑问的卡，防止二次兑付。 | `market_vouchers::cards::{redeem_code,redeem_cards,redeem}` 在同一库中登记钱包入账和卡状态 |
| 3. 支付和充值 | 先核对商户、渠道版本、密钥及冻结状态，按下表逐笔核对外部流水号、本地订单、到账金额、退款和冲正。只在准备好处理重复或漏单后恢复对账和回调。外部平台是否再次发送成功回调没确认。不要重放旧请求或为测试发起真实交易。 | `market_payments` 下表所列函数 |
| 4. 钱包与订单 | 可用、冻结、流水、退款、结算和订单都退回，同一笔钱可能少记也可能多出可花余额。按用户核对可用和冻结数、未结订单、转账、卡密、提现或退款凭证。库内对账只比较现有账本与冻结记录，无法发现整笔消失的交易。保留差异并走财务核对流程，避免直接改余额或重复入账。 | `market_wallet::{post_journal_tx,wallet_snapshot_tx,reconcile_wallet_tx}` |
| 5. Client 与租约 | 核对安装身份、归属、租户、工作区、操作序号及最后回执。先只放行已核实的 Client。序号不一致导致等待回执时暂停该租约的新操作，保留双方证据，勿强行改序号。 | 下节的 `probe`、`apply_status`、`check_nonce` |
| 6. Share 授权与用量 | 逐份核对所有者、用户、有效期、终止记录、市场权益和额度。撤销过的授权可能重新有效，新增的可能消失。恢复同步后再对照 Client 及请求日志检查用量和结算，避免重复出售、误扣或多给额度。 | 下节的 `upsert_share_tx`、`effective_share_user_tokens`、`upsert_share_request_log_tx` |
| 7. 待发通知 | 启用外发前核对发件队列和投递平台记录。到期待发和领取超时的任务可再次领取，备份后已送达的邮件仍可能重发。邮件会带幂等键，服务商能否一直去重没确认。市场通知对部分结果不明的投递会停止重试，包括已尝试的 Telegram 在途任务和已尝试满 23 小时的邮件。但恢复到尝试之前就没有这份证据。指标库中的告警投递记录不会随业务库退回。 | `market_notifications::{claim_tx,run_service}`、`delivery::{prepare_in_tx,deliver}`、`notifications::{run_notification_cycle,send_resend_frozen_email_to}`、`alerting::store::AlertStore::claim_delivery` |

最后确认新备份能生成，把校验过的新副本另存，再开放一般访问、交易和通知。未解决的差异单独留档并限制相关账号或租约。

### 三种支付的补认边界

| 渠道 | 本地单还在时 | 本地单随恢复消失时 | 代码依据 |
|---|---|---|---|
| Binance Pay | 使用只读交易历史轮询，没有到账回调。按旧游标继续，窗口重叠 10 分钟，单次最多 1 小时，最远回看 7 天。匹配原单、币种、金额、时间及付款人等检查通过时可补认，异常转人工。 | 未匹配的到账可能作为孤款告警，不能靠它恢复原单或确定买家。尤其核对相同金额的其他订单和超过 7 天的缺口。 | `binance_pay::{lease_due_accounts_tx,apply_poll_result_tx,candidate_order_tx,evaluate_transfer_tx,credit_transfer_tx,report_orphan_tx}` |
| DujiaoPay | 回调提供线索，到账以认证查单及所需的链上核验为准。未绑定网关单号时可尝试按商户单号找回。满足条件可补认。另有每日近 7 天及每周全量已支付订单扫描，受渠道和凭据范围限制。 | 找不到本地单的已付款可能进入孤款核对。回调或扫描不会凭空重建用户订单。按[充值单恢复](../wallet/market-topup-recovery.md)核对。 | `dujiaopay_webhook`、`pending_topups_tx`、`recover_gateway_order`、`reconcile_one_topup`、`apply_paid_order_tx`、`sweep::{sweep_targets_tx,run_sweep,handle_paid_order_tx}` |
| PerPay | 验签回调登记事件、唤醒查单。按网关 ID 或原商户单号核对。确认且金额相符的自动匹配款满足条件可入账。人工认款、争议和冲突需复核。超过 90 天的普通终态单可能停止定期查单。 | 缺少本地单就没有对应查单任务。收到可验签的孤立回调会记录并提示站长，无法据此自动入账。核对[PerPay 手册](../wallet/market-perpay.md)。 | `perpay::webhook::{verify,record}`、`orders::{claim,reconcile,finish,missing}`、`Client::lookup`、`settle::{apply,credit}` |

### Client 版本、一次性编号和 Share

- Share 同步由 `sync_share`、`upsert_share_tx` 和 `merge_account_quota_projections` 处理。通常较新的描述代次可写入。代次相同还要求指纹一致且配置版本不低于库中值。新的额度流另有切换规则，已退役的流会被拒绝。不能仅按配置版本号判断同步成功。
- 在线出租另有操作序号。`online_client_market::reconcile::probe` 只在 Client 序号小于待执行号且未切换工作区时下发命令。`apply_status` 遇到序号不等不会确认完成。Client 比库中新时可能一直显示等待回执。Share 控制遇到明确版本冲突后才允许按当前状态重新计算重试内容，见 `share_market::control_recovery::retry_patch_tx`。
- `verify_signed_share_request_json` 检查签名及正负 60 秒时差。`consume_authenticated_installation_nonce` 和 `consume_request_nonce` 按安装、操作、一次性编号查重，没有新旧大小比较。丢掉的查重记录在时间窗内可能失去防重作用。带租约的编号还要由 `online_client_market::check_nonce` 核对当前工作区，租约已变会拒绝。Router 向 Client 发送控制请求时由 `ctl_client::post_control_with_timeout` 生成新 UUID。
- Client 一侧（按 2026-12-29 的 Client 代码 e000eda1 核对）。租约命令由 `market_lease::apply_on_host` 处理，操作序号不大于已执行的最后一条时报 `stale or conflicting operation`，完全相同的命令直接算成功。所以恢复后 Router 重发的旧序号会被拒绝，该租约停在等待回执，需要人工核对。Share 设置的修改要求 `expected_config_revision` 与 Client 当前值相等，否则返回 `tokenswitch_share_revision_conflict`。控制请求的一次性编号只记在 Client 内存里，保留 5 分钟，用来拦截重放。Router 恢复不影响它，因为每次都是新编号。请求日志按 Router 传来的导出游标续传，恢复后游标变旧，Client 会从旧位置重发。明细最多保留 32 天，更早的补不回来。
- `share_grants_allow`、`active_share_grant_for_email` 和 `upsert_share_tx` 使用库内授权与终止记录。后续有效同步可能更新授权，但无法补回所有丢失的终止证据。`effective_share_user_tokens` 对市场授权和账号重置额度分别使用对应的用量口径。请求日志可由 `recover_share_request_logs_for_target` 根据导出游标补拉，`persist_share_request_log_recovery_page` 核对归属，`upsert_share_request_log_tx` 限制较旧用量版本覆盖新记录。补拉范围取决于 Client 仍能导出的记录，不能据此推定账单已经完整。
