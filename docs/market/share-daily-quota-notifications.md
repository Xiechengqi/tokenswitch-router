# Share 每日额度用尽通知

按每日美元额度出售的 Share 在买家用量达到当日额度的 80% 和 100% 时通知买家。本文只记录这条通知链路；购买、扩容、结算和退款的完整规则见 [../share-market/daily-quota.md](../share-market/daily-quota.md)。

## 触发与去重

触发点是 Router 接受 Client 每日用量投影并写入 `share_daily_usage` 的同一个事务。只有新插入或接受了不更旧 watermark 的更新才判断阈值；通知写入失败只记录日志，不让用量报告失败。

| 事件 | 条件 | 含义 |
| --- | --- | --- |
| `share_daily_quota_low` | 已用量达到当日额度的 80%，但未满 100% | 额度快用完 |
| `share_daily_quota_used` | 已用量达到或超过当日额度 | 按买家的设置停止或按量继续 |

去重键包含 UTC 日、订阅和当前每日额度。同一额度同一天每个阈值最多一条；扩容后的新额度是一对新的通知，下一 UTC 日也重新开始。用量从 80% 以下直接到 100% 时只发送 `share_daily_quota_used`，不补发低额度提醒。

只有付费、按份购买、未整租且处于 `active` 的订阅参与判断。试用、整租、已结束订阅和已经过去 UTC 日的投影不产生这两个事件。通知载荷带有 `day`、`dailyUsd`、`usedPicos` 和 `resetsAtMs`；渠道发送前还会重新核对当天、订阅状态、当前额度和最新用量，已过期或被扩容取代的提醒会被抑制。

## 通知与落地页

两个事件都是可选通知，买家可以在通知偏好中关闭。站内通知归类为服务动态。通知中心标题和用户偏好均有中英文。每日额度邮件与 Telegram 共用中英文文案和订阅链接。正文先中文再英文，额度、今日已用金额和重置时间各列一次。

每个渠道发送前和打开铃铛时，重新核对按量继续设置和加 $5 额度的报价条件。未启用按量继续且现在能加额度时，链接才带 `adjust=1`，否则只展开订阅。

```text
/share-market/?view=mine&daily=<subscriptionId>&adjust=1
```

通知链接会展开[对应的订阅卡](../share-market/daily-quota.md#我的订阅)。`adjust=1` 在仍可扩容时打开调整额度弹窗并预填建议额度，不会冻结或支付任何金额。如果打开时今日用量已不到 80%（例如次日才点开，或已经扩容），只展开卡片。前端处理一次后从地址删除该参数，避免刷新或回退时反复打开。

Token 市场开放且买家的付费调用未暂停时，未开通的用尽通知另带「以后自动按量继续」入口，`adjust=overflow` 只打开设置。开通后通知直接定位订阅，80% 提示即将按量，100% 提示已自动按量继续及当日上限。达到按量上限沿用 `token_key_limit_used`，详见[按量继续规则](../share-market/daily-quota.md)。

## 卡片状态与出路

订阅卡片按整数 picos 判断当日用量。收起时保留额度提醒和操作。点「看花在哪了」会展开卡片并滚到今天的用量。默认停止时按以下方式显示。

- 80% 到 100% 以下：状态为“今日额度快用完”，进度条为黄色，并说明用完后新请求会被拒绝、重置后恢复。
- 达到 100%：状态为“今日额度已用完”，进度条和提示为红色，并写明“新请求会被拒绝，X 后恢复”。
- Share 中断仍优先于额度用尽展示；中断提示不改动。

额度提醒出现时，如果订阅可以立即扩容（`expansion` 存在、剩余额度至少 5 美元、当期至少还剩 1 天），按钮为“加额度，马上生效”。建议额度是当前额度翻倍，但不超过当前额度加卖家剩余可售额度；弹窗中的金额仍完全来自既有 `expansion-quotes` 报价流程，买家确认后才冻结和支付。

默认停止且不能立即扩容时，只有市场和买家都未暂停才提供“去 Token 市场按量用”链接到 `/token-market/`。已开通按量继续的订阅在额度用完时显示今日按量实扣和上限，市场或买家暂停、达到按量上限、余额不足或模型都没有货源时显示红色停止提示。

## 固定模型说明（Fixed-model notice）

有些每日额度 Share 固定由一个模型回答。购买前，列表会标出「固定模型」/“One model”，购买、调整额度和接入工具时也会说明：无论工具请求哪个模型，都由这个模型回答，并按它的价格扣额度。购买后，「花在哪了」会写明哪些请求原本想要另一个模型、实际由这个模型回答，以及能估算时因此多用或少用了多少钱；如果这部分明显推高当天用量，额度快用完或已用完的提醒会指向这里。

Some daily-quota Shares are always answered by one model. Before buying, the list marks them “One model”, and the purchase, quota-change and connection dialogs say that whichever model the tool requests, this model answers and its price is what the quota pays. After buying, “Where it went” shows which requests asked for another model, that this model answered them, and—when prices are known—about how much more or less that cost. When this visibly contributes to the day’s usage, the low-quota and used-up warnings point there.

## 验证边界

单元测试覆盖整数阈值、跨阈值直接到 100%、同阈值重复上报、次日重发、扩容后按新额度重发、试用/整租/已结束/旧日期排除，以及邮件深链和事实行。通知发送本身不阻塞计量；验收时不得用删除通知记录或修改迁移的方式清理队列。
