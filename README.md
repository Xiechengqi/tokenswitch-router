<p align="center">
  <img src="docs/assets/readme/banner-source.png" alt="TokenSwitch Router" width="100%"/>
</p>

<h1 align="center">tokenswitch-router</h1>

<p align="center">
  <strong>TokenSwitch 的公共汇聚层 —— 反向隧道 · 站内交易 · 多区域联邦</strong><br/>
  <a href="README_EN.md">English</a> ·
  <a href="https://tokenswitch.org">官网</a> ·
  <a href="https://docs.tokenswitch.org">系统文档</a> ·
  <a href="https://github.com/Xiechengqi/tokenswitch-client">tokenswitch-client</a>
</p>

<p align="center">
  <a href="https://deepwiki.com/Xiechengqi/tokenswitch-router"><img src="https://deepwiki.com/badge.svg" alt="Ask DeepWiki"/></a>
</p>

---

为 `tokenswitch-client` 实例提供公网子域名与反向隧道,并在 Client + Router 边界内承载 **Token Market**、**Share Market**、**Client Market** 与多区域 Router 联邦。单进程 Rust 二进制,前端资产编译期内嵌,零外部运行时依赖。

## 实时网络

公网 Router 首次初始化默认「公开加入」节点发现,自动联系种子 `sg` / `us` 区域;Owner 可在「设置 → 站点访问」改为「仅浏览」或「关闭」。五个官方区域实时用量:

| Region | 24h usage | | Region | 24h usage |
| --- | --- | --- | --- | --- |
| [free](https://freetokenswitch.cc) | ![free](https://freetokenswitch.cc/v1/public/embed/global.svg?period=24h&theme=light) | | [hongkong](https://hktokenswitch.cc) | ![hk](https://hktokenswitch.cc/v1/public/embed/global.svg?period=24h&theme=light) |
| [japan](https://jptokenswitch.cc) | ![jp](https://jptokenswitch.cc/v1/public/embed/global.svg?period=24h&theme=light) | | [usa](https://ustokenswitch.cc) | ![us](https://ustokenswitch.cc/v1/public/embed/global.svg?period=24h&theme=light) |
| [singapore](https://sgptokenswitch.cc) | ![sg](https://sgptokenswitch.cc/v1/public/embed/global.svg?period=24h&theme=light) | | | |

同一份数据的 JSON 出口:`GET /v1/public/usage/global?period=24h`(另有 `7d`/`30d`)。响应为纯聚合量——总量、输入/输出/缓存分项、逐模型明细、逐桶趋势、活跃 Share 与 Client 数,不含邮箱、账号或金额。默认返回**全部**模型行,`?models=N` 才截断;跨区域汇总必须先合并再截断,否则长尾模型会被静默丢掉。[发现协议](docs/architecture/protocol.md#14-router-节点发现)

<!-- BEGIN GENERATED AGENT COMPATIBILITY -->

## Agent 兼容性实测

[![TokenSwitch Validator 实测矩阵](https://validator.tokenswitch.org/embed/matrix.svg?theme=auto)](https://validator.tokenswitch.org/)

[查看最新测试结果](https://validator.tokenswitch.org/) · 图中结果对应实测环境、模型和客户端版本。

<!-- END GENERATED AGENT COMPATIBILITY -->

## 架构一览

```mermaid
flowchart LR
    subgraph Buyers["买家侧"]
        CLI["Code Agent CLI<br/>(Claude / Codex / Gemini)"]
    end
    subgraph Router["tokenswitch-router (单进程)"]
        HTTP["HTTP 服务 :80<br/>API · 子域名反代 · 内嵌前端"]
        SSH["SSH 服务 :2222<br/>russh 反向隧道终结"]
        DB["libSQL 业务库<br/>+ 独立 metrics 库"]
        MK["Token Market<br/>Share Market<br/>Client Market<br/>平台钱包"]
    end
    subgraph Owners["供给侧"]
        Client["tokenswitch-client<br/>(持有 Provider 凭据)"]
        Upstream["上游 AI 供应商"]
    end
    CLI -->|"HTTPS (Cloudflare)"| HTTP
    Client -->|"主动外拨 SSH 反向隧道<br/>NAT 后亦可上架"| SSH
    HTTP -.->|"验签 + 注入签名 ingress"| SSH
    SSH -.->|"隧道转发"| Client
    Client --> Upstream
    HTTP --- DB
    HTTP --- MK
```

三个角色、两个组件的边界:

| 角色 | 承载 | 职责 | 绝不触碰 |
|---|---|---|---|
| **Client** | tokenswitch-client | 持有 Provider 凭据、反代转发、用量计量、维护隧道 | 资金与钱包 |
| **Router** | 本仓库 | 公网入口、验签、隧道终结、区域调度与联邦 | Provider 上游凭据 |
| **Market** | Router 内建(同进程) | 按模型计费、拼车位与在线 Client 租用、USD 复式账、7 天沉淀结算 | 独立部署形态 |

核心依赖:`axum` · `russh` · `libsql` · `tokio` · `reqwest` · `ed25519`

## 核心概念

```mermaid
flowchart TD
    subgraph TokenM["Token Market · 按量调用"]
        T1["卖家授权 Share<br/>设置额度、并发和接单时段"]
        T2["本站按模型和来源定价<br/>标准组合或逐张核验"]
        T3["网页体验或专用 Key<br/>按实际用量结算"]
    end
    subgraph ShareM["Share Market · 拼车位"]
        S1["Owner 从 active Share<br/>创建最多 20 个车位"]
        S2["独立定价 / 限额 / 并发<br/>默认 12h 健康服务试用"]
        S3["买家按月预付<br/>净收益 7 天沉淀"]
    end
    subgraph ClientM["Client Market · 在线工作区出租"]
        C1["上架已验证在线设备<br/>核实出口 / 规格 / 30 天在线率"]
        C2["租户独立工作区<br/>租期内 Owner 锁出控制台"]
        C3["UTC 小时结算<br/>12 探测至少 10 成功才计收益"]
    end
    Wallet["平台钱包 · USD 整数复式账<br/>消费 / 转账 / 卡密闭环 · 无外部提现"]
    TokenM --> Wallet
    ShareM --> Wallet
    ClientM --> Wallet
```

- **[站内 Token 市场](docs/architecture/token-market.md)** 在 `/token-market/` 按模型和来源报价。[买家](https://docs.tokenswitch.org/token-market/quickstart/)使用付费体验或专用 `tm_live_…` Key 按已开放的 API 调用文本模型。[卖家](https://docs.tokenswitch.org/token-market/selling/)只在「挂售」选择 API、模型、额度和时段。Owner 在「管理 → 设置」配置接收策略、价格及自定义来源的逐张核验。首次启用前需检查域名、许可和双端版本。
  - 站长首次开通时，在「供应商与售价」点「从在线 Share 添加」。每组有官方价的新模型不超过 20 个时默认全选，更多时请手选。新供应商默认 1 折，已有供应商沿用原折扣。核对买家价，点「加入草稿」并保存至少一个开放模型，再点「开放接单」。全站最多 100 个模型，同一模型增加来源不占新名额。缺价时用「添加模型」指定计费模型，自定义来源在页面下方单独核验。实际供给还需卖家授权挂售。
- **统一模型入口**:每个区域可选 `https://api.<TUNNEL_DOMAIN>`,用户在「模型中枢」维护精确 `(App, 请求模型) → Share` 映射,同一把 API Key 路由多个有权限的 Share;不存在默认 Share,映射不授予权限,候选失败按序切换、字节流出即锁死。直连 Share 子域名继续生效
- **信任体系**:Ed25519 身份 + 一次性 SSH lease + HMAC control secret;Client 拒绝未经 Router 签名的推理调用(ingress 新鲜度 ≤30s 前 / ≤5s 未来)
- **边界策略**:client tunnel 仅放行静态资源与登录回调;`/web-api/*` 需 owner/admin;`/api/*`、`/v1/*`、`/_ctl/*` 不经隧道暴露;流式接口只接受 `Authorization` header

## 快速部署

```bash
# GitHub Actions 持续构建 latest Release
wget https://github.com/xiechengqi/tokenswitch-router/releases/download/latest/tokenswitch-router-linux-amd64 \
  -O /usr/local/bin/tokenswitch-router && chmod +x /usr/local/bin/tokenswitch-router

# 首次启动自动生成默认配置并交互式补齐必需项
tokenswitch-router        # 配置: $HOME/.tokenswitch-router/.env
```

用站长账号登录首页，按[开站检查](docs/operations/setup-check.md)确认网站、Share 与 API、Client 端口、登录邮件和第一台 Client。

前端资源编译期内嵌,自行构建须先 `(cd frontend && npm ci && npm run build)`。`tokenswitch-router build-info` 输出版本信息而不启动服务。

**Router 日志**保存在 `$TOKENSWITCH_ROUTER_DATA_DIR/router-log/`，默认目录为 `$HOME/.tokenswitch-router/router-log/`。请让服务用户能写入数据目录。使用 systemd、nohup 或直接启动时，站长都能在「运维 → Router 日志」搜索错误编号、实时查看和下载。标准输出仍交给启动程序处理。

`problems.log` 只存警告和错误，最多 3 个文件，每个 10 MB。`router.log` 保存通过 `RUST_LOG` 过滤的全部日志，最多 5 个文件，每个 20 MB。数量包含当前文件，轮转时旧文件依次加 `.1`、`.2` 等后缀，最旧的自动覆盖。两组共占用最多 130 MB。文件里的密钥、代理密码和网址参数值会被遮住，邮箱只留首字母和域名。

<details>
<summary><strong>环境变量总表</strong>(监听 / 隧道 / 代理超时 / 数据库 / 告警 / 时钟,共 40+ 项,点击展开)</summary>

| 变量 | 默认值 | 说明 |
|------|--------|------|
| `TOKENSWITCH_ROUTER_API_ADDR` | `0.0.0.0:80` | HTTP 监听地址 |
| `TOKENSWITCH_ROUTER_SSH_ADDR` | `0.0.0.0:2222` | SSH 监听地址 |
| `TOKENSWITCH_ROUTER_TUNNEL_DOMAIN` | — | 公共 tunnel 域名(必需);统一入口保留标签 `api` |
| `TOKENSWITCH_ROUTER_SSH_PUBLIC_ADDR` | `{TUNNEL_DOMAIN}:{SSH_PORT}` | 下发给客户端的 SSH 地址(Cloudflare 代理时填源站 IP:端口) |
| `TOKENSWITCH_ROUTER_HTTP_MAX_CONNECTIONS` | `8192` | HTTP 入站连接总上限,最多为 FD 软上限一半 |
| `TOKENSWITCH_ROUTER_SSH_INACTIVITY_TIMEOUT_SECS` | `300` | SSH 无流量超时(30-3600),须覆盖 keepalive 失败窗口 |
| `TOKENSWITCH_ROUTER_SSH_KEEPALIVE_INTERVAL_SECS` / `_MAX` | `30` / `3` | keepalive 周期与未响应上限 |
| `TOKENSWITCH_ROUTER_SSH_CHANNEL_OPEN_TIMEOUT_SECS` | `15` | 等待 forwarded TCP 通道确认超时 |
| `TOKENSWITCH_ROUTER_SSH_BRIDGE_WRITE_STALL_TIMEOUT_SECS` / `_HALF_CLOSE_IDLE_TIMEOUT_SECS` | `300` / `300` | bridge 写停滞 / 半关闭空闲超时 |
| `TOKENSWITCH_ROUTER_SSH_MAX_FORWARD_CONNECTIONS` / `_PER_TUNNEL` | `2048` / `256` | 全局 / 单隧道转发连接上限 |
| `TOKENSWITCH_SHARE_QUEUE_MS` | `30000` | 按天付费买家等 Share 并发的毫秒数（0 到 120000，0 关闭）。统一网关还有候选时最多等 2000 毫秒 |
| `TOKENSWITCH_ROUTER_PROXY_REQUEST_BODY_MAX_DURATION_SECS` | `300` | 上传硬时限;旧 `BODY_TIMEOUT_SECS` 别名已弃用 |
| `TOKENSWITCH_ROUTER_PROXY_REQUEST_BODY_FIRST_BYTE_TIMEOUT_SECS` / `_IDLE_TIMEOUT_SECS` | `30` / `30` | 首字节 / 分段空闲超时 |
| `TOKENSWITCH_ROUTER_PROXY_REQUEST_MEMORY_BUDGET_MB` | `256` | 代理入口共享内存准入预算,不足快速 503 |
| `TOKENSWITCH_ROUTER_PROXY_RESPONSE_HEADER_TIMEOUT_SECS` | `120` | 上游响应头等待超时 |
| `TOKENSWITCH_ROUTER_PROXY_STREAM_FIRST_EVENT_TIMEOUT_SECS` / `_IDLE_TIMEOUT_SECS` | `120` / `900` | Share 流首事件 / 后续空闲超时;SSE 注释不续期 |
| `TOKENSWITCH_ROUTER_PROXY_DOWNSTREAM_STALL_TIMEOUT_SECS` | `120` | 下游停消费有界缓冲的终止超时 |
| `TOKENSWITCH_ROUTER_PROXY_MAX_REQUEST_LIFETIME_SECS` | `7200` | 请求绝对生存时长,须大于所有阶段超时 |
| `TOKENSWITCH_ROUTER_PROXY_REQUEST_BODY_LIMIT_MB` / `MEDIA_` / `IMAGE_` | `10` / `32` / `48` | 普通 / 视频 / 图片请求体上限,随转发声明给 Client 取 min |
| `TOKENSWITCH_ROUTER_DATA_DIR` | `$HOME/.tokenswitch-router` | 本地文件目录 |
| `TOKENSWITCH_ROUTER_DB_MODE` | `local` | `local` 或 `turso`(Embedded Replica) |
| `TOKENSWITCH_ROUTER_DB_PATH` / `TURSO_URL` / `TURSO_AUTH_TOKEN` / `DB_SYNC_INTERVAL_SECS` | 见文档 | 业务库位置与 Turso 同步配置 |
| `TOKENSWITCH_ROUTER_METRICS_*` | 启用,保留 7 天,5s 采样 | 独立本地 metrics 库,不同步 Turso |
| `TOKENSWITCH_ROUTER_CLOCK_*` | 启用,60s 探测 | HTTPS Date 仲裁时钟观测,只告警不改时 |
| `TOKENSWITCH_ROUTER_ALERT_*` | Telegram / Bark 默认关 | 告警渠道、级别、重复间隔、历史保留 |
| `TOKENSWITCH_ROUTER_ALERT_WATCH_ROUTERS` | 空 | 站长指定最多 10 个 HTTPS 地址，环境变量用逗号分隔。另一台 Router 连续打不开满 3 分钟时告警 |
| `TOKENSWITCH_ROUTER_OWNER_EMAIL` | `router@{TUNNEL_DOMAIN}` | 官方 Host Provider 邮箱 |
| `TOKENSWITCH_ROUTER_LEASE_TTL_SECS` / `LEASE_RETENTION_SECS` | `60` / `86400` | lease 有效期与过期保留 |
| `TOKENSWITCH_ROUTER_REQUEST_LOG_RETENTION_DAYS` | `30` | Share 请求记录保留(1-365),不影响累计用量 |
| `TOKENSWITCH_ROUTER_SHARE_ERROR_RETENTION_DAYS` | `3` | Share 异常请求快照及响应正文保留天数（1–365），独立于普通请求记录 |
| `TOKENSWITCH_ROUTER_USE_LOCALHOST` / `CLEANUP_INTERVAL_SECS` | `false` / `300` | 本地模式与清理周期 |

完整逐行注释版见 git 历史或旧版 README;运行时字段以「设置」页 schema 为准。
</details>

<details>
<summary><strong>API 端点全景</strong>(按域分组,共 30+ 域,点击展开)</summary>

| 域 | 认证 | 内容 |
|---|---|---|
| `/v1/token-market/*` | 匿名目录、用户会话或安装签名 | 模型报价、Key、订单、收益、挂售与接单时段 |
| `/v1/admin/token-market/*` | Router Owner | API 接收规则、逐张核验、报价设置、审计与风控 |
| `token.<本站规范域名>` 下的 `/v1` 和 `/v1beta` | 市场专用 Key | 模型、Responses、Chat Completions、Messages、Gemini、查单与主动停止 |
| `/v1/share-market/*` (31) | 公开 catalog / Session | 拼车位挂牌、报价、租用、释放回收;合同价冻结 |
| `/v1/client-market/*` (34) | Session | 整机挂售、报价 commit、租约、收回;SSH 主机租用已移除 |
| `/v1/market-wallet*` (37) | Session | 平台钱包:充值/转账/卡密/争议;无现金退款 |
| `/v1/market-provider-finance/*` (5) | Session | Provider 收入与沉淀只读;无提现接口 |
| `/v1/shares/*` (46) | Ed25519 / Session | Server 侧同步、pending-edits、heartbeat;Dashboard 设置与日志 |
| `/v1/installations/*` (19) | Ed25519 / bearer / Session | 注册、心跳、隧道、升级、子域名 |
| `/v1/admin/*` (约 103+34) | Session + admin | 设置、metrics、告警、审计、财务模式、支付渠道、审核 |
| `/v1/gateway/*` (5) | Ed25519 (`x-cc-gateway-*`) | 外部容量平台签名接入;普通 Share 无 grant 前 fail-closed |
| `/v1/public/*` (6) | 公开 | `map-points`、`network-stats`、`usage/global`、embed SVG |
| `/v1/federation/*` (4) | 公开目录 + 签名回访 | 区域联邦 directory / self / peers / announce |
| `/v1/auth/*` (9) | 公开 / Session | 邮箱验证码、密码、设备、票据 |
| `/v1/tunnels/*` (4) | Ed25519 | lease / renew / activate / state |
| `/v1/me/*`、`/v1/dashboard/*` (20) | Session | 模型路由、API token、用量、通知 |
| `/v1/server-logs/*`、`/v1/clients/:id/logs` | 分级公开 | 脱敏日志,匿名最多 10 行 |
| `/v1/chat/*` (9) | 公开读 / Session 写 | Client 房间聊天,无 Share 独立房间 |
| `/v1/markets*`、`/_market/proxy/*` | — | 旧独立 Market 已退役,统一 `410 Gone` |
| `/share-api/*` (10) | 子域名上下文 | Share 公开上下文与设置 |

协议细节(签名、错误契约、隧道生命周期)→ [协议文档](docs/architecture/protocol.md)
</details>

<details>
<summary><strong>运维细节</strong>(升级 / Turso / DNS+TLS / 通知 / 事故,点击展开)</summary>

- **升级**:进度面板固定高度、刷新可恢复;准备/下载/校验可中断,安装重启不可中断 → [升级与故障恢复](docs/operations/router-upgrade-progress-and-cancellation.md)
- **Settings**:`.env` 是唯一权威来源,revision 化三段式 API(GET/validate/PATCH + `expectedRevision` 原子替换);Secret 永不返回明文;部署层字段须改 `.env` 重启;并发冲突返回 `SETTINGS_REVISION_CONFLICT`。字段契约守卫:`cargo test admin::settings` + `cd frontend && npm run audit:settings-i18n && npm run audit:settings-contract`
- **统一入口 DNS/TLS**:`api.<TUNNEL_DOMAIN>` 需要泛域名或单独证书覆盖
- **Share 请求六阶段边界**:请求体/响应头/首业务事件/业务空闲/下游背压/绝对生存;10s 看门狗按 lease 幂等回收,绝不重启 Router;兜底 `POST /v1/admin/proxy/share-requests/force-release`
- **Turso 模式**:Embedded Replica 本地读写 + 周期同步;metrics 库永远本地
- **通知**:用户侧邮件/Telegram/Bark;运维侧独立 Telegram+Bark 渠道;critical 事故指数退避提醒至 24h 上限
- **FD 与连接**:进程 FD 软上限一半为 HTTP 配额上限;生产建议 systemd `LimitNOFILE`
</details>

## 文档导航

| 文档 | 内容 |
|---|---|
| [docs/README.md](docs/README.md) | 全部文档索引 |
| [架构文档](docs/architecture/overview.md) | 架构与实现现状 |
| [Token 市场](docs/architecture/token-market.md) | 开通、升级盘点、准入、调度、结算、争议与停单 |
| [协议文档](docs/architecture/protocol.md) | Client/Router 接口契约(14 章) |
| [迁移历史](docs/architecture/migration-history.md) | 改名与退役功能编年 |
| [UI 回归清单](docs/ui/ui-test-plan.md) | 手动验收 |
