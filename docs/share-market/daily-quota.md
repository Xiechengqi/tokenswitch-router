# 按每日美元额度出售 Share

卖家把一个 Share 的每日美元等值额度整块挂售，买家买其中一份，预付 30 天。代码入口在 `src/share_daily/`、`src/share_market/daily.rs`、`schema/0192_share_daily_quota.sql`、`frontend/components/market/daily/` 和 Client 的 `src/state/share_value_quota/daily.rs`。

默认关闭。Router Owner 在“Share 市场 → 管理”（`PUT /v1/admin/share-daily/policy`）打开 `salesEnabled` 前，买家看不到商品，也不能挂售或下单。关闭开关只停新单，已有订阅继续履约、续订和结算。

## 规则

| 项目 | 规则 |
| --- | --- |
| 价格 | 每日额度 × 倍率 × 30，按 UTC 日计。30 美元、0.05 倍率为 45 美元 |
| 额度 | 按 UTC 日重置，未用完不结转，5 美元一档，平台最低每日 15 美元 |
| 首日 | 购买当天算第 1 天。报价也可选择次日 00:00 开始 |
| 扩容 | 立即生效，只付剩余天数的差额，倍率取锁定价与现价中较低者 |
| 缩容、取消 | 当前 30 天结束后生效 |
| 续订 | 默认开启，到期自动扣下一期。余额不足保留 24 小时，期间不提供服务也不收费 |
| 涨价 | 只影响下一期。买家不确认就到期结束 |
| 试用 | 1 美元、24 小时，不自动转正 |
| 并发 | `min(10, 4 + (每日额度 − 15) / 15)`，不超过 Share 自身上限 |
| 正式买家 | 每个 Share 最多 10 人 |

挂售后任何买家都能直接购买，不需要卖家逐个批准。卖家在市场权限中拒绝过的买家除外；卖家主动把付费 Share 设为“仅批准的买家”时，未批准的买家也不能购买，目录返回 `not_for_you`。

一个 Share 同时只能是车位、整机租约、Token 市场或按日额度中的一种商品。卖家是否超售不做判断，由用不了时的自动退款约束。

## 钱

购买先冻结全额，Client 确认授权后扣到托管（`unfulfilled`），确认失败或 10 分钟无回应原路退回。每个 UTC 日结束后按批次逐日结算：

- 自动退款 = 当日费用 × min(不可用时长 / 服务时长, 未用额度 / 每日额度)。两个条件都满足才退，当天已经用满就不退。
- 其余部分托管 7 天后转给卖家，并扣除平台佣金。7 天内买家可对某一天申诉，该日暂停放款，由管理员处理。
- 连续 48 小时不可用，或最近 7 天累计不可用满 48 小时，买家可以退出，当天之后的费用全额退回。

每次扩容和续订都是独立批次，退款总是退回该批次自己的价格。视图 `share_daily_mismatches` 逐批核对托管余额和总账，市场对账任务会读取它，异常进入既有告警。

## 什么算不可用

`outage.rs` 每 20 秒判断一次，结果写入 `share_daily_outages`：

- Client 离线、Share 停用、路由探测为故障，或 Router 自身停机超过 2 分钟。
- 买家真实请求连续失败达到 `outageFailures` 次且时间跨度达到 `outageMinutes`。任意一次成功即恢复。
- 买家自身原因（额度用完、参数错误、主动取消）和聚合网关请求不计入。

请求证据只保存在内存，请求路径不写数据库。

## 页面

`/share-market/` 按开关显示不同内容：

| 状态 | 看到的页面 |
| --- | --- |
| `salesEnabled` 关闭 | 所有人看到原来的车位市场。管理员多一条提示，可从 `?view=manage` 进入新页面 |
| `salesEnabled` 打开 | 新的选购、我的订阅、挂售，管理员另有管理页 |

- 开启后不能再新建、增加或重新打开车位，接口返回 `SHARE_SEATS_RETIRED`。已租出的车位按原规则用到结束。
- 指向车位的旧链接（带 `subscriptionId`、`seatId`、`legacy` 等参数）始终打开原来的页面，判断在 `route.ts` 的 `isSeatLink`。
- 选购页先选每日额度，再按 30 天总价排序。近 7 天可用率低的商品标“常中断”，排在后面，也不参与“最低价”。
- 价格在浏览器里按同样的整数公式预览，下单以 `quotes` 返回的金额为准。
- 价格只展示折扣标签（中文“0.28 折”，英文“97.2% off”），不展示倍率。
- 通知和邮件按 `payload.role` 打开卖家的挂售页或买家的对应订阅（`?view=mine&daily=<id>`）。

选购接口的 `soldParts` 只有每份的额度，不含买家身份。`uptimeDays` 是最近 7 个 24 小时的可用率（千分比），观察不足 1 小时为 `null`。

## Client 协作

Router 在心跳中声明 `dailyQuotaV1`。Client 声明支持后才能挂售：

- 授权沿用 `managedGrant`，`policy.dailyQuota=true` 时并发上限为 10，其他市场授权仍为 4。
- 价目应答增加 `ownerPricedModels`。按日额度按平台价出售，只有卖家自定价的模型会被拒绝，错误码 `price_unavailable`，原因 `owner_priced`。没有任何价格的模型同样拒绝。
- 每个结束的 UTC 日，Client 以 `share_daily_statements` 签名上报用量到 `POST /v1/shares/daily-statements`，每次最多 64 条，直到 Router 收下。结算最多等 72 小时，之后使用最后一次用量快照。首份报表为准，不同的重复报表会告警。

用量由 Client 计量并签名，Router 没有独立来源可以复核。涉及争议时，管理员要结合请求日志判断。

## 上线与回退

1. 先升级 Router，再升级 Client。旧 Client 的 Share 不会出现在可挂售列表。
2. Client 能力声明在下一次价目同步后生效，通常一分钟内。
3. 需要停止时关闭 `salesEnabled`。不要删除迁移或直接改表，结算记录由触发器保护。
4. Client 有未结束的订阅时，不能通过 Router 卸载或被接管。

## 测试

Client 仓库的 `scripts/smoke/daily_quota_scenario.py` 启动真实的 Router、Client 和 SSH 隧道，用 libfaketime 跨过午夜，验证购买、并发、扩容、用尽、结算、故障退款、退出和放款。只能在验收机运行。页面计算和链接判断用 `npm run test:share-daily`。
