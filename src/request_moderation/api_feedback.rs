//! Separate from counted violations, including after manual review.
use super::*;
use crate::db::params;

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Filter {
    cursor: Option<i64>,
    kind: Option<String>,
    review: Option<String>,
    user_id: Option<String>,
}

fn page(conn: &Connection, q: &Filter, now: i64) -> Result<Value, AppError> {
    let cutoff = now - mstore::VIOLATION_WINDOW_MS;
    // The busiest accounts often occupy an entire page. Compute each
    // 30-day count once per distinct key while holding the shared DB lock.
    let mut stmt = conn.prepare(
        "WITH visible AS (
            SELECT * FROM request_moderation_feedback
            WHERE created_ms>?1 AND id<?2 AND (?3 IS NULL OR kind=?3)
              AND (?4 IS NULL OR review=?4) AND (?5 IS NULL OR user_id=?5)
            ORDER BY id DESC LIMIT 51
         ), repeats AS (
            SELECT k.user_id,k.content_tag,
                (SELECT count(*) FROM request_moderation_feedback s WHERE s.user_id=k.user_id
                 AND s.content_tag=k.content_tag AND s.created_ms>?1 AND s.review!='dismissed') AS n
            FROM visible k WHERE k.content_tag IS NOT NULL GROUP BY k.user_id,k.content_tag
         ), rejections AS (
            SELECT k.user_id,
                (SELECT count(*) FROM request_moderation_feedback s WHERE s.user_id=k.user_id
                 AND s.created_ms>?1 AND s.review!='dismissed' AND s.kind='request_policy_rejected') AS n
            FROM visible k GROUP BY k.user_id
         )
         SELECT f.id,f.request_id,f.user_id,f.attempt_id,f.share_id,f.ingress,f.kind,f.reason,f.created_ms,
                f.review,f.version,f.cooldown_until_ms,f.session_tag IS NOT NULL,
                coalesce(r.n,0),u.n,e.id,e.category,
                f.policy_revision=(SELECT revision FROM request_moderation_settings WHERE id=1)
         FROM visible f JOIN rejections u ON u.user_id=f.user_id
         LEFT JOIN repeats r ON r.user_id=f.user_id AND r.content_tag=f.content_tag
         LEFT JOIN request_moderation_events e ON e.request_id=f.request_id
         ORDER BY f.id DESC")?;
    let mut rows=stmt.query_map(params![cutoff,q.cursor.unwrap_or(i64::MAX),q.kind,q.review,q.user_id],|r|{
        let until=r.get::<_,Option<i64>>(11)?;
        Ok(json!({"id":r.get::<_,i64>(0)?,"requestId":r.get::<_,String>(1)?,"userId":r.get::<_,String>(2)?,
            "attemptId":r.get::<_,Option<String>>(3)?,"shareId":r.get::<_,String>(4)?,"ingress":r.get::<_,String>(5)?,
            "kind":r.get::<_,String>(6)?,"reason":r.get::<_,String>(7)?,"createdMs":r.get::<_,i64>(8)?,
            "review":r.get::<_,String>(9)?,"version":r.get::<_,i64>(10)?,
            "cooldownUntilMs":until.filter(|t| *t>now && r.get::<_,Option<i64>>(17).ok().flatten()==Some(1)),
            "hasSession":r.get::<_,bool>(12)?,"repeats":r.get::<_,i64>(13)?,"rejections":r.get::<_,i64>(14)?,
            "eventId":r.get::<_,Option<i64>>(15)?,"category":r.get::<_,Option<String>>(16)?}))
    })?.collect::<crate::db::Result<Vec<Value>>>()?;
    let next = (rows.len() > 50).then(|| rows[49]["id"].clone());
    rows.truncate(50);
    let totals=conn.query_row(
        "SELECT count(*),count(DISTINCT user_id),count(*) FILTER(WHERE kind='request_policy_rejected' AND review!='dismissed'),
            count(*) FILTER(WHERE review='appealed'),count(*) FILTER(WHERE review='confirmed')
         FROM request_moderation_feedback WHERE created_ms>?1",
        params![cutoff], |r|Ok(json!({"total":r.get::<_,i64>(0)?,"users":r.get::<_,i64>(1)?,
            "rejections":r.get::<_,i64>(2)?,"appealed":r.get::<_,i64>(3)?,"confirmed":r.get::<_,i64>(4)?})))?;
    let mut stmt=conn.prepare(
        "SELECT user_id,count(*),count(DISTINCT created_ms/86400000),count(DISTINCT share_id)
         FROM request_moderation_feedback WHERE created_ms>?1 AND kind='request_policy_rejected' AND review!='dismissed'
         GROUP BY user_id HAVING count(*)>=3 ORDER BY count(*) DESC,user_id LIMIT 10")?;
    let recurring = stmt
        .query_map(params![cutoff], |r| {
            Ok(json!({"userId":r.get::<_,String>(0)?,
        "requests":r.get::<_,i64>(1)?,"days":r.get::<_,i64>(2)?,"shares":r.get::<_,i64>(3)?}))
        })?
        .collect::<crate::db::Result<Vec<_>>>()?;
    Ok(json!({"items":rows,"nextCursor":next,"summary":totals,"recurring":recurring}))
}

pub(super) async fn list(
    State(state): State<ServerState>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Query(q): Query<Filter>,
) -> Result<impl IntoResponse, AppError> {
    admin(&state, &headers, peer).await?;
    let conn = state.store.conn.lock().await;
    Ok((NO_STORE, Json(page(&conn, &q, now_ms())?)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Review {
    expected_version: i64,
    decision: String,
}

fn apply_review(conn: &Connection, id: i64, review: &Review, now: i64) -> Result<(), AppError> {
    if !matches!(review.decision.as_str(), "confirmed" | "dismissed") {
        return Err(invalid(
            "request_moderation_feedback_decision",
            "invalid feedback decision",
            Value::Null,
        ));
    }
    if conn.execute(
        "UPDATE request_moderation_feedback SET review=?1,version=version+1
         WHERE id=?2 AND version=?3 AND review!='dismissed' AND review!=?1 AND created_ms>?4",
        params![
            review.decision,
            id,
            review.expected_version,
            now - mstore::VIOLATION_WINDOW_MS
        ],
    )? != 1
    {
        return Err(manage::conflict("feedback", review.expected_version));
    }
    if review.decision == "dismissed" {
        // Snapshot the affected windows before changing eligibility. Dropping
        // only the triggering row would let two old hits re-arm a released
        // session on the very next rejection. Keep the review history intact.
        conn.execute(
            "UPDATE request_moderation_feedback SET policy_revision=NULL
             WHERE id IN (
               SELECT hit.id FROM request_moderation_feedback s
               JOIN request_moderation_feedback trigger_row ON trigger_row.user_id=s.user_id
                 AND trigger_row.session_tag=s.session_tag AND trigger_row.policy_revision=s.policy_revision
                 AND trigger_row.created_ms BETWEEN s.created_ms AND s.created_ms+?3
               JOIN request_moderation_feedback hit ON hit.user_id=s.user_id
                 AND hit.session_tag=s.session_tag AND hit.policy_revision=s.policy_revision
                 AND hit.created_ms BETWEEN trigger_row.created_ms-?3 AND trigger_row.created_ms
               WHERE s.id=?2 AND trigger_row.cooldown_until_ms>?1)",
            params![now,id,crate::request_moderation::feedback::WINDOW])?;
    }
    Ok(())
}

pub(super) async fn review(
    State(state): State<ServerState>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<i64>,
    Json(input): Json<Review>,
) -> Result<impl IntoResponse, AppError> {
    let admin = admin(&state, &headers, peer).await?;
    let conn = state.store.conn.lock().await;
    let tx = write_tx(&conn)?;
    apply_review(&tx, id, &input, now_ms())?;
    admin.audit(
        &tx,
        "request_moderation.feedback_review",
        json!({"id":id,"decision":input.decision,"version":input.expected_version}),
    )?;
    commit(tx)?;
    Ok((NO_STORE, Json(json!({"ok":true}))))
}

pub(super) fn own(conn: &Connection, uid: &str, now: i64) -> Result<Vec<Value>, AppError> {
    let mut stmt = conn.prepare(
        "SELECT id,request_id,created_ms,cooldown_until_ms,review,
           policy_revision=(SELECT revision FROM request_moderation_settings WHERE id=1)
         FROM request_moderation_feedback WHERE user_id=?1 AND cooldown_until_ms IS NOT NULL
           AND created_ms>?2 ORDER BY created_ms DESC LIMIT 20",
    )?;
    let items = stmt
        .query_map(params![uid, now - mstore::VIOLATION_WINDOW_MS], |r| {
            let active = r.get::<_, Option<i64>>(5)? == Some(1);
            Ok(
                json!({"id":r.get::<_,i64>(0)?,"requestId":r.get::<_,String>(1)?,
            "createdMs":r.get::<_,i64>(2)?,"untilMs":if active {r.get::<_,i64>(3)?}else{0},
            "review":r.get::<_,String>(4)?}),
            )
        })?
        .collect::<crate::db::Result<Vec<_>>>()?;
    Ok(items)
}

fn request_review(conn: &Connection, uid: &str, id: i64, now: i64) -> Result<(), AppError> {
    if conn.execute(
        "UPDATE request_moderation_feedback SET review='appealed',version=version+1
         WHERE id=?1 AND user_id=?2 AND cooldown_until_ms IS NOT NULL AND review='open' AND created_ms>?3",
        params![id,uid,now-mstore::VIOLATION_WINDOW_MS])?!=1 {
        return Err(not_found("request_moderation_feedback_not_found","No open session restriction",Value::Null));
    }
    Ok(())
}
pub(super) async fn appeal(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, AppError> {
    let session = signed_in(&state, &headers).await?;
    let conn = state.store.conn.lock().await;
    request_review(&conn, &session.user_id, id, now_ms())?;
    Ok((NO_STORE, Json(json!({"ok":true}))))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn appeal_is_private_and_dismissal_releases_the_window() {
        let store = crate::store::AppStore::new_in_memory_for_tests().unwrap();
        let conn = store.conn.lock().await;
        let now = now_ms();
        for id in 1..=3 {
            conn.execute("INSERT INTO request_moderation_feedback
             (request_id,user_id,share_id,ingress,kind,reason,created_ms,session_tag,content_tag,policy_revision,cooldown_until_ms)
             VALUES (?1,'u','s','market','request_policy_rejected','cyber_policy',?2,'private-session','private-content',1,?3)",
                params![id.to_string(),now+id,if id==3{Some(now+300000)}else{None}]).unwrap();
        }
        assert!(request_review(&conn, "other", 3, now).is_err());
        request_review(&conn, "u", 3, now).unwrap();
        assert!(request_review(&conn, "u", 3, now).is_err());
        let view = page(&conn, &Filter::default(), now).unwrap();
        assert_eq!(view["items"][0]["repeats"], 3);
        assert_eq!(view["recurring"][0]["requests"], 3);
        assert_eq!(view["summary"]["appealed"], 1);
        assert!(!view.to_string().contains("private-"));
        assert!(own(&conn, "other", now).unwrap().is_empty());
        assert!(
            apply_review(
                &conn,
                3,
                &Review {
                    decision: "confirmed".into(),
                    expected_version: 1
                },
                now
            )
            .is_err()
        );
        apply_review(
            &conn,
            1,
            &Review {
                decision: "dismissed".into(),
                expected_version: 1,
            },
            now,
        )
        .unwrap();
        assert_eq!(own(&conn, "u", now).unwrap()[0]["untilMs"], 0);
        assert_eq!(conn.query_row(
            "SELECT count(*) FROM request_moderation_feedback WHERE policy_revision IS NOT NULL",
            [], |r| r.get::<_, i64>(0)
        ).unwrap(), 0);
        assert_eq!(
            page(&conn, &Filter::default(), now).unwrap()["summary"]["rejections"],
            2
        );
    }

    #[tokio::test]
    async fn paginated_counts_are_distinct_by_user_and_text_and_ignore_expired_rows() {
        let store = crate::store::AppStore::new_in_memory_for_tests().unwrap();
        let conn = store.conn.lock().await;
        let now = now_ms();
        conn.execute(
            "WITH RECURSIVE ids(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM ids WHERE i<55)
             INSERT INTO request_moderation_feedback
             (request_id,user_id,share_id,ingress,kind,reason,created_ms,content_tag,review)
             SELECT 'req-'||i,CASE WHEN i=55 THEN 'b' ELSE 'a' END,'s','unified',
               'request_policy_rejected','cyber_policy',CASE WHEN i=1 THEN ?1 ELSE ?2 END,
               CASE WHEN i=54 THEN NULL WHEN i=53 THEN 'other' ELSE 'same' END,
               CASE WHEN i=2 THEN 'dismissed' ELSE 'open' END FROM ids",
            params![now - mstore::VIOLATION_WINDOW_MS, now],
        )
        .unwrap();
        let first = page(&conn, &Filter::default(), now).unwrap();
        assert_eq!(first["items"].as_array().unwrap().len(), 50);
        assert_eq!(first["items"][0]["rejections"], 1);
        assert_eq!(first["items"][0]["repeats"], 1);
        assert_eq!(first["items"][1]["repeats"], 0);
        assert_eq!(first["items"][2]["repeats"], 1);
        assert_eq!(first["items"][3]["repeats"], 50);
        assert_eq!(first["items"][3]["rejections"], 52);
        let more = page(
            &conn,
            &Filter {
                cursor: first["nextCursor"].as_i64(),
                user_id: Some("a".into()),
                ..Filter::default()
            },
            now,
        )
        .unwrap();
        assert_eq!(more["items"].as_array().unwrap().len(), 4);
        assert_eq!(more["items"][0]["repeats"], 50);
        assert!(more["nextCursor"].is_null());
        assert!(
            apply_review(
                &conn,
                1,
                &Review {
                    decision: "confirmed".into(),
                    expected_version: 1
                },
                now
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn dismissing_the_trigger_resets_only_its_window() {
        let store = crate::store::AppStore::new_in_memory_for_tests().unwrap();
        let conn = store.conn.lock().await;
        let now = now_ms();
        for (id, user, session, revision, age) in [
            (1, "u", "s", 2, 200),
            (2, "u", "s", 2, 100),
            (3, "u", "s", 2, 0),
            (4, "v", "s", 2, 150),
            (5, "u", "t", 2, 150),
            (6, "u", "s", 1, 150),
            (7, "u", "s", 2, 600001),
        ] {
            conn.execute(
                "INSERT INTO request_moderation_feedback
                 (request_id,user_id,share_id,ingress,kind,reason,created_ms,session_tag,policy_revision,cooldown_until_ms)
                 VALUES (?1,?2,'share','unified','request_policy_rejected','cyber_policy',?3,?4,?5,?6)",
                params![id.to_string(),user,now-age,session,revision,(id==3).then_some(now+300000)]
            ).unwrap();
        }
        apply_review(
            &conn,
            3,
            &Review {
                decision: "dismissed".into(),
                expected_version: 1,
            },
            now,
        )
        .unwrap();
        let (reset, untouched) = conn
            .query_row(
                "SELECT count(*) FILTER(WHERE id<=3 AND policy_revision IS NULL),
                    count(*) FILTER(WHERE id>3 AND policy_revision IS NOT NULL)
             FROM request_moderation_feedback",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .unwrap();
        assert_eq!((reset, untouched), (3, 4));
    }
}
