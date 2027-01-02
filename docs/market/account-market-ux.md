# 账户市场与快捷余额交互契约

本次改造基于历史会话 `2026-10-29-041450-local-command-caveatthe-command-below-was-run-d.txt` 中批准的账户交互方案。保留现有 Client Market 的五条一页租用审计、页码跳转与导航修复；不改变资金账本、试用规则、退租补偿或服务收费。

## 页面分工

| 入口 | 负责内容 |
| --- | --- |
| 账户 → 资金与交易 → 平台余额 | 充值、兑卡、转账三个标签及账单。卡密发行和买卖在顶部导航「卡密市场」`/vouchers/`；C2C 已由迁移 0142 退役 |
| 账户 → 资金与交易 → 我的租用 | 我租用的 Share 和 Client（`?market=share|client` 筛选）、历史租约及对应退租结算 |
| 账户 → 资金与交易 → 供应商中心 | 出租中、收入、买家准入、业务联系信息四个标签；我出售的 Share、车位、Client 和租户在「出租中」 |
| 顶部导航栏余额 | 当前页面内快捷充值和兑换卡密，可进入完整钱包 |

旧地址 `/account/share`、`/account/client` 保留 `focus` 跳转：默认到「我的租用」，`?tab=provider` 到供应商中心「出租中」。

卖家在供应商中心的「联系信息」里填写联系方式。买家从 Share「我的订阅」或 Client「我的租用」打开「联系卖家」，可以复制联系方式或到对应的 Client 公开聊天室留言。卖家没填时仍能留言。聊天室会显示发言者邮箱中 @ 前面的部分。可见期限见[市场准入与联系方式](../architecture/protocol.md)。

## 账户市场表格

- 四个交易视图共用 `ExpandableRecordTable`。主行只显示名称、对方、状态、价格及适用的期限；手机端隐藏的次要字段在展开区仍可查看。链接和按钮不触发行切换。
- 展开状态按不可变记录 ID 保存，轮询更新不清空；只有展开后才挂载续费、服务争议等详情组件，避免每一行独立请求。
- 需要关注的记录优先，其次是当前服务按到期时间排列，已结束记录最后、较新记录在前。缺失或非法日期不影响稳定排序。
- `focus=<record-id>` 可打开对应行（旧 `?tab=user|provider` 地址先按上文跳转）。Share 租用使用 subscription ID，Share 出售使用 listing ID，Client 使用 installation ID；历史焦点不在第一页时依次加载后续游标，重复游标终止遍历。
- Share 历史保留加载更多，Share 市场自身历史仍保持每页五条及翻页；Client 退租记录独立按角色分页，初始加载和轮询只读当前角色，不逐行查单。已清理或不在当前租约响应里的退租单作为历史行保留，不凭时间过滤掉。
- Client 退租详情、答复、减免、撤回等使用同一个页面级 `ClientTerminationDialog`；刷新不会销毁弹窗。市场行内红色处理入口及 Router owner 裁决权限保持不变。
- 当前 Host 再次出租不会让旧租约显示新租户的身份或 Client 链接。未记录的历史主机名不猜测，用原 installation ID 显示。
- Client 轮询比较器覆盖 Host／租约类型的全部字段；新增可选字段也必须先指定比较策略才能通过类型检查。试用剩余、续费策略、到期、争议和下一轮试用额度独立于 `updatedAt` 更新，不复用过期状态；等价响应仍复用已有对象。

## 供应商中心

- 路径仍为 `/account/provider-settings/`，标签使用 `?tab=listings|income|access|contact`；明确的 query 优先，原 `#income` 等锚点映射到同名标签。
- 没有指定标签时打开「出租中」。`market`、`focus` 参数只属于「出租中」，切到其他标签时清除。
- 准入标签显示待办数量，待处理申请排在最上面；批准／拒绝完成后即时更新数量，并保留定期同步。
- 「收入」显示卖家的净收入、服务费、冻结及自动到账情况。收入满 7 天自动计入平台余额。退租仍在原市场处理。
- 「冻结中的收入」逐条列出冻结净额，按原始金额相加与顶部冻结总额一致。每日收入和展开项只有全额冻结才标「冻结」，部分冻结显示冻结金额和其余款项的到账时间。「查看原因」跳到本页的冻结说明。明细加载失败可单独重试，总额和每日收入仍可查看。
- 需要卖家回应的申诉按截止时间从近到远排在最前，显示剩余时间。点「去处理」进入对应市场的挂售页并定位到这条申诉。3 天内不回应会自动全额退给买家。
- 卖家不同意退款或申诉直接交站长时，页面说明「等站长裁定，你不用操作」。直接交站长的新申诉会通知账号正常的卖家，点通知打开收入页，不增加卖家待办。申诉不成立就解冻，成立就退款。仍需平台核对的 Token 订单按 Share 合并显示。

## 充值方式与迁移 100

- `GET /v1/market-wallet/channels` 新增 `methodCategory: "crypto"`。买家根据这个后端分类选择「加密货币」，不展示商户名，也不从商户名称／`gatewayKind` 推断方式；未知或缺失分类不开放支付。
- 无论有一个还是多个选项，都使用现有 styled select；direct 模式的具体链、币种选择不变。
- DujiaoPay 适配器的方式为 `crypto`；迁移 0151 的 Binance Pay 渠道以 `binance_pay` 作为方式，见[运维手册](../operations/runbook-binance-pay.md)。启用 API 与数据库触发器共同阻止同一 gateway kind 新增第二个 active 渠道，canary 同样计入。冲突返回 HTTP 409、`MARKET_PAYMENT_METHOD_CHANNEL_ACTIVE` 及冲突渠道的安全展示信息。
- 替换商户须先停用旧渠道，再启用新渠道；轮换同一渠道密钥、编辑展示资料及 canary→live 不受影响。原订单仍绑定原渠道／修订继续对账，不改绑商户。
- 采用增量触发器而不是直接创建唯一索引：已有多 active 的部署仍能升级启动，不自动停用真实收款或改写历史订单；只禁止新增激活。用户端同类方式按 Owner 排序只显示第一条。Owner 应停用多余渠道；停用后不能在另一条仍 active 时重新启用。
- 本迁移不增加金融表，不删除或重记订单、回执、流水，不改写已发布迁移。未来新增另一家 crypto 适配器时，必须将约束从 gateway kind 扩展为跨适配器的 method category，不能只改前端映射。

## 快捷余额与支付安全

- 导航栏余额改为按钮，对话框首次点击才懒加载。仍在钱包页时，只滚动并聚焦已有操作区，不同时创建两份表单。
- `WalletTopupForm` 是完整钱包和快捷弹窗的唯一充值实现：实付 1–1,000 美元，维护费按 Owner 动态费率从实付中扣除，报价版本、过期重报、幂等键与新付款标签页共用。
- 切换操作保留充值草稿及不确定建单的原幂等键，非充值标签暂停报价／渠道轮询；创建请求完成前禁止关闭／切换。关闭后重新打开，先读取权威钱包和充值记录，读取失败不能提交充值。
- 付款标签页在用户点击时同步创建，清空 `opener`，再跳站内 `/wallet-checkout/` 做 fresh payable 检查；被浏览器阻挡时显示安全的新标签页链接。不从浏览器返回、时间流逝或列表状态推断已付款。
- 快捷弹窗内有「兑换卡密」，可兑入站内未使用的卡或粘贴卡密，末尾链接到 `/vouchers/?view=shop`。卡密订单先锁卡，卖家确认线下到账后交卡，买家兑换时才按面额入账。
- 余额转出在完整钱包中复用已有报价、精确记账单位、确认与幂等请求。卡密发行和兑换使用同一本钱包账本。
- 快捷充值提交期间禁止关闭弹窗或跳转完整钱包。切换用户或退出时销毁私有弹窗和草稿。
- 手机端使用全屏弹窗，桌面限宽；焦点锁定及 Esc／焦点归还沿用 HeroUI。使用 Router 原主题 tokens，不更换全局字体或颜色。

## 钱包账单

「全部」只列真正改变余额的交易。预留和解除预留只影响可用余额，仍冻结的金额在余额卡片中查看。
买家一次 Token 请求即使分两步扣款，也只计一次。没有产生费用的请求不计入，所以这个数字可能小于用量页的请求数。当天的退款和卖家收入各有一行。
例如同一天的两次请求分别花费 0.10 和 0.15 美元，随后退回 0.10 美元，
账单显示「Token 用量 · 2 次计费请求」−$0.25 和「Token 退款 · 1 次计费请求」+$0.10。

- 筛选顺序为全部、Token、Share、Client、充值、转账、卡密。手机可横向滚动筛选栏。
  每页固定 8 行，筛选命中不足一页时继续取更早的记录，直至填满或到达历史末尾。
  充值仍显示独立的订单列表，包括尚未付款的订单。收到的转账保留「原路退回」。
- 合并行显示 UTC 日期，单笔交易显示本地日期和时间。收入为绿色并带加号，支出带减号。
  金额通常显示两位小数，小于一美分时显示更多有效位，悬停可查看更精细的金额。
- Token 用量和退款打开「我的用量」，收入打开挂售页的收益明细（`view=selling&tab=earnings`）。
- Share 订阅、续订、扩容、退款打开「我的」对应订阅（`view=mine&daily=<订阅 ID>`）。
  副标题列出 Share 名和本次购买的每日额度。整租无每日上限，拼团标明购买方式。
  收入打开挂售页。旧车位沿用 `subscriptionId` 查看，避免与每日额度订阅混淆。
- Client 租用、续租和退款显示有记录的 Client 名称，使用 `view=catalog&scope=mine&recordId=<记录 ID>`
  打开本人的租用详情。服务收益到账可进入供应商中心的收入明细。
- 管理员查账沿用相同名称，仍逐笔展示最近的流水及预留变化。
  余额核对、日期游标和来源清单见[平台钱包契约](../wallet/market-platform-wallet.md#钱包账单接口)。

## 账户安全与 API Key

在「账户 → 安全」为每个工具或同事创建一把只能调用的 Key。最多同时启用 50 把。可选全部 Share（含以后购买的）或指定几份，设置每天上限和到期时间。列表显示今天、近 7 天的用量和请求数、最后使用时间与状态。有效 Key 在上方，「已停用或到期」默认收起，展开可看历史用量。完整 Key 只在创建时显示，遗失后停用并新建。创建、修改和停用 Key 都需要登录。

新账号不会自动获得「账号管理 Key」。旧 Key 保留原权限，列表以琥珀色提示「这把 Key 还能修改你的 Share 和 Client，不要放进工具或给别人。」

- 「改成只能调用」立即收回管理权限，工具中原来的 Key 继续可用。
- 「重置」让旧管理 Key 和由它派生的 Client Key 立即失效，需要更新相关脚本，从 Client 接入的工具也要重新接入。只有确需管理脚本时才点「创建账号管理 Key」。

**Account → Security** · Create a separate key for each tool or colleague. Up to 50 keys can be active. Choose Shares, set an optional daily limit and expiry, and review today's and the last seven days' usage, request counts and last use. Expand **Disabled or expired** to review inactive keys. Save the key when it appears. If lost, disable it and create a new one.

New accounts start without a management key. Existing **Account management keys** retain their permissions. This key can also change your Share and Client settings. Do not put it in tools or give it to anyone. **Allow calls only** keeps the same key working in tools and removes management access immediately. **Reset** invalidates it and any Client keys derived from it. Reconnect tools set up through the Client. Sign in to manage keys.

### 已登录的设备

「账户 → 安全 → 已登录的设备」列出还登录着这个账号的浏览器，显示设备、国家或地区、上次使用时间和登录方式。本机排第一。点「退出」立即退出那台设备。「退出其他设备」只留下本机，其他浏览器需要重新登录，API Key 不受影响。看到不认识的设备时，先退出它，再修改登录密码，并检查 API Key。

没登录过的设备登录后，铃铛会提醒你。如果对方用的是密码，还会发邮件和已绑定的 Telegram。在这里被你退出的设备再次登录时，也会这样提醒。

**Account → Security → Signed-in devices** · Review every browser still signed in to your account and sign one out, or choose **Sign out other devices** to keep only this one. API keys keep working. The bell tells you when a new device signs in. Password sign-ins also send an email and, if linked, a Telegram message. A device you signed out here counts as new when it signs in again.

### 密钥保护

「账户 → 安全 → 密钥保护」默认选「发现后提醒我」。发给他人 Share 或 Token 市场供应商的密钥首次出现后，买家可在站内、已配置的邮件和 Telegram 收到提醒。同一账号在同一 UTC 日的新发现合并，已发出的邮件和 Telegram 不重复发送。列表按密钥、卖家和接收方区分，显示类型、掩码、首次和最近发送时间及次数。请先在对应服务更换密钥，再点「我已更换」移除提醒。旧密钥再次发出会重新提醒。

选「不发送」时，Router 会在发送前返回 400。请从工具上下文移除密钥或新开会话，不要自动重试。只在 Router 内存里检查，不保存请求内容。只认常见格式，不能保证找全。检查范围包括 AWS、GitHub、OpenAI、Anthropic、Stripe、Slack、Google、TokenSwitch 和带正文的 PEM 私钥。跳过图片和二进制，不检查响应。指纹由服务端密钥环计算 HMAC，列表仅显示前缀和末四位。重复次数在内存中累计，按小时写入。每账号最多 200 条，满时仅淘汰最早的已处理记录。

## 接入工具

电脑上取得完整 Key 后，选 Claude Code、Codex 或 Gemini CLI，点「导入到 CC&nbsp;Switch」并在应用中确认。Codex 优先用所选模型，没有指定时用示例模型，两者都没有时保留手动配置。「其他工具」可以导入 Cherry Studio，导入后点「管理」添加模型。手机和平板使用下方手动步骤。

Share 每日额度、整租或试用显示「已生效」（It is ready）后，主按钮「接入工具」（Connect a tool）直接打开这份订阅的配置，次按钮「查看我的订阅」（My subscriptions）返回订阅列表。卡片标题栏保留「连接」（Connect）。仅当订阅已生效、没有停服且 `everUsed` 明确为 `false` 时，卡片补充未使用提示和接入按钮。拼团和预订等生效后再提示，旧版 Router 缺少该字段时不提示。

1. 每日订阅、旧车位结账、租赁详情、Client 的租赁恢复卡片和仪表盘接入页共用这套步骤。按 Share 支持的应用先展示 Claude Code、Codex 或 Gemini CLI。多个模型默认选第一项，可以切换。仪表盘从运行时的固定模型或允许列表取值。没有列表时提示「这个 Share 不限定模型，工具用自己的默认模型」，省略工具的模型设置。有可用的模型或探测示例才提供 curl。
2. Share 和 Token 市场共用命令生成与复制组件。终端默认随浏览器平台，可切换 macOS / Linux 和 Windows PowerShell。curl 固定使用 POSIX 语法。已有 `~/.codex/config.toml` 时先删掉旧的 TokenSwitch 配置，再把 `model`（如有）和 `model_provider` 放在文件最上方。Share 的 Codex 配置使用 `TOKENSWITCH_API_KEY`，保留模型目录地址和 `web_search` 设置。
3. 选择「生成 Key 并复制」（Generate and copy key），或「用已有的 Key」（Use an existing key）粘贴完整 Key。配置预览隐藏密钥，复制的命令带完整密钥。缺少 Key 或必填模型时不能复制该命令。使用「其他工具」（Other clients）时，可分别复制模型 ID（如有）、API 地址和 Key。
4. 每日订阅的「确认接通」（Check the connection）可测试 Share，也可等实际工具发来请求。测试会消耗少量额度。成功时显示工具、请求模型和时间，失败时给出处理方法。详见[首次请求和用量口径](../share-market/daily-quota.md#接入与首次请求)。

## 我的订阅与续订余额

有多份进行中的订阅时，[正式订阅卡](../share-market/daily-quota.md#我的订阅)默认收起。买家仍能看到下期安排和「余额不够」提醒。需要确认时，摘要提示买家确认，提醒里保留金额和确认按钮。点「详情」可查看完整的「下期」说明并联系卖家。试用卡的「联系卖家」在按钮行。

`GET /v1/share-daily/me/subscriptions` 的 `renewalSummary` 提供未来 31 天自动续订合计 `totalUnits`、可用余额 `availableUnits`、第一份不够的到期时间 `firstShortfallMs` 和补足全部所需的 `shortfallUnits`。金额都是账本单位的十进制字符串。`pausedCount`、`pausedUnits` 是因余额不足已暂停、等待扣款的份数和金额，`shortfallUnits` 把它们一起算进去，因为充值会先付这些订阅。没有自动续订也没有待扣款的暂停订阅时汇总为 `null`，页面隐藏这一行。

- 余额够用时显示合计、可用余额和「够用」。有缺口时整行显示琥珀色提示，列出首个风险日期、总差额和充值入口。日期按买家本地时间显示。有订阅因余额不足暂停时，先说明暂停份数和待扣金额，再给出全部续上的差额。有订阅因平台核对资金暂停时隐藏这一行，由卡片说明。
- 使用中的卡片仅在 `renewal.shortfallUnits` 大于零时，在「下期」加上「余额不够」。7 天订阅的每次扣款都计入合计。卡片显示截至最近一次续订的累计差额，前端直接使用服务端的[续订资金计划](../share-market/daily-quota.md#续订资金计划)。
- 暂停后根据 `renewal.waitingReason` 展示原因。余额不足时显示还差多少钱和补款期限。平台核对资金时说明会自动继续，隐藏充值入口。已补足、等待恢复期间也不再引导充值。
- 3 天锁价提醒、24 小时余额不足提醒和停服通知均可打开对应订阅。24 小时提醒在偏好设置中锁定开启。充值入口调用 `walletTopupHref`，把还差的到账金额向上取到美分写入 `amount`，返回 `/share-market/?view=mine`。充值表单按维护费率和渠道限额计算付款额。

## 文案与通知

余额发起方统一为「转出 / Send」，接收方为「转入 / Received」；链上转账、线下银行转账、付款证据等描述保留原义。收益和服务费邮件链接到收入标签，退租通知链接到原事项；邮件和 Telegram 共用双语文案，金额、收件人和通知去重规则不变。

## 验证与边界

非 UI 验证包括：`cargo test --locked market_payments::tests`、`schema::tests`、`market_notifications::`，`cargo check --locked`、`cargo fmt --all -- --check`；前端 `typecheck`、Provider／钱包／Share／Client 单测、设置与支付契约审计及 `npm run build`。

回归脚本已同步新入口、分类与 Send 文案，可以执行 `node --check` 检查语法。按本轮用户要求，不截图、不执行 UI／浏览器自动化；因此不能将焦点回归、各宽度视觉效果或真实支付记作已运行验收。未操作远程环境、未进行真实付款或邮件投递。

### 实施 review（2026-10-29）

- 已复核账户切换、历史游标、稳定展开、退租弹窗生命周期、充值幂等与新标签页、动态维护费、渠道启用约束及通知链接。补齐 Client 钱包生命周期刷新，并修正快捷钱包的内嵌确认、重复错误提示及取消后的焦点返回代码。
- 后端相关测试：支付 87 项、真实迁移 72 项、市场通知 47 项通过；`cargo check`、`cargo clippy --all-targets`、格式检查通过，Clippy 仍有仓库现有警告，未扩展清理无关代码。
- 前端相关测试：Provider／账户 23 项、钱包 46 项、Share 57 项、Client 48 项、通知 5 项通过；类型检查、四项设置／支付／单位审计和真实生产构建通过。
- 三个已更新浏览器回归脚本仅检查 JavaScript 语法，未执行 UI 自动化；静态交互检查不等同于真实浏览器或线上付款验收。
