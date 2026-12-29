//! Called under the same transaction as the move receipt. Publish after commit.
use super::*;

#[derive(Default)]
pub(crate) struct Updates {
    pub routes: usize,
    pub keys: usize,
    pub bound: Vec<String>,
    revision: u64,
    changed: HashSet<String>,
    current: HashSet<(String, String)>,
}

impl Updates {
    pub fn publish(&self, store: &AppStore, user: &str) {
        if self.routes == 0 {
            return;
        }
        store.route_breakers.publish_configuration(
            user,
            self.revision,
            &self.changed,
            &self.current,
        );
        store
            .route_affinity
            .retain_configuration(&self.changed, &self.current);
        store
            .model_route_runtime
            .answers
            .retain_configuration(&self.changed, &self.current);
        store.model_route_runtime.remove_routes(&self.changed);
    }
}

pub(crate) fn redirect(
    c: &Connection,
    user: &str,
    map: &HashMap<String, String>,
) -> Result<Updates, AppError> {
    let mut updates = Updates::default();
    if map.is_empty() {
        return Ok(updates);
    }
    let now = Utc::now().to_rfc3339();
    let replace = |id: &String| map.get(id).unwrap_or(id).clone();
    let mut defaults = Vec::new();
    let mut layers = Vec::new();
    for route in list_user_model_routes(c, user)? {
        let primary = replace(&route.target_share_id);
        let mut seen = HashSet::from([primary.clone()]);
        let candidates = route
            .candidates
            .iter()
            .map(replace)
            .filter(|v| seen.insert(v.clone()))
            .collect::<Vec<_>>();
        if route.target_share_id != primary || route.candidates != candidates {
            updates.routes += 1;
            updates.changed.insert(route.id.clone());
            updates
                .current
                .extend(seen.into_iter().map(|id| (route.id.clone(), id)));
            c.execute("UPDATE user_model_routes SET target_share_id=?1,updated_at=?2 WHERE user_id=?3 AND id=?4",
                params![primary,now,user,route.id])?;
            c.execute(
                "DELETE FROM user_model_route_candidates WHERE route_id=?1",
                params![route.id],
            )?;
            for (idx, id) in candidates.iter().enumerate() {
                c.execute("INSERT INTO user_model_route_candidates(id,route_id,target_share_id,priority,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?5)",
                    params![Uuid::new_v4().to_string(),route.id,id,idx as i64+1,now])?;
            }
        }
        let input = UserModelRouteInput {
            app_type: route.app_type,
            requested_model: route.requested_model,
            strategy: route.strategy,
            target_share_id: primary,
            candidates,
        };
        if route.agent_key.is_empty() {
            defaults.push(input)
        } else {
            layers.push((route.agent_key, input))
        }
    }
    if updates.routes > 0 {
        updates.revision = read_model_routing_revision(c, user)?
            .checked_add(1)
            .ok_or_else(|| AppError::Internal("model routing revision overflow".into()))?;
        c.execute("INSERT INTO user_model_routing_profiles(user_id,revision,created_at,updated_at) VALUES(?1,?2,?3,?3)
            ON CONFLICT(user_id) DO UPDATE SET revision=excluded.revision, updated_at=excluded.updated_at",params![user,updates.revision,now])?;
        let event = model_route_event_json(&defaults, layers, &[])?;
        c.execute("INSERT INTO user_model_route_events(id,user_id,revision,action,routes_json,created_at) VALUES(?1,?2,?3,'replace',?4,?5)",
            params![Uuid::new_v4().to_string(),user,updates.revision,event,now])?;
        c.execute("DELETE FROM user_model_route_events WHERE id IN (SELECT id FROM user_model_route_events WHERE user_id=?1 ORDER BY revision DESC LIMIT -1 OFFSET ?2)",params![user,MAX_USER_MODEL_ROUTE_EVENTS_PER_USER as i64])?;
    }
    let mut stmt=c.prepare("SELECT id,share_ids_json,client_binding IS NOT NULL FROM user_api_tokens WHERE user_id=?1 AND share_ids_json!='[]' AND revoked_at IS NULL")?;
    let keys = stmt
        .query_map(params![user], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
            ))
        })?
        .collect::<crate::db::Result<Vec<_>>>()?;
    for (id, list, bound) in keys {
        let shares: Vec<String> = serde_json::from_str(&list)
            .map_err(|_| AppError::Internal("invalid Share list".into()))?;
        if !shares.iter().any(|s| map.contains_key(s)) {
            continue;
        }
        if bound {
            updates.bound.push(id);
            continue;
        }
        let next = shares.iter().map(replace).collect::<BTreeSet<_>>();
        updates.keys+=c.execute("UPDATE user_api_tokens SET share_ids_json=?1 WHERE id=?2 AND user_id=?3 AND client_binding IS NULL",
            params![serde_json::json!(next).to_string(),id,user])?;
    }
    Ok(updates)
}
