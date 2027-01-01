# 到货提醒（Market alerts）

四个市场（Token、Share、Client、卡密）在“没有 / 不可用 / 卖光”的位置提供「有货提醒我」。登录用户点一次，系统记下条件；一旦出现**他真的能买**的商品，发一次站内 + 邮件通知并带直达链接。卖家在挂售页看到匿名汇总需求。

## 产品规则

- 不预留、不扣费、不排队。界面写明“有货时通知一次，不预留，先到先得”。
- 条件有意保持很少：
  - `token`：`{ "model": "<目录里的模型 id>" }`，或 `{}`（任何模型可用）。
  - `share`：`{ "whole": false, "dailyUsd": 30, "provider"? }` 或 `{ "whole": true, "provider"? }`（整租没有 dailyUsd）。
  - `client`：`{ "continent"?, "country"? }`，`{}` = 任何地区；country 存在时忽略 continent。
  - `voucher`：`{}`（任意卡密）或 `{ "amountUsd": n }`；`n` 为 1–1000 的整数美元。
- 每人最多 10 个生效提醒；相同条件只有一个（重复提交返回已有的那个，不报错）。30 天自动过期。
- 创建时如果已经有货：不创建，返回 `{"available": true}`，前端刷新目录。

## 匹配口径

匹配完全复用商店目录投影，不另写规则：

- token：`token_market::control` 的公共目录缓存（`models()` 用的那份），对应 model 任一供应商 `available > 0`，且市场 enabled/open。
- share：`share_daily::views::catalog`，存在 `blockedReason` 为 null、`own=false`、`subscriptionId` 为 null 且 `whole` 与条件一致的 item。通知里的最低价与商店「最低价」同一规则：跳过报的用量偏高和常中断的商品，除非只剩这些。偏高的商品仍算匹配。
- client：`online_client_market` 的 viewer 目录（`listings_value_for_viewer`），`buyerAction == "rent"` 且不是自己的。洲的划分在后端 `market_alerts::continent_for_country`，与前端 `host-utils.ts` 的 `shopContinentForCountry` 逐国一致，由 `tests.rs` 的对照测试防漂移。
- voucher：逐页读取 `market_vouchers/read.rs` 的 `public_listings` 投影（active、库存、可购买、市场开放、CNY 汇率），排除买家自己的挂售，求 `faceMinor × stock` 总和。`{}` 在总和大于 0 时匹配；`amountUsd` 在总和不少于该金额时匹配，允许跨卖家凑够。通知不带价格。

## 防抖与通知

- Worker 每 60 秒一轮；没有 active 提醒时只做一次索引存在性查询。先过期，再匹配。
- 连续两轮扫描都匹配才通知，中间断一次，`matched_ms` 清零。暂停新租用时 Share 和 Client 不算命中，Token 市场或买家暂停时 Token 不算命中，提醒继续保留。
- 状态改为 `notified` 与入队通知（`market_notification_outbox`，dedupe_key = `market_alert:<id>`）在同一事务，所以一个提醒最多通知一次。
- 相同（市场+条件）的 token 匹配每轮只算一次；share/client 与买家有关按人算，每条提醒之间释放数据库锁。单条出错只记日志。
- 通知 kind 为 `market_alert_matched`（非 mandatory），audience `buyer`；`policy.rs` 只在提醒仍是 `notified` 时发信。payload 携带 market、criteria 与直达链接。

## API

会话鉴权，与 `share_daily` 相同：

- `GET /v1/market-alerts` → `{items:[{id,market,criteria,status,createdMs,expiresMs,notifiedMs}], limit:10}`；active 和最近 30 天内 notified，不返回 cancelled/expired。
- `POST /v1/market-alerts` `{market, criteria}` → `{alert}` 或 `{available:true}`；超限 `MARKET_ALERT_LIMIT`（429），非法条件 `MARKET_ALERT_INVALID`（400）。model 必须在已启用目录内，country 为 ISO 两位码，dailyUsd 为 5 的倍数且在 5–100000，voucher amountUsd 为 1–1000 的整数美元。
- `DELETE /v1/market-alerts/{id}` → 只能取消自己的；别人的返回 404；重复取消幂等。
- `GET /v1/market-alerts/demand?market=share` → `{items:[{criteria, people}]}`，按人数降序，最多 20 条。只有人数和条件，绝无身份；排除自己的提醒；同一用户同一条件算一人（部分唯一索引保证）；只算 active 且未过期的。

## 直达链接

通知点击后进入对应市场并已按条件筛好：token 打开该模型抽屉（`?model=`），share 选好额度/整租/供应商（`?dailyUsd=`/`?whole=1`/`?family=`），client 对应洲/国家（`?continent=`/`?country=`），voucher 打开 `/vouchers/?view=shop`。链接函数在 `frontend/lib/dashboard-nav.ts`（`marketAlertHref` 等），前端通知中心从不直接跟随 payload 里的 URL，而是由这些函数本地重建。

## 数据表

`market_alerts`（迁移 0199；迁移 0201 放宽 market CHECK 加入 voucher）：id、user_id、market、criteria_json（规范化后的 canonical 形式）、criteria_key、status（active/notified/cancelled/expired）、matched_ms、created_ms、expires_ms、notified_ms。部分唯一索引 `(user_id, market, criteria_key) WHERE status='active'` 保证“再提醒我”与去重；扫描索引只服务 `status='active'` 的存在性查询。
