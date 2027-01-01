# 文档索引

> 本文件是 tokenswitch-router 全部文档的**唯一索引**。新增文档必须在此登记并标注状态，否则 `node scripts/audit/audit-docs-index.mjs`（CI 中运行）会失败。
>
> 最后核对：2026-12-07。

## 状态标记

| 标记 | 含义 |
| --- | --- |
| **权威** | 描述当前实现，可据以判断行为；改代码时必须同步更新 |
| **计划** | 仍在推进的设计或测试计划，文首写明当前状态 |
| **历史** | 已归档，只作过程与决策证据保留；**不得**据此判断当前实现 |

## 架构 `docs/architecture/`

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [overview.md](architecture/overview.md) | 权威 | Router 架构总览、模块职责与术语表。**架构叙述的真值来源** |
| [agent-routing.md](architecture/agent-routing.md) | 权威 | 网关 Agent 专门路由、客户端指纹和配置兼容性 |
| [request-debug.md](architecture/request-debug.md) | 权威 | Owner 联动调试、协议采集与离线重放 |
| [protocol.md](architecture/protocol.md) | 权威 | Router 与 Client 线协议契约：SSH 隧道、ctl 方法、IngressContext v2、统一入口 |
| [token-market.md](architecture/token-market.md) | 权威 | 站内 Token 市场、API 接收规则与逐张核验、挂售时段、专用 Key、调度、计费、争议、升级和回退 |
| [migration-history.md](architecture/migration-history.md) | 权威 | 迁移 1–0182 逐条说明 |
| [password-authentication.md](architecture/password-authentication.md) | 权威 | 密码登录、CLI 改密与限流 |

## Share `docs/share/`

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [share-account-presentation.md](share/share-account-presentation.md) | 权威 | Share 账号展示规则 |
| [share-local-test.md](share/share-local-test.md) | 权威 | Share 本地测试步骤 |
| [subscription-usage.md](share/subscription-usage.md) | 权威 | 订阅额度设置、近 7 天和近 30 天用量的口径、可见范围与汇总方式 |

## Share Market `docs/share-market/`

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [daily-quota.md](share-market/daily-quota.md) | 权威 | 按每日美元额度出售 Share：规则、逐日结算、故障退款和 Client 协作 |
| [maintenance.md](share-market/maintenance.md) | 权威 | Client 计划维护、买家通知、建议时段与选路规则 |
| [rental-plans.md](share-market/rental-plans.md) | 权威 | Share 月租套餐、试用转正、个人额度、加量包、预约换档和对账 |
| [share-market-immediate-termination.md](share-market/share-market-immediate-termination.md) | 权威 | Share 立即退租的流程、结算与接口 |
| [share-market-rental-audit.md](share-market/share-market-rental-audit.md) | 权威 | Share 全站租用审计：身份快照、状态、金额、接口 |

## Client Market `docs/client-market/`

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [client-market-online-client-leasing-plan.md](client-market/client-market-online-client-leasing-plan.md) | 权威 | 在线 Client 能力租用的现行设计（SSH 租约排空） |
| [client-identity-recovery-and-offline-unlisting.md](client-market/client-identity-recovery-and-offline-unlisting.md) | 权威 | Client 身份恢复与离线自动下架 |
| [client-market-immediate-termination.md](client-market/client-market-immediate-termination.md) | 权威 | Client 立即退租流程与入口 |
| [client-market-rental-audit.md](client-market/client-market-rental-audit.md) | 权威 | Client 全站租用审计 |
| [client-market-rental-history.md](client-market/client-market-rental-history.md) | 权威 | 卖家与买家的 Client 租用历史 |

## 市场通用 `docs/market/`

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [account-market-ux.md](market/account-market-ux.md) | 权威 | 账户页（平台余额、我的租用、供应商中心）交互 |
| [market-trial-rules.md](market/market-trial-rules.md) | 权威 | 市场试用规则 |
| [market-client-trials.md](market/market-client-trials.md) | 权威 | Client 试用配置（卖家按挂牌自设试用时长） |
| [market-service-suspension-notifications.md](market/market-service-suspension-notifications.md) | 权威 | 市场服务暂停通知 |
| [share-daily-quota-notifications.md](market/share-daily-quota-notifications.md) | 权威 | Share 每日额度 80%/100% 通知、扩容入口与深链 |
| [token-balance-notifications.md](market/token-balance-notifications.md) | 权威 | Token Market 余额与 API Key 额度预警、停止通知、402 恢复指引 |
| [provider-ranking.md](market/provider-ranking.md) | 权威 | 供应商排行与在线探测 |
| [market-alerts.md](market/market-alerts.md) | 权威 | 三个市场的到货提醒：条件、防抖扫描、一次性通知、匿名需求汇总与 API |
| [market-guide.md](market/market-guide.md) | 权威 | 首页市场导购、Token/Share 划算对比与公开只读 `/v1/market-guide`、`/v1/market-network` 接口 |

## 平台钱包 `docs/wallet/`

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [market-platform-wallet.md](wallet/market-platform-wallet.md) | 权威 | 平台钱包当前契约与专题文档入口 |
| [market-platform-wallet-implementation.md](history/market-platform-wallet-implementation.md) | 历史 | 平台钱包设计与实施过程归档 |
| [market-earnings-automatic-credit.md](wallet/market-earnings-automatic-credit.md) | 权威 | 供应商收益 7 天后自动入账 |
| [market-perpay.md](wallet/market-perpay.md) | 权威 | 支付宝独立接入、原价收款、试付、核对与回退 |
| [market-topup-recovery.md](wallet/market-topup-recovery.md) | 权威 | 充值掉单恢复流程 |
| [market-voucher-market.md](wallet/market-voucher-market.md) | 权威 | 卡密市场规则 |
| [market-wallet-security.md](wallet/market-wallet-security.md) | 权威 | 钱包高风险操作确认与安全策略 |
| [market-financial-session-notifications.md](wallet/market-financial-session-notifications.md) | 权威 | 财务会话通知；Passkey 与 C2C 部分为历史 |

## 路由 `docs/routing/`

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [router-request-moderation-plan.md](routing/router-request-moderation-plan.md) | 权威 | 请求拦截、上游反馈、会话冷却与 30 天违规标签（迁移 0154、0161、0182） |

## UI `docs/ui/`

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [client-home-share-seats.md](ui/client-home-share-seats.md) | 权威 | 首页 Share 席位与根路径参数 |
| [notification-center.md](ui/notification-center.md) | 权威 | 通知中心分类与行为 |
| [ui-test-plan.md](ui/ui-test-plan.md) | 计划 | UI 测试用例与覆盖表 |

## 运维 `docs/operations/`

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [ci-build-performance.md](operations/ci-build-performance.md) | 权威 | CI 任务划分与构建性能 |
| [setup-check.md](operations/setup-check.md) | 权威 | 站长检查公网地址、登录邮件与首台 Client |
| [router-upgrade-progress-and-cancellation.md](operations/router-upgrade-progress-and-cancellation.md) | 权威 | Router 升级进度与取消 |
| [runbook-bark-notifications.md](operations/runbook-bark-notifications.md) | 权威 | Bark 通知运维手册 |
| [runbook-binance-pay.md](operations/runbook-binance-pay.md) | 权威 | Binance Pay 充值渠道运维 |
| [runbook-clock-skew-401.md](operations/runbook-clock-skew-401.md) | 权威 | 时钟偏差导致 401 的排查 |
| [runbook-database-backup.md](operations/runbook-database-backup.md) | 权威 | 本地业务数据库备份、离线恢复和恢复后核对 |
| [runbook-ingress-body-timeouts.md](operations/runbook-ingress-body-timeouts.md) | 权威 | 入口请求体超时配置 |
| [runbook-share-client-bans.md](operations/runbook-share-client-bans.md) | 权威 | Share 与 Client 封禁操作 |

## 第三方声明 `docs/legal/`

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [third-party-notices.md](legal/third-party-notices.md) | 权威 | 第三方许可声明 |

## 历史 `docs/history/`

以下文档**全部为归档件**，每份开头带只读横幅，可能引用已删除的代码。

| 文档 | 说明 |
| --- | --- |
| [client-market-host-health-plan.md](history/client-market-host-health-plan.md) | 已退役的 standby / SSH Host 健康方案 |
| [client-market-improvement-plan.md](history/client-market-improvement-plan.md) | 2026-11-26 Client Market 改进计划（已实施） |
| [design-share-user-model-usage-and-pricing.md](history/design-share-user-model-usage-and-pricing.md) | Share 用户按模型用量与价目原设计（阶段一已落地） |
| [share-capability-policy-implementation-plan.md](history/share-capability-policy-implementation-plan.md) | Share 扩展能力授权与计量覆盖实施记录 |
| [share-user-value-quota-implementation-plan.md](history/share-user-value-quota-implementation-plan.md) | Share 用户双口径用量限额实施记录 |
| [model-hub-routing-plan.md](history/model-hub-routing-plan.md) | 模型中枢路由可靠性改造 v2.3 |
| [model-hub-agent-routing-plan.md](history/model-hub-agent-routing-plan.md) | Agent CLI 识别与分层路由规划（已实施） |
| [market-wallet-retirement.md](history/market-wallet-retirement.md) | 旧钱包与商户 Binance 自动到账下线记录 |
| [market-wallet-security-review.md](history/market-wallet-security-review.md) | 2026-11-17 钱包安全修复 review |
| [ui-ux-tacit-knowledge-plan.md](history/ui-ux-tacit-knowledge-plan.md) | UI/UX 默会知识整改计划（已完成） |
| [ui-ux-tacit-knowledge-review.md](history/ui-ux-tacit-knowledge-review.md) | 2026-07-11 UI/UX 默会知识实施 review |

## 仓库根目录

根目录只放 `README.md` 和给编码代理的 `AGENTS.md`、`CLAUDE.md`，其他文档一律放进 `docs/` 的分类目录。`CLAUDE.md` 是本地代理配置并已在 `.gitignore` 中排除，因此不作为仓库文档索引或链接。`scripts/audit/audit-docs-index.mjs` 会拒绝根目录中的其他 Markdown 文件。

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [../README.md](../README.md) | 权威 | 产品定位、部署与配置入口 |
| [../AGENTS.md](../AGENTS.md) | 权威 | 开发约定与验证清单 |

## 外部真值来源

| 主题 | 位置 |
| --- | --- |
| Client 文档索引 | `tokenswitch-client/docs/README.md` |
| Client 侧 Router 协议实现 | `tokenswitch-client/docs/architecture/router-contract.md` |
| 系统级文档站 | `tokenswitch-docsify` → https://docs.tokenswitch.org |
| 项目官网 | `tokenswitch` → https://tokenswitch.org |

## 旧路径映射

2026-12-07 的文档重组把根目录与 `docs/` 平铺层的文件收进分类子目录。外部引用旧路径时按下表更新：

| 旧路径 | 新路径 |
| --- | --- |
| `ARCHITECTURE.md` | `docs/architecture/overview.md` |
| `PROTOCOL.md` | `docs/architecture/protocol.md` |
| `THIRD_PARTY_NOTICES.md` | `docs/legal/third-party-notices.md` |
| `docs/account-market-ux.md` | `docs/market/account-market-ux.md` |
| `docs/ci-build-performance.md` | `docs/operations/ci-build-performance.md` |
| `docs/client-home-share-seats.md` | `docs/ui/client-home-share-seats.md` |
| `docs/client-identity-recovery-and-offline-unlisting.md` | `docs/client-market/client-identity-recovery-and-offline-unlisting.md` |
| `docs/client-market-host-health-plan.md` | `docs/history/client-market-host-health-plan.md` |
| `docs/client-market-immediate-termination.md` | `docs/client-market/client-market-immediate-termination.md` |
| `docs/client-market-improvement-plan.md` | `docs/history/client-market-improvement-plan.md` |
| `docs/client-market-online-client-leasing-plan.md` | `docs/client-market/client-market-online-client-leasing-plan.md` |
| `docs/client-market-rental-audit.md` | `docs/client-market/client-market-rental-audit.md` |
| `docs/client-market-rental-history.md` | `docs/client-market/client-market-rental-history.md` |
| `docs/design-share-user-model-usage-and-pricing.md` | `docs/history/design-share-user-model-usage-and-pricing.md` |
| `docs/market-client-trials.md` | `docs/market/market-client-trials.md` |
| `docs/market-earnings-automatic-credit.md` | `docs/wallet/market-earnings-automatic-credit.md` |
| `docs/market-financial-session-notifications.md` | `docs/wallet/market-financial-session-notifications.md` |
| `docs/market-platform-wallet-implementation.md` | `docs/history/market-platform-wallet-implementation.md` |
| `docs/market-service-suspension-notifications.md` | `docs/market/market-service-suspension-notifications.md` |
| `docs/market-topup-recovery.md` | `docs/wallet/market-topup-recovery.md` |
| `docs/market-trial-rules.md` | `docs/market/market-trial-rules.md` |
| `docs/market-voucher-market.md` | `docs/wallet/market-voucher-market.md` |
| `docs/market-wallet-retirement.md` | `docs/history/market-wallet-retirement.md` |
| `docs/market-wallet-security-review.md` | `docs/history/market-wallet-security-review.md` |
| `docs/market-wallet-security.md` | `docs/wallet/market-wallet-security.md` |
| `docs/migration-history.md` | `docs/architecture/migration-history.md` |
| `docs/model-hub-agent-routing-plan.md` | `docs/history/model-hub-agent-routing-plan.md` |
| `docs/model-hub-routing-plan.md` | `docs/history/model-hub-routing-plan.md` |
| `docs/notification-center.md` | `docs/ui/notification-center.md` |
| `docs/password-authentication.md` | `docs/architecture/password-authentication.md` |
| `docs/provider-ranking.md` | `docs/market/provider-ranking.md` |
| `docs/router-request-moderation-plan.md` | `docs/routing/router-request-moderation-plan.md` |
| `docs/router-upgrade-progress-and-cancellation.md` | `docs/operations/router-upgrade-progress-and-cancellation.md` |
| `docs/runbook-bark-notifications.md` | `docs/operations/runbook-bark-notifications.md` |
| `docs/runbook-binance-pay.md` | `docs/operations/runbook-binance-pay.md` |
| `docs/runbook-clock-skew-401.md` | `docs/operations/runbook-clock-skew-401.md` |
| `docs/runbook-ingress-body-timeouts.md` | `docs/operations/runbook-ingress-body-timeouts.md` |
| `docs/runbook-share-client-bans.md` | `docs/operations/runbook-share-client-bans.md` |
| `docs/share-account-presentation.md` | `docs/share/share-account-presentation.md` |
| `docs/share-capability-policy-implementation-plan.md` | `docs/history/share-capability-policy-implementation-plan.md` |
| `docs/share-local-test.md` | `docs/share/share-local-test.md` |
| `docs/share-market-immediate-termination.md` | `docs/share-market/share-market-immediate-termination.md` |
| `docs/share-market-rental-audit.md` | `docs/share-market/share-market-rental-audit.md` |
| `docs/share-user-value-quota-implementation-plan.md` | `docs/history/share-user-value-quota-implementation-plan.md` |
| `docs/ui-test-plan.md` | `docs/ui/ui-test-plan.md` |
| `docs/ui-ux-tacit-knowledge-plan.md` | `docs/history/ui-ux-tacit-knowledge-plan.md` |
| `docs/ui-ux-tacit-knowledge-review.md` | `docs/history/ui-ux-tacit-knowledge-review.md` |
