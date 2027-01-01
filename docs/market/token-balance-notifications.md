# Token 余额与 Key 额度通知

**状态：权威。** 本文描述 Token Market 买家余额不足、API Key 额度不足的判定、通知和恢复入口。

## 判定口径

- Router 以 `MINIMUM = $0.10` 为一次新请求的最低可用余额。
- `GET /v1/token-market/me/spend` 返回 `{level,availableUnits,perDayUnits,hoursLeft,trial,redeemableVoucherUnits,paused}`，只读，权限与 Key 列表相同。`trial` 为空或包含 `remainingUnits`、`expiresMs`、`used`。
- `paused` 与余额状态分开判断。Token 市场暂停接单时为 `market_closed`，站长暂停该买家的付费调用时为 `buyer_paused`，两者都没有时为 `null`。两者同时发生时以市场暂停为准。接口不返回站长备注。
- `perDayUnits` 是最近七个 UTC 日（含今天）中，买家 `token_market_daily` 净实付最高的一天；退款已经按净额减少当日金额。
- 余额状态：
  - `out`：可用余额低于 $0.10，且没有占用余额的在途订单；
  - `busy`：可用余额低于 $0.10，但钱包总额仍不少于 $0.10 且有在途订单；
  - `low`：高于最低余额，但 `available - $0.10 < perDay`；恰好相等仍是 `ok`；
  - `ok`：其他情况。
- `hoursLeft` 用可用余额减去 $0.10 后，按最高日用量折算，向下取整；前端把不足一小时显示为“不到 1 小时 / Less than 1 hour”。
- Key 只在有效、未暂停、未撤销、未过期且密码版本有效时判断。`spent + $0.10 > limit` 为已用尽；未达到该条件但 `spent >= limit × 80%` 为接近用尽。累计 Key 无重置时间，日/月 Key 按 UTC 周期重置。`web` 预览身份没有 Key 额度，不产生 Key 通知。

同一套余额判断由请求准入和后台通知共用；同一套 Key 超限判断由 Key 列表、准入和通知共用，避免页面与 402 行为分叉。

## 模型价格与站长待办

[官方价变更](../architecture/token-market.md#价格变化与限价提醒)按供应商和模型分别判断，买家涨价提醒只计该来源的实付订单。站长待办 `owner_supplier_prices` 按近 7 个 UTC 日（含今天）有请求且还缺价的供应商与模型组合计数。显示「有 N 个模型待定价」，提示买家无法购买缺价模型，点开进入 `/settings/?section=model_prices&status=unpriced`。补价或超过窗口后自动移除，仅站长可见，不发送外部消息。

## 通知与去重

四种买家可选通知登记在市场通知注册表：`token_balance_low`、`token_balance_out`、`token_key_limit_low`、`token_key_limit_used`。余额通知的对象是 `token_balance:<buyer>`，Key 通知的对象是 `token_key:<key id>`。包月更便宜时，余额通知另带 `planAdvice`，规则见 [每日额度](../share-market/daily-quota.md#给按量买家的包月建议)。

后台每 60 秒在 Token Market 维护循环开始处扫描，独立于供给快照。候选来自：

1. 本地结算序号游标之后已结算订单的去重 `(buyer,key_id)`；
2. 请求准入因 `token_market_balance_low` 或 `token_market_key_limit` 被拒时，进程内记录的去重 `(buyer,key)`。该集合最多 10,000 项，后台取出即清空；进程重启丢失时，下一次拒绝会重新加入。

市场或买家暂停时，扫描跳过该买家的 `token_balance_low` 和 `token_balance_out`。恢复后有新结算或拒绝时再判断。Key 额度通知仍按原规则处理，已经入队的通知和投递前的复查不变。

每个买家每轮只计算一次余额；同一对象每轮只发送当前最高级别通知。余额 `out` 时不再发送该买家的 Key 通知。持续处于同一状态不会重复通知。通知去重键绑定最近一次真实入账（充值或卖家收益入账等）；冻结释放不是入账。余额通知的 dedupe_key 为 `{kind}:{buyer}:{UTC 日期}`；此外，从上一条同类通知之后必须有新的入账才会再发。因此每个充值周期 low、out 各最多一条，每天各最多一条。提高 Key 额度或进入新周期会改变 Key 去重键，因此旧的 low/used 不会压制新周期告警。

投递前的 live-state recheck 会重新计算当前状态：余额已恢复、Key 额度已提高、Key 暂停/撤销/过期/密码失效或周期已变化时，过期通知被抑制。

## 免费试用额度与排队

零余额或可用余额不足 $0.10 的新买家符合试用条件时，网页和所有 Key、模型、供应商共用 $0.10，首次使用起 7 天有效。每个账号同时最多执行 2 个请求（`active`）。回答结束进入 `awaiting_usage` 后立即让出执行名额。执行中和等回执的试用订单合计最多 6 个。

新请求还要检查已结算的 `trial_value_units` 加上未结算的 `trial_reserve_units` 是否已达 $0.10。交付时，如果 Router 已从响应读到可计费用量，就按该订单锁定的价格计算金额，只在金额更高时上调预留。没有读到时保留原值。结算后只计实际的 `trial_value_units`。这些预留不占钱包余额。

执行名额、未结算名额或剩余额度被在途试用占满时，首次派单与卖家繁忙共用准入队列和一次等待预算。默认最多等 30 秒，受请求剩余时间限制，给回答预留 30 秒。切换等待原因不会重置预算。准入事务回滚、释放数据库锁后再等待，交付或结算会唤醒同一买家的等待请求重新检查。取消、停机和队列容量限制沿用原规则。

## 错误、链接和页面

| 请求结果 | 返回与处理 |
| --- | --- |
| 等满预算后买家的试用名额或额度仍被占用 | 429 `token_market_trial_busy`，带 `Retry-After`，等几秒再试 |
| 有允许试用且当天未送满的挂售，但并发已满或仍在冷却，排队后仍不能接单 | 503 `model_temporarily_unavailable`，`details.trial="busy"`，带 `Retry-After`。仅在有付费候选能立即接单时才提示充值后可用其他卖家 |
| 模型有供给，但没有开启试用且当天未送满的挂售 | 402 `token_market_balance_low`，`details.trial="none_available"`，提示换标有「可试用」的模型或充值 |
| 模型有供给，买家试用已用完或到期 | 402 `token_market_balance_low`，`details.trial="used"` |

筛选试用资格前已无供给时，沿用普通缺货的等待、503 提示、重试建议和拒绝计数。查供给前被拒的强制联网搜索仍保留试用不含联网搜索的提示。

初次准入的两种 402 保留 HTTP 状态、`code` 和原有 `details` 字段，同时说明：

- 钱包余额不足时去钱包充值；充值后不需要更换 API Key。`details.topupUrl` 使用配置的 Router 公开地址拼接 `/account/wallet/`；没有可用公开地址时使用站内路径。
- Key 额度不足时说明日/月/累计额度和适用的重置时间；累计额度必须提高额度才能继续。`details.manageUrl` 指向 Token Market 的 API Key 页面。错误响应和邮件不写精确钱包余额、买家邮箱或完整 Key 名称。

前端每 20 秒只在 workspace 读取一次 spend 状态，模型广场、API Key 和用量页共享该结果。接口失败时回退到原来的钱包可用余额阈值逻辑，页面不报错。已停止、按近 7 天最高日用量估算的低余额、等待在途订单结算这三种状态共用一条 Alert。充值链接统一走 `walletTopupHref`，建议到账金额按“近 7 天最高日用量乘以 7，减去当前余额”向上取整为整美元，至少 $1，最多 $1,000。例如建议到账 $6，维护费率为 5% 时，支持按分付款的渠道预填 $6.32。

目录返回 `open: false` 或 spend 报告市场暂停时，模型广场（含访客）、API Key 和我的用量都显示市场暂停。单个买家被暂停时，这三页说明站长暂停了付费调用。两种情况都只显示一条黄色提示，替代新手引导、充值和兑换卡密提示。原本会显示余额警告时，末尾加上“恢复前充值也不能调用。”

暂停期间，模型抽屉停用发送按钮，已发出的请求仍可查看结果。挂售、收入和管理页不显示暂停提示。

暂停时，列表中状态为 `active` 的 Key 显示“市场暂停”或“调用已暂停”。没有暂停、钱包 `out` 且没有剩余试用时，原本可用的 Key 显示“余额不足 / Low balance”。额度用尽的 Key 明确说明新请求正在被拒绝；日/月额度说明重置可恢复且提高额度可立即恢复，累计额度说明提高额度即可恢复。页面保留唯一的“管理 / Manage”入口，不新增按钮。
