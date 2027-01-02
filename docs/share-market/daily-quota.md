# 按每日美元额度出售 Share

卖家把一个 Share 的每日美元等值额度整块挂售，买家买其中一份，预付 7 天或 30 天。代码入口在 `src/share_daily/`、`src/share_market/daily.rs`、`schema/0192_share_daily_quota.sql`、`frontend/components/market/daily/` 和 Client 的 `src/state/share_value_quota/daily.rs`。

默认关闭。Router Owner 在“Share 市场 → 管理”（`PUT /v1/admin/share-daily/policy`）打开 `salesEnabled` 前，买家看不到商品，也不能挂售或下单。关闭开关只停新单，已有订阅继续履约、续订和结算。

站长单独暂停新租用（`new_orders_paused`）时，仍可浏览商品、挂售和恢复挂售。报价、购买、试用、扩容、开团和参团返回 409 `MARKET_RENTALS_PAUSED`。已付款的预订和已成团的拼团照常开通，已有订阅可续订、换期或退出退款。有货提醒保留登记，恢复后再匹配。

## 请求经过谁

请求会经过卖家的设备，卖家技术上能看到内容。不要发送密码、密钥或保密资料。商品详情、试用、按日购买、整租、拼团和接入时都会提示。编程工具可能把配置文件或终端输出带进后续每一轮。使用自己的 Share 不提示、不拦截、不记录。统一网关在当前队列含他人 Share 时提示，切换后按实际收到请求的 Share 分别记录。买家可在[账户安全](../market/account-market-ux.md#密钥保护)改为发送前拦截。

## 规则

| 项目 | 规则 |
| --- | --- |
| 价格 | 每日价乘以天数，按 UTC 日计。每天 30 美元额度按 0.5 折出售，7 天共 10.50 美元，30 天共 45 美元 |
| 额度 | 按 UTC 日重置，未用完不结转，5 美元一档，平台最低每日 15 美元 |
| 首日 | 实际开通当天算第 1 天。报价也可选择次日 00:00 开始 |
| 扩容 | 立即生效，只付剩余天数的差额，按锁定价与现价中较低者计费 |
| 缩容、改期长、取消 | 本期结束后生效。可同时改下期额度和天数 |
| 续订 | 默认开启，下期默认与本期一样长，到期扣款。余额不足保留 24 小时，期间不提供服务也不收费 |
| 涨价或服务变差 | 涨价只影响下一期。到期时服务仍有变化或价格上涨，需要买家确认，否则到期结束、不扣款 |
| 试用 | 1 美元、24 小时，不自动转正 |
| 并发 | `min(10, 4 + (每日额度 − 15) / 15)`，不超过 Share 自身上限 |
| 正式买家 | 每个 Share 最多 10 人 |

详情和结账页会说明能否联网搜索、每次搜索扣多少额度。所有套餐都不含生图。含搜索的订阅可直接用 Codex 和 Claude Code 搜索，按实际搜索次数扣费。整租没有每日额度上限。

卖家可在挂售时或挂售管理中打开「允许买家联网搜索」。支持搜索且有单价的新挂售默认打开，旧挂售默认关闭。打开后，已有买家本期就能用。关闭后，已有买家保留到本期结束，订阅卡会提示续订变化。试用和拼团交付沿用挂售条款。

普通按日额度默认买 30 天。新旧挂售都默认开启「允许只买 7 天」（`allowSevenDays`）。整租和拼团订阅固定 30 天，试用仍是 24 小时。续订前的额度建议、Token 转包月建议和卖家到手额都按 30 天折算。

迁移 0212 只加列。`share_daily_subscriptions.period_days` 和 `next_period_days` 分别记录已买天数和买家选择的下期天数，只能是 7 或 30。旧订阅两列都是 30，原批次、金额和日期不变。`share_daily_offers.allow_seven_days` 只管新订单和下次续订。

- 购买和换购报价接受 `days`。购买省略时为 30。下单再检查报价、挂售版本和可买天数。不支持的期长返回 `DAILY_PERIOD_INVALID`，失效报价返回 `DAILY_QUOTE_STALE`。已冻结的首期按原报价开通，次日开始也一样。
- 订阅返回 `periodDays`、`nextPeriodDays` 和 `allowSevenDays`。`PUT …/next` 接受 `dailyUsd`、`revision` 和可选的 `days`。扩容下单可同时传 `nextPeriodDays`，本期只按剩余天数补差价。暂停重试中改期或改额，原批次先解冻，再按新选择重试。
- 卖家关闭 7 天后，本期继续。原定续 7 天的买家会看到下期 30 天的总价和 `renewal.termChanged`。到期前 3 天锁定每日价并请求确认。锁价后关闭也要再确认，每日价不变。`confirm-renewal` 核对 `rateMilli`、`days`、`revision` 和服务变化。只有买家确认后才把下期改成 30 天。未确认就到期结束，不扣款。确认前卖家重新开放 7 天，沿用买家原来的选择。

每日额度和拼团默认对所有人开放。卖家可以在「供应商中心 → 买家准入」把付费 Share 改为「先由我批准」。买家在商品或拼团上点「申请购买」，不扣款，可以撤回。同一卖家只需申请一次，批准后可购买该卖家的所有每日额度商品和参加拼团。改回「任何人」会取消待处理的申请并通知已可购买的买家。

目录和拼团对未放行的买家返回 `blockedReason: not_for_you`。根据 `access.status`，买家可以申请（`apply`，未登录时先登录）、撤回待处理的申请（`requested`，带 `id` 和 `revision`），或暂时无法申请（`denied`，卖家明确拒绝、撤销关系或拒绝申请后未满 24 小时）。准入只管新购、试用和参团。已参团的买家不受影响，已有订阅仍可续订和扩容。要停续订，卖家在挂售页点「到期不续」。

按日额度可以和 Token 市场同时挂售：两边各自上架、下架和定价，系统不自动搬运余量。两边共用 Share 的并发上限，Token 市场的份额由卖家在那边的“并发”里设置，默认 1。Token 市场的用量不占买家的每日额度，但占账号的官方限额；限额因此用完时，额度买家照常按中断退款。

车位和整租仍然独占。整台 Client 出租期间，只有租客能用当前工作区里的 Share 在 [Token 市场](../architecture/token-market.md) 按用量卖额度。租客不能按日挂售、整租、拼团或卖旧车位。卖家是否超售不做判断，由用不了时的自动退款约束。

整机租约与按日额度仍然互斥。没有买家的按日或整租挂售不阻止整台出租。租约成立后机主的挂售暂停接新单，租约结束再恢复。一旦已有未结束的按日、整租、试用或拼团订阅（或未释放的旧车位），整台 Client 在 Client Market 进入 `share_in_use`，不能报价或成交，全部订阅结束后自动恢复。只要整台 Client 还有未释放租约（包括正在开通的 `starting`），按日或整租挂售、新购买、试用和拼团绑定都会被拒绝，原因是 `client_lease`。

### 每天选多少额度

商店的快捷按钮只写金额。选好额度后，可以看常用模型大约能连续干活多久。只看当前筛选下能买的商品，最多列 3 个模型，按本站请求次数从多到少排。下单时只看这个商品能用的模型。时长保留一位小数，超过 10 小时取整，超过 24 小时显示「全天」。这是本站的用量估计，实际还能用多久也受账号的官方限额影响。

登录后，商店会对照自己最近 14 个完整 UTC 日的用量。至少有 3 天用过，才显示建议。把有用量的天从低到高排，取第 `⌈天数 × 0.8⌉` 天的金额，向上取到 5 美元的整数倍，至少选平台最低额度。建议等于平台下限时，页面会注明这是最低额度。选的额度低于某天用量，页面就把这天算进「会提前用完」的天数。下单时建议额度更高且确有超额天，会再提醒一次。只有商品能按建议额度出售时，才显示改额按钮。点了才会改额度并重新报价，也可以直接按原额度买。

读取本人用量时，商店先留一行空白，读取失败或样本不足才提示「拿不准就先选小的」，下单弹窗只在有足够数据后提醒。用量旁的按钮只提供能买且尚未选中的额度，例如建议 235 美元、当前筛选下单份最多能买 120 美元时，商店会写明上限，只有所选额度低于 120 美元时才显示「选 $120」。

还拿不准，可以选小一点。卖家允许时先买 7 天。商品还有余量就能扩容，立即生效，只补剩余天数的差价。整租没有这些提示。

这两项估计共用[用量统计](../../src/share_daily/guidance.rs)，不改变计费和派单。

- 自用、买来的 Share 和网关请求取自 `share_request_logs`。排除 Token 市场的尝试和订单回执，Token 用量按 `token_market_orders` 的成功订单只算一次。跳过健康检查、失败请求和查不到官方价的模型。用实际模型、服务层、单次输入长度和缓存时长按官方 API 价计算，忽略买卖折扣。
- `GET /v1/share-daily/me/usual` 只返回本人的每日金额列表 `usedPicos` 和建议额度 `dailyUsd`。金额按日期排列，1 美元是 10¹² picos。天数不够时建议为空。未登录返回 401，结果不缓存。
- 后台每小时分页读本站近 14 天的请求，每页释放数据库锁。同一用户在同一 UTC 日使用同一模型时，每个有请求的 5 分钟格只算一次。满 6 格才用当天金额除以活跃小时数。每个模型至少有 3 名用户、10 个用户日，才公开每小时成本的中位数。
- `GET /v1/share-daily/catalog` 只读内存中的 `hourly`，每项只有 `model` 和 `usdPerHour`。商品的 `hourlyModels` 只列匹配的模型名，沿用转包月建议的固定模型、产品和请求限制。样本不足、计算未完成、锁忙或出错时省略，照常选购。

### 自定义来源 / Custom sources

卖家自己填接口地址的 Share 可以照常挂售，价格、扣费和退款规则不变。买家看到的标题是「自定义来源」，固定模型时写成「自定义来源 · GPT-6.1 Terra」。卖家填的名字只以「卖家命名：…」出现在 Share 名后。详情、购买、试用和换 Share 的提示写明这不是官方账号直连、本站无法确认背后是哪家，有免费试用时建议先试用。

- 已绑定供应商的身份是 `custom`，或任一应用（含 `interfaces`）的执行方案以 `.custom_http` 结尾，就算自定义来源。两者矛盾时按自定义处理，缺少资料时不改变原有显示。判断只写在 [`is_custom`](../../src/provider_presentation.rs)。
- 目录、报价、订阅、挂售和供应商主页返回 `source: {custom: true, name, verification}`，其他来源没有这个字段，报价的 `service.source` 为 `null`。同时 `providerIdentity` 换成中性的 `custom`，`subscriptionLevel` 和 `officialLimits` 为 `null`，买家看不到容量估算。`name` 最多 40 字，去掉控制字符，含接口地址时为 `null`。
- `verification` 沿用 Token 市场的[来源核验](../architecture/token-market.md#接收规则与来源核验)，只含公开说明、模型和到期时间，显示为「本站核验」。整页只查一次。到期、撤销或来源变化后，下一次请求就没有。卖家在挂售页申请核验，两个市场共用一份结果。
- 自定义来源只和自定义来源比价。买了官方来源的人换 Share 时不会被推荐自定义来源，按量买家的包月建议也不推荐。它不能用来给拼团上线，因为档位无法确认。首页的最低价仍包含它，各产品的最低价和到货提醒不包含。

Sellers may list a Share whose API address they entered themselves. Buyers see “Custom source” as the title, followed by the model if it is fixed. The seller's own name for it appears only as a note. Plans and official limits are hidden because this site cannot confirm them. The “Verified” badge comes from the Token Market source review and disappears when that review expires, is revoked or the source changes. Prices, billing and refunds are unchanged.

### 账号的官方限额 / Official account limits

每日额度和整租共用卖家账号的官方限额。商店详情列出各窗口的已用比例和重置时间。限额吃紧时，商店、购买、试用、换 Share、买家订阅和卖家挂售都会提示。购买和换购以最新报价为准，试用沿用目录。提示不改变排序、价格、可买数量或试用资格。

目录、报价、买家当前订阅和卖家挂售返回 `officialLimits`。取所需应用的运行状态和绑定账号中查询较新的一份。只保留最近两小时内查询成功、尚未重置的账号级窗口。忽略未来的查询、0% 和单个模型的限额。没有有效窗口时返回 `null`。

- `windows` 只含窗口名、已用千分比 `usedMilli` 和重置时间 `resetsAtMs`。仅识别 5 小时（`5h`）、每周（`1w` 或 `weekly`）和每月（`30d`）。`observedMs` 是查询时间。
- 每周和每月分别按 7 天和 30 天计算。到查询时已过至少 10% 且已用至少 20%，才按平均速度推算。预计用完时间等于窗口开始时间加上已过时长除以已用比例。只有早于重置才返回 `runsOutMs`。多个窗口同时吃紧时，首项为预计最早用完的窗口，没有推算时选已用比例最高的长窗口。
- `state` 默认为 `ok`。长窗口已用至少 90% 或预计提前用完时为 `tight`。任一窗口已用 100% 或账号已因限额停用时为 `full`。5 小时窗口不触发 `tight`。

限额用完后要等重置。每日额度按原有停服规则自动退款。整租用完官方限额不算中断，不退款。

### 工具如何显示限额

下表记录 Codex CLI 0.169、0.177 和 Claude Code 2.1.353 的实测表现。

| 最终响应 | Codex CLI | Claude Code |
| --- | --- | --- |
| 普通 429，无 `Retry-After` | 重试后只说 `exceeded retry limit` | 显示错误说明 |
| 429 或 503，`Retry-After: 7200` | 静默等待两小时，`x-should-retry: false` 也无效 | 显示错误说明 |
| 429，`error.type = usage_limit_reached`，带 `error.resets_at` | 立即停止，显示恢复时间 | 显示错误说明 |
| 同上，带 `x-codex-promo-message` | 还会显示纯 ASCII 的操作提示和链接，含中文的提示会被丢弃 | 显示错误说明 |
| 403 或 503，无 `Retry-After` | 重连几次后显示错误说明 | 显示错误说明 |

因此，OpenAI Responses 协议遇到超过 60 秒或重置时间未知的限额时，Router 在最终的 HTTP 响应或 WebSocket 错误事件中使用 `usage_limit_reached`，并用英文提示给出一个链接。已知的 `resets_at` 用 Unix 秒表示，未知时省略。网关因账号官方限额返回的长等待也转成这种 429。其他 Responses 503 的 `Retry-After` 最多 60 秒。短等待、并发繁忙和已经开始传输的回答沿用原处理。

直连 Share 遇到上游限流时，错误说明会点名这份 Share，给出已知恢复时间，或说明上游没有提供时间。若你还有同协议且可用的 Share，链接指向统一网关，否则指向状态页。原话脱敏后最多保留 300 个字符，放在 `details.upstreamMessage`。

### 付款后服务有变化 / Changes after purchase

报价保存供应商类别、能否确认是第三方中转、账号档位和固定模型。付款前再核对一次，内容变化时返回 `DAILY_QUOTE_STALE`，请买家重看报价。次日开通也以购买时为准。扩容不覆盖本期记录。续订成功后才按新内容开始下一期。迁移 0207 之前的付费订阅在第一次能核实内容时补记，不追溯、不通知。试用除外。

| 变化 / Change | 判断依据 | Evidence |
| --- | --- | --- |
| `provider` | 供应商类别改变，或明确从官方账号变为第三方中转。同类换账号不算。仅有密钥或自定义地址无法判断是否中转 | A different provider category or a confirmed move from an official account to a relay. Changing accounts in the same category alone does not count. |
| `plan` | 同系列的已知档位降低。升档和未识别档位不算 | A lower known plan in the same family. |
| `model` | 从自选变为固定，或换成另一个固定模型。价目表别名、大小写和日期后缀不算变化。恢复自选不算变差 | Model choice becomes fixed, or the fixed model changes. Aliases, case and date suffixes do not count. |
| `removed` | 本期买家成功请求过的模型现在被 Share 的请求模型过滤规则拒绝。失败请求、探测和按量订单不算 | A filter blocks a model this buyer successfully requested this period. Failed calls, probes and Token orders are excluded. |
| `answered` | 最近 7 天内，同一付费订阅买家的成功请求中，至少 5 次且至少 5% 的上游自报模型与发出的模型不同 | In a rolling 7 days the upstream reports a different model for at least 5 calls and at least 5% of one paid buyer’s successful calls on that subscription. |

`answered` 只依据上游原始回应中的模型名。Client 仅在自报不一致且无冲突时发送 `reportedModel`。Router 用实际发出的模型比较，缺失时用请求模型。双方都须能在目录中识别。厂商前缀、大小写、日期、`-latest`、`:free`、思考强度和同一模型的别名不算差异。按请求 ID 去重，记录保留 30 天。整租也适用。试用、免费使用、探测、失败请求和 Token 订单不参与分子或分母。

买家在自己的每日用量明细里可逐条看上游自报。任一买家达到门槛就提醒卖家，商店只显示提醒，不公开买家身份。门槛累计满足 30 分钟才通知该买家并允许退出。滚动统计低于门槛时关闭该项资格。没有提示不代表本站验证过模型。

后台按原有节拍检查在用的付费订阅。离线、暂停或信息不全时暂停相应判断，保留已经取得的退出资格。按订阅、当期和变化类型分别累计最近 7 天的时长。首次发现就用 `share_daily_changed` 提醒卖家。卖家在「挂售」可见变化前后、受影响人数、最早可退出时间和全部退出会少收的金额。金额按每笔订单的日结退款和实际佣金计算。修改和下架照常。

同类变化累计满 30 分钟，才通知买家并开放退出。计时未满就改回，买家不会收到提醒。改回后这项退出资格关闭，7 天内再次发生接着累计。整租降档和已确认的私用仍可立即退出。同期同一买家同一 Share 同时出现的变化合并通知，链接直达订阅。发送前复核本期和当前内容。重启不会重复发送。买家可以继续用、退掉剩余天数或「换一个」，退款沿用停服退出的逐日结算。系统不拦请求、不主动退款，也不改变价格或排序。

到期时已通知买家的变化还在，就不自动扣款。未满 30 分钟的变化不影响续订，累计时间和原来的服务记录带入下一期，满 30 分钟照样通知并可退出。锁价后，买家可在订阅卡片上确认已告知的服务变化和新价格。两项同时发生只确认一次。内容再次变差需重新确认。到期未确认按 `content_not_confirmed` 结束。

Each quote and paid period records the provider category, any clear indication of a relay, the plan and the fixed model or model choice. A change before payment requires a fresh quote. Existing periods start with the first reliable observation after the upgrade. Trials are excluded.

比较用的是 Client 上报的原始身份，不受页面上「自定义来源」写法影响。`sold_json.custom` 记录购买时是否走自填地址。旧记录没有这一项，升级后按当前情况静默补记，不算变化。只有记录写明原来不是自填地址、现在变成自填地址，才按换成中转处理。

The comparison uses what the Client reports, never the wording on the page. Older periods take the current source type as sold, without a notice. Only a recorded move from an official source to a self-entered address counts as a switch to a relay.

For `answered`, the Client sends `reportedModel` only for an unambiguous mismatch in the original upstream response. The Router compares it with the sent model, falling back to the requested model. Both names must be known. Provider prefixes, case, dates, `-latest`, `:free`, reasoning effort and aliases are ignored. Reports are deduplicated by request ID and retained for 30 days. Whole rentals count. Trials, free use, probes, failures and Token orders are excluded from both counts.

Buyers can see individual reports in their own daily usage details. One qualifying buyer triggers a public warning without identifying the buyer. Falling below the threshold closes this exit option. The upstream supplies the evidence. Absence of a warning does not mean the site has verified the model.

Any of these changes alerts the seller first. The listing shows the affected buyers, earliest exit time and potential loss after commission. After 30 minutes of the same change within seven days, the buyer can leave or switch with the usual downtime refund. Restoring service closes that option. Missing information pauses the clock. Whole-account renters keep immediate exit for a downgrade or confirmed private use.

A change the buyer was told about stops automatic charging at expiry. One still within the 30 minutes does not: it carries over to the new period, with the same right to leave. One confirmation covers the new service and any price increase. The next paid period starts with the newly accepted service.

### 挂满 3 天没有新买家

卖家挂售列表和详情的 `advice` 只读计算。从上架、修改条件、恢复销售和最近一次付费订阅开通中最晚的时刻起，满 72 小时才显示。开通按首期基础批次的实际扣款时间算，试用、预订、失败、扩容和续订都不重置计时。暂停、下架、停服、销售开关关闭、无法接单、剩余额度不够最低购买或买家已满时不显示。整租已有租客时也不显示。

比较范围是其他卖家现在还能接新单、没有用量偏高的稳定同类。按商店的 `providerIdentity.category` 分家族，未知时用 `providerType`。按额度和整租分开，整租还要同档位。页面只给比较结果，不列别人的名称和身份。原因按以下顺序显示，可以同时出现。

1. 自己报的用量偏高时，写明商店按实际价格排序、约相当于几折，并提示核对上游账单。这时不建议降价。
2. 近 7 天可用率低于商店的稳定线（95%）时，排在稳定的 Share 后面。先解决断线，不建议降价。
3. 同类有更低价时，按实际价格低于自己的个数加一排名，同价并列。只比较持平最低价的结果。按当前佣金逐日扣费，估算剩余额度全部售出 30 天的到手额，以及现有买家按下期额度续订 30 天少到手的金额。后者只算仍自动续订且尚未锁定下期价格的付费订阅，取消、拒续和涨价待确认的不计。只有前者严格大于后者才提供「改价」按钮，实际收入取决于成交和履约。
4. 最低购买高于多数同类，且确有更小的额度能买时，给出同类中位数。偶数个取中间较高的一档，保证能按 5 美元步长填写。
5. 至少一半同类允许免费试用而自己没开时，提示开启。整租不比较最低购买和试用。

没有任何原因时说明价格和条件没有明显问题，并提供分享链接。没有同类可比时只说没有可比的同类，不评价价格。

## 请求表现 / Request performance

Router 按小时统计近 7 天转发的文字请求。成功率为成功次数除以成功次数与卖家侧失败次数之和。上游限流、卖家账号额度用完和 Client 离线都算卖家侧失败。Router 启动后 90 秒内，停机前在线的 Share 因没有隧道而失败的请求不计入成功率，也不作为连续失败的证据。买家自己的额度或并发已满、取消、坏请求和测试均不计入成功率。公开页和卖家页排除卖家自己的调用。我的订阅只看自己的请求。仅买家和卖家能看到各自范围内因买家限额排除的次数。

上线时从空表开始，累计满 20 次有效请求才显示成功率，不回填，也不沿用旧算法。Router 每分钟合并计数，保留 8 天。最常用模型、首字时间和输出速度仍来自卖家设备上报的日志，单独计算样本数。旧租用市场沿用 24 小时窗口。

The Router counts forwarded text requests by hour over the last 7 days. The success rate divides successful requests by successes plus seller-side failures, including provider limits and offline devices. Buyer limits, cancellations, bad requests and tests are excluded. Public and seller views omit the seller’s calls. Subscribers see only their own calls. Only buyers and sellers see the number excluded for buyer limits in their respective views.

Counts start empty at launch. The rate appears after 20 eligible requests, with no backfill or fallback. The Router saves counts every minute and keeps 8 days. The most used model, time to first token and output speed still use separate samples reported by the seller’s device. The rental market keeps its 24-hour window.

## 并发与排队

一个 Share 上多名按天付费的买家共用总并发。请求结束就还名额，等用量回执时剩余预占金额最多保留 60 秒。上表的个人上限 N 不变，卖出量不受并发限制。Router 用已验证的按天授权，在进程内的 `ShareRequestRegistry` 中分配名额。整租、总并发为 `-1` 或只有一个付费买家时，不参与按天份额分配。

- 最近 10 分钟发过请求或还在排队的付费买家参与分配。每人的优先份额是 `min(N, max(1, floor(总并发 × 本人每日额度 / 活跃买家每日额度之和)))`。没用满份额的人先拿，其他空位可以借用到个人上限。已经开始的请求不中断。
- 总并发至少为 2 且有别的活跃买家时，最后一个空位留给当前没有请求在跑的买家。同一买家按入队顺序等候，同等优先级也按先后顺序。车主、被授权的人和长租买家的文本推理请求也能排队，共用下面的排队上限。能用空位的按日买家先拿，其他人按入队顺序拿。Token 市场和免费访问不排队，也不能插队。
- 直连和统一网关的文本推理每人最多等 8 个请求，每个 Share 最多等 64 个。`TOKENSWITCH_SHARE_QUEUE_MS` 默认 30000 毫秒，范围 0 到 120000，0 关闭排队。统一网关还有备选时，按日买家最多等 2 秒就换路，其他人马上换。等待期间不发响应头，断开即离队。路由换代、下线或订阅结束会结束等待，取得名额后重新验证权限与额度。
- 队满或等到时限，普通请求返回 HTTP 409。按日买家仍收到 HTTP 429、`Retry-After: 5` 和可重试标记。整个 Share 忙用 `tokenswitch_share_concurrency_limit_exceeded`，个人达到上限用 `tokenswitch_user_concurrency_limit_exceeded`。忙不会触发按量继续、熔断、停服退款或通知。图片和 Token 市场内部请求的错误协议不变。
- 商品详情和结账用已售额度加本次购买估算所有人同时使用的份额，扩容只加差额。订阅已计入已售额度。若买家多于总并发，最低一份表示按次轮流使用，仍可能需要等待。
- 请求日志的 `queue_ms` 单列等待时间，不计入卖家延迟或看门狗。按天事件分批记录排队次数、最长等待和没轮到的次数。订阅显示 UTC 当天本人的数据，挂售卡片仅在最近 24 小时有请求没轮到时显示合计和并发建议。立即被拒只算没轮到，客户端取消只算等过。

## 钱

购买先冻结全额，Client 确认授权后扣到托管（`unfulfilled`）。开通指令发出后，确认失败或 10 分钟无回应原路退回。发出指令后 Client 才离线也按此期限处理。

次日开始的付费首购（含整租和拼团交付）在 UTC 零点检查 Share。存在未结束的中断时，首期 `base` 批次保持 `scheduled`，继续占用名额并冻结全额，不发指令、不扣款。等待时间不计入该订单的停服、退款或佣金。中断结束后下一轮才请求开通，从那时起算 10 分钟确认期，实际开通当天起算满约定天数。当天首购、加量、续订、试用不变。

- 最晚等到 `first_day` 次日 00:00 UTC。届时仍是卖家侧中断，立即全额解冻并结束，原因 `start_unavailable`，和 `client_silent` 一样算一次未履约。平台原因继续等，恢复后自动开通。平台中断结束后若仍有卖家侧中断，按原期限判断。
- 买家在等待卖家或平台恢复期间可以点「不等了，退回」。登录后调用 `POST /v1/share-daily/me/subscriptions/:id/cancel-start`，成功返回最新订阅。仅限本人且开始时间已到、批次仍为 `scheduled`。其他情况（含重复取消）返回 409 `DAILY_NOT_WAITING`。取消后全额解冻并以 `start_cancelled` 结束，不发未开通通知，不算卖家失败。
- 等待时删除 Share 或下架挂售也会解冻并结束。暂停接单不影响已有订单。取消、开通、到期和删除均在写事务内复读状态，未发指令即可直接结束。每轮先判中断，`Begin` 取 200 笔前已排除中断，提醒和作废单独处理。

Router 或 Client 刚重启时，Client 可能还没确认 Router 支持额度计量，或尚未准备好持久化存储。只对每日额度的授权写入（开通、加量、试用、恢复等）精确匹配这一拒绝消息，沿用原队列从 15 秒开始加倍等待。每次重发使用新的编辑编号和版本，保留同一次操作和原授权内容。首次拒绝时在 `share_daily_events` 按操作记录 `grant_retry`，重启后继续计时。最迟在首次拒绝后 3 分钟或原确认期限到达时停止，以较早的为准。其他拒绝、撤销和旧席位沿用原规则。

等待重试时不解冻、不扣款。重试用尽或到期仍未开通，记为 `client_refused`，即使最后一次重发没有回音。一直没回应的订单记为 `client_silent`。撤回前先确定原因，撤回后的回执不会重新扣款。买家订阅卡对拒绝显示「车主的 Client 没有接受，没有扣款」。

每个 UTC 日结束后按批次逐日结算：

- 买家自动退款 = 当日费用 × min(全部不可用时长 / 服务时长, 未用额度 / 每日额度)。当天已经用满就不退。整租只按时间算。退款向上取整到一个记账单位。
- 扣除退款后，余款托管 7 天，再扣佣金转给卖家。平台停机造成的退款由平台承担。系统用同一份用量和同一公式，只计卖家中断，再算一次退款。两次分别按批次费率算出扣佣后的净收入，平台补足差额，不再对补款收佣金。未用额度已限制退款时，差额可能为零。
- [补款](../../src/share_daily/covers.rs)与结算同时记录。每批每天最多一笔，只记正数。即使当天费用全部退给买家，补款也在结算满 7 天后进卖家钱包。申诉期间暂停放款，买家胜诉则补款作废，卖家胜诉或买家撤回则按原到期日放款。
- 连续 48 小时不可用，或最近 7 天累计不可用满 48 小时，买家可以退出，当天之后的费用全额退回。

提前退出和“换一个”都在原订阅的 `exit` 事件里保留时间 `at`，并记录当时的原因 `cause`。整租私用、降档或服务内容变更已达到退出条件时，优先记录具体原因。因中断退出时，记录 `outage`、中断毫秒数 `downMs` 和实际达标的窗口 `window`。连续（`continuous`）和 7 天累计（`week`）都达标时取连续。窗口内的中断全由平台造成时记 `platform: true`，部分由平台造成时记 `platformMs`。管理员在索赔证据里能看到同一份快照。卖家的铃铛、邮件和 Telegram 显示同一原因，全部由平台造成时写“平台停机”。历史记录没有原因时只写提前退出。买家通知和退款规则不变。

能退出时也可以直接“换一个”（`switch.rs`）：同一个事务里先按退出规则退款，再买另一个商品，退款可以抵新订单。任何一步不成立就整体回滚，旧订阅不变。新订阅按对方现价，从当天开始。可选 7 天或 30 天，默认和旧订阅本期一样。新挂售不支持 7 天时，只能选 30 天。新 Client 没有确认时，新订单照常不扣款，退款留在钱包，旧订阅不恢复。`switch-quotes` 用一次会回滚的真实退出和报价算出退款额，因此和下单结果一致。

每次扩容和续订都是独立批次，退款总是退回该批次自己的价格。视图 `share_daily_mismatches` 逐批核对托管余额和总账。补款由平台损失科目 `owner_loss` 支出，单独核对 `share_daily_covers` 和 `share_daily_day` 的 `platform_cover` 流水。异常进入既有告警。站长看到的停机补款已计入平台损失合计。

## 续订资金计划

到期日 00:00 UTC（北京时间 08:00）按下期每日额度、锁定的每日价和下期天数扣款。按到期时间、订阅 ID 升序计算，同一时刻的扣款和重试也用这个顺序。只统计付费、使用中、下期额度大于零、车主未拒绝、挂售未关闭的订阅，包括整租。未锁价时按当前价格估算，涨价、卖家关闭原定的 7 天续订或服务变差时，要等买家确认才计入。

7 天续订在未来 31 天内会有 4 到 5 次扣款。每次按下期天数向后排，钱包逐笔显示，订阅卡只显示最近一次的缺口。每笔的缺口为截至该笔的累计续订金额，加上截至扣款时旧租约已到期且未冻结的应付款，再减钱包可用余额，最低为零。旧租约沿用 `orders::funding` 的口径，同一笔款只算一次。计划不冻结余额，不产生欠费，也不自动充值。

`GET /v1/market-wallet/upcoming` 是买家未来一个月（31 天，保证每份按月租约都会出现一次）的全部自动扣款：按天续订、Client 月租和仍在用的旧车位，按扣款顺序逐笔给出扣完后的余额，同一时刻旧租约在前。没有扣款时返回 `null`。钱包页、「我的订阅」顶部的合计、付款前的「付完后会差多少」提示，以及 Client 续租前 72 / 24 小时的缺钱提醒都用这一份预测（`renewal_plan::plan`），不要另写一套。Token 按量消费不在内。

| 时间 | 买家通知 |
| --- | --- |
| 到期前 3 天 | `share_daily_renewal` 锁价时说明余额是否足够。缺钱时列出差额和停服时间。涨价、卖家关闭 7 天或内容变差时先请买家确认，并单独试算接受后的差额。 |
| 到期前 24 小时内 | `share_daily_renewal_short` 仅在仍有缺口时发出，属于必达通知。同一买家同一批合并，列出受影响份数和最后一份的累计缺口。通知去重键记录每份订阅和期次，重复扫描不重发。 |
| 到期未能续上 | `share_daily_paused` 说明暂停原因。还差的到账金额已扣除可用余额，并计入更早的未付续订和旧租约应付款。已冻结的重试款不再计算。[充值页面](../wallet/market-platform-wallet.md#充值)按差额和维护费率反算付款额。 |

买家、卖家或全站核对账目时，已开始的按天订阅、整租和拼团照常续订。余额足够且满足续订条件时按时扣款，不收回使用权，也不发暂停通知。余额不足仍按上表提醒，待办和钱包显示真实缺口。核对期间新买、扩容和参团仍按原范围受限。

最近一条 `renewal_waiting` 事件记录暂停原因。余额不足（`balance`）时保留 24 小时，Share 不可用（`unavailable`）时保留 48 小时。核对不会延长这些期限。旧订阅若因 `finance_hold` 停在 `renewing` 且没有截止时间，后台下次重试就尝试恢复，无需等待案例关闭。仍缺钱的从这次重试起保留完整 24 小时。历史事件和通知仍可查看。邮件和 Telegram 投递前复核期次、余额及暂停状态。

### 续订前的额度建议

只向正在使用、会自动续订的付费按日额度买家显示。整租、试用、已关闭续订、卖家拒绝续订或关闭挂售、涨价待确认时都不给建议。卡片上有额度告急、断线、余额不足等提示时，优先显示这些提示。

取最近 30 个已结束的 UTC 日，只看该订阅实际覆盖的日子，跨期和扩容按当日生效的额度计算。当天不算。一天累计断线超过 2 小时，不计入有效天数，但用量仍参与峰值和风险判断。有效天数至少 7 天，调整弹窗才显示峰值，并提示有多少天会超过所选额度。窗口内任一天用到当日额度的 90% 或以上、有未计价请求或产生过「按量继续」花费，都不给建议。

峰值为零时只提示可以到期不续订。否则给峰值留 20% 余量，向上取到 5 美元的整数倍，再满足当前挂售和本期缩容的最低额度。只有低于买家已设的下期额度，且按下期锁定价（未锁定用现价）算满 30 天至少省 1 美元，才建议缩容。例如每天 30 美元、最低 15 美元时，峰值 12 美元建议改到 15 美元，峰值 21.85 美元取整后仍是 30 美元，不建议改动。

到期前 3 天的原续订提醒会附上当时的建议。买家改额或关闭续订后，旧建议失效。点「不用」只在当前浏览器隐藏这份订阅本期的建议。改额度或到期不续订都要买家确认，下期才生效。

## 什么算不可用

`outage.rs` 每 20 秒判断一次，结果写入 `share_daily_outages`：

- Client 离线、Share 停用、路由探测为故障，或 Router 自身停机超过 2 分钟。
- 模型检测在每个 UTC 半小时槽运行。该应用所有有效模型的最近三次结果都失败时记为 `model_unavailable`；证据保留两个检测槽加结果宽限期（65 分钟），任何成功或 degraded 应答会立刻结束这段失败。同一应用任一模型的真实请求成功与检测成功等效，之后要重新累计三次失败（`last_success_tx`）。
- `model_unavailable` 的起点不是第三次检测，而是当前失败段的第一次失败：每个有效模型取该应用最后一次成功或 degraded 之后、24 小时内最早的失败检测，再取各模型中最晚的一个。起点不早于上一次停服结束和最近一次已知成功；买家请求也有失败段时取两者较早者。
- 买家真实请求连续失败达到 `outageFailures` 次且时间跨度达到 `outageMinutes`。任意一次成功即恢复。
- 买家自身原因（额度用完、参数错误、主动取消）和聚合网关请求不计入。

请求证据只保存在内存，请求路径不写数据库。已经结算的 UTC 日不重算。

### 平台停机和重启

上次判断距今超过 2 分钟且没有正在持续的中断时，Router 仍记一段 `router_gap`。已开始的中断不会因巡检间隔过长而拆分。

网站入口连不上、同一隧道直连正常时，Router 用本次公网检测的签名编号核对请求是否已转交给 Client。只有未转交的失败才算入口故障（`router_entry`）。已转交后返回错误、超时或断开都算 Client 失败。直连正常时，公网连续失败两次才确认。最近 5 分钟内只看最后两次有结论的检测，入口故障后偶发一次 Client 探测失败仍算平台，连续两次才算卖家。隧道已断、额度用完、账号失效或买家请求连续失败的时间仍算卖家的。最近两次入口故障检测中较早的一次之后有请求或模型检测成功，就不记入口中断，已开始的就结束。

入口故障期间才出现的 `runtime_stale` 仍算平台。入口恢复后若只剩状态过期，等到下一次刷新，最多等到最后一次确认入口故障后 10 分钟。之前就因状态过期中断的仍算卖家。责任切换时先结束旧段，再从同一时刻开始新段，48 小时退出计时连续。入口故障上线前的中断记录和已结算的日期不改。上线时仍在持续的 `share_offline` 从首次按新规则判断时分段。

每日额度后台任务第一次判断断线前，[记录启动](../../src/share_daily/restart.rs)到 `share_daily_events`。主题是 `router`，事件为 `router_started`。60 秒内重复启动通常只记一次，有停机前在线的受监测 Share 时逐次记录。写入失败下一轮重试，满 1 分钟仍失败就放弃，照常判断断线。`lastSeenMs` 是 `share_daily_watch.evaluated_ms` 的最大值。启动时为每份有效 Share 保存停机前的状态。所属 Client 的最后心跳距停机前最后一次巡检不超过 2 分钟，且当时没有未结束的中断，才算停机前在线。用停机前的时间判断，维护时长不计入这 2 分钟。没有每日巡检记录时，重连等待参考已有的健康检查时间。启动记录中的 Share、Client 和卖家编号只用于内部判断，不进入接口、通知或日志。

启动满 5 分钟后统一检查，起止时间和买家退款不变。停机前在线的 Share 在启动后发生的 `share_offline`，只要在启动后 90 秒内恢复（含第 90 秒），就改为 `router_restart`，单台 Client、单个卖家也适用。

不符合上一条时（超过 90 秒才恢复、断线早于本次启动、或旧启动记录缺少这份快照），沿用以下全部条件。某台 Client 至少有一个 Share 在 `lastSeenMs` 前 2 分钟内判断过，且在 `lastSeenMs - 20 秒` 时没有中断，才算这套规则里的在线 Client。

1. 原因是 `share_offline`，Client 停机前在线。账号失效、额度用完、模型不可用和请求失败都不改。
2. 断线开始于 `lastSeenMs - 20 秒` 至启动后 180 秒，且在启动后 300 秒内恢复。两个截止时刻都算在内。超时或没有恢复，整段算卖家的。
3. 符合条件的 Client 至少占停机前在线数的一半，且至少两台、分属至少两个卖家。每台 Client 只计一次。

同一事务追加 `router_start_checked`，用 `startSeq` 对应启动事件。每次启动只判一次，中途重启由下一个进程补判。历史 `router_gap` 立即按平台停机处理，没有启动记录的历史离线不补判。

启动还没判完时，可能受影响的 UTC 日等到判完再结算，最多等到启动满 5 分钟。没有启动记录时照常结算。买家当场退出或切换商品时，按当时已知的原因结算，之后几天全额退款，不补卖家。卖家看到的退出损失已扣除当日平台补款。

买家在断线记录里看到的三种平台原因都归为 `platform`（平台停机或重启）。买家退款和提前退出计入全部中断。平台补给卖家的是平台中断造成的净收入差额，重叠时长归卖家。整租同样处理。上线前已结算的日期不补。[供应商排名](../market/provider-ranking.md)和商店近 7 天可用率仍把平台中断视为可用，分母不变。“常中断”和挂售建议沿用同一可用率。

## 停服与恢复通知

Router 每轮判断可用性后，按 Share 检查付费且状态为 `active` 或 `renewing` 的订阅。整租沿用原有中断判断，上游额度正常用完不算整租停服。试用、已结束的订阅和平台中断（含网站入口故障）不触发停服或恢复通知。合并通知和发送前复核都排除平台中断，平台中断也不算维护逾期。

| 事件 | 触发条件 | 收件人 |
| --- | --- | --- |
| `share_daily_down` | 当前这段停服连续满 10 分钟，同一 Share 滚动 24 小时内最多两次 | 受影响的买家和卖家。Client 离线时卖家已有 `client_offline`，只通知买家 |
| `share_daily_back` | 已通知停服且恢复稳定满 10 分钟 | 逐个 Share 核对停服通知的原收件人。部分恢复时只通知已恢复的 Share |

没有付费买家时（包括只有试用用户），仍在挂售的 Share 从上架起发生的停服也按上述时间通知卖家，官方限额用完和 Client 离线除外。此时限频统计全部停服通知，有付费买家时只统计有付费买家期间发出的通知。

同轮扫描中，同一收件人、角色、Client 和原因的停服或恢复合发一条。正文最多列出五个名字，停服时长不同时标明最长时长。合并通知打开买家的订阅列表或卖家的挂售列表，单条仍定位到对应订阅或挂售。邮件和 Telegram 各自在发送前逐项复核，只显示仍然成立的部分。

两段中断相隔不足 10 分钟时合并通知，但已经发过恢复通知的停服不再合并。停服从第一次失败算起，开始时间可能早于上一次恢复通知，仍会照常通知。恢复消息里的时长只累计实际中断。限频跳过的停服没有配对恢复。通知计时不影响按日退款、整租判定或 48 小时退出条件。跨日中断按每个 UTC 日分别结算。按量挂售的 `token_listing_stopped` 仍独立判断。

付费订阅首次执行只接纳最近 24 小时内开始的中断。上线时间和每次决定写入不可修改的 `share_daily_events`，每次决定与站内通知在同一事务提交。重启后用中断记录、事件和发件箱重建判断。当前没有清理 `share_daily_outages` 或 `market_notification_outbox` 的任务，长时间停服仍需保留原始收件记录。

两类通知均可在通知设置关闭。站内按语言显示，邮件和 Telegram 提供中英文。每个外部渠道发送前都检查订阅资格或挂售归属、状态及对应中断区间，恢复后不补发停服，再次中断后不补发旧恢复。外部恢复消息还要求原通知已读或有成功送达记录。

卖家从 `?view=selling&focus=<shareId>` 打开挂售卡片。接口提供 `outageReason`、`outageSinceMs`、`affectedBuyers` 和已知的 `outageResetMs`。没有买家时也显示原因和处理方法。买家从 `?view=mine&daily=<id>` 打开订阅，只看到起始时间和账号不可用、额度用完或设备离线三类原因。可提前退出或续订暂停时保留对应提示，其他停服中的付费订阅可手动前往 Token 市场。仅在买家已授权「按量继续」且满足接续条件时才会自动购买 Token。

同一收件人、角色和原因的付费订阅结束或可提前退出提醒，各自在首条起 90 秒内合并，打开订阅或挂售列表，买家主动退出不合并。卖家的单份成交、订阅结束和申诉结果通知用 `?view=selling&focus=<shareId>&buyer=<subscriptionId>`。先按订阅 ID 查在用买家，再查最近离开的买家，最后才按 Share 定位挂售。即使同一个 Share 重新上架，旧订阅也指向原挂售。已下架且没有在用买家的挂售平时隐藏，链接命中离开的买家时显示在“已下架”组。页面自动展开挂售和相应表格，标出对应行并滚到屏幕中间。页面高度变化时跟着调整，卖家一操作就停止跟随。找不到挂售时仍提示当前账号里没找到，不自动打开挂售表单。

仅卖家自己的 `me/offers` 按挂售返回近 30 天离开的买家数 `departed30d`（买家去重），以及近 90 天最近 50 份已结束订阅的 `departedIds`。只算实际开通过的付费订阅。汇总下方最多列出三个挂售名，点名字定位到这份挂售最近离开的买家。读取失败时省略这两个字段，挂售仍可管理。

`me/offers/{id}` 的 `subscriptions` 只含尚未结束的订阅。“最近离开的买家”按结束时间倒序显示 `departed`，每份订阅一行，默认显示 3 行，最多展开最近 50 行，标题显示 90 天内的总数 `departedTotal`。表中从首次开通算到结束，显示最后一期额度或整租。到手金额是该订阅各期及加量批次的待进钱包和已进钱包之和，已扣佣金，含有效的平台补款。申诉全退按当天全额计入退款。批次或日结尚未完成时标“结算中”。超过 90 天的已结束订阅不再返回买家邮箱。

因官方限额用完（`quota_blocked`）停服时，买家订阅和停服通知通过 `outageResetMs` 显示预计恢复时间。优先使用账号明确给出的停用结束时间，否则取已用完窗口中最晚的重置时间。其他原因不带该时间。邮件用 UTC。合并通知只在所有条目的恢复时间已知且一致时在标题显示时间。买家收到的按量继续提示会逐份列出不同的恢复时间。

### 卖家离线与挂售保留

Client 离线后，挂售仍在卖家列表里，选购页、供应商可售数和跨站库存排除离线供给。离线满 1 小时后，卖家看到恢复期限 `restoreByMs`。期限从最后心跳起算，默认 7 天，若 Client 离线阈值更长则按该阈值。暂停的挂售、整租、试用、正在开通或收回权限的订阅同样受保护。拼团绑定前没有指定 Share，绑定时在同一事务建立挂售和成员订阅。

保留期间照常按中断分钟和未用额度退款，连续中断满 48 小时可以退出。离线时到期不会自动扣下一期，已有的不续订、余额不足和续订等待期限继续生效。Client 恢复且检查通过后，原先在售的挂售自动恢复接单，仍有效的订阅继续使用。

Router 在下架前 72 小时和 24 小时各提醒卖家一次，同一档的多台 Client 合并提醒。首次检查时已进入最后 24 小时，只发最后一次提醒。

到期仍离线时，Router 以 `client_gone` 下架，按已收到的用量和中断记录结清待结算日，退回未来未交付的费用。已经结束服务、只差收回权限确认的订阅保留原结束原因，停止等待 Client 回执。主动删除或下架沿用原流程。

### 中断退款通知

`share_daily_refunded` 按买家和 UTC 服务日汇总，扩容批次计入同一 Share。Share 删除后，退款和申诉通知沿用这份订阅结束时留存的子域名。该日全部批次结算后发出，最迟等到首笔结算后一小时。迟到的用量单只补充尚未通知的退款，同一账期每个 UTC 日最多补发一次。待通知金额合计不足 $0.01 时不发，钱包和订阅日历照常逐笔记录。提前退出时退还的费用由订阅结束通知说明。上线前已逐笔通知的账期不会重发汇总。

### 挂售无人购买通知

`share_daily_listing_idle` 只提醒从未有过付费买家且符合上述条件的挂售。每日额度 worker 每小时最多扫描一次。同一卖家当次符合条件的挂售合成一条，列出自己的 Share 名称、天数和各自的首要原因。上线时积压的挂售也合并。发件箱用卖家和 UTC 日的 `dedupe_key` 限制每天一条，记录每个挂售及其版本，重启和跨日不重发。同日稍后才符合条件的挂售留到次日。卖家改条件或恢复销售后，按新版本重新等满 3 天。

卖家可在通知设置关闭此类提醒。站内按当前语言显示，邮件和 Telegram 提供中英文。两个外部渠道发送前分别核对挂售版本、成交和可买状态，去掉失效项，全部失效则不发。「查看挂售」打开 `?view=selling&focus=<shareId>`，定位到合并通知的第一项。

### 预订等待开通

从约定开始时间和当前中断起点中较晚者算起，连续等满 10 分钟才提醒。在 `share_daily_events` 记录提醒决定，与发件箱同事务写入，反复中断和重启都不重发。

- 买家每笔一次，沿用 `share_daily_paused` 开关，标题「订阅还没开始」。说明自动开始、完整天数、全额退回期限和冻结金额。平台原因省略期限。买家只见自己的预订，中断原因沿用 `buyer_reason` 分类。
- 卖家每个 Share 每个 UTC 开始日合并一条 `share_daily_order_waiting`，标题「有订单在等你恢复」。平台原因不发。默认开启，可在「卖出和收入」组关闭。点击定位到对应挂售。外发前复查等待状态、笔数和金额。
- 仅卖家挂售列表和详情提供 `orderWaiting`，含 `count`、`amountUnits` 和最早的 `deadlineMs`（平台中断时为空）。有订单在等时，下架确认弹窗会写明将取消的订单笔数和退款总额。卡片时间按本地时区显示，通知标明 UTC。
- 卖家侧中断时，买家卡片显示「等待卖家恢复」，卖家的买家列表显示「等你恢复后开始」。平台中断时，两处分别显示「等待平台恢复」和「平台恢复后开始」。

### 付费订单没开通

首购或加量因 Client 拒绝或 10 分钟没有回应而失败时，买家仍收到原有退款通知。预订等满 24 小时因卖家侧中断作废时，买家收到 `share_daily_failed`，说明没有扣款，卖家收到「Share 24 小时没有恢复」。卖家收到 `share_daily_order_failed`，写明 Share 名称、退给买家的金额、原因和检查建议。每个 Share 每个 UTC 日最多一条，发件箱按 Share 和 UTC 日去重，重启后仍有效。试用、续订和主动取消不发这条通知。默认开启，可在「卖出和收入」组关闭。「查看挂售」定位到该 Share。

仅卖家挂售列表和详情的 `orderFailure` 提供最近 7 天内最后一笔这类失败的时间、原因和退款金额。该 Share 后续成功开通一笔付费订单，或失败已超过 7 天，提醒消失。关闭通知不影响卡片。公开目录和买家接口不带此字段。

### 账号或 Share 快到期

账号到期日取 Share 当前绑定的账号：先看运行时，没有再看供应商列表，各自先取 `subscriptionExpiresAt`，再取 `quota.subscriptionPeriodEnd`。Devin 的 `planPeriodEndAt` 只是计费周期，不算到期。Share 到期日取 `expires_at`，2090 年起视为永久。两个都有时取较早的未来日期，读不懂的日期当没有。平台不知道账号是否自动续费，因此只提醒卖家，不影响购买、续订、停服和退款，买家页面和公开目录也不带这些日期。

受影响的买家是付费、`active` 或 `renewing`、本期结束时刻严格晚于到期时刻的买家，已暂停和已下架的挂售也算。卡片只统计该挂售的买家，通知按 Share 汇总，两处都按买家去重。

- 挂售卡片在有受影响的买家时写出日期、人数和最晚用到哪天，剩 3 天以内用醒目颜色。账号日期已过、但不超过 3 天时，提示在 Client 刷新账号额度。Share 自己到期后由停服提示说明。数据在卖家接口的 `ending`。
- 挂售表单在所选 Share 30 天内到期时提示一行，不拦上架。
- `share_daily_ending` 在剩 3 天以内且有受影响的买家时发给卖家，默认开启，可以关闭。跟随每小时一次的挂售扫描。同一卖家同一 UTC 日到期的合成一条。发件箱按 Share、日期类型和到期日去重，重启不重发，续费后的新日期另发。每个外部渠道发送前逐项复核，日期已改或买家已走的去掉，全部失效则不发。日期都按 UTC 写。某个 Share 读取失败只跳过它自己。

## 卖家记录

选购、报价、拼团和挂售预览共用 `share_daily::record::of`。按订阅上的卖家合并所有 Share，包括已下架的商品、整租和拼团交付后生效的付费订阅。排除试用和自买。除销售天数外，统计今天和往前 89 个 UTC 日。列表一次查全本页卖家，0213 只加查询索引。记录不参与排序、筛选和交易。

- **卖了多久**用今天减去最早有结算的付费日，按服务日算。没有结算或相隔不足 7 天显示「新卖家」。
- **交付**按订阅和结算日去重。同一天有任一批次的服务秒数大于中断秒数就算一天。加量不重复计，整天中断和提前退掉的未来日不计。
- **满期**取生效的基础批次（`base`，`active` 或 `closed`），按该批次 `first_day + days` 到达的 UTC 零点归入窗口。7 天和 30 天可以交替。订阅期次已推进就算续订，直接续和暂停后补续都算。等待续订结果时先不计。最后一期用 `closing` 事件时间判断是否满期，避免把晚到的撤权回执当作满期。提前退出和「换一个」的旧订阅末期不计。
- **续订率**用已续期次除以有机会续的满期期次。买家取消、余额不足宽限期结束都算有机会续。卖家拒续、下架、涨价或服务变化未确认、服务不可用或平台原因结束，单列为「卖家不续」。满期不足 5 次只给次数。只有一位买家满期或只有一位有机会续时隐藏续订数字，同一买家跨 Share、跨期只算一人。
- **申诉**按发起日计总数，含处理中，排除撤回。已处理的按卖家退款、站长判退、超时自动退款、驳回分列。首次回应从申诉发起算到卖家退款或不同意，升级前转交卖家的旧申诉从卖家处理窗口开始算。不同意的时间取同一事务写入的 `share_daily_claim:<id>:declined` 通知创建时间。超时算 72 小时，未回应或缺少时间的记录不参加中位数，偶数样本取中间两项的均值。
- **公开范围**中，卖家记录只展示汇总。只有一位买家申诉时只说明已处理或处理中。选购行的琥珀色退款数只含站长判退和超时自动退。卖家预览和买家所见一致，记录不含账号、邮箱或单笔明细。Share 名称取 `subdomain`，目录遇到含 `@` 的值时改用匿名名称。
- 目录、拼团和挂售预览另带可选的 [供应商公开身份](../market/provider-ranking.md#share-商品中的卖家) `sellerProfile`。只给供应商页当前公开的编号、名称、官方标记，有正式名次时附名次和同代上榜总数。仅一家上榜时卖家记录省略名次，至少两家时显示「供应商第 N 名，共 M 家」，旧接口缺总数时只写名次。身份未公开或读取失败就省略，公开响应不含用户 ID、邮箱或安装编号。
- 我的订阅仅向买家本人在 `seller` 内附上同一身份，与联系方式和 `installationId` 一起在订阅期间、结束后 14 天内或有未解决申诉时可见。「换一个 Share」只在两个公开编号都存在且相同时提示「还是现在这个卖家」，不改变筛选、顺序、默认选择或购买流程。

## 页面

`/share-market/` 按开关显示不同内容：

| 状态 | 看到的页面 |
| --- | --- |
| `salesEnabled` 关闭 | 所有人看到原来的车位市场。管理员多一条提示，可从 `?view=manage` 进入新页面 |
| `salesEnabled` 打开 | 选购、拼团、我的订阅、挂售，管理员另有管理页 |

- 游客也能打开 `?view=selling` 查看[开始挂售](../market/market-guide.md#开始挂售)步骤。新卖家在 Client 里建好 Share 后，挂售页自动读取候选。「旧车位」列出仍在挂售或还有租约的 Share。没有在租、待开通或收回中的车位时，点「下架，改卖每日额度」并确认，挂售页会下架旧车位，在表单里选中这个 Share。
- 已有挂售、还有别的账号闲着时，「挂售另一个 Share」旁边显示「还有 N 个账号每天约闲 $X」，算法见[每天约闲着多少](#每天约闲着多少)。
- 开启后旧车位页隐藏新建、加车位、复制和恢复挂售入口，相应接口返回 `SHARE_SEATS_RETIRED`。仍在挂售的空闲车位还能租，租约按原规则用到结束。
- 指向车位的旧链接（带 `subscriptionId`、`seatId`、`legacy` 等参数）始终打开原来的页面，判断在 `route.ts` 的 `isSeatLink`。
- 选购页先选每日额度，再按 30 天总价排序。支持 7 天的商品另列 7 天总价。近 7 天可用率低于 95% 的商品标「常中断」，排在后面，也不参与「最低价」。同档同价时，有可用率的排在没有数据的前面。报的用量偏高的商品按实际价格排序，见「用量对照」。
- 按可用率排序时，先列观察满 24 小时的，再列不足 24 小时但已有可用率的，最后列没有数据的。各档内先看可用率，再看折扣。观察不足 24 小时时，百分比旁标出已观察的整小时数。详情按实际观察时长估算累计中断。
- 展开挂售后，已售和剩余额度下方会显示没有新买家的天数及原因。中断时隐藏销售建议，显示中断提示和正在等开通的订单汇总。改价、改最低购买或开启试用只预填「修改」弹窗的相应字段，保存后才生效。按额度降价时，价格下方实时预览受影响的续订人数及每 30 天少到手的金额。涨价需买家确认，不预估。已有买家本期不变。
- 没有明显原因时，卡片把「分享」放在提示旁。其他时候在选购的「详情」或挂售的「修改」旁点「分享」。`/share-market/?offer=<id>&dailyUsd=<n>` 按分享的额度打开详情。选 7 天时可带 `days=7`，刷新、登录和充值返回保留所选天数。整租另带 `whole=1`。链接不受记住的供应商和工具筛选影响。额度不合适时定位到「买不了的」，已下架则提示后继续选购。
- 游客可直接看商品和拼团。点购买、整租、试用或参团后，登录成功只恢复一次对应的确认框。打开链接不会付款、冻结余额或开始试用。
- 价格在浏览器里按同样的整数公式预览，下单以 `quotes` 返回的金额为准。
- 挂售时中文填 0.01 到 10 折，英文填官方价的 0.1% 到 100%，步长均为官方价的千分之一。中文填 `0.28`，切到英文会显示 `2.8`，保存的 `rateMilli` 仍为 28。买家看到“0.28 折”或“97.2% off”。
- 通知和邮件按 `payload.role` 打开卖家的挂售页或买家的对应订阅（`?view=mine&daily=<id>`）。未开通按量继续时，买家每日额度到 80%/100% 的通知会额外带 `adjust=1`，只预填调整额度弹窗，不会自动付款；详见 [../market/share-daily-quota-notifications.md](../market/share-daily-quota-notifications.md)。

选购接口的 `soldParts` 只有每份的额度，不含买家身份。

选购和卖家挂售接口的 `watchedMs` 是同一卖家、同一 Share 近 7 天的观察总时长（毫秒）。从上架到下架（含暂停），以及从试用或付费订阅创建到结束，都算观察时间。重叠时段只算一次。下架后仍有人在用的时间算在内，没人用的空档不计。重新上架或分着卖改整租都沿用这份记录，换卖家后重新计算。

`uptimeMilli` 是观察时间内的可用率（千分比），只扣除与观察时段重合的中断，平台停机或重启仍按可用算。`uptimeDays` 按从早到晚的顺序列出最近 7 个连续 24 小时段的可用率，每格只用该时段内的观察时间计算。整周或单格观察不足 1 小时，对应的值为 `null`。

### 选购页完全没有挂售时

目录读取成功且 `items` 为空时，按天和整租都没有挂售。页面收起额度步进器、分类计数、工具筛选和排序，保留「我的提醒」、刷新和挂售入口。加载中、读取失败，或仍有商品但买不了时，沿用原来的选购页。失效的 `?offer=` 链接仍提示已下架。

- 这时才查 `GET /v1/market-guide`。Token 市场开放且有可用模型时，显示模型数和已知的最低价。请求失败就隐藏这条链接。还有拼团在凑人时，可直接切到「拼团」。两者都没有就省略「现在就能用」。
- 「现在就能用」下方从[其他站在售概况](../market/market-guide.md#其他站在售概况)列出最多三个有每日额度的站点。点击整行在新标签页打开该站 Share 市场。
- 提醒和选购共用供应商、每日额度或整租选择。选「全部」不限供应商，整租不带 `dailyUsd`。选每天 $30 时，只有买家能买到正好每天 $30 的额度才符合条件，剩余额度、最低购买量和买家资格都会影响结果。只通知一次，不预留。游客点提醒后先登录。
- 更改选择会更新链接里的 `family`、`dailyUsd` 或 `whole`，刷新或登录后可恢复。目录轮询发现新挂售时自动回到选购列表，沿用刚选的条件。
- 搜索摘要只列公开可租的旧车位。完全没货时提示可设提醒，Token 市场开放时附上按用量付费的链接。

### 我的订阅

只有一份进行中的订阅时，正式卡默认展开。有两份或更多时，正式卡默认收起，拼团订阅也一样。试用计入份数，卡片始终展开，「联系卖家」和「正式购买」放在一起。点「详情」或「收起」只改变这张卡，轮询刷新保留选择，离开页面后不保存。

- 收起时保留连接、调整额度或续订操作和全部提醒。额度条旁显示今天还剩多少、多久后重置。整租显示今天用量和账号上限。
- 下方列出下期日期、天数和金额。待确认时改为提示确认，不续订时写明原因。有余额缺口、本期退款或近 7 天中断时一并列出。未处理完的申诉和额度建议仍可操作。
- 点「详情」查看联网搜索、请求表现、按量设置、本期信息、已处理的申诉、排队统计和每日用量。通知或邮件中的 `?view=mine&daily=<id>` 会展开对应的正式卡，买家仍可收起。
- 只有展开或列表里有 `latestClaim` 时才查询 `GET /v1/share-daily/me/subscriptions/:id`，每 60 秒刷新。即使最新申诉已处理，也要检查更早的申诉是否仍在等待处理。

### 挂售页

有挂售时，「买家反馈」下方显示四个数。筛选和搜索都不改变合计。

| 项目 | 统计范围 |
| --- | --- |
| 每天已卖出 | 把列表里各个 Share 的 `soldDailyUsd` 加起来，重挂只算一次。「还能卖」只加在售、没有中断、买家未满且剩余达到最低购买额度的 `availableDailyUsd`。最低购买额度取挂售和全站要求中较高的一个。整租另列份数，两项额度都不含整租。 |
| 本月净收入 | `monthNetUnits` 按 UTC 服务日算，从本月 1 日到今天，已结算的已进钱包和待进钱包相加。 |
| 待进钱包 | `pendingUnits` 包括争议中的款项。通常结算 7 天后进钱包，申诉期间暂停放款。这里也有「怎么变现」链接。 |
| 买家 | `buyers` 按用户去重，计入尚未结束的付费订阅，不计试用。`refunded30dUnits` 是含今天在内近 30 个 UTC 服务日退给买家的金额，有退款才显示。 |

`me/offers` 每 20 秒刷新。列表最多返回 200 份，`summary` 统计该卖家的全部挂售，包括已下架、已结束订阅的历史日结和列表之外的挂售。金额用整数账本单位，扣掉退款和佣金，加上有效的平台补款。申诉后全退的按当天全额算退款，作废的补款不计。订单没开通时退回的冻结款不属于日结退款。合计算不出来就省略 `summary`，页面隐藏这四个数，挂售照常管理。

每份挂售默认一行，显示账号、状态、子域名、价格、已售额度、买家和待进钱包的金额。整租显示租期或待租状态。只有一份时默认展开。点整行或按回车可展开或收起，多份可以一起看。展开后才能修改、暂停、下架或分享，也能看买家和来源核验。只有展开时才请求 `me/offers/{id}`，之后每 60 秒刷新。展开状态只记在当前页面。带 `focus` 的链接自动展开指定 Share，带 `buyer` 时优先找该订阅原来的挂售。

「挂售中」先列要处理的，暂停的排最后，同级保持原顺序。已下架但还有买家的另列。点「要处理」只看这些挂售，再点恢复。每份只数一次，行内只写最要紧的一件。顺序是中断、订单等开通、近 7 天没开通已退款、内容变化影响买家、需要处理的到期提醒、用量逼近估算上限（`full`）、近 7 天可用率低到商店判为「常中断」。剩余额度不到最低购买额度时，只有在售且展开后有预填按钮的挂售才会因此计入「要处理」，优先级最低。展开可查看新买家买不了的原因，条件允许时可预填更低的最低购买额度或更高的总量，保存前会提示是否仍有零头。中性到期提醒、3 天没新买家和还有余量都在展开后看。满 5 份可搜子域名和标题，不搜买家邮箱。

### 适用工具 / Tools

一份 Share 只回应一种接口，接错的工具得到 403 `share_app_mismatch`。商店按 `appType` 写明每件商品能用在哪些工具里。判断只有一处，在 `daily/tools.ts` 的 `toolsFor`，列表、详情、下单页和拼团都用它。

| `appType` | 协议 | 工具 |
| --- | --- | --- |
| `claude` | Messages | Claude Code、OpenCode、Grok CLI、Pi Agent、FreeHand |
| `codex` | Responses 和 Chat Completions | Codex、WorkBuddy、CodeBuddy Code、OpenCode、Grok CLI、Pi Agent、Antigravity CLI、FreeHand |
| `gemini` | GenerateContent | Gemini CLI、OpenCode、Pi Agent、Antigravity CLI |

- 工具、协议和验证记录来自 `frontend/lib/generated/agent-client-compatibility.json`。接口对得上就算能用。现行记录为 `unsupported` 的协议除外，工具的其他协议没有被否定时仍算能用。
- 详情里只有真实客户端或真实请求验证过的才写「已验证」和日期。仅有本地测试（`fixture_verified`）的只写限制说明，没有记录的什么都不写。
- 「我用的工具」默认是全部。选择记在浏览器里，`?tool=<工具>` 优先于记住的值，不认识的值等于没选。选了以后，件数、最低价、供应商数字和「买不了的」都只算能用的，底部写明另有几件用不了。
- 分享链接指向的商品总会显示，但不计入件数和最低价。
- 选过工具而商品接不上时，购买、整租、试用和参团都要先勾选确认才能继续。没选过工具不拦。扩容、续订和修改已有订阅不提示。
- 拼团时来源还没确定，只按 `appType` 判断，不写验证记录。
- 不认识的 `appType` 不下结论，也不会被筛掉。
- 这些只影响展示，不参与路由、鉴权和下单校验。到货提醒仍按供应商，不分工具。

**Tools.** Each Share answers one API. Pick **My tool** to list only Shares that work in it. The choice stays in your browser, and `?tool=claude-code` in a link takes priority. If a Share doesn't work in the tool you picked, checkout asks you to confirm before you pay. Tools marked **Verified** were checked with the real client or its recorded requests. The others match the API but have no review yet. This affects display only, never routing or access.

### 额度用完或卖家用不了时

生效中的付费按日订阅默认停止。Token 市场开放且买家的付费调用未暂停时，买家可选「按量继续」，首次开通时页面默认勾选「卖家断线时也继续」和「卖家的账号用不了时也继续（限额用完、登录失效）」，可分别取消。买家当日额度用完、卖家断线和卖家账号用不了共用一个每日上限，默认 $5，可选 $5、$10、$20 或自填正整数美元。按 Token 市场当时的价格从余额扣，与包月折扣无关。试用和整租不提供此选项。按量支出不进入续订预测。

换回 Share 后，如果当前账号打不开 Codex 之前的推理记录，新版 Client 会跳过这些记录再试一次，不多扣额度。旧版 Client 会提示新开对话。

- `GET /v1/share-daily/me/subscriptions` 顶层的 `tokenPaused` 与 [Token 余额接口](../market/token-balance-notifications.md#判定口径)的 `paused` 相同。暂停时，没设上限的订阅不显示按量设置。已设上限的保留 `limitUsd`、`spentUnits` 和 `revision`，卡片说明暂停原因，买家仍可选「停止」并保存。买家不改设置，恢复后仍按原授权继续。
- 额度用完或卖家中断时，原本会按量继续的订阅改用红色提示说明暂停原因，不引导充值或前往 Token 市场。暂停期间生成的中断和额度通知不带 `overflowLimitUsd`。
- `PUT /v1/share-daily/me/subscriptions/:id/overflow` 接收 `limitUsd`、`revision`、可选布尔值 `outage`（断线）、`account`（卖家账号用不了）和首次开通的 `acceptPaidThirdParty`。订阅返回 `overflow.outage`、`overflow.account`、`overflow.accountLimited`（官方限额中断）和 `overflow.accountUnavailable`（卖家账号暂时不可用）。原有账号授权涵盖这两种情况，单独授权断线不包含这两种情况。首次开通时省略 `outage` 按 `true`，省略 `account` 按 `false`。修改时省略的项保留原值。传 `limitUsd: null` 撤销 Key 并清除两项授权。
- 沿用创建 Token Key 的登录、来源和第三方处理授权检查，在同一事务内创建不限模型和货源的专用日限额 Key。原地址和原密钥不变。改上限更新原 Key。专用 Key 不可查看原文、换新或单独使用。在 Token「API Key」页撤销也会关闭，订阅结束自动撤销。
- 按量日限额被在途单占用时，Router 合计这份订阅新旧 Key 的预留，在买家队列最多等 20 秒。释放后重新准入。仍被占用时 Token 市场返回 429 `token_market_key_busy`，Share 保留原拒绝格式。实付已使剩余额度不足时直接拒绝。
- Router 鉴权后按 UTC 日比较 `share_daily_usage.used_picos` 和当前额度。已用完就跳过该 Share。若 Client 先返回明确的 403 `value_quota_exhausted`，也可在输出前接续。扩容后有余量或 UTC 0 点重置即恢复使用 Share。
- Router 启动后 90 秒内，停机前在线的 Share 最多等 15 秒。超时后，符合授权的请求照常按量继续，其他请求返回重连提示。平时卖家断线，直连重连等待最多 3 秒。没有注册路由，或中断已经成立且仍无可用路由时，无需等待。隧道在响应头前断开也可接续。路由恢复且仍有额度时，优先使用 Share。收到响应头后断流不接续。
- 卖家账号的官方限额用完时，仍先请求 Share。只有在输出前收到 402 或 429、Client 报告账号限额用完、重置时间未知或未到，且中断已经成立时，才按买家的单独授权接续。中断可以从断线开始。检查周期约 20 秒，中断成立前仍可能收到 429。其他限流、模型限制、并发已满和 Share 总额度用完不触发这项接续。
- 买家通过鉴权后，Share 返回 401，或返回 403 且 Client 当前报告绑定账号认证失败，仍须中断成立且买家已同意账号接续才能购买。身份要求、滥用拦截、入口签名错误、模型限制、内容审核、工具权限和买家额度不触发账号接续。下单时复核账号授权、专用 Key 和每日上限。此后卖家恢复不取消这一次，下一次请求先用 Share。5xx、超时、模型不可用或仅有连续失败记录不接续。
- 有效订阅买家遇到卖家账号暂时不可用且未接上时，按协议返回 503 `share_account_unavailable`，中断成立前带 `Retry-After: 5`，成立后带 `x-should-retry: false`。仅付费按日订阅提示停用期间按时长退款。车主和被授权人保留原响应。网关冷却期间没有请求 Share，也就没有原响应，此时他们收到网关的 503，限额用完时写明预计恢复时间。
- 网关冷却中有路由的 Share 在其他 Share 都不可用后，官方限额仍须有明确且未到的重置时间才可接续。因 `unauthorized` 冷却时，须已有中断且最近一次失败是 401，无需重置时间。该标记只在内存中，重启后不能仅凭中断记录购买。冷却结束仍先探测 Share，恢复且买家有剩余额度时自动用回包月。等待按量继续的请求不触发熔断。
- 账号限额用完且未接上时，有效订阅的请求返回 429 `share_account_limited`。有预计恢复时间就显示，超过 60 秒时返回 `x-should-retry: false`，Responses 用 `error.resets_at` 表示恢复时间，其他协议返回剩余秒数。付费按日订阅显示退款说明及 `?view=mine&daily=<id>&adjust=overflow` 设置链接。网关冷却中的 Share 有明确且未到的重置时间时也返回这一提示，包括整租和中断成立前。设了上限的 Key 和不支持接续的接口不提示打开按量继续。试用和整租不接续，整租的账号限额用完不计为中断。
- 统一网关先试其余可用 Share。每个请求使用 Router 固定的幂等键，最多进入一次 Token 购买流程。按原模型和协议选购，沿用市场的会话隔离、换源和结算。成功响应带 `x-tokenswitch-billing: token-market`。图片、WebSocket 和 `count_tokens` 不接续。
- 设了上限的 Key 只用订阅额度，不会按量继续。即使这把 Key 还没到上限，订阅额度耗尽、卖家离线或隧道在响应头前断开时也不能从钱包扣款，直连返回 403。卖家账号限额用完时仍返回 429。网关仍可尝试范围内的其他 Share。
- 未设上限的 Key 在没有授权、模型未售、余额或限额不足时，额度用完仍返回 403 `value_quota_exhausted`，断线推理请求按协议返回 503 `share_offline` 和 `Retry-After: 5`。仅有效订阅者看到按分钟退款说明。单份订阅的断线或卖家账号用不了的通知可通过 `?view=mine&daily=<id>&adjust=overflow` 打开设置。
- 上限按 UTC 结算日累计，准入计入在途预留，结算也限制实扣。当日撤销后重新开通，已花金额和在途订单仍计入。「花在哪了」按日单列钱包实扣，链接到 Token「我的用量」。除上述重启重连外，Share 断线、账号限额拒绝和卖家账号的原始 401 或 403 仍计为失败。Token 订单不增加 Share 用量，也不作为 Share 健康、中断或退款证据。

### 每日用量

在「我的订阅」展开卡片，选有用量的一天，点「花在哪了」查看各模型用量和最近、最贵的各 20 条请求。单次用量达到当天的 25% 时会单独标出。今天额度用到 80% 或用完时，展开的卡片默认显示今天的用量明细。点提醒里的「看花在哪了」或打开带 `adjust=usage` 的链接，会展开卡片并滚到今天的用量。收起卡片会清除选中的日期，再次展开不会自动滚动。

`GET /v1/share-daily/me/subscriptions/:id/usage?day=<UTC 日序号>` 只返回买家本人在该订阅生效期间的请求，整租也只展示租客本人。以 Client 计量为准，未定价的模型不占额度。超过一美分的未匹配用量会单列，日志过期后只保留总量。

「花在哪了」每行同时显示卖家上报和 Router 估算。输入含缓存读写。Router 在转发中只数文字、可见思考摘要和工具参数，按请求 ID、设备、Share 和买家匹配 Client 日志。两边到达顺序不限。没有独立计数的旧请求会写明无法对照。差额可能来自思考或估算误差。**估算不用于计费或扣减额度**，仍按签名用量结算。

近七天按卖家、Share 和实际模型分别应用[用量对照规则](../architecture/token-market.md#用量对照)。站长、卖家及正在订阅的买家各收到一次提醒。买家从通知进入对应订阅当天的「花在哪了」。Share 用子域名标识。提醒不改变可租状态、路由、扣额度和退款。

偏高期间，商店按[实际价格](../architecture/token-market.md#实际价格)比较，即标价乘多扣倍数 `burnMilli`。标价和收费不变，倍数是保守估计，Router 的计数只用来比较。

- 商店和供应商页按实际价格排序。常中断的仍排在稳定的后面。折扣写成「标价 0.22 折 · 实际约 0.53 折」，实际达到或超过官方价时写「实际不比官方价便宜」。
- 商品行和付款前写明所选额度大约够用多少，例如「$30 额度大约只够 $12.40 的用量」。整租写用量大约按几倍扣。Router 与卖家的计数对照留在详情。
- 「最低价」标签、页头最低价、首页、对比卡片、补货提醒、套餐建议、换 Share 和卖家的同类比较都跳过偏高的商品。全部偏高时才回到全部比较。规则只有一份，在 `views::comparable`，前端 `daily/model.ts` 的 `comparable` 与它一致。套餐建议不会推荐偏高的商品。
- 没有偏高的商品不受任何影响。偏高解除后立即恢复。

**Daily usage.** Each row pairs the seller's report with Router estimates by request ID. Older requests can lack a comparison. Estimates never debit quota. While a seller's reports run high, the shop compares by list price times a conservative factor. Prices and charges stay the same. A seven-day notice opens today's request breakdown.

「按 Key」列出这份订阅当天每把 Key 的官方价用量和请求数。Router 受理时按请求编号记录归属。重复上报只计一次，修正只计差额。「没有记录 Key 的请求」包括没有归属的历史日志、使用登录身份的仪表盘测试和未使用 Key 的探测。

**By key** shows usage at official prices and the request count for each key on the selected UTC day. **Requests with no recorded key** includes older logs without a key, dashboard tests and probes that use no key. Corrected reports replace the previous amounts.

未结算日的中断时间从当天零点和当日最早生效批次的生效时间中较晚的时刻算起，扩容不重复计时。

### 接入与首次请求

按日购买、整租和试用生效后，点「接入工具」（Connect a tool）即可复制配置。也可以从「我的订阅」的「连接」（Connect）进入。模型和密钥的填写规则见[账户市场接入步骤](../market/account-market-ux.md#接入工具)。

电脑上也可以在取得 Key 后直接导入 CC&nbsp;Switch，或在「其他工具」中导入 Cherry Studio。确认前核对接入地址，直连显示 Share 名或子域名，统一地址显示「TokenSwitch 网关」。这两种接入都不附带 Token 市场的余额查询。

1. 选好工具，点一次「生成 Key 并复制」即可。直连只允许这份 Share，统一地址默认允许全部 Share，包括以后购买的。新 Key 以工具命名，完整内容只显示这一次。也可点「用已有的 Key」粘贴一把可用的 Key，再复制完整配置。「测试连接」用当前登录身份，无需管理 Key。
2. 给同事使用时，先展开订阅卡片，再点「给同事一把 Key」。页面已选好这份 Share，填名字和每天上限，再确认创建。可在「账户 → 安全」修改、设到期时间或单独停用。
3. 每把 Key 的每天上限按官方价美元累计，UTC 00:00 重置。请求结束后才计入，用量可能略超上限。各 Key 共用账号的 Share 额度，没有单独预留。设了上限的 Key 只用订阅额度，不会按量继续。达到上限返回 429 和重置时间，工具应停止自动重试。其他 Key 可照常使用。
4. 超出可用范围时，直连返回 403，统一地址跳过该 Share，整条队列都被排除时也返回 403。模型目录只显示可用模型。停用或到期后，下一次请求返回 401，已连接的 WebSocket 每轮都检查。

**Connect a tool** · Click **Generate and copy key** once. A direct key works for this Share. A gateway key covers all current and future Shares by default. Save the key now or paste one under **Use an existing key**. Copy the complete configuration. Connection tests use your login.

**Give a colleague a key** · If the subscription card is collapsed, select **Details** first. Enter a name and daily limit for the selected Share. Manage or disable the key under **Account → Security**. All keys share your quota. Usage at official USD prices posts after requests finish, so the daily limit can be slightly exceeded. Keys with daily limits never switch to pay-as-you-go. If the subscription quota runs out or the seller goes offline, direct calls return 403. A 429 includes the reset time at 00:00 UTC. Stop automatic retries. Other keys keep working. Direct access outside the selected Shares returns 403. The gateway skips those Shares and returns 403 if none remain. Disabled or expired keys return 401 on the next request, including the next WebSocket turn.

**统一地址和直连**

- 「只用这份 Share」保留原来的直连地址。买家已有任一默认层规则，或有至少两份同协议、同类账号的可选 Share（不算公开免费的）时，默认显示「统一地址」。试用始终默认直连，也可以主动加入统一网关。
- 购买、打开弹窗和切换选项都不会写规则。点「加到统一网关」才把这份 Share 追加到对应协议默认层的 `*` 队尾。没有该规则就新建，已在队列中则直接显示位置、队列状态和接入选项。工具改用统一地址后，增减 Share 只需改网关规则。点「调整顺序」进入网关页。`*` 队列不看模型名，所以队列里已是别家账号时（例如 ChatGPT 队列遇到 Grok）不提供加入按钮，只提示去网关页按模型名加规则。指定模型的规则和拥有独立规则的 Agent 层仍优先。
- 同协议、同类账号有至少两份生效订阅且还没全部接上，队列里也没有别家账号时，「我的订阅」在断线、额度用完和涨价待确认的提示之后显示「合用一个地址」。确认前可查看顺序，已接上的保留原位，其余按本期剩余天数从少到多、今日剩余额度从多到少追加。点「不用」只在当前浏览器按账号、协议和账号类别记住这些订阅，买到同类的新订阅后重新提示。
- 批量确认只保存一次，队列最多 6 份，放不下时不保存部分结果。规则达到上限时可前往网关页调整。版本冲突时重新读取，在最新队尾重试一次，只追加本次新选且仍缺少的 Share。
- 当日额度用完或卖家断线时，若还有可用订阅未接上，点「改用」可打开同一个确认弹窗。只有已保存的默认队列及在线、冷却、停服、额度状态能确定替代目标时，才提示统一地址已改用哪份 Share。直连仍按本份订阅的额度和按量继续设置处理。

**直连检查**

- 买家的订阅列表和详情返回 `everUsed`。付费订阅只要有一天 `used_picos > 0` 或 `unpriced_requests > 0` 就算用过，跨日不会重新提示。试用按最新额度投影的 `used_picos > 0` 判断。卖家视图不返回该字段。
- 买家的 `sampleModel` 取当前绑定应用运行时探针的 `wireModel`。固定模型必须匹配，透传模型必须通过请求过滤器。缺少探针、绑定或许可时返回 `null`。只有在 `models` 为空时，curl 才用这个示例值。
- 「测试连接」（Test connection）调用 `POST /v1/shares/:id/test-connection`，只传 `app`，会消耗少量额度。测试结果和工具请求分开显示。测试也可能使 `everUsed` 变为真。
- 「只用这份 Share」打开且页面可见时，每 4 秒查询 `GET /v1/share-daily/me/subscriptions/:id/calls?sinceMs=<打开时间毫秒>`。只查询本人在该 Share 上的文本请求，排除健康检查。第一次不带 `sinceMs`，只取响应里的 `nowMs` 校正浏览器时间。起点取打开时间、订阅创建时间、一小时前的最晚值，含起点。其他用户访问返回 404，响应带 `Cache-Control: private, no-store`。
- 没有请求时返回 `{"call":null}`。有请求时只返回最新一条的 `atMs`、`ok`、`status`、`tool`、`model`。HTTP 2xx 算成功。工具可为 `claude`、`codex`、`gemini` 或 `null`，模型取请求中的 ID。弹窗忽略测试时间内未识别工具的请求，同时发出的 curl 也可能被忽略。可等测试结束后再发一次。
- 首次成功后停止查询并刷新订阅。失败时给出 HTTP 状态和下一步，继续等重试。90 秒仍未收到请求时提示检查终端、配置和登录账号。关闭弹窗即停止查询。

## Client 协作

Router 在心跳中声明 `dailyQuotaV1`。Client 声明支持后才能挂售：

- 授权沿用 `managedGrant`，`policy.dailyQuota=true` 时并发上限为 10，其他市场授权仍为 4。
- 站长给供应商设置的价格属于平台价。Router 将价差写入[原有额度快照](../architecture/protocol.md#131-不可变执行价目由模型价格自动派生)，旧 Client 沿用模型名查价。同一安装上同名模型有多种费率时，额度按较高的标准输出价计算。
- 价目应答增加 `ownerPricedModels`。按日额度按平台价出售，只有卖家自定价的模型会被拒绝，错误码 `price_unavailable`，原因 `owner_priced`。没有任何价格的模型同样拒绝。
- 每个结束的 UTC 日，Client 以 `share_daily_statements` 签名上报用量到 `POST /v1/shares/daily-statements`，每次最多 64 条，直到 Router 收下。结算最多等 72 小时，之后使用最后一次用量快照。首份报表为准，不同的重复报表会告警。

用量由 Client 计量并签名。买家申诉时，Router 按订阅实际服务时段和买家账号汇总当天请求数、失败数、前三种错误码及次数、首字时间中位数和实际模型，并附中断时长和已自动退款金额。快照不保存请求内容。

卖家在「挂售」查看反馈，可退还该日实付扣除已退后的余额，也可写理由转站长。提交时和剩24小时时各通知一次。卖家72小时未回应，系统按现有退款流程退款。回应前买家可撤回，恢复原放款安排，同一天不能再提。双方通过 `POST /v1/share-daily/me/claims/:id` 提交操作。买家文字会给卖家看，卖家理由会给买家看。

站长可提前查看和判决。停用或注销的卖家直接转站长。买家在两个市场合计30天内被站长驳回3次后，接下来30天的新申诉由站长处理，不自动退款。旧申诉从迁移0211起重新计时72小时。

### 卖家在 Client 里看到在售状态

`GET /v1/installations/market-sales`，安装签名动作 `get_installation_market_sales`，只返回这台 Client 自己、归已验证所有者的 Share。`items` 以 Share ID 为键：

- `daily`：`status`（`unlisted`、`active`、`paused`），在挂时还有总额度、已卖额度、最低额度、起价和是否整租。
- `token`：`status` 多一个 `unavailable`，表示已挂售但此刻没接单（离线、额度用完、不在可用时段），不是卖家暂停。`coefficientPpm` 取正在卖的模型里最低的实付比例。
- 两边的 `canList` 和 `blockedReason` 表示现在能不能新挂。
- `affectedBuyers`：仍在生效的付费订阅数，下架后也计入。不返回买家身份。

Client 每 5 分钟读一次，只存在内存里；有 `unavailable` 时每分钟读一次。旧 Router 返回 404 时 Client 保持原样，因此先升级 Router。卡片链接：按天 `/share-market/?view=selling&focus=<Share ID>`，按量 `/token-market/?view=selling&share=<Share ID>`。

## 容量参考

卖家在挂售和修改时能看到这个账号每天大约能供多少、用掉多少、还闲着多少。它只供参考，不限制挂售，也不影响退款。卖家看到自己账号的数，整租买家能在详情里看到，公开页面只按档位显示最高值。

- Client 每小时取账号最近一次额度查询中的整账号窗口（`seven_day` 或 `30_day`），把同一窗口内经过本机、绑定该账号的请求按平台价计价，签名提交到 `POST /v1/shares/daily-capacity`。
- 每日额度 = 计价金额 ÷ 已用百分比 ÷ 窗口天数。已用不足 5%、没有百分比或没有价目时不提交；Router 只显示 3 天内的数据（`share_daily_capacity`）。
- 同一个供应商配置挂在几个应用下，请求只算一次。Router 声明 `accountMeterV2`，只收带 `meter: 2` 的数；没有标记的照常应答但不保存，所以旧 Client 升级前没有参考值，按官方百分比查私用也暂停。
- 账号在别处也被使用、或模型没有平台价时，结果会偏低，不会偏高。

### 每天约闲着多少

代码在 `share_daily/spare.rs`，按上游账号计算：`capacity_pool_id` 相同的 Share 算一个账号，为空时一个 Share 算一个。金额都是按官方价的美元。

| 字段 | 含义 |
| --- | --- |
| `capacityDailyUsd` | 上面的每日额度。几个 Share 都有读数时取最低的，不相加 |
| `usedDailyUsd` | 账号上所有 Share 近 7 个完整 UTC 日的日均用量，扣掉买家用的部分。逐日数字来自[订阅用量](../share/subscription-usage.md)的内存结果，不在请求时汇总日志 |
| `committedDailyUsd` | 每个 Share 取已挂和已卖的较大值，再相加 |
| `spareDailyUsd` | 每日额度减去上面两项，最低为 0。整租在挂或在租时为 0 |
| `suggestDailyUsd` | 闲置的 80%，向下取到 $15 的倍数。不到站点最低购买额度时为 0 |
| `days`、`partial` | 实际参与平均的天数；有用量没有价格时 `partial` 为 `true`，实际闲置可能更少 |

- 买家的用量已含在卖出的额度里，所以按天从总用量中扣除。某天缺少用量报表时分不清两者，按“总用量和卖出额度取较大的”计算。
- 没有 3 天内的额度读数、完整日不足 3 天、或 Router 启动后还没统计完一轮时，`spare` 为 `null`。
- `GET /v1/share-daily/me/candidates` 的每一项带 `spare`。`GET /v1/share-daily/me/spare` 返回 `{accounts, dailyUsd, shareId}`：可以卖、没有在挂且 `suggestDailyUsd > 0` 的账号数、闲置合计和最闲的 Share。销售关闭时返回 0 个。未登录返回 401。
- 这些数字只给账号所有者，不进公开目录、买家接口和发给 Client 的在售状态。
- 挂售表单先选最闲的 Share，每日总额填 `suggestDailyUsd`（没有结论时填 $30 或站点最低，取较大的），折扣填同类稳定挂售的中位数（没有同类时为 5 折）。卖家改过的数字不再自动变化，没改过的随所选 Share 更新。总额超过闲置时提醒，不阻止上架。

## 拼团

卖家还没有账号时，可以先发起拼团：买家预订额度，凑够后卖家再去买账号。代码在 `pools.rs` 和 `schema/0195_share_daily_pools.sql`，页面是 `?view=pools`。

发起或参团后还没凑够时，卡片会提示差额。点「邀请」把价格、差额和截止时间发给朋友。已成团还有余量时仍可分享。`/share-market/?view=pools&pool=<id>` 把该团单独放在最上方，已结束则提示并提供选购入口。链接预览只取游客可见的商品或拼团信息。

| 阶段 | 规则 |
| --- | --- |
| 发起 | 选订阅档位，填每日总额、最低购买、折扣、成团额度和截止时间（1–7 天）。条件之后不能改。每个卖家最多同时 3 个 |
| 参团 | 冻结 30 天全款，不扣款。成团前可随时退出，全额解冻 |
| 成团 | 预订额度达到成团额度即成团，卖家有 24 小时上线。期间买家不能退出，剩余额度可以继续预订 |
| 上线 | 卖家绑定自己的 Share。系统核对供应商和档位，不一致不能上线；Share 当时必须能正常使用 |
| 起算 | 从下一个 UTC 0 点开始 30 天，到时才向 Client 开通并扣款 |
| 失败 | 到期没成团、卖家取消或 24 小时没上线，全部解冻，不收手续费 |
| 约束 | 成团后放弃或没上线，公开累计次数，并且 7 天内不能再发起。不收押金 |

- 可以选的订阅写在 `PLANS`，只包括 Client 会上报档位的 ChatGPT、Claude 和 SuperGrok。增加一项前，先确认 Client 上报的 `familyId` 和 `subscriptionLevel`。
- 最低购买 × 最多买家数必须不小于成团额度，否则人满了也可能不成团。
- 参团记录的 ID 就是之后订阅批次的 ID，冻结款原样变成订阅的冻结款，中间不解冻。`share_daily_mismatches` 同时核对两者。
- 上线后建立普通商品和普通订阅，此后的续订、扩容、中断退款和换车都按上面的规则。
- 关闭 `salesEnabled` 后不能发起或参团，已经成团的仍可上线。

## 整租

卖家也可以把一个 Share 整个租给一个人。代码在 `whole.rs` 和 `schema/0196_share_daily_whole.sql`，页面是选购页额度选择里的“整租”。

| 项目 | 规则 |
| --- | --- |
| 价格 | 卖家填 30 天总价，按天取整到美分，因此每 0.3 美元一档，最高 300 美元。预付 30 天，续订、涨价确认、取消与按额度购买相同 |
| 用量 | 没有每日额度，只受官方限额约束。并发是 Share 自身的上限 |
| 独占 | 按账号（`capacity_pool_id`）判断，不按 Share。租期内同账号的其他 Share、Token 市场和免费访问返回 `share_rented_whole`；账号还有别的买家或在售商品时不能上架整租，原因 `account_in_use` |
| 退款 | 当日价格 × 中断时长 ÷ 服务时长。官方限额用完不算中断 |
| 退出 | 适用 48 小时中断及服务变化规则。已确认卖家私用或已知账号降档可立即退出 |
| 展示 | 买家看到估算的每日容量、用满时约合官方价几折，以及卖家近 90 天的私用次数 |

不支持试用、扩容、拼团，也不能和按额度挂售互相修改（`DAILY_MODE_FIXED`），要先下架再重新上架。

整租在数据库里存成一份名义上每天 10 美元的额度，倍率是每天的美分数，这样账本、托管、续订和对账不用另写一套。这个 10 美元不能出现在页面上。

### 卖家自查和私用

卖家在 Client 上的使用不会被拦，否则出了问题没法排查。规则是计量并公开：

- 连接测试、模型测试、健康检查、查额度和重新登录不计。
- 真实请求每个 UTC 日 5 美元以内算自查，买卖双方看到同一个数字。两次上报之间（约 5 分钟）至少一半时间被判定为中断时，这段请求不计；租约开始前的中断和短暂掉线不影响。
- 用到 4 美元通知卖家。超过 5 美元不拦，那天记一次私用，租客可以退掉剩余天数，次数公开。
- 在官方应用里使用，Client 看不到。Router 比较官方百分比和计量值，差距超过周额度的 5% 时记为待确认，管理员在“管理”页确认后才算私用（`POST /v1/admin/share-daily/private-use/:id/decide`）。百分比只是估算，不能自动处罚。

Client 每 5 分钟以 `share_self_use` 签名上报到 `POST /v1/shares/self-use`：卖家用量、租客用量和官方限额窗口。Client 需要声明 `wholeShareV1`，旧版本不能上架整租。

用量来自卖家的 Client，Router 无法独立复核。修改过的 Client 可以少报，只能靠官方百分比发现。

## 上线与回退

1. 先升级 Router，再升级 Client。旧 Client 的 Share 不会出现在可挂售列表。
2. Client 能力声明在下一次价目同步后生效，通常一分钟内。
3. 需要停止时关闭 `salesEnabled`。不要删除迁移或直接改表，结算记录由触发器保护。
4. Client 有未结束的订阅时，不能通过 Router 卸载或被接管。

## 给按量买家的包月建议

Token 买家用得多时，包月往往更便宜。`GET /v1/token-market/me/plan-advice` 用买家自己的订单算出最省的一份，返回 `{"advice": null | {...}}`，只给买家本人。实现在 `src/share_daily/plan_advice.rs`。

| 规则 | 口径 |
| --- | --- |
| 用量 | 最近 14 个已结束的 UTC 日，按请求开始时间归日；历史不足 14 天时从首单那天算起，至少 7 天。只算成功且未退款的订单。订阅超额后按量付费的订单不算 |
| 官方价用量 | 实付金额除以订单冻结的折扣，与每日额度的计量口径一致 |
| 产品 | 按 ChatGPT、Claude、Gemini、Grok 分开算，每个产品至少 5 天有用量。只返回省得最多的一个 |
| 候选 | 买家此刻能买到的份额：排除整租、自己的 Share、已订阅的 Share 和近期不稳定的 Share |
| 重放 | 逐日计算每个可买额度。当天超出的部分、Share 不支持的模型，都按原来的实付价继续计费 |
| 门槛 | 30 天至少省 $5，并且至少省 20% |

金额字段是钱包单位字符串：`tokenUnits` 是这些天的实付，`monthlyTokenUnits`、`monthlyPlanUnits`、`monthlyExtraUnits`、`savingUnits` 都折算成 30 天。`overDays` 是会超出额度的天数，`uncoveredModels` 是包月里没有的模型。

- 「用量与账单」在统计上方显示一条建议，按钮打开 `/share-market/?offer=<offerId>&dailyUsd=<dailyUsd>`。「不用」按产品隐藏 30 天，只存在浏览器里。
- `token_balance_low`、`token_balance_out` 通知带上同一份建议 `planAdvice`，多一句话和一个链接，主按钮仍是充值。每次投递和打开铃铛时重新核对，新租用暂停、额度不可买、买家已订阅或无法核实时省略包月建议，余额通知照常处理。

## 测试

Client 仓库的 `scripts/smoke/daily_quota_scenario.py` 启动真实的 Router、Client 和 SSH 隧道，用 libfaketime 跨过午夜，验证购买、并发、扩容、用尽、结算、故障退款、退出和放款。只能在验收机运行。页面计算和链接判断用 `npm run test:share-daily`。

期长和续订的用例见 `src/share_daily/tests/periods.rs`，覆盖 7 天买入和续订、改期、卖家关闭 7 天、资金预测、冻结重试、退款申诉和换购。

服务变化的判断和交易用例见 `src/share_daily/content.rs` 与 `src/share_daily/tests/content_changes.rs`，包括旧订阅、离线、重复切换、退款、换订和续订确认。

挂售诊断的 Rust 用例在 `src/share_daily/tests/listings.rs`，覆盖计时、实际可买性、稳定性、家族和整租档位、最低购买与试用、扣佣后盈亏、合并去重和投递前失效。邮件和 Telegram 内容及链接见 `src/market_notifications/delivery_tests.rs`。前端的 `messages.test.ts`、`model.test.ts` 和 `user-notifications.test.ts` 覆盖中英文、单字段预填、续订差额和通知定位。页面验收在 390 和 1360 像素宽度分别检查换行、弹窗预填、保存后提示消失和当前账期不变。
