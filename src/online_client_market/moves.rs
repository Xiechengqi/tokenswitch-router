//! Durable tenant moves. Only typed receipts and fixed failure codes cross the
//! database boundary. The portable body exists only in the worker's memory.
use super::*;
use crate::store::{client_web_sessions::WORKSPACE_ACCESS, move_targets};
use axum::{
    body::{Body, Bytes, to_bytes},
    extract::DefaultBodyLimit,
    http::Request,
};
use futures_util::{StreamExt, stream};
use std::time::Duration as Delay;

const LIMIT: usize = 8 * 1024 * 1024;
type ResultOf<T> = Result<T, AppError>;
pub(super) fn routes() -> Router<ServerState> {
    Router::new()
        .route("/v1/client-market/online/moves", get(list))
        .route("/v1/client-market/online/leases/:id/move", post(start))
        .route(
            "/v1/client-market/online/leases/:id/import",
            post(upload).layer(DefaultBodyLimit::max(LIMIT)),
        )
        .route("/v1/client-market/online/moves/:id/cancel", post(cancel))
}

fn reject(code: &'static str) -> AppError {
    AppError::Coded {
        status: StatusCode::CONFLICT,
        code,
        message: code.into(),
        details: Value::Null,
    }
}

#[derive(Deserialize, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Capability {
    #[serde(default)]
    workspace_move_v1: bool,
    #[serde(default)]
    move_accounts: usize,
    #[serde(default)]
    move_providers: usize,
    #[serde(default)]
    move_shares: usize,
    #[serde(skip_serializing)]
    running_lease: Option<String>,
    #[serde(default, skip_serializing)]
    fenced: bool,
    #[serde(default, skip_serializing)]
    switching: bool,
}

async fn capability(s: &ServerState, lease: &str, installation: &str) -> Option<Capability> {
    let cap: Capability = control(s, installation, "/_ctl/market/status", json!({}), 4)
        .await
        .ok()?;
    (cap.running_lease.as_deref() == Some(lease) && !cap.fenced && !cap.switching).then_some(cap)
}

fn check_capabilities(old: Option<&Capability>, new: &Capability) -> ResultOf<()> {
    if !new.workspace_move_v1 || old.is_some_and(|v| !v.workspace_move_v1) {
        return Err(reject("move_upgrade"));
    }
    if new.move_accounts != 0 || new.move_shares != 0 || new.move_providers != 0 {
        return Err(reject("move_not_empty"));
    }
    if old.is_some_and(|v| v.move_providers == 0 && v.move_accounts == 0) {
        return Err(reject("move_empty"));
    }
    Ok(())
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    shares: Vec<Mapping>,
    relogin: Vec<usize>,
    #[serde(default)]
    routes: usize,
    #[serde(default)]
    keys: usize,
    #[serde(default)]
    bound: Vec<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Mapping {
    old_id: String,
    new_id: String,
    old_slug: String,
    new_slug: String,
    reauthorize: bool,
    /// The Router never saw this Share, so nothing was pointed at it.
    #[serde(default)]
    pending: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Source {
    version: u32,
    lease_id: String,
    shares: Vec<SourceShare>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SourceShare {
    old_id: String,
    slug: String,
}

fn source(bytes: &[u8]) -> ResultOf<Source> {
    if bytes.len() > LIMIT {
        return Err(reject("move_too_large"));
    }
    serde_json::from_slice::<Source>(bytes)
        .ok()
        .filter(|data| data.version == 1 && Uuid::parse_str(&data.lease_id).is_ok())
        .ok_or_else(|| reject("move_invalid"))
}

fn bound(c: &Connection, lease: &str, share: &str) -> ResultOf<bool> {
    Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM online_client_share_bindings WHERE lease_id=?1 AND share_id=?2)",params![lease,share],|r|r.get(0))?)
}

const MAX_SHARES: usize = 500;

/// A Share the Router never saw may still move. Only bound ones are redirected.
fn named(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn check_source(old: &str, data: &Source) -> ResultOf<()> {
    if data.lease_id != old {
        return Err(reject("move_invalid"));
    }
    if data.shares.len() > MAX_SHARES
        || data
            .shares
            .iter()
            .any(|s| !named(&s.old_id) || crate::namespace::normalize_share_slug(&s.slug).is_err())
    {
        return Err(reject("move_invalid"));
    }
    Ok(())
}

fn live(c: &Connection, id: &str, buyer: &str) -> ResultOf<Option<String>> {
    Ok(c.query_row(&format!("SELECT r.installation_id FROM online_client_leases r JOIN online_client_listings l USING(installation_id)
        JOIN public_hosts p ON p.label=r.alias AND p.subject_id=r.id WHERE r.id=?1 AND r.buyer_id=?2 AND {WORKSPACE_ACCESS}"),
        params![id,buyer],|r|r.get(0)).optional()?)
}

// A missing host or a grant awaiting renewal can recover. Only a lease
// cutoff transfers responsibility for the workspace to normal lease cleanup.
fn ended(c: &Connection, id: &str, buyer: &str) -> ResultOf<bool> {
    Ok(c.query_row("SELECT cutoff_at IS NOT NULL OR released_at IS NOT NULL OR state IN ('ending','cleaning','released')
        FROM online_client_leases WHERE id=?1 AND buyer_id=?2", params![id,buyer], |r| r.get(0))?)
}

// The destination may have used the logins, so the old Client waits until that
// workspace is gone. A Client out of reach deletes it itself once the grant ends.
fn cleaned(c: &Connection, id: &str) -> ResultOf<bool> {
    Ok(c.query_row(
        "SELECT released_at IS NOT NULL OR (cutoff_at IS NOT NULL AND grant_until<unixepoch()-3600)
        FROM online_client_leases WHERE id=?1",
        params![id],
        |r| r.get(0),
    )?)
}

fn eligible(
    c: &Connection,
    buyer: &str,
    old: &str,
    new: &str,
    backup: bool,
) -> ResultOf<(Option<String>, String)> {
    if old == new {
        return Err(reject("move_invalid"));
    }
    let target = live(c, new, buyer)?.ok_or_else(missing)?;
    let from = if backup {
        let released:bool=c.query_row("SELECT state='released' AND released_at IS NOT NULL FROM online_client_leases WHERE id=?1 AND buyer_id=?2",
            params![old,buyer],|r|r.get(0)).optional()?.ok_or_else(missing)?;
        if !released {
            return Err(reject("move_live"));
        }
        None
    } else {
        Some(live(c, old, buyer)?.ok_or_else(missing)?)
    };
    let busy: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM online_client_moves WHERE
        (finished_at IS NULL AND (old_lease_id IN (?1,?2) OR new_lease_id IN (?1,?2)))
        OR (state='completed' AND old_lease_id IN (?1,?2)
            AND EXISTS(SELECT 1 FROM online_client_leases n WHERE n.id=new_lease_id AND n.released_at IS NULL)))",
        params![old, new],
        |r| r.get(0),
    )?;
    if busy {
        return Err(reject("move_busy"));
    }
    Ok((from, target))
}

async fn list(
    State(s): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<ListQuery>,
) -> Reply {
    let buyer = actor(&s, &headers).await?;
    let (jobs, leases) = {
        let c = s.store.conn.lock().await;
        let mut stmt=c.prepare("SELECT m.id,m.old_lease_id,m.new_lease_id,m.state,m.error_code,m.receipt_json,m.from_backup,
            coalesce(a.host_label,a.alias),coalesce(b.host_label,b.alias)
            FROM online_client_moves m JOIN online_client_leases a ON a.id=m.old_lease_id AND a.buyer_id=m.buyer_id
            JOIN online_client_leases b ON b.id=m.new_lease_id AND b.buyer_id=m.buyer_id
            WHERE m.buyer_id=?1 AND (a.released_at IS NULL OR b.released_at IS NULL)
            ORDER BY m.created_at DESC,m.rowid DESC")?;
        let jobs=stmt.query_map(params![buyer.user_id],|r|{
            let old:String=r.get(7)?;
            let new:String=r.get(8)?;
            let receipt=r.get::<_,Option<String>>(5)?.and_then(|v|serde_json::from_str::<Receipt>(&v).ok());
            let mut job=json!({"id":r.get::<_,String>(0)?,"oldLeaseId":r.get::<_,String>(1)?,"newLeaseId":r.get::<_,String>(2)?,
                "state":r.get::<_,String>(3)?,"error":r.get::<_,Option<String>>(4)?,"backup":r.get::<_,bool>(6)?,"old":old,"new":new});
            if let Some(receipt)=receipt.filter(|_|job["state"]=="completed"){
                job["result"]=json!({"routes":receipt.routes,"keys":receipt.keys,"relogin":receipt.relogin,"bound":receipt.bound,
                    "shares":receipt.shares.iter().map(|v|json!({"old":s.config.tunnel_url(&format!("{}--{old}",v.old_slug)),
                        "new":s.config.tunnel_url(&format!("{}--{new}",v.new_slug)),"reauthorize":v.reauthorize,"pending":v.pending})).collect::<Vec<_>>()});
            }
            Ok(job)
        })?.collect::<crate::db::Result<Vec<_>>>()?;
        let leases = if q.progress {
            vec![]
        } else {
            let mut stmt = c.prepare(&format!(
                "SELECT r.id,r.installation_id FROM online_client_leases r
                JOIN online_client_listings l USING(installation_id)
                JOIN public_hosts p ON p.label=r.alias AND p.subject_id=r.id
                WHERE r.buyer_id=?1 AND {WORKSPACE_ACCESS}"
            ))?;
            stmt.query_map(params![buyer.user_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<crate::db::Result<Vec<_>>>()?
        };
        (jobs, leases)
    };
    let server = &s;
    let capabilities = stream::iter(leases)
        .map(|(lease, id)| async move {
            let cap = capability(server, &lease, &id).await;
            (lease, cap)
        })
        .buffer_unordered(6)
        .collect::<HashMap<_, _>>()
        .await;
    Ok(Json(json!({"moves":jobs,"clients":capabilities})))
}

#[derive(Deserialize)]
pub(super) struct ListQuery {
    #[serde(default)]
    progress: bool,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Start {
    old_lease_id: String,
}

async fn start(
    State(s): State<ServerState>,
    headers: HeaderMap,
    Path(new): Path<String>,
    Json(input): Json<Start>,
) -> Reply {
    begin(s, headers, new, input.old_lease_id, None).await
}
async fn upload(
    State(s): State<ServerState>,
    headers: HeaderMap,
    Path(new): Path<String>,
    body: Bytes,
) -> Reply {
    let old = source(&body)?.lease_id;
    begin(s, headers, new, old, Some(body)).await
}

async fn begin(
    s: ServerState,
    headers: HeaderMap,
    new: String,
    old: String,
    body: Option<Bytes>,
) -> Reply {
    let buyer = actor(&s, &headers).await?;
    let backup = body.is_some();
    let (from, to) = eligible(
        &*s.store.conn.lock().await,
        &buyer.user_id,
        &old,
        &new,
        backup,
    )?;
    let target = capability(&s, &new, &to)
        .await
        .ok_or_else(|| reject("move_offline"))?;
    let origin = if let Some(id) = from {
        Some(
            capability(&s, &old, &id)
                .await
                .ok_or_else(|| reject("move_offline"))?,
        )
    } else {
        None
    };
    check_capabilities(origin.as_ref(), &target)?;
    let id = Uuid::new_v4().to_string();
    {
        let c = s.store.conn.lock().await;
        let tx = c.transaction()?;
        crate::market_finance_auth::require_live_session_tx(&tx, &buyer, &Utc::now().to_rfc3339())?;
        eligible(&tx, &buyer.user_id, &old, &new, backup)?;
        if let Some(data) = &body {
            check_source(&old, &source(data)?)?
        }
        idle::touch_tx(&tx, &old, &buyer.user_id, stamp())?;
        idle::touch_tx(&tx, &new, &buyer.user_id, stamp())?;
        tx.execute("INSERT INTO online_client_moves(id,buyer_id,old_lease_id,new_lease_id,from_backup,state,created_at,next_attempt)
            VALUES(?1,?2,?3,?4,?5,?6,unixepoch(),unixepoch()+90)",
            params![id,buyer.user_id,old,new,backup,if backup {"importing"}else{"holding"}])?;
        tx.commit()?;
    }
    spawn(s, id.clone(), body);
    Ok(Json(json!({"id":id})))
}

async fn cancel(State(s): State<ServerState>, headers: HeaderMap, Path(id): Path<String>) -> Reply {
    let buyer = actor(&s, &headers).await?;
    let changed = cancel_tx(&*s.store.conn.lock().await, &id, &buyer.user_id)?;
    if changed == 0 {
        return Err(reject("move_busy"));
    }
    spawn(s, id, None);
    Ok(Json(json!({"ok":true})))
}

// An in-process extension cannot be supplied by the tenant or a public HTTP
// client. Recheck the lease window on every admission, including queue retries.
#[derive(Clone)]
pub(crate) struct Window {
    lease: String,
    buyer: String,
    id: String,
    state: String,
}
impl Window {
    pub(crate) async fn principal(
        &self,
        s: &ServerState,
        lease: Option<&str>,
        label: &str,
    ) -> ResultOf<String> {
        if lease != Some(&self.lease) {
            return Err(missing());
        }
        let (subdomain, email) = s.store.move_window_target(&self.lease, &self.buyer).await?;
        let valid:bool=s.store.conn.lock().await.query_row("SELECT EXISTS(SELECT 1 FROM online_client_moves WHERE id=?1 AND buyer_id=?2 AND state=?3
            AND finished_at IS NULL AND (?4=new_lease_id OR (from_backup=0 AND ?4=old_lease_id)))",
            params![self.id,self.buyer,self.state,self.lease],|r|r.get(0))?;
        if !valid || subdomain != label {
            return Err(missing());
        }
        Ok(email)
    }
}

struct Job {
    id: String,
    buyer: String,
    old: String,
    new: String,
    backup: bool,
    state: String,
    error: Option<String>,
    receipt: Option<String>,
    /// The new Client has run long enough without all its Shares arriving.
    late: bool,
}

impl Job {
    fn get(c: &Connection, id: &str) -> ResultOf<Option<Self>> {
        Ok(c.query_row(
            "SELECT id,buyer_id,old_lease_id,new_lease_id,from_backup,state,error_code,receipt_json,
                coalesce(activated_at<=unixepoch()-600,0)
            FROM online_client_moves WHERE id=?1 AND finished_at IS NULL",
            params![id],
            |r| {
                Ok(Self {
                    id: r.get(0)?,
                    buyer: r.get(1)?,
                    old: r.get(2)?,
                    new: r.get(3)?,
                    backup: r.get(4)?,
                    state: r.get(5)?,
                    error: r.get(6)?,
                    receipt: r.get(7)?,
                    late: r.get(8)?,
                })
            },
        )
        .optional()?)
    }

    fn destination_ended(&self, c: &Connection) -> ResultOf<bool> {
        if matches!(self.state.as_str(), "activating" | "syncing") && !cleaned(c, &self.new)? {
            return Ok(false);
        }
        self.advance(c, "restoring", Some("move_ended"), None)
    }

    fn advance(
        &self,
        c: &Connection,
        next: &str,
        error: Option<&str>,
        receipt: Option<&Receipt>,
    ) -> ResultOf<bool> {
        let changed=c.execute("UPDATE online_client_moves SET state=?3,error_code=?4,receipt_json=coalesce(?5,receipt_json),
            held_at=CASE WHEN ?3='importing' AND from_backup=0 THEN coalesce(held_at,unixepoch()) ELSE held_at END,
            imported_at=CASE WHEN ?3='activating' THEN unixepoch() ELSE imported_at END,
            activated_at=CASE WHEN ?3='syncing' THEN unixepoch() ELSE activated_at END,
            restored_at=CASE WHEN ?3='cleanup' THEN unixepoch() ELSE restored_at END,
            finished_at=CASE WHEN ?3 IN ('failed','completed','cancelled') THEN unixepoch() END,
            next_attempt=unixepoch()+CASE WHEN ?3='retrying' THEN 5 ELSE 90 END
            WHERE id=?1 AND state=?2 AND finished_at IS NULL",
            params![self.id,self.state,next,error,receipt.map(|v|json!(v).to_string())])?;
        Ok(changed == 1)
    }

    async fn send(&self, s: &ServerState, lease: &str, op: &str, body: Bytes) -> Outcome {
        let Ok((label, _)) = s.store.move_window_target(lease, &self.buyer).await else {
            return Outcome::Unknown;
        };
        let Ok(url) = url::Url::parse(&s.config.tunnel_url(&label)) else {
            return Outcome::Unknown;
        };
        let activate = op == "activate";
        let action = if activate { "import" } else { op };
        let path = format!(
            "/web-api/market/move/{action}?moveId={}&leaseId={lease}&activate={activate}",
            self.id
        );
        let Ok(req) = Request::post(path)
            .extension(Window {
                lease: lease.to_owned(),
                buyer: self.buyer.clone(),
                id: self.id.clone(),
                state: self.state.clone(),
            })
            .header(
                "host",
                &url[url::Position::BeforeHost..url::Position::AfterPort],
            )
            .header("content-type", "application/json")
            .body(Body::from(body))
        else {
            return Outcome::Unknown;
        };
        let call = async {
            let peer = ConnectInfo(std::net::SocketAddr::from(([127, 0, 0, 1], 0)));
            let response = crate::proxy::proxy_handler(State(s.clone()), peer, req).await;
            let status = response.status();
            let Ok(bytes) = to_bytes(response.into_body(), LIMIT).await else {
                return Outcome::Unknown;
            };
            if s.store
                .move_window_target(lease, &self.buyer)
                .await
                .is_err()
            {
                return Outcome::Unknown;
            }
            classify(status, bytes)
        };
        tokio::time::timeout(Delay::from_secs(75), call)
            .await
            .unwrap_or(Outcome::Unknown)
    }
}

enum Outcome {
    Ok(Bytes),
    Refused(&'static str),
    Unknown,
}
fn classify(status: StatusCode, bytes: Bytes) -> Outcome {
    if status == StatusCode::OK {
        return Outcome::Ok(bytes);
    }
    if status == StatusCode::CONFLICT
        && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
    {
        for code in [
            "move_too_large",
            "move_invalid",
            "move_not_empty",
            "move_busy",
            "move_missing",
            "move_cancelled",
            "move_ended",
            "move_changed",
        ] {
            if v["code"] == code {
                return Outcome::Refused(code);
            }
        }
    }
    Outcome::Unknown
}

fn import_result(c: &Connection, job: &Job, result: Outcome) -> ResultOf<bool> {
    match result {
        Outcome::Refused(code) => job.advance(c, "restoring", Some(code), None),
        Outcome::Ok(bytes) => {
            // Never persist an arbitrary Client reply, even on HTTP 200.
            let Ok(mut receipt) = serde_json::from_slice::<Receipt>(&bytes) else {
                return job.advance(c, "retrying", None, None).map(|_| false);
            };
            receipt.bound.clear();
            receipt.keys = 0;
            receipt.routes = 0;
            let mut prior = std::collections::HashSet::new();
            let mut fresh = std::collections::HashSet::new();
            if receipt.shares.len() > MAX_SHARES || receipt.relogin.len() > 5000 {
                return job.advance(c, "restoring", Some("move_invalid"), None);
            }
            for v in &mut receipt.shares {
                v.pending = false;
                if !named(&v.old_id)
                    || !prior.insert(v.old_id.clone())
                    || !fresh.insert(v.new_id.clone())
                    || !v
                        .new_id
                        .strip_prefix("share-")
                        .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    || crate::namespace::normalize_share_slug(&v.old_slug).is_err()
                    || crate::namespace::normalize_share_slug(&v.new_slug).is_err()
                {
                    return job.advance(c, "restoring", Some("move_invalid"), None);
                }
            }
            job.advance(c, "activating", None, Some(&receipt))
        }
        Outcome::Unknown => job.advance(c, "retrying", None, None).map(|_| false),
    }
}

// The cancellation boundary is the durable transition to activating. Prior
// imports are fenced on disk. After that point the old login stays stopped.
fn finish(c: &Connection, job: &Job) -> ResultOf<Option<move_targets::Updates>> {
    let tx = c.transaction()?;
    let mut receipt: Receipt = serde_json::from_str(job.receipt.as_deref().unwrap_or_default())
        .map_err(|_| reject("move_invalid"))?;
    if live(&tx, &job.new, &job.buyer)?.is_none() {
        return Ok(None);
    }
    let mut map = HashMap::new();
    for link in &mut receipt.shares {
        let address: Option<String> = tx.query_row("SELECT s.subdomain FROM online_client_share_bindings b JOIN shares s USING(share_id)
            JOIN online_client_leases r ON r.id=b.lease_id AND r.installation_id=s.installation_id
            WHERE b.lease_id=?1 AND r.buyer_id=?2 AND b.share_id=?3 AND substr(s.subdomain,-length(r.name)-2)='--'||r.name
            AND NOT EXISTS(SELECT 1 FROM public_hosts h WHERE h.label=s.subdomain AND h.subject_id!=s.share_id)"
                .replace("r.name", "coalesce(r.host_label,r.alias)").as_str(),
            params![job.new,job.buyer,link.new_id],|r|r.get(0)).optional()?;
        // The tenant may rename or delete a Share as soon as the Client is live.
        // Neither that nor a refused name may keep the move open for ever.
        match address.as_deref().and_then(|a| a.split_once("--")) {
            Some((slug, _)) => link.new_slug = slug.to_owned(),
            None if job.late => {
                link.pending = true;
                continue;
            }
            None => return Ok(None),
        }
        if bound(&tx, &job.old, &link.old_id)? {
            map.insert(link.old_id.clone(), link.new_id.clone());
        }
    }
    let changes = move_targets::redirect(&tx, &job.buyer, &map)?;
    receipt.bound = changes.bound.clone();
    receipt.routes = changes.routes;
    receipt.keys = changes.keys;
    if !job.advance(&tx, "completed", None, Some(&receipt))? {
        return Ok(None);
    }
    tx.commit()?;
    Ok(Some(changes))
}

fn spawn(s: ServerState, id: String, body: Option<Bytes>) {
    tokio::spawn(async move {
        // A failed database operation leaves the last durable step retryable.
        if drive(&s, &id, body).await.is_err() {
            tracing::warn!("Client move deferred");
        }
    });
}

pub(super) async fn resume_due(s: &ServerState) {
    let jobs=async {
        let c=s.store.conn.lock().await;
        let mut stmt=c.prepare("SELECT id FROM online_client_moves WHERE finished_at IS NULL AND next_attempt<=unixepoch() ORDER BY next_attempt LIMIT 8")?;
        let ids=stmt.query_map([],|r|r.get::<_,String>(0))?.collect::<crate::db::Result<Vec<_>>>()?;
        for id in ids{
            if c.execute("UPDATE online_client_moves SET next_attempt=unixepoch()+90 WHERE id=?1 AND next_attempt<=unixepoch()",params![id])?==1{
                spawn(s.clone(),id,None);
            }
        }
        Ok::<_,AppError>(())
    }.await;
    if jobs.is_err() {
        tracing::warn!("Client move queue unavailable")
    }
}

pub(crate) async fn drive(s: &ServerState, id: &str, mut data: Option<Bytes>) -> ResultOf<()> {
    loop {
        let (job, old_ended, new_ended) = {
            let c = s.store.conn.lock().await;
            let Some(job) = Job::get(&c, id)? else {
                return Ok(());
            };
            let old = job.backup || ended(&c, &job.old, &job.buyer)?;
            let new = ended(&c, &job.new, &job.buyer)?;
            (job, old, new)
        };
        let mut again = false;
        let mut delay = 5;
        match job.state.as_str() {
            "restoring" => {
                if old_ended
                    || matches!(
                        job.send(s, &job.old, "release", Bytes::new()).await,
                        Outcome::Ok(_)
                    )
                {
                    again = job.advance(
                        &*s.store.conn.lock().await,
                        "cleanup",
                        job.error.as_deref(),
                        None,
                    )?;
                }
            }
            "cleanup" => {
                if new_ended
                    || matches!(
                        job.send(s, &job.new, "release", Bytes::new()).await,
                        Outcome::Ok(_)
                    )
                {
                    let terminal = if job.error.as_deref() == Some("move_cancelled") {
                        "cancelled"
                    } else {
                        "failed"
                    };
                    job.advance(
                        &*s.store.conn.lock().await,
                        terminal,
                        job.error.as_deref(),
                        None,
                    )?;
                    return Ok(());
                }
            }
            _ if new_ended => {
                again = job.destination_ended(&*s.store.conn.lock().await)?;
                delay = 60;
            }
            "holding" => {
                let response = if !old_ended {
                    job.send(s, &job.old, "hold", Bytes::new()).await
                } else {
                    Outcome::Refused("move_ended")
                };
                let c = s.store.conn.lock().await;
                match response {
                    Outcome::Ok(bytes)
                        if source(&bytes)
                            .and_then(|v| check_source(&job.old, &v))
                            .is_ok() =>
                    {
                        data = Some(bytes);
                        again = job.advance(&c, "importing", None, None)?;
                    }
                    other => {
                        let code = match other {
                            Outcome::Refused(code) => code,
                            Outcome::Ok(_) => "move_invalid",
                            _ => "move_offline",
                        };
                        again = job.advance(&c, "restoring", Some(code), None)?;
                    }
                }
            }
            "importing" | "retrying" => {
                let probing = data.is_none();
                let result = job
                    .send(s, &job.new, "import", data.take().unwrap_or_default())
                    .await;
                let c = s.store.conn.lock().await;
                if probing
                    && matches!(result, Outcome::Refused("move_missing"))
                    && !job.backup
                    && !old_ended
                {
                    again = job.advance(&c, "holding", None, None)?;
                } else {
                    again = import_result(&c, &job, result)?;
                }
            }
            "activating" => {
                let outcome = job.send(s, &job.new, "activate", Bytes::new()).await;
                let c = s.store.conn.lock().await;
                match outcome {
                    Outcome::Ok(bytes) if serde_json::from_slice::<Receipt>(&bytes).is_ok() => {
                        again = job.advance(&c, "syncing", None, None)?;
                    }
                    // An activated Client always replays its receipt. Only an
                    // explicit empty workspace or cancellation proves no login is active.
                    Outcome::Refused(code @ ("move_missing" | "move_cancelled")) => {
                        again = job.advance(&c, "restoring", Some(code), None)?;
                    }
                    _ => {}
                }
            }
            "syncing" => {
                let c = s.store.conn.lock().await;
                if let Some(changes) = finish(&c, &job)? {
                    changes.publish(&s.store, &job.buyer);
                    return Ok(());
                }
                delay = 2;
            }
            _ => return Ok(()),
        }
        if !again {
            s.store.conn.lock().await.execute("UPDATE online_client_moves SET next_attempt=unixepoch()+?3 WHERE id=?1 AND state=?2 AND finished_at IS NULL",params![id,job.state,delay])?;
            return Ok(());
        }
    }
}

fn cancel_tx(c: &Connection, id: &str, buyer: &str) -> ResultOf<usize> {
    Ok(c.execute("UPDATE online_client_moves SET state='restoring',error_code='move_cancelled',next_attempt=unixepoch()+90
        WHERE id=?1 AND buyer_id=?2 AND state IN ('holding','importing','retrying')",params![id,buyer])?)
}

#[cfg(test)]
mod tests;
