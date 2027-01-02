# 平台钱包当前契约

状态：权威。本文只描述当前行为，实施过程和验收记录见 [平台钱包实施历史](../history/market-platform-wallet-implementation.md)。

## 范围

平台钱包是 Router 内建的 USD 复式账本。Share Market、Client Market 和所有 Market Provider 共用同一个用户钱包。Client 不计算价格、成本或收入。

当前钱包由以下能力组成：

- 买家充值与充值恢复
- 服务报价、冻结、扣款、退款和争议
- 邮箱余额转账
- 供应商服务费与收益沉淀
- 成熟净收益自动计入钱包
- 固定面额卡密发行与卡密市场
- Owner 对账、暂停开关和财务审计

## 封闭余额

平台余额是封闭余额。它可以：

1. 支付 Share Market 或 Client Market 服务
2. 按邮箱转给同一 Router 上的其他已验证用户
3. 发行成卡密并在卡密市场出售

它不能外部提现，也不能现金退款。Router 不提供提现地址、USDT/TRON 出款、人工付款登记或余额提现接口。

供应商侧的当前规则见 [供应商收益自动到账](market-earnings-automatic-credit.md)。外部提现、提现地址和手动“收益转入余额”均已退役，历史证据只用于审计。

## 记账和金额

- USD 是唯一权威记账货币。
- 金额使用整数记账单位，不能用浮点凑账。
- 普通钱包页面的 CNY 折算供参考。[支付宝充值](market-perpay.md)单独锁定人民币应付金额，记录原价、应付和实收。钱包继续用 USD 记账。
- 账本必须保持零和；充值、消费、退款、收益和卡密流转都要有可核验的 journal/posting/evidence 链。
- 新订单、新充值、收益结算和卡密操作都有独立暂停或风控边界，不能用全局开关语义互相替代。

## 钱包账单接口

`GET /v1/market-wallet/transactions` 按会话用户读取，返回 `items` 和 `nextCursor`。
每笔流水先合计该用户 `wallet_available` 与 `wallet_held` 的 `signed_units`，取反得到 `deltaUnits`。
零变化不进入账单。核对余额时用整数 `deltaUnits` 求和，结果等于同一时段的 `posted_units` 变化。
`heldDeltaUnits` 已包含在内。1 美元等于 8,640,000 单位，金额字段以十进制整数字符串传输。

账单沿用 `id`、`sourceKind`、`action`、`createdAt`、`transferId`、`counterpartyEmail` 和 `legacyTrade`。
合并行的流水标识和时间取自最近一笔，金额为合计。刷新时整日替换，避免重复计入旧汇总。
前端用 `kind` 取名称，用 `market`（`token`、`share`、`client` 或空值）筛选。
`title` 是 Share 子域名或 Client 名称，缺失时为空。`targetId` 供前端定位本人的订阅或租用记录。
只有已有余额转账保留对方邮箱。卖家收入不带买家身份，Token 汇总不返回订单或 Key 信息。

- 每个 UTC 日分别汇总 Token 用量、退款和收入。`detail.requests` 是各组不同订单的数量。
  一笔订单的两次扣款合并计算金额，请求数只加一。
- Share 每日额度付款逐笔显示，`detail.dailyUsd` 取当次购买的额度。整租不显示计价用的名义额度。
  卖家收入按入账日和 Share 汇总。多个买家的付款和平台补款合为一行。
- `detail.day` 是 UTC 入账日。账单按入账日排序、分页和归月。
  中断和申诉另给 `detail.serviceDay`，即服务日。两个日期都用 `YYYY-MM-DD`。
- 中断退款（`share_down_refund`）按入账日和服务日汇总。补结两个服务日就显示两行。
  只有一份 Share 时显示名称，点开进入本人的订阅。`detail.downSeconds` 取各额度批次最长的中断秒数。
  多份时用 `detail.shares` 显示按 `share_id` 去重的份数。`title` 和 `targetId` 为空。点开「我的订阅」可逐份查看每日明细。
- 没用的天数退款（`share_unused_refund`）按入账日和 Share 汇总。`detail.days` 统计不同服务日的个数。
- 申诉退款（`share_claim_refund`）在同一入账日按 Share 和服务日汇总。申诉与中断分行显示。
  找不到结算记录时仍显示「Share 退款」（`share_refund`）。管理员原始流水始终逐笔显示。
- 首次请求省略 `cursor`。续页传上页最早处理的日期（`YYYY-MM-DD`），只查更早的日期。
  旧流水 ID 和非法日期返回 400。跳过无流水的日期，累计至少 50 条或处理完 31 个有流水的日期即返回。
  每天完整返回。即使一页只有预留、结果为空，也要沿非空游标继续读取，直到 `nextCursor` 为空。
- `idx_market_journal_postings_subject` 按账户和用户分别定位上一笔，再按日期前缀做单日范围查询。
  范围兼容 `Z` 和 `+00:00`。先按流水合计，再按业务分组，最后读取名称。
  `src/market_payments/wallet_ledger/tests.rs` 包含索引计划断言及 2 万条扣款的首屏计时用例。

### 钱包来源与名称

下表只列进入钱包账户的动作。仅在供应商、待履约款或平台服务费账户间发生的分录不形成钱包账单。
动作末尾的 `*` 代表凭据、版本或收益记录 ID。未知来源显示「钱包调整 / Wallet adjustment」。

| 来源 | 动作或条件 | 中文 / English |
| --- | --- | --- |
| `token_order`、`token_market` | `capture`、`supplement` 或旧扣款 `debit` | Token 用量 / Token usage |
| 同上 | `refund` | Token 退款 / Token refund |
| 同上 | `credit` | Token 收入 / Token earnings |
| `share_daily` | `capture`、`debit`，首期 | Share 订阅 / Share subscription |
| 同上 | 基础额度且 `period_seq > 1` | Share 续订 / Share renewal |
| 同上 | `expand` | Share 扩容 / Share quota increase |
| 同上 | 整租首期、续期 | Share 整租、整租续订 / Whole Share rental, renewal |
| 同上 | 拼团首期、续期 | Share 拼团、拼团续订 / Share group purchase, renewal |
| `share_daily_day` | `credit`、`platform_cover` | Share 收入 / Share earnings |
| 同上 | `refund`，结算的 `service_seconds > 0` | Share 中断退款 / Share downtime refund |
| 同上 | `refund`，结算的 `service_seconds = 0` | Share 没用的天数退款 / Refund for unused Share days |
| 同上 | `claim`，有结算记录 | Share 申诉退款 / Share claim refund |
| 同上 | `refund`、`claim`，缺少结算记录 | Share 退款 / Share refund |
| `share_addon` | `capture`、`refund` | Share 加量包、加量包退款 / Share add-on, refund |
| `share_termination` | `return_unused:*`、`return_compensation:*` | Share 车位退款 / Share seat refund |
| `client_termination` | 上述两种退回及 `return_disputed:*` | Client 退款 / Client refund |
| `share_compensation`、`client_compensation` | `automatic_credit` | Share 或 Client 退租补偿 / Rental compensation |
| `platform_period` | `capture`、`debit` | Client 租用、Share 车位租用 / Client rental, Share seat rental |
| 同上 | `renew` | Client 续租、Share 车位续租 / Client renewal, Share seat renewal |
| `metered_batch`、`metered_accrual` | `capture`、`debit_and_earn` | Client 或 Share 用量 / Usage |
| `platform_termination`、`monthly_segment` | `refund_current_month`、`refund` | Client 或 Share 车位退款 / Refund |
| `service_dispute` | `refund_pending:*`、`refund_available:*` | 服务争议退款 / Service dispute refund |
| 同上 | `refund_commission_pending:*`、`refund_commission_revenue:*` | 服务争议退款 / Service dispute refund |
| 同上，且对应卖家提前收回 Client 的补偿 | 同上 | 卖家提前收回的补偿 / Paid by the seller for an early reclaim |
| `earning_conversion` | `convert` | 服务收益到账 / Service earnings credited |
| `topup` | `credit`、`credit_manual` | 余额充值 / Balance top-up |
| 同上 | `reverse:*` | 充值退款 / Top-up refund |
| `wallet_transfer` | `transfer`，按正负区分 | 转账转入、转账转出 / Transfer received, sent |
| `wallet_transfer_return` | `return`，按正负区分 | 转账退回入账、退回转账 / Transfer returned to you, sent back |
| `voucher` | `issue`、`redeem` | 发行卡密、卡密兑换入账 / Voucher issued, redeemed |
| `buyer_refund` | `capture` | 原路退款 / Refund to original payment method |
| `c2c_order` | `release` | 旧版余额交易 / Legacy balance trade |

管理员查看原始流水时还会看到 `reserve:*`（余额预留 / Balance reserved）和
`hold.release`（解除预留 / Reservation released）。预留涉及 Token 请求、Share 订阅、加量包、
`platform_contract`、`platform_metered_budget` 及历史退款。旧版余额交易的预留与释放沿用旧版交易名称。
历史合约缺失时按动作保留服务订阅、续订、用量或退款的名称。跨市场收益合并到账时不归入单一市场。

### 月账单与 CSV 对账

`GET /v1/market-wallet/statement?month=2026-12` 和
`GET /v1/market-wallet/statement.csv?month=2026-12&locale=zh-CN` 只读登录用户自己的流水，响应禁止缓存。
月份采用 UTC，从当月一日零点起，到次月一日零点前为止。当月统计截至现在。非法月份和未来月份返回 400，未登录返回 401。
`months` 按从新到旧列出最近 24 个有非零流水的月份。上个自然月没有流水时，`previousNetUnits` 为 `null`，只有充值等非消费流水时为 `"0"`。

月初和月末余额都含冻结款。月初余额取月初以前的分录合计，月末余额从已入账余额扣除次月起的净变动。接口在同一只读快照中核对下式，不相等时记错误日志并返回 500。

**月初余额 + 充值 + 收入 + 其他转入 − 净花费 − 其他转出 = 月末余额**

- 净花费是购买、续订、扩容和按量付款之和减去买家收到的退款、申诉赔付和退租退回。按入账月计，次月退款可使次月净花费为负。卖家收入包括 Token 和 Share 收入、服务收益到账和卖家收到的退租补偿。
- 转账及退回、旧版余额交易按方向计入转入和转出。其他转入还包括兑换卡密和未分类入账。其他转出还包括制卡、充值退款、原路退款和未分类出账。
  `voucherUnits` 等于兑换减制卡，`otherUnits` 等于未分类入账减出账。接口另给出分项，净额和分项只加一次。
- 金额使用整数单位字符串。`items` 按净额降序，同一份 Share 订阅或 Client 租用合并付款和退款。Share 显示子域名。Token 按本人 Key 和模型分组，撤销后保留名称或尾号。
  月账单仍按订阅汇总三种退款。只有退款的每日额度订阅仍标为「Share 退款」。
  订单只提供归属信息，扣款、补扣和退款均取自账本。每把 Key 最多列出净额最高的 5 个模型，其余合并为 `model: null`。
- `count` 统计净变动非零的流水笔数。一次请求的扣款和补扣各算一笔。CSV 也按此口径逐笔导出，不按日合并，不加合计行。预留和释放在可用、冻结两个账户间相互抵消。

CSV 采用带 BOM 的 UTF-8，时间为 UTC，写成 `2026-12-28 21:46:05`，支持 `locale=zh-CN` 或 `en`。文本列防电子表格公式注入，不导出邮箱、对方身份或密钥。
CSV 保留八列。每日额度退款的「类型」列按上表区分中断、没用的天数和申诉。每笔的时间仍为入账时间，金额和流水号不变。
金额列为带正负号的美元数。1 美元等于 8,640,000 单位，部分单位换算为美元后是循环小数。导出保留 15 位小数，用十进制求和后乘以 8,640,000 并四舍五入到整数，即为月末与月初的余额差。
每月最多导出 10 万笔，超限在响应正文开始前返回 400 和 `WALLET_CSV_LIMIT`。
月查询和导出使用独立读连接。导出固定开始时的分录上界，按时间和流水号每批读取 512 笔，等待下载时不持有读事务。

## 充值

Router Owner 可配置 DujiaoPay、Binance Pay 和 [PerPay 支付宝](market-perpay.md)。各渠道遵循下列规则。

- 买家先创建充值订单，再进入站内 checkout 页核实订单可付。
- 浏览器回跳或支付成功页本身不等于到账。
- Router 必须认证查单并核对链上或网关回执后才入账。
- 金额、币种、网络、订单状态或付款来源不一致时进入核对，不自动入账。
- 维护费从买家的充值付款额里扣除，按美分四舍五入，消费、续费、转账和收益到账不再重复收取。
- 付款页和到账提示按订单的到账金额（`creditAmountMinor`）显示，站长的费率示例也按同一规则计算。付款总额只表示「实付」。
- 余额不够时，页面按还差的到账金额、维护费率和渠道限额反算刚好够付的最小付款额（币安支付只取整美元），一次充不够就显示单次上限和到账后还差多少。
- 站内收银台的付款信息返回 409 时，弹窗和整页都保留当前画面，立即查一次订单。已入账、已过期或已取消就显示结果并停止轮询。订单未结束就清空付款信息，等下一轮再查。查单失败沿用原有限频和退避规则。
- 查单与恢复流程分别见 [DujiaoPay 充值掉单恢复](market-topup-recovery.md) 和 [支付宝核对与回退](market-perpay.md)。

## 官方充值模式与资金轨道

`disabled / shadow / enabled` 是官方网关充值开放模式，不是新订单的资金模式开关：`disabled` 关闭充值，`shadow` 只允许 Router Owner 测试，`enabled` 对公众开放。新付费发布、报价和购买始终使用平台钱包；该模式不控制已有余额的消费、转账、退款或收益结算。旧 Provider 直收资金轨道已经退役，旧表只读归档。

余额转账有独立的 Owner 策略和暂停开关，默认允许；维护费、单笔限额、日限额和收款人入账限额也独立配置。任一开关都不能把旧 Provider 直收轨道恢复成新购买路径。

## 消费与履约

租用先报价再确认。报价本身不冻结余额；确认时冻结本次需付。授权下发或 Client 工作区开通成功后才真正扣款。失败时在确认清理完成后释放冻结。

付费服务按日历月计价。试用期不扣买家钱，也不产生供应商收入。试用结束或首月扣款后，Router 按服务可用时间逐段结算：

- 可用时段计入供应商已履约收入
- 不可用时段退回买家钱包
- 提前结束尚未履约的部分退回买家钱包

余额不足时服务暂停，不透支也不记欠款。恢复扣款后重新起算服务周期。

## 服务争议

买家在租用页选原因并写说明。旧页面可以只交原因。重复提交同一原因不会覆盖原说明。

买家在余额页查看争议。卖家从收入页的冻结记录进入。裁定前，双方各能写一次说明。提前收回后的补偿申请可以补写。自动补偿不能补写。

说明和裁定理由各限 5–1000 字。提交后不能修改。三方都能看到原文。不要写密码和 Key。买卖双方看不到对方的邮箱和用户编号。

争议期间，这份租约的已有收入和新增收入都冻结。卖家不回应不会自动退款。站长可以随时裁定。

站长核对双方邮箱、租用时间、已付、已退和可退金额。选择退款或不退款，写明理由，再用密码确认。退款金额必须大于零，不能超过可退金额。提前收回还受补偿上限约束。超过 50 美元须由站长本人处理。

裁定理由与账务一起提交。退款退回买家钱包。双方都能看到结果和理由。旧记录没有理由时只显示结果。

## 服务费与供应商收益

平台服务费按供应商已履约收入总额计算，默认 10%，Owner 可在 0–100% 之间调整。费率上调延迟生效，下调立即生效；已冻结的合同周期按成交条款执行。

供应商净收益仍先沉淀 7 天。成熟后自动 1:1 计入同一用户的平台钱包，不需要提现地址、验证码或手动确认。争议冻结、身份冲突、停用或账务异常会阻止对应款项自动入账。

收益到账通知（`earnings_converted`）的站内消息、邮件和 Telegram 模板说明余额可消费、转给他人或在卡密市场出售，平台不提供提现。链接直达 `/account/wallet/?task=sell`。自动到账记入账单，不逐笔生成通知。该事件沿用现有的外部投递抑制策略。

### 站长看到的卖家收入

财务总览和「查询用户」与卖家自己的页面用同一份合计（`seller_totals_tx`）。总览的卖家数字等于所有卖家页面之和。

- Share 日结和 Token 的收入到账前留在账本科目 `unfulfilled`。总览把它拆成「买家已付还没用的」、卖家待到账、卖家冻结和待结算服务费。拆分只影响显示，不写账。
- 「买家已付还没用的」不截断成 0。出现负数，说明账本里少了对应的钱，需要核对。
- 停机补款到账时才入账。到账前已算进「平台要付出去的」，页面另外注明金额。
- 平台服务费属于平台，不算进「平台要付出去的」。

## 卡密

余额可以发行成固定面额卡密。卡密市场是唯一的余额交易市场。C2C 订单能力已经退役，历史表只保留审计证据。

从余额页去买卡密时，浏览器按账号保存当时的可用余额加上差额，作为目标余额。待办和提醒邮件带来的差额也按余额处理，没有对应订单。返回时沿用链接里的有效返回页，缺省回到「未来一个月自动扣款」。只有回到该处时，卡密市场才取目标余额与当前余额之差、最新自动扣款差额两者中的较小值。没有待扣款就算够了，读取失败仍按保存的目标计算。回到余额页只显示最新扣款计划，余额够了就清除这条记录。Share、Client、日租和加额度弹窗仍保留订单名称和返回链接。

平台余额页的「卖出」标签与导航余额弹窗、充值说明中的「卖给其他用户」链接相通。可卖余额取可制卡金额和剩余发行额度的较小值，最低制卡面额为 $1。交易开放且余额足够时，点「去出售」进入 `/vouchers/?view=selling`。交易关闭时显示暂未开放，隐藏按钮。

「卖出」从卡密工作台的 `policy` 读取定价范围、汇率和交易状态。`pricing` 与公开挂售列表同源，`outflowsOpen` 和公开的 `trading` 使用同一开关。每 $1 的收款示例按原价计算，原价不在范围内时取最近的允许价格。汇率不可用时只列美元。实际收款以成交订单为准。

卡密交易中的线下付款由交易双方承担。Router 只交付卖方已经发行的卡密，不承担付款、退款或收益保证。当前规则见 [余额卡密与卡密市场](market-voucher-market.md)。

## 安全与运维

钱包高风险操作、设备签名、登录密码确认、支付密钥、审计和异常恢复见 [钱包安全与异常恢复](market-wallet-security.md)。财务会话通知和历史 Passkey/C2C 边界见 [资金登录授权与通知契约](market-financial-session-notifications.md)。

Owner 可以暂停新充值、新租用或相关资金子流程来处理严重对账、身份冲突、外部付款证据或审计异常。暂停新租用（`new_orders_paused`）只拦截 Share 和 Client 的新租用、试用、扩容和拼团，已有租约的续订、补款、退款和结算照常，Token 市场单独控制接单。暂停不能改写已经发生的 journal，也不能伪造已完成的外部付款。

## 相关权威文档

| 文档 | 范围 |
| --- | --- |
| [供应商收益自动到账](market-earnings-automatic-credit.md) | 七天沉淀、自动入账、退役提现 |
| [充值掉单恢复](market-topup-recovery.md) | 买家主动恢复与核对 |
| [余额卡密与卡密市场](market-voucher-market.md) | 卡密发行、交易与退休 C2C 边界 |
| [钱包安全与异常恢复](market-wallet-security.md) | 高风险操作、密钥、审计与恢复 |
| [资金登录授权与通知契约](market-financial-session-notifications.md) | 设备签名、密码确认与通知 |
