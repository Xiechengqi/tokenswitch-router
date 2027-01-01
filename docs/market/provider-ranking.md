# 供应商排名 v5

Router 每 15 分钟发布一次 `provider-rank-v5`。同一个卖家在 Share、Token 和 Client 市场共用一个公开身份。供应商页、供应商中心的“我的排名”和 Client 详情都读取同一代排名。排名不改变市场准入、定价、授权或结算。

## 身份与上榜条件

`market_provider_profiles` 保存稳定的随机公开 ID（`mp_*`）。旧车位和主机通过已有身份绑定归属。每日额度挂售用 `provider_user_id`，Token 挂售用 `seller`，分别关联档案的 `user_id`。卖家可以经验证认领同邮箱档案，公开 ID 保持不变。模型品牌仅用于展示图标。

身份别名、邮箱、用户 ID、资金和合同关系仅供内部使用。身份冲突会触发隔离和审计，不能按显示名猜测归属。身份归并发生在写入或后台同步时。公开读取不会修复绑定。

只有状态为 `active` 或 `paused` 的档案可以上榜。以下任一项成立即可，卖完但仍在售的挂售也保留。

- 旧车位挂售有效，Share 活跃、归属一致，至少有一个未退役的可见车位。
- 每日额度开启销售，卖家有 `active` 挂售，包括整租及拼团绑定后的挂售。
- Token 市场已开启，至少一个 Share 的挂售已生效、未退役且未到期。
- 卖家有已挂牌的 Client。

只有资金或历史合同的档案不会上榜。暂停接单的供应商保留名次，在列表末尾展示，不占探索位。官方标记不加分。探索位帮助新卖家获得买家，不改变正式名次。

## 评分与门槛

分数按 0–10000 个基点保存，页面显示 0–100 分。至少有 **3 个独立买家**和 **7 个观测日**才有正式名次（`ranked`）。其余在售卖家显示进度（`collecting`）。[排名实现](../../src/market_provider_rank.rs)中的常量同时用于计算和公开说明。

| 项目 | 权重 | 统计范围 |
|---|---:|---|
| 服务质量 | 45% | Share 近 90 天，Client 近 30 天 |
| 有效选择 | 30% | 近 90 天独立买家 |
| 开通 | 15% | 近 90 天有明确结果的开通 |
| 供给广度 | 10% | 刷新时的在售服务和可用数量 |

### Share 归属、质量与速度

Share 检测、观测日和速度共用同一组半开区间，含开始秒，不含结束秒。安装 ID 必须一致。暂停销售期间仍可能服务老买家，销售开关也不会抹去历史记录。

| 来源 | 开始 | 结束 |
|---|---|---|
| 旧车位 | `market_provider_share_windows.starts_at` | `ends_at`，关停、重开或换主时切换归属 |
| 每日额度 | `share_daily_offers.created_ms` | 只在 `closed` 时取 `updated_ms`，关闭后不能修改 |
| Token | `token_market_listings.applied_ms`，未生效的行不计 | `retired_ms`、`expires_ms` 中较早的非空时间 |

- Share 检测须由 `share_model_health_slots` 关联同一时段的 `share_model_probe_observations`。每位卖家每个观测编号只算一次，即使多个挂售、市场或 Share 命中。
- 卖家可用率取[按天结算](../../src/share_daily/settle.rs)写入的 `share_daily_settlements`，和买家退款共用一份记录。按订阅的卖家汇总含今天在内的近 90 个 UTC 日，只计 `kind='paid'`、买家与卖家不同、`service_seconds > 0` 的行。全程中断也算。几个买家同时受影响时分别累计。排名和“我的排名”只累计卖家断线秒数。
- 只有 `down_seconds > 0` 才按 `(share_id, started_ms)` 查平台断线。服务从 UTC 当天零点和批次生效时间 `applied_ms` 中较晚的时刻开始，持续 `service_seconds` 秒。把平台断线与该区间重叠的毫秒数相加，取整秒，从该行 `down_seconds` 中扣除，最低为 0。服务秒数不变。
- [平台断线](../share-market/daily-quota.md#平台停机和重启)包括 Router 停机（`router_gap`）、确认由重启造成的离线（`router_restart`）和网站入口故障（`router_entry`）。公网检测未转交给 Client、同一隧道直连正常且没有卖家故障时，入口中断不扣卖家可用率。责任切换时只扣卖家那一段。
- 历史 `router_gap` 直接排除。没有启动记录的历史离线不补判。入口故障规则上线前的中断记录和已结算的日期不改。买家按全部中断时间照常退款，佣金和提前退出计时不变。
- 服务秒数合计满 24 小时，才计算可用率 `1 − SUM(卖家断线秒数) / SUM(service_seconds)`。Share 得分为检测成功率的 95% Wilson 置信下界乘以可用率。卖家断线时即使没有检测结果，也会扣分。只有结算时直接用可用率。没有足够结算时只用检测下界。仅在 Token 市场挂售的 Share 没有按天中断记录，仍只提供检测样本。
- Client 使用 `online_client_probes` 在线率的 95% Wilson 置信下界。两类得分都有时 Share 占 70%，Client 占 30%。只有一类时用该类。观测日仍取 Share 检测和 Client 探测所在 UTC 日期的并集，结算不增加观测日。
- TTFT 和 TPS 使用近 30 天成功、完整结束的流式请求，排除健康检查，按请求编号去重。TPS 是单个请求的输出 Token 除以总耗时，还要求实际用量。`sampleCount` 是 TTFT 样本数。两项仅供参考，不影响排名。

### 买家

同一买家跨市场只算一次，取最高权重。自己买自己不算。按 Router 账户去重，不能证明每个账户属于不同自然人。

- 每日额度只计付费订阅。含今天的最近 90 个 UTC 日中，至少有一个结算日满足 `service_seconds > down_seconds`。这里的 `down_seconds` 仍含平台断线。试用和全程中断不算。
- Token 按 `started_ms` 计算。成功且 `paid_units > 0` 的订单须覆盖至少两个不同的 UTC 日。
- 旧车位和 Client 沿用激活规则。未激活或一天内释放的不计。旧车位按激活时的归属区间，Client 按成交时的卖家排除自租，兼查账户和邮箱。
- 每日额度、Token 和其他付费选择的权重为 1000，旧车位和 Client 的免费选择为 250。`source_mask` 受 1–3 的约束，三类 Share 共用位 1，Client 用位 2。

### 开通

- 每日额度按付费订阅的 `base` 期次创建时间统计。`active` 和 `closed` 算成功。只有卖家设备拒绝（`client_refused`）或超时（`client_silent`）的 `failed` 期次算失败。改计划、过期、退出等其他原因不进分母。试用、加购和 Token 订单不计。
- 旧车位按激活时间计成功，`grant_failed` 按创建时间计失败。Client 按租约创建时间统计，已激活算成功，释放时仍未激活算失败。
- 自租和结果未定的请求不进入分母。开通分使用 95% Wilson 置信下界。开通后的申诉或退款不改变开通结果。接口沿用 `fulfillment*` 字段。

### 供给广度

三类 Share 合并统计已启用且绑定的 App 类型。另计 Client 所在国家和可用件数。件数为可买的每日挂售、旧空闲车位、空闲 Client 和仅在 Token 市场挂售的 Share 之和。同一 Share 正按每日额度出售时，Token 挂售不额外增加件数。Token 仍按挂售数计分，能接单的数量不影响分数和名次。

[每日供给](../../src/share_daily/supply.rs)与商店共用可售检查。设备与 Share 必须可接单，买家数未满，剩余额度达到最低购买量。整租只可整份购买。具体账户的购买资格仍由商店检查。Client 可用数沿用[市场供给视图](../../schema/0131_client_market_seller_controls.sql)。

如果 Client 没有报告额度耗尽，Router 会按应用[核对额度包和最近一次请求](../../src/account_credits.rs)。两项记录都要在最近两小时内。额度查询须成功，所有包都要有用量和正数上限，且都是已用完的账号级 credits 包。最近一次请求还须失败并返回 402 或 429。总用量显示 100% 时，其他包可能仍有余额，所以不能只看百分比。预计恢复时间只取最早的未来重置时间，忽略到期时间和估计值。直连、网关请求和每半小时的健康检查照常进行。下一份快照显示请求成功或有余额时，自动清除这项判断。

## 卖家记录

供应商页和 Share 商店共用[卖家记录](../../src/share_daily/record.rs)。按卖家合并所有 Share 的每日额度付费订阅，排除试用和自买。交付、续订和申诉统计含今天的近 90 个 UTC 日。销售天数从首次结算算起，不足 7 天显示“新卖家”。记录只供参考，不影响评分、入榜或名次。Share 的申诉统计不含 Token 和 Client 申诉。

- 列表发布时用 `record::of` 一次查完所有卖家，将站长判退和超时退款的次数之和写入本代 `metrics_json`，通过 `quality.forcedRefunds` 返回。卖家主动退款不计。正式排名和收集中的卖家都只在次数大于 0 时显示。“我的排名”使用同一快照，并链接到 Share 市场挂售页。
- 详情现查 `sellerRecord`，与商店同一时刻的记录一致，可能比排名快照新。没有在售的每日挂售，且窗口内没有交付和申诉时省略整个字段。
- 撤回的申诉不计。只有一位买家申诉时，详情仅返回 `claims.pending` 表示正在处理或已处理，快照不写退款次数。旧代次缺少次数时也不显示。只有一位买家满期或只有一位有机会续订时隐藏续订数字。可续满期不足 5 次不显示续订率。记录不含买家身份、申诉原因、金额或单笔日期。

有 Client 在挂时，供应商详情也显示 Client 市场的[卖家出租记录](../client-market/client-market-online-client-leasing-plan.md#卖家出租记录)，不影响评分或名次。近 90 天中途收回至少 2 次且占已结束租约的三分之一或以上时，列表和“我的排名”显示收回次数和出租总次数，后者包含仍在出租的租约。

## 发布与查询

Router 启动后给 Client 留出 3 分钟重连。后台只查看最近一代已发布的排名，按以下时间发布，之后每 15 分钟一次。

- 算法版本相同时，等到上次发布满 15 分钟且本次启动满 3 分钟后再发布。等待期间继续显示上一代。
- 没有已发布代次或算法版本变更时，立即发布一次，启动满 3 分钟后补发一次。
- 同版本的上次发布时间在未来，或读取上一代失败时，启动满 3 分钟后发布。读取失败会记录警告。

一个 `IMMEDIATE` 事务校验旧车位时间窗和生命周期、刷新买家、写入所有条目，最后原子发布。失败时保留上次完整结果，只写脱敏诊断。没有已发布代次时返回 503（`provider_rank_not_ready`）。超过 30 分钟标记 `stale`。成功发布后清理 30 天前的旧代次。`rankChange` 只和同一算法版本约 24 小时前的正式名次比较，缺少可比数据时省略。

刷新占用共享连接。按挂售的 Share 和时间范围查找检测与请求，再按卖家汇总。订单和结算批量汇总，详情只读取目标卖家的实时供给和记录。性能单测在测试库写入 200 个卖家、10 万条检测、每个卖家 90 天的结算和共 600 条申诉，通过 `EXPLAIN QUERY PLAN` 检查订阅、申诉等查询使用索引，检查单次刷新不超过 2 秒。造数不计时。

旧车位的推荐顺序由 `TOKENSWITCH_ROUTER_MARKET_PROVIDER_RECOMMENDATION_MODE` 控制。`off` 保留原顺序，默认的 `shadow` 只记录变化，`on` 使用正式名次。显式排序不变。

## 接口与缓存

| 接口 | 内容 |
|---|---|
| `GET /v1/market-providers` | 最新已发布代次、供应商排名、各项分数和库存快照 |
| `GET /v1/market-providers/offers` | 最新已发布榜单中公开供应商的每日挂售与 Client 报价，按供应商公开编号分组 |
| `GET /v1/market-providers/:id` | 单个供应商详情、实时库存与报价、Share 卖家记录和 Client 出租记录 |
| `GET /v1/account/market-provider` | 登录账户的供应商资料、最新名次、门槛和中断明细 |
| `PUT /v1/account/market-provider/display-name` | 修改公开名称，留空恢复默认名 |

- 列表和个人接口的 `generation.rankedCount` 是该代 `market_provider_rank_entries` 中 `rank_state='ranked'` 的行数，档案后来退役也计入。
- `quality.paidBuyerCount` 是 `independentBuyerCount` 中跨市场去重后最高权重为 1000 的买家数，发布时写入 `metrics_json`，旧代次没有此项时省略。
- `inventory.dailyShareCount` 是每日挂售数，`dailyAvailableCount` 是其中可买数。`activeShareCount`、`availableShareSeats` 保留旧车位口径。`hasShareMarket` 表示每日额度或旧车位任一在售。`tokenShareCount` 按 Share 去重，非零时 `hasTokenMarket` 为真。旧代次缺少的这些计数按 0 读取。
- `inventory.seatsRetired` 跟随每日额度销售开关，开启时返回 `true`，关闭时省略。开启后 Share 可买数只计每日挂售，空闲旧车位单列。只剩旧车位时隐藏「探索推荐」，排名和顺序不变。
- `inventory.tokenReadyCount` 是在售 Token Share 中能接单的个数。Router 每分钟采样，同一 Share 只要有一个报价为 `ready` 或 `busy` 就计一次。其他状态和未采到的挂售都不计。市场未开放或暂停接新单时，采样结果为空，能接单数为 0。只公开数量，不公开 Share 标识或停单原因。
- 采样结果只保存在内存中，采样失败保留上一次结果。发布时将数量写入 `metrics_json` 供列表使用，详情按请求时的在售挂售和最近采样统计。读取采样时还没有结果或结果已超过 5 分钟，就省略该字段。旧代次也省略。字段缺省时页面沿用挂售数，已知为 0 时列表显示灰点。Token 筛选始终按是否有挂售判断。
- 列表和详情的 `quality.shareServiceSeconds`、`quality.shareDownSeconds` 是该代次的付费服务和卖家断线秒数。累计不足 24 小时或旧代次缺少字段时两者都为 0。此时不显示可用率，正式排名行仍显示服务质量。v5 只和 v5 比较名次升降。
- 发布排名时一次读取所有在挂 Client 卖家的出租记录，仅在 `frequentReclaims` 为真时把 `clientReclaims` 写入 `metrics_json`，列表和“我的排名”共用快照中的 `quality.clientReclaims`（`reclaimed`、`rentals`）。详情按实时挂售现查 `clientRecord`，与 Client 市场的 `rentalRecord` 相同，没挂售或读取失败时省略。
- `/offers` 只查该代次中状态为 `active` 或 `paused` 的供应商。`offers` 对象的键为公开编号，值与该供应商详情的 `dailySupply` 相同。没有每日挂售的供应商可省略，关闭每日销售时返回空分组。尚未发布排名时，两个接口均返回 `provider_rank_not_ready`。`modelFamilies` 按公开模型编号返回市场指南能识别的系列，供别名搜索使用。
- `/offers` 的 `clients` 以供应商公开编号为键，值与详情的 `clientOffers` 相同。只统计在挂的 Client，按国家 `countryCode`、月价 `cyclePriceMinor`（美元分）、免费天数 `freeDays`、试用小时 `trialHours` 和新租客是否需批准 `needsApproval` 分组。免费和收费分别沿用 Client 市场的批准策略。每组返回可用台数 `idleHosts` 和总台数 `totalHosts`，占用中的机器只计入总数。
- Client 价格和批准方式按请求现查，刷新排名时不读取，也不写入 `metrics_json`，不影响评分或名次。没有在挂 Client 的供应商不列入 `clients`，详情省略 `clientOffers`。读取失败时省略相应字段，列表沿用库存快照，详情沿用 `clientSupply`，Share 报价照常返回。
- `dailySupply` 每行提供挂售 `id`、`shareName`、`providerIdentity`、`availableDailyUsd`、`totalDailyUsd`、`minDailyUsd`、`rateMilli`、`burnMilli`、`whole` 和 `available`，按实际价格排序。自定义来源另带 [`source`](../share-market/daily-quota.md#自定义来源--custom-sources)，保留公开核验信息。
- `models`、`fixedModel` 和 `subscriptionLevel` 取自商店同一份模型清单、固定模型和套餐信息。`monthlyUnits` 是商店首次打开时的 30 天总价，以账本单位的十进制字符串表示。按天额度默认取最低额度，若买完会留下不足下一份最低额度的零头，就取全部剩余。整租按整份计算。
- `uptimeMilli` 是商店[近 7 天可用率](../../src/share_daily/outage.rs)的千分值，平台断线视为可用，观测不足一小时为 `null`。`steady` 沿用商店的 `STEADY`，无数据时为真，为假时显示“常中断”。排名生成只用库存，不计算挂售的周可用率、模型清单和 30 天价格。旧车位和 Client 仍分别使用 `shareSupply`、`clientSupply`。Token 只给数量。
- 个人接口的 `downtime` 仅含登录卖家近 90 天扣除平台断线后仍有断线的 Share，按卖家断线秒数降序取前 3 个。每行只含 `shareName`、`downSeconds` 和 `serviceSeconds`。排名无中断数据时返回空数组。“我的排名”在卖家可用率低于 99.5% 时显示总时长和明细，并链接到 Share 市场的挂售页。
- 公开 Share 名取不含邮箱的子域名，缺失或含 `@` 时由挂售编号派生匿名标签。公开响应不含邮箱、用户 ID、买家明细、中断原因、余额、合同金额或收入。
- 公开接口使用强 ETag。挂售和详情接口使用 `public, max-age=5`。挂售接口在同一个只读快照里批量读取，并发请求共用 5 秒内的成功结果。列表沿用 `public, max-age=60, stale-while-revalidate=300`。列表缓存按代次、官方配置、每日额度销售开关、档案数量和更新时间失效。个人接口使用 `private, no-store`。
- 公开名仍为 2–32 个字符，折叠空白，忽略大小写判重。不能包含邮箱、链接、控制字符或冒用官方及系统名称。改名写入身份事件。

## Share 商品中的卖家

商品详情、购买、试用、拼团、换购和卖家预览在「卖家记录」下显示卖家名称，点名称在新标签页打开对应的供应商详情。有正式名次且至少两家上榜时加「供应商第 N 名，共 M 家」，仅一家时省略名次，旧接口缺总数时沿用「供应商第 N 名」。我的订阅在联系按钮旁显示名称。选购列表行和卡片头保持原样。

以下位置可有 `sellerProfile`，仅含公开编号 `id`、名称 `displayName`、官方标记 `official` 和可选的 `rankPosition`、`rankedCount`。仅 `rank_state='ranked'` 且有名次时一并返回名次和同代上榜总数。官方名称沿用供应商页的翻译。

| GET 接口 | 字段位置 |
|---|---|
| `/v1/share-daily/catalog`、`/v1/share-daily/pools` | `items[].sellerProfile`，含可见的历史拼团 |
| `/v1/share-daily/me/subscriptions`、该订阅详情 | 买家本人的 `seller.sellerProfile`，沿用卖家联系方式的可见时间窗 |
| `/v1/share-daily/me/offers` | 与 `sellerRecord` 并列 |

每页单独批量读取一次，只取最新已发布代次中档案仍为 `active` 或 `paused` 的卖家。即使命中匿名目录缓存，也按当前档案显示改名结果。未公开或读取失败时省略整个字段。读取失败只记一条脱敏警告，商品和拼团照常返回。报价、换购报价和下单不读取或返回此字段。

## 前端导航

仅一家上榜时，列表、详情和「我的排名」显示「暂不排名」，隐藏名次和升降，评分和排序不变。至少两家时，详情和「我的排名」在名次旁显示总数，缺总数时沿用原展示。正式上榜的列表行和各家详情显示买家数及其中的付费情况，缺付费数时只显示买家数，收集中的列表行仍显示进度。

`/providers/?market=share|token|client` 记录市场筛选，`provider=<公开编号>` 打开详情。选全部或 Share 时，`sort=price` 和 Share 摘要都用商店的 `cheapest` 从匹配且可买的挂售中选最低实际折扣，优先无用量偏差、稳定的挂售，整租也用折扣。`sort=uptime` 按其中最高的近 7 天可用率排序。没有可比数据的排最后，同分保留榜单顺序。排序和筛选不会改变名次或上榜总数。默认或无效的排序按排名显示。搜索词只在页面内使用，搜索框的 × 只清空搜索词，空状态的「清除筛选」同时重置市场和排序。

选全部或 Client 时，列表显示实时可用台数和最低可租月价。最低价各组都需批准时才标注“新租客需批准”。只看 Client 时，排序下拉沿用「排名」和「价格低」两项。选「价格低」（`sort=price`）时按最低可租月价升序排列，免费在前，暂无可租的排最后，同价保留排名顺序。`sort=uptime` 在此视图按排名显示，切回 Share 后恢复。

列表和挂售分开读取。重新加载会刷新两者，回到页面和页面可见期间每分钟刷新挂售。刷新失败时沿用上次成功读取的挂售并提示时间。超过 10 分钟未更新或从未读到挂售时，列表按排名显示，仍可搜供应商名。

选全部或 Share 时，每家摘要最多展示 4 组可买挂售。同名的按天折扣与整租 30 天总价分开，稳定且无用量偏差的组优先，再按实际折扣升序。选「可用率高」时展示各组最高的近 7 天可用率并降序排列。没有固定模型时显示首个模型名和模型总数，只有一个时省略数量。自定义来源也没有模型清单时显示「自定义来源」，排在最后。

搜索忽略大小写，多个词须在同一家供应商的名称和同一份挂售内全部命中。可搜 Share 名、模型编号和显示名、套餐及类型别名。自定义来源按模型匹配，也可精确搜索 Share 全名或去掉 `--客户端名` 的名字，类型别名只能匹配模型。官方来源清单为空时按类型匹配，并提示买后可查。只匹配供应商名时不展开。选 Token 或 Client 时只按名称搜索。搜不到时可从空状态跳到 Token 市场。

搜索匹配的挂售先展示 3 份，其余可打开详情查看。两处共用挂售行，能买的在前，其中稳定的优先，再按实际价格升序。选「可用率高」时，展开行中能买的按可用率降序排列。每行通过 [offerParams](../../frontend/components/market/daily/route.ts) 定位挂售，打开的额度与 30 天价格对应。整租使用 `whole=1`。暂不可买的行置灰且没有链接。

仅旧车位保留 `/share-market/?provider=…`。可租的 Client 分组链接到 `/client-market/?provider=…&country=…`，国家未知时省略 `country`。Token 入口打开市场，由系统分配卖家。
