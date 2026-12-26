# 首页市场导购（Market guide）

首页用「你要怎么用？」回答买家该进 Token、Share 还是 Client 市场。游客和登录买家都能看到；买家可以收起，收起状态只保存在当前浏览器的 `localStorage`（`tokenswitch.market-guide.collapsed`）。收起状态在浏览器绘制前读取，避免先展开再收起。

## 页面行为

- 三张卡按用法命名，整张卡链接到对应市场：
  - 「偶尔用，或给程序调用」→ `/token-market/`
  - 「每天都用 AI 写代码」→ `/share-market/`
  - 「已有订阅，想要一台固定的机器」→ `/client-market/`
- 卡片实时数字来自 `GET /v1/market-guide`。市场关闭、接口部分失败时没有数字和报错；市场开着但没有可买库存时写「暂时没货，可设提醒」。三张卡不是 `aria-live` 区域，避免 30 秒刷新反复播报。
- Token 与 Share 都开放、并且至少一个产品在任一额度有 Share 价格时，对比区出现。首次请求未返回前显示同区域骨架；请求失败或返回后没有可比产品时骨架收起。
- 产品顺序固定为 ChatGPT、Claude、Gemini、Grok。产品按钮列出所有任一额度可比较的产品；只有一个产品时按钮隐藏，标题写成「ChatGPT：哪个更划算」/「ChatGPT: which is cheaper」。多个产品时标题仍是「哪个更划算」。
- 对比输入：每日用量 `$15/$30/$60/$120`（沿用轻度、日常、重度、团队说法），每月使用 1–30 天，默认 22 天。当前产品在某个额度没有 Share 时，该额度按钮仍显示但禁用，并用 `title`/无障碍名称说明「这个额度暂时没有」。切到当前额度不可用的产品时，界面自动落到数值最近的可用额度；计算和 Share 深链都使用落档后的额度。
- Token 与 Share 价格分别是链接；Share 链接携带 `view=shop&dailyUsd=<额度>&family=<产品>`。便宜的一边用 `font-semibold text-slate-900`，另一边用 `font-normal text-slate-600`；同价时两边样式相同。Share 价格若来自不稳定库存，价格后显示与商店相同的「常中断」/「Often down」警告标签。
- 对比结果保留 `aria-live`，底部说明固定为「用量按官方 API 价格折算；Token 按实际用量计费，这里是估算。」

## 公开接口

`GET /v1/market-guide` 不需要登录，游客视角。进程内缓存 30 秒；缓存锁在重算期间保持持有，所以同一时刻最多一次重算。Share 四档目录逐档分别持有数据库连接锁，避免一次长时间占锁。

返回：

```json
{
  "token": {"open": true, "models": 2, "lowestPpm": 100000},
  "share": {"open": true, "offers": 5, "from30": 2520, "steady30": true},
  "client": {"available": 1, "fromCents": 900, "approval": false},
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

## 口径

- Token：复用 `token_market::control::cached_catalog`。`open = enabled && open`；可用行是 `available > 0`。市场关闭时 `models = 0`、`lowestPpm = null`，并且内部产品最低价也不保留。开放时 `models` 按完整模型名去重，`lowestPpm` 是可用行最低 `coefficientPpm`。
- Token 产品归类只看最后一个 `/` 后的模型名：`claude-` → `anthropic`，`gpt-`、`codex-`、`o`+数字 → `openai`，`gemini-` → `google`，`grok-` → `xai`。其他模型不参与对比。
- Share：复用 `share_daily::views::catalog(c, None, daily, None, now)`，`daily` 为 15/30/60/120。排除整租；可买是 `blockedReason` 为 `null`。`offers` 是每天 30 美元档全部可买数。价格沿用商店 `lowest()`：先只看 `steady` 可买项；一个稳定项都没有时才看全部可买项。`monthlyUnits` 用共享函数换算为整数分。
- Share 的 `steady30` 表示 `from30` 是否来自稳定库存；`families[].steady` 对每一档表示该档价格是否来自稳定库存。没有价格的档为 `null`。卡片目前不显示 `steady30`；对比区只在价格为 `false` 时显示「常中断」标签。
- Client：复用 `online_client_market::public_listings_value`。游客投影里的 `buyerAction: "login"` 也算可租；`accessPolicy: "approval"` 表示需卖家先批准。有可直接租的机器时，最低价只看直接可租；没有时才看需批准机器并返回 `approval: true`。
- 比较金额全部用整数分。Token 估算月花费为 `每日用量 × 使用天数 × coefficientPpm ÷ 1_000_000`，最后只四舍五入一次到分。盈亏平衡天数是第一个 Token 严格更贵的天数，即 `floor(Share 30 天价 ÷ 每天 Token 花费) + 1`；超过 30 天时返回 `null`，界面写「这个用量下，用满 30 天 Token 也不比 Share 贵。」

前端纯计算在 `frontend/components/market/guide/compare.ts`，对应单元测试在 `compare.test.ts`。
