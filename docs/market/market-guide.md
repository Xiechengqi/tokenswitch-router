# 首页市场导购（Market guide）

首页用「你要怎么用？」帮助买家和卖家选择市场。游客和登录用户都能看到。收起状态只保存在当前浏览器的 `localStorage`（`tokenswitch.market-guide.collapsed`）。收起状态在浏览器绘制前读取，避免先展开再收起。

## 页面行为

- 三张卡按用法命名，整张卡链接到对应市场：
  - 「偶尔用，或给程序调用」→ `/token-market/?use=calls`，打开就是[程序调用的估价](../architecture/token-market.md#买家与接口)。有卖家提供[新买家免费试用](../architecture/token-market.md#新买家免费试用)时，符合条件的买家可先接入工具，免费试 $0.10。首次使用起 7 天有效，网页体验和所有 Key 共用
  - 「每天都用 AI 写代码」→ `/share-market/`
  - 「已有订阅，想要一台固定的机器」→ `/client-market/`
- 三张卡下方的「有闲置账号或机器？挂出来卖」随指引收起。按量卖 Token、按天卖额度、出租 Client 分别进入 `/token-market/?view=selling`、`/share-market/?view=selling`、`/client-market/?view=selling`。
- 访客和没有 Client 的登录用户看到本站 `plans` 排第一的实测档位，例如「有闲置账号或机器？比如 Claude Max 5x，每天约能供 $430 额度」/ “Have a spare account or machine? Claude Max 5x, for example, can supply about $430 of quota a day.” 没有实测或请求失败时保留原句，链接不变。
- 登录用户有闲着的账号时，仍优先写「你有 2 个账号每天约闲着 $520 额度，没用完就作废。」，「按天卖额度」链接到最闲的 Share（`/share-market/?view=selling&focus=<Share ID>`）。数字来自 `GET /v1/share-daily/me/spare`，算法见[每天约闲着多少](../share-market/daily-quota.md#每天约闲着多少)。
- 卡片实时数字来自 `GET /v1/market-guide`。市场关闭、接口部分失败时没有数字和报错；市场开着但没有可买库存时写「暂时没货，可设提醒」。三张卡不是 `aria-live` 区域，避免 30 秒刷新反复播报。
- Token 与 Share 都开放、并且至少一个产品在任一额度有 Share 价格时，对比区出现。首次请求未返回前显示同区域骨架；请求失败或返回后没有可比产品时骨架收起。
- 产品顺序固定为 ChatGPT、Claude、Gemini、Grok。产品按钮列出所有任一额度可比较的产品；只有一个产品时按钮隐藏，标题写成「ChatGPT：哪个更划算」/「ChatGPT: which is cheaper」。多个产品时标题仍是「哪个更划算」。
- 每日用量可选 `$15/$30/$60/$120`，按钮只写金额。每月可选 1–30 天，默认 22 天。当前产品没有对应额度时，按钮仍显示但禁用，并用 `title` 和无障碍名称说明「这个额度暂时没有」。切换产品后，原额度不可用时改选最接近的可用额度。比较价格和进入 Share 商店都沿用这个数。到商店后可以参考[每天选多少额度](../share-market/daily-quota.md#每天选多少额度)。
- Share 的自定义来源（卖家自己填的接口地址）计入「每天都用 AI 写代码」卡片的最低价，不计入 ChatGPT、Claude 等任何产品的最低价和对比。
- Token 与 Share 价格分别是链接；Share 链接携带 `view=shop&dailyUsd=<额度>&family=<产品>`。便宜的一边用 `font-semibold text-slate-900`，另一边用 `font-normal text-slate-600`；同价时两边样式相同。Share 价格若来自不稳定库存，价格后显示与商店相同的「常中断」/「Often down」警告标签。
- 首页的价格和对比不分工具。买家进商店后用「我用的工具」筛选，见[适用工具](../share-market/daily-quota.md#适用工具--tools)。想直接带上工具，链接可加 `tool=<工具>`，例如 `/share-market/?tool=claude-code`。
- 对比结果保留 `aria-live`，底部说明固定为「用量按官方 API 价格折算；Token 按实际用量计费，这里是估算。」

## 在模型广场找免费试用

模型只要有一家供应商的任一接口可试用，访客和仍有试用资格的买家就能在卡片上看到「可试用 / Free trial」。它和「可联网搜索」并列，窄屏可换行。已经付过费、余额足够调用或试用已结束的买家看不到这个标签。

有试用时，首次调用引导提示买家点开标有「可试用」的模型。访客先登录，已登录的买家点「获取 API Key」。首次打开模型时，默认供应商若不提供试用，抽屉优先选能试用的供应商。手动选择的供应商和链接中明确指定的供应商保持不变。由此创建的 Key 默认只允许所选供应商的这个模型。

每个账号最多同时执行 2 个试用请求。回答结束就让出执行名额，等回执的订单仍计入 6 个未结算名额。名额占满或试用卖家暂时忙时会先排队。只有模型确实没有可提供试用的挂售时，才会提示换一个标有「可试用」的模型。详见[试用额度与排队](token-balance-notifications.md#免费试用额度与排队)。

## 开始挂售

三个市场都显示「挂售」页签。游客可以看步骤，点「登录后开始」登录。Client 市场的「管理」仍需审计权限。

| 当前状态 | 挂售页的下一步 |
| --- | --- |
| 还没有 Client | 在 Linux 主机上用 root 执行安装命令。命令只在登录后显示，使用当前账号的邮箱 |
| 没有在线的自有 Client，且有待首次登录的安装 | `pendingClients` 最多列出 3 台最近 7 天用当前邮箱安装、在线且待确认的 Client，最新的在前。点「打开 Client」在新标签页登录确认，确认后自动进入下一步。不是你装的就不要登录 |
| Client 全部离线 | 启动 Client 或检查网络，无需重新安装 |
| Client 在线，还没有 Share | Token 和 Share 卖家可以打开自有 Client，登录账号并建 Share。最多列出三台，更多机器点「查看全部」 |
| 已有 Share | 回到市场查看挂售条件、不可售原因或定价表单 |
| 出租 Client | 安装上线后直接选择 Client 定价，无需建 Share。免费挂售默认开启[闲置收回](../client-market/client-market-online-client-leasing-plan.md#免费-client-闲置收回)，提前 24 小时通知租客。租客可在「我租的 Client」点「继续保留」 |

引导只展开当前步骤，有人等待时在下方显示「买家在等」。服务费取自当前市场报价或 `GET /v1/market-wallet/commission-policy`。已有挂售或收益记录的卖家继续使用原工作区。Token 新卖家看不到空收益卡，仍可展开「额度与收益怎么算」。

最后一步说明收入进入平台余额后可以消费，也可以在卡密市场卖出。有收入的卖家可以点「怎么变现」打开[平台余额](../wallet/market-platform-wallet.md)的「卖出」标签（`/account/wallet/?task=sell`）。每页只显示一次，Token 放在「待到账」下，Share 放在首个有收入的挂售项的「待进钱包」旁，Client 放在「已得收入」旁或有收入的租约历史中。买家直接向卖家付款，平台不提供提现。

登录后的挂售页通过 `GET /v1/client-market/online/seller-summary` 读取自己的进度。引导未完成且页面可见时每 10 秒更新，切回页面立即更新。检测到新 Share 后重新读取市场库存。

- `ownedClients` 只统计名下仍有效的安装，排除已回收或卸载的机器。`onlineClients` 按当前在线连接和已启用的隧道计数。`clients` 只列出本人可打开的控制台，包含安装 ID、名称和地址，不含密钥或租客信息。
- `shareCount` 按 Share 所有者统计。`hasTokenListings` 包括已生效后下架的 Token 挂售。Client 的 `listed`、`rented`、`history` 和 `canSell` 继续保留。这个私有接口不影响首页公开统计。

## 卖出通知与每周收入汇总

在通知设置的「通知类型」中可分别关闭以下两项。开启时，卖家可在铃铛的「钱包与交易」中查看，也可通过邮件和已绑定的 Telegram 接收。

- **卖出通知**（`market_sold`）。Client 租约首次生效时通知卖家，标明付费、试用或免费，点开可在「挂售」定位该 Client。通知不含租客身份，续租和重启不重复发送。付费收入按服务分段计算，每段在扣款和履约两者中较晚的一刻起算 7 天后自动进入平台余额。Token 市场每个 Share 仅在首笔实付订单结算时通知，显示扣费后所得并链接到该 Share，收入从结算时起算 7 天。卖家自愿承担的试用没有收入，不算首笔成交。Share 每日额度仍按原规则通知。
- **每周收入汇总**（`seller_income_week`）。从每周一 06:00 UTC 起发送，周四 00:00 UTC 前可补发。按「收入」页汇总上一个完整 UTC 周（周一至周日）的净收入、市场分项、与前一周的差额、收入最高的来源、已到账和待到账金额及最早到账日。每位卖家每周最多一条，净收入低于 $0.01 时不发送。点开可到「收入」页核对明细。

## 公开接口

`GET /v1/market-guide` 不需要登录，游客视角。进程内缓存 30 秒；缓存锁在重算期间保持持有，所以同一时刻最多一次重算。Share 四档目录逐档分别持有数据库连接锁，避免一次长时间占锁。

返回：

```json
{
  "token": {"open": true, "models": 2, "lowestPpm": 100000},
  "share": {"open": true, "offers": 5, "from30": 2520, "steady30": true},
  "client": {"available": 1, "fromCents": 900, "approval": false},
  "plans": [
    {"provider": "claude_oauth", "plan": "max_5x", "label": "Claude Max 5x",
     "dailyUsd": 430, "shareRateMilli": null, "tokenRatePpm": 100000}
  ],
  "families": [
    {
      "key": "openai",
      "tokenPpm": 100000,
      "share": {"15": 1260, "30": 2520, "60": 5040, "120": 10080},
      "steady": {"15": true, "30": true, "60": false, "120": false}
    }
  ]
}
```

任一市场目录读取失败时，对应顶层 `token`、`share` 或 `client` 为 `null` 并记录一条 warn，其他部分照常返回；接口本身不因局部目录失败变成 500。`families` 只列 Token 与 Share 至少各有一个可买价格的产品；任一市场关闭时 `families` 为空。

`GET /v1/market-guide` 允许跨域读取，官网等页面可以直接显示各站库存。

### 你的账号能卖多少 / How much could your account sell?

Share 和 Token 市场的「挂售」页在安装 Client、创建 Share 两步上方列出实测档位。先列四种，点「全部 N 种」/ “All N plans” 展开。已有 Share、进入定价或浏览 Client 市场时不显示。没有可用实测就不留空位。

- `plans` 和指南一起缓存 30 秒。关联 `share_daily_capacity` 与 `shares`，只读近 14 天每份 Share 当前保留的读数，并且只用每个请求只算一次的新算法读数（`meter: 2`）。按主 App 的绑定找账号，沿用 `subscription_usage::accounts` 的订阅判断和 `plans::of_account` 的档位识别。只发布能归为标准名称的 Claude、ChatGPT、Grok 订阅。跳过绑定不一致、自定义来源、未知档位和自由填写的文字。
- 每天约能供的官方价美元 = 窗口内 Client 计价的美元 ÷ 已用比例 ÷ 窗口天数。与卖家容量共用公式，卖家自己的读数仍看 3 天。已用不足 5%（`used_milli < 50`）或每天不足 $15 的样本不参与。Client 外的使用会增加已用比例，却没有对应的计价金额，会把估算拉低。因此同一 `provider` 和 `plan` 取最高值，向下取整到 $10，按 `dailyUsd` 降序最多八种。例如 $1,932.93 ÷ 63% ÷ 7 天，显示每天 $430。
- 复用指南现有目录。同家族可买、没有用量虚高结论的每日额度挂售各计一次，排除整租，能买其他额度的也计入。`shareRateMilli` 是折扣中位数，按挂售表单取整到千分之一。`tokenRatePpm` 是同家族可比 Token 最低价，单位是官方价的百万分之一。两边独立取价，缺价为 `null`。读取实测失败只记录警告并返回 `plans: []`。
- 档位只公开示例中的六个字段。没有 Share、账号、主人、原始读数、观测时间和账号数量。没有单个账号的闲置量或使用明细。

每月最多到手约为 `dailyUsd × 折扣比例 × 30 × (1 − 服务费率)`，最后向下取整到 $10。Share 缺价时按新挂售默认的 0.5 折计算。Token 缺价或服务费未知时只显示每日供给。折扣不同就逐行写明。例如服务费 8% 时，示例档位按默认价显示「每天约能供 $430（官方价） · 每月最多到手约 $590」/ “~$430/day at list price · Up to ~$590/month net”。

> 按本站账号实测，按新挂售默认的 0.5 折全部卖完计算。自己要用的先扣掉，卖多少取决于买家。
>
> Measured on this site. Monthly figures assume all quota sells at the new listing default of 5% of list. Set aside what you need first. Actual sales depend on buyers.

The guide takes the highest qualifying daily capacity per recognized subscription tier in the last 14 days. Usage outside the Client can lower the estimate. Readings below 5% usage or $15 per day are excluded. Public rows contain only the provider, tier, standard label, daily estimate and two market rates. They omit Share and account details, owners, timestamps and sample counts.

### 其他站在售概况

公开的 `GET /v1/market-network` 返回最近一轮完成时间 `checkedAt`（Unix 秒，首次完成前为 `null`）和 `sites`。例如：

```json
{
  "checkedAt": 1800000000,
  "sites": [{
    "name": "singapore",
    "origin": "https://sgptokenswitch.cc",
    "token": {"models": 2, "lowestPpm": 100000},
    "share": null,
    "client": {"available": 5, "fromCents": 0},
    "plans": []
  }]
}
```

每个市场只保留数量和起价，沿用本站向导的单位。每日额度使用 `offers` 和 `from30`。有货但对方没给起价时，起价为 `null`，页面只写数量。未开放、无货或数值无效时该项为 `null`，既无库存又无有效档位的站点省略。名称和地址均来自本站[节点目录](../architecture/protocol.md#14-router-节点发现)，每次返回都校验站点仍在目录中、未过期且身份一致。

只有 `official_name(origin)` 能识别的官方站可提供 `plans`。逐项检查三个字符串非空、各不超过 48 字节且无控制字符或邮箱标记。每日供给为 1 至 5000 的整数，非空报价必须为市场范围内的正整数。每站最多保留八个合格项，坏项不影响其他条目和库存。挂售页只在本站不足三种时请求补充，优先保留本站同档数据，其余同档取最高值，注明「ustokenswitch.cc 实测」/ “Measured at ustokenswitch.cc”。对端不可用时只展示本站数据。

只有访问此接口才会触发刷新，五分钟内合并为一轮。最多取 16 站，官方站优先，其余按网址排序，并发上限 8。通过发现客户端读取对端的 `/v1/market-guide`，单站最多 128 KiB。首次最多等四秒并返回已有结果，后续刷新期间先返回旧值。读取失败时沿用该站上次成功数据至多十五分钟，退出目录立即隐藏。

每日额度、Token 和 Client 的完整目录为空时，只列对应市场。Token 未启用或暂停时也显示。首页向导在三个市场都确认无货时，每站只显示数量最多的一项。按数量降序取前三站，链接在新标签页直接打开对应市场。各站账号、余额和密钥独立。

## 口径

- Token：复用 `token_market::control::cached_catalog`。`open = enabled && open`；可用行是 `available > 0`。市场关闭时 `models = 0`、`lowestPpm = null`，并且内部产品最低价也不保留。开放时 `models` 按完整模型名去重，`lowestPpm` 是可用行最低 `coefficientPpm`。带 `burnMilli`（报的用量偏高）的行不参与，全部偏高时才按[实际价格](../architecture/token-market.md#实际价格)取最低的一行。全站和每个产品分别判断，返回的都是标价。一次性试用不改变目录标价或月花费估算。
- Token 产品归类只看最后一个 `/` 后的模型名：`claude-` → `anthropic`，`gpt-`、`codex-`、`o`+数字 → `openai`，`gemini-` → `google`，`grok-` → `xai`。其他模型不参与对比。
- Share：复用 `share_daily::views::catalog(c, None, daily, None, now)`，`daily` 为 15/30/60/120。排除整租；可买是 `blockedReason` 为 `null`。`offers` 是每天 30 美元档全部可买数。价格沿用商店的 `views::comparable()`：先去掉报的用量偏高的项，再只看 `steady` 项；某一步去掉后一个不剩时跳过这一步。返回标价。`monthlyUnits` 用共享函数换算为整数分。
- Share 的 `steady30` 表示 `from30` 是否来自稳定库存；`families[].steady` 对每一档表示该档价格是否来自稳定库存。没有价格的档为 `null`。卡片目前不显示 `steady30`；对比区只在价格为 `false` 时显示「常中断」标签。
- Client：复用 `online_client_market::public_listings_value`。游客投影里的 `buyerAction: "login"` 也算可租；`accessPolicy: "approval"` 表示需卖家先批准。有可直接租的机器时，最低价只看直接可租；没有时才看需批准机器并返回 `approval: true`。
- 比较金额全部用整数分。Token 估算月花费为 `每日用量 × 使用天数 × coefficientPpm ÷ 1_000_000`，最后只四舍五入一次到分。盈亏平衡天数是第一个 Token 严格更贵的天数，即 `floor(Share 30 天价 ÷ 每天 Token 花费) + 1`；超过 30 天时返回 `null`，界面写「这个用量下，用满 30 天 Token 也不比 Share 贵。」

前端纯计算在 `frontend/components/market/guide/compare.ts`，对应单元测试在 `compare.test.ts`。
