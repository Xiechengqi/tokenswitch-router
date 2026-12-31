# 订阅用量与额度

Router 所有者为每个订阅等级设定一个重置周期的美元额度，Share 卡片的「用量」弹窗据此显示近 7 天和近 30 天的实际用量。它只用于展示，不参与限额、计费和路由。

代码入口：`src/subscription_usage/`、`schema/0197_subscription_usage.sql`、`frontend/components/dashboard/subscription-usage-meters.tsx`、`frontend/components/settings/subscription-budgets-panel.tsx`。

## 可见范围

| 位置 | 谁能看到 |
| --- | --- |
| 仪表盘 Share 卡片，点击「用量」后的弹窗 | Share 当前所有者、Router 管理员 |
| Share 市场「我的挂售」卡片 | Share 当前所有者 |
| 设置 → 市场 → 订阅额度 | 管理员可查看，只有 Router 所有者可修改 |

其他人的接口响应中没有 `subscriptionUsage` 字段。

## 用量怎么算

- 统计经过该 Share 的所有请求，包含所有用户、所有接口和 Token 市场订单，不含健康检查。用户在本 Router 之外的使用看不到。
- 金额按每小时当时生效的模型价格计算，价格来源和 Share 用量明细相同。按请求时的[供应商和模型](../architecture/protocol.md#131-不可变执行价目由模型价格自动派生)查小时末价格。先用站长对该供应商的设置，再查按量渠道价、按模型名匹配的价格，缺价时由 Share 所有者的价格补足。小时末查不到价格时，再查当前价格。
- 档位先看 `effective_service_tier`。生效档为空且 `service_tier_decision` 有值，说明 Client 已做决定，按标准档算。只有两者都为空的旧日志才用 `client_service_tier`，再没有就用标准档。例如请求快速模式被 `server_disabled` 关闭，只计标准价。
- 长上下文按每次请求的输入、缓存读和缓存写之和判断，再分档汇总。Share 用量明细、挂单汇总、买家每日明细和 API Key 今日用量共用上述档位规则。
- 按上游账号归集。两个接口使用同一账号时合并为一项，使用不同账号时各显示一项。归集依据是请求日志的 `provider_id` 和当前绑定，换绑后不带入旧账号的用量。
- 窗口按整点滚动，起点取 7 天或 30 天前所在的小时。
- 有缺价模型、只有总量的 Token，或没有 Token 的图片和视频请求时，金额前显示「≥」，表示最低值。

## 总量怎么算

总量 = 额度 × 窗口天数 ÷ 周期天数。额度为每 7 天 $1,000 时，30 天总量是 $4,285.71。始终使用账号当前的等级。

超过 100% 属于正常情况：滚动窗口可能跨越两次重置，也可能使用过重置卡，额度本身又是估算值。进度条此时按实际用量占满，分界处是 100%，之后的部分为琥珀色。

没有设置额度时只显示金额。没有额度也没有用量时不显示。

## 等级识别

Client 可能上报原始值（`prolite`）或名称（`ChatGPT Pro 5x`）。`plans.rs` 把同一等级的不同写法归为一个键。OpenAI、Claude 和 Grok 的未知等级会以「新等级」出现在设置页，可以直接设置额度。如果后来确认它与已有等级相同，在 `plans.rs` 中补充对应关系，并处理旧键上的额度。

按 API Key 计费的供应商没有订阅，不参与统计。

## 实测参考

设置页的实测参考来自 `share_daily_capacity`：Client 用自己计量的金额除以供应商报告的已用百分比。取最近 3 天内同等级 Share 的中位数。一个 Share 绑定两个账号时不采用。

## 汇总与保留

直接汇总 30 天日志需要数秒，因此页面加载时不查日志：

1. `share_request_logs` 的触发器把发生变化的小时写入 `share_usage_dirty_hours`。
2. 后台任务每分钟重算这些小时，写入 `share_usage_hours`。表内保存 Token，不保存金额。
3. 两个窗口的结果放在内存中，仪表盘只做查找。同时保留每个 Share 近 7 个 UTC 日的逐日金额，供[每天约闲着多少](../share-market/daily-quota.md#每天约闲着多少)使用。

每次启动后首次汇总时，后台把日志仍完整、曾记为非标准档的小时写入 `share_usage_dirty_hours`。同一 Share 的同一小时只排一次，按原流程重算。挂单随窗口重建，API Key 往日金额不回补。

首次升级会分批补算近 32 天的日志，补完之前卡片不显示用量。`share_usage_hours` 保留 32 天，不受请求日志保留天数影响。日志已被清理的小时不再重算，避免金额变小。升级时日志保留不足 30 天的，说明中会写明记录从哪天开始。

## 接口

`GET /v1/admin/subscription-budgets` 返回所有在用、已设置和常见的等级。`PUT` 同一路径保存一个等级，省略 `usdMicros` 表示清除。`version` 是读取时的 `updatedMs`，不一致时返回 409 `SUBSCRIPTION_BUDGET_CHANGED`。修改会写入管理员审计日志，操作名为 `subscription_budget.save`。
