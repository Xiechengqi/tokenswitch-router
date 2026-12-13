//! Owner management of rules, categories and samples. Every write checks the
//! expected revision, records a rule revision where it applies, and bumps
//! the rule-set version so all instances reload.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::CategoryMode;
use super::builtin::BUILTIN_RULES;
use super::rules::{Exclusions, MatchSpec, RuleDef, RuleError, RuleStatus, Tier};
use super::store::{self, DAY_MS, RuleRow};
use crate::db::{Connection, OptionalExtension, params};
use crate::error::AppError;
use crate::market_wallet_policy::db_error;
use axum::http::StatusCode;

pub const MAX_NAME_CHARS: usize = 80;
pub const MAX_NOTE_CHARS: usize = 500;
pub const MAX_CATEGORIES: i64 = 50;
pub const MAX_SAMPLES: i64 = 2000;
pub const MAX_SAMPLE_CHARS: usize = 4000;

pub fn conflict(what: &str, current: i64) -> AppError {
    AppError::Coded {
        status: StatusCode::CONFLICT,
        code: "request_moderation_conflict",
        message: format!("{what} changed; reload before saving"),
        details: serde_json::json!({ "currentRevision": current }),
    }
}

pub fn invalid(code: &'static str, message: impl Into<String>, details: Value) -> AppError {
    AppError::coded_bad_request(code, message.into(), details)
}

pub fn rule_invalid(error: &RuleError) -> AppError {
    invalid(
        "request_moderation_rule_invalid",
        error.to_string(),
        serde_json::json!({ "field": error.field, "message": error.message }),
    )
}

/// A rule as the owner edits it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleDraft {
    pub name: String,
    pub category: String,
    pub tier: Tier,
    #[serde(rename = "match")]
    pub spec: MatchSpec,
    #[serde(default)]
    pub exclusions: Exclusions,
    #[serde(default)]
    pub note: String,
}

fn clean_list(list: &mut Vec<String>) {
    for word in list.iter_mut() {
        *word = word.trim().to_string();
    }
    list.retain(|word| !word.is_empty());
    let mut seen = std::collections::HashSet::new();
    list.retain(|word| seen.insert(word.clone()));
}

impl RuleDraft {
    /// Trims fields and checks the category. Compile on a worker after releasing the database (`id` 0, `key` empty).
    pub fn to_def(&self, conn: &Connection) -> Result<RuleDef, AppError> {
        let name = self.name.trim().to_string();
        if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
            return Err(invalid(
                "request_moderation_rule_invalid",
                "name must be 1-80 characters",
                serde_json::json!({ "field": "name" }),
            ));
        }
        if self.note.chars().count() > MAX_NOTE_CHARS {
            return Err(invalid(
                "request_moderation_rule_invalid",
                "note is too long",
                serde_json::json!({ "field": "note" }),
            ));
        }
        let category = self.category.trim().to_string();
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM request_moderation_categories
                               WHERE key = ?1 AND deleted_ms IS NULL)",
                params![category],
                |row| row.get(0),
            )
            .map_err(db_error("check request moderation category"))?;
        if !exists {
            return Err(invalid(
                "request_moderation_rule_invalid",
                "unknown category",
                serde_json::json!({ "field": "category" }),
            ));
        }
        let mut spec = self.spec.clone();
        match &mut spec {
            MatchSpec::Combo {
                actions, objects, ..
            } => {
                clean_list(actions);
                clean_list(objects);
            }
            MatchSpec::Terms { terms } => clean_list(terms),
            MatchSpec::Regex { pattern } => *pattern = pattern.trim().to_string(),
        }
        let mut exclusions = self.exclusions.clone();
        clean_list(&mut exclusions.terms);
        clean_list(&mut exclusions.patterns);
        let def = RuleDef {
            id: 0,
            key: String::new(),
            name,
            category,
            tier: self.tier,
            status: RuleStatus::Trial,
            revision: 0,
            spec,
            exclusions,
        };
        Ok(def)
    }
}

fn json_of<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "{}".into())
}

/// Writes `row` over the stored rule (by id) and records the revision.
pub fn persist(
    conn: &Connection,
    row: &RuleRow,
    action: &str,
    actor: &str,
    now_ms: i64,
) -> Result<(), AppError> {
    let context = "save request moderation rule";
    if action == "delete" {
        conn.execute("UPDATE request_moderation_rules SET deleted_ms=?1,updated_ms=?1,updated_by=?2,revision=?3 WHERE id=?4",
            params![now_ms,actor,row.def.revision,row.def.id]).map_err(db_error(context))?;
    } else if action == "create" {
        conn.execute(
            "INSERT INTO request_moderation_rules
            (id,key,name,category,tier,status,match_kind,match_json,exclusions_json,note,source,revision,updated_by,created_ms,updated_ms)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'',1,?11,?12,?12)",
            params![row.def.id,row.def.key,row.def.name,row.def.category,row.def.tier.as_str(),row.def.status.as_str(),
            row.def.spec.kind(),json_of(&row.def.spec),json_of(&row.def.exclusions),row.note,actor,now_ms]).map_err(db_error(context))?;
    } else {
        conn.execute(
        "UPDATE request_moderation_rules
         SET name = ?1, category = ?2, tier = ?3, status = ?4, match_kind = ?5, match_json = ?6,
             exclusions_json = ?7, note = ?8, builtin_revision = ?9, builtin_modified = ?10,
             revision = ?11, compile_error = NULL, updated_by = ?12, updated_ms = ?13, live_revision=?15, trial_json=?16
         WHERE id = ?14 AND deleted_ms IS NULL",
        params![
            row.def.name,
            row.def.category,
            row.def.tier.as_str(),
            row.def.status.as_str(),
            row.def.spec.kind(),
            json_of(&row.def.spec),
            json_of(&row.def.exclusions),
            row.note,
            row.builtin_revision,
            row.builtin_modified,
            row.def.revision,
            actor,
            now_ms,
            row.def.id, row.live_revision, row.trial.as_ref().map(json_of)
        ],
    )
    .map_err(db_error(context))?;
    }
    store::insert_revision(conn, row, action, Some(actor), now_ms)?;
    store::bump_ruleset_version(conn)?;
    Ok(())
}

pub enum RuleEdit {
    Save(RuleDraft, bool),
    Status(RuleStatus),
    Restore,
    Adopt,
    Rollback(i64),
    Publish,
    Discard,
    Delete,
}

impl RuleEdit {
    pub fn action(&self, new: bool) -> &'static str {
        match self {
            Self::Save(_, _) if new => "create",
            Self::Save(_, true) => "update_activate",
            Self::Save(_, false) => "update",
            Self::Status(_) => "status",
            Self::Restore => "restore_default",
            Self::Adopt => "adopt_builtin",
            Self::Rollback(_) => "rollback",
            Self::Publish => "publish",
            Self::Discard => "discard",
            Self::Delete => "delete",
        }
    }
}

impl RuleDraft {
    pub fn trial_def(&self, row: &RuleRow) -> RuleDef {
        RuleDef {
            id: row.def.id,
            key: row.def.key.clone(),
            name: self.name.clone(),
            category: self.category.clone(),
            tier: self.tier,
            status: RuleStatus::Trial,
            revision: row.def.revision,
            spec: self.spec.clone(),
            exclusions: self.exclusions.clone(),
        }
    }
}

fn revision_draft(conn: &Connection, id: i64, target: i64) -> Result<RuleDraft, AppError> {
    let raw:String=conn.query_row("SELECT snapshot_json FROM request_moderation_rule_revisions WHERE rule_id=?1 AND revision=?2",
        params![id,target],|r|r.get(0)).optional().map_err(db_error("read rule revision"))?
        .ok_or_else(||AppError::NotFound("revision not found".into()))?;
    let mut snapshot: Value =
        serde_json::from_str(&raw).map_err(|_| AppError::Internal("invalid revision".into()))?;
    let mut draft = if snapshot["trial"].is_object() {
        snapshot["trial"].take()
    } else {
        snapshot
    };
    if let Some(object) = draft.as_object_mut() {
        object.retain(|key, _| {
            matches!(
                key.as_str(),
                "name" | "tier" | "category" | "match" | "exclusions" | "note"
            )
        });
    }
    serde_json::from_value(draft).map_err(|_| AppError::Internal("invalid revision".into()))
}

/// Build a candidate without mutating the current rule. The caller compiles the
/// full candidate before taking the write transaction and checking its version.
pub fn prepare_rule(
    conn: &Connection,
    before: Option<&RuleRow>,
    edit: RuleEdit,
    actor: &str,
    now: i64,
) -> Result<RuleRow, AppError> {
    let invalid_state = || {
        invalid(
            "request_moderation_rule_invalid",
            "invalid rule transition",
            Value::Null,
        )
    };
    let Some(before) = before else {
        let RuleEdit::Save(draft, activate) = edit else {
            return Err(invalid_state());
        };
        let mut def = draft.to_def(conn)?;
        def.id = conn
            .query_row(
                "SELECT COALESCE(MAX(id),0)+1 FROM request_moderation_rules",
                [],
                |r| r.get(0),
            )
            .map_err(db_error("allocate rule id"))?;
        def.key = format!("custom:{}", uuid::Uuid::new_v4().simple());
        def.status = if activate {
            RuleStatus::Active
        } else {
            RuleStatus::Trial
        };
        def.revision = 1;
        return Ok(RuleRow {
            def,
            live_revision: None,
            trial: None,
            note: draft.note.trim().into(),
            source: String::new(),
            builtin_revision: None,
            builtin_modified: false,
            compile_error: None,
            updated_by: Some(actor.into()),
            created_ms: now,
            updated_ms: now,
            parse_error: None,
        });
    };
    let mut row = before.clone();
    row.def.revision += 1;
    row.updated_by = Some(actor.into());
    row.updated_ms = now;
    let shipped = BUILTIN_RULES.iter().find(|b| b.db_key() == row.def.key);
    let (draft, activate) = match edit {
        RuleEdit::Delete => {
            if row.builtin_revision.is_some() {
                return Err(invalid(
                    "request_moderation_builtin_rule",
                    "disable built-in rules instead",
                    Value::Null,
                ));
            }
            return Ok(row);
        }
        RuleEdit::Status(status) => {
            if row.trial.is_some() && status == RuleStatus::Trial {
                return Err(invalid_state());
            }
            row.def.status = status;
            return Ok(row);
        }
        RuleEdit::Discard => {
            if row.trial.take().is_none() {
                return Err(invalid_state());
            }
            return Ok(row);
        }
        RuleEdit::Publish => {
            if row.def.status == RuleStatus::Disabled {
                return Err(invalid_state());
            }
            if row.trial.is_none() && row.def.status == RuleStatus::Trial {
                row.def.status = RuleStatus::Active;
                return Ok(row);
            }
            (row.trial.take().ok_or_else(invalid_state)?, true)
        }
        RuleEdit::Save(draft, activate) => (draft, activate),
        RuleEdit::Rollback(target) => (revision_draft(conn, row.def.id, target)?, false),
        RuleEdit::Restore | RuleEdit::Adopt => {
            let rule = shipped.ok_or_else(invalid_state)?;
            let def = rule.def(row.def.id);
            (
                RuleDraft {
                    name: def.name,
                    category: def.category,
                    tier: def.tier,
                    spec: def.spec,
                    exclusions: def.exclusions,
                    note: rule.note.into(),
                },
                false,
            )
        }
    };
    let def = draft.to_def(conn)?;
    let changed = row.def.spec != def.spec
        || row.def.exclusions != def.exclusions
        || row.def.tier != def.tier
        || row.def.category != def.category;
    // Pausing a rule suspends both definitions. An edit to its draft must not
    // overwrite the version that will resume when the rule is re-enabled.
    if !activate && (row.trial.is_some() || (row.def.status == RuleStatus::Active && changed)) {
        row.live_revision = Some(before.live_revision.unwrap_or(before.def.revision));
        row.trial = Some(RuleDraft {
            name: def.name,
            category: def.category,
            tier: def.tier,
            spec: def.spec,
            exclusions: def.exclusions,
            note: draft.note.trim().into(),
        });
    } else {
        if row.def.status == RuleStatus::Disabled && row.trial.is_some() {
            return Err(invalid_state());
        }
        row.def.name = def.name;
        row.def.category = def.category;
        row.def.tier = def.tier;
        row.def.spec = def.spec;
        row.def.exclusions = def.exclusions;
        row.note = draft.note.trim().into();
        row.trial = None;
        row.live_revision = None;
        if activate && row.def.status != RuleStatus::Disabled {
            row.def.status = RuleStatus::Active;
        }
        if let Some(rule) = shipped {
            let original = rule.def(row.def.id);
            row.builtin_modified = row.def.spec != original.spec
                || row.def.exclusions != original.exclusions
                || row.def.tier != original.tier
                || row.def.category != original.category;
            if !row.builtin_modified {
                row.builtin_revision = Some(rule.revision);
            }
        }
    }
    row.compile_error = None;
    row.parse_error = None;
    Ok(row)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionRow {
    pub revision: i64,
    pub action: String,
    pub snapshot: Value,
    pub actor: Option<String>,
    pub created_ms: i64,
}

pub fn list_revisions(conn: &Connection, id: i64) -> Result<Vec<RevisionRow>, AppError> {
    let context = "list request moderation rule revisions";
    let mut statement = conn
        .prepare(
            "SELECT revision, action, snapshot_json, actor, created_ms
             FROM request_moderation_rule_revisions
             WHERE rule_id = ?1 ORDER BY revision DESC LIMIT 100",
        )
        .map_err(db_error(context))?;
    statement
        .query_map(params![id], |row| {
            let snapshot: String = row.get(2)?;
            Ok(RevisionRow {
                revision: row.get(0)?,
                action: row.get(1)?,
                snapshot: serde_json::from_str(&snapshot).unwrap_or(Value::Null),
                actor: row.get(3)?,
                created_ms: row.get(4)?,
            })
        })
        .map_err(db_error(context))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_error(context))
}

// --------------------------------------------------------------- statistics

#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleStats {
    pub hits7d: i64,
    pub hits30d: i64,
    pub blocks7d: i64,
    pub blocks30d: i64,
    pub events30d: i64,
    pub revoked30d: i64,
    pub counted30d: i64,
    pub observed30d: i64,
    pub related_blocks30d: i64,
    pub appeals30d: i64,
}

impl RuleStats {
    /// Share of the 30-day blocks that were revoked, in percent.
    pub fn revoke_rate(&self) -> i64 {
        if self.blocks30d == 0 {
            0
        } else {
            self.revoked30d * 100 / self.blocks30d
        }
    }
}

/// Per-rule statistics for the last 7 and 30 days. `pending` holds counters
/// not yet flushed. Rule id 0 is the guard model.
pub fn rule_stats(
    conn: &Connection,
    now_ms: i64,
    pending: &[((i64, String), store::DailyCount)],
) -> Result<HashMap<i64, RuleStats>, AppError> {
    let context = "read request moderation rule statistics";
    let day7 = store::day_of(now_ms - 6 * DAY_MS);
    let day30 = store::day_of(now_ms - 29 * DAY_MS);
    let mut stats: HashMap<i64, RuleStats> = HashMap::new();
    let mut add = |rule_id: i64, day: &str, hits: i64| {
        let entry = stats.entry(rule_id).or_default();
        if day >= day30.as_str() {
            entry.hits30d += hits;
        }
        if day >= day7.as_str() {
            entry.hits7d += hits;
        }
    };
    {
        let mut statement = conn
            .prepare(
                "SELECT rule_id, day, hits FROM request_moderation_rule_daily
                 WHERE day >= ?1",
            )
            .map_err(db_error(context))?;
        let rows = statement
            .query_map(params![day30], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(db_error(context))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_error(context))?;
        for (rule_id, day, hits) in rows {
            add(rule_id, &day, hits);
        }
    }
    for ((rule_id, day), count) in pending {
        add(*rule_id, day, count.hits);
    }
    let since = now_ms - 30 * DAY_MS;
    // Numerator and denominator both come from the same committed decisions.
    let mut statement=conn.prepare(
        "SELECT CASE WHEN source='model' THEN 0 ELSE decision_rule_id END AS deciding,
            COUNT(*),SUM(action='blocked'),SUM(action='blocked' AND created_ms>?2),
            SUM(action='blocked' AND revoked_ms IS NOT NULL),SUM(appeal_ms IS NOT NULL),
            SUM(counted=1 AND revoked_ms IS NULL),SUM(action='observed')
         FROM request_moderation_events WHERE created_ms>?1 AND (decision_rule_id IS NOT NULL OR source='model')
         GROUP BY deciding"
    ).map_err(db_error(context))?;
    for row in statement
        .query_map(params![since, now_ms - 7 * DAY_MS], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, i64>(7)?,
            ))
        })
        .map_err(db_error(context))?
    {
        let (id, events, blocks, recent, revoked, appeals, counted, observed) =
            row.map_err(db_error(context))?;
        let entry = stats.entry(id).or_default();
        entry.events30d = events;
        entry.blocks30d = blocks;
        entry.blocks7d = recent;
        entry.revoked30d = revoked;
        entry.appeals30d = appeals;
        entry.counted30d = counted;
        entry.observed30d = observed;
    }
    let mut related=conn.prepare("SELECT h.rule_id,COUNT(DISTINCT h.event_id) FROM request_moderation_event_hits h
        JOIN request_moderation_events e ON e.id=h.event_id WHERE h.created_ms>?1 AND e.action='blocked'
        AND e.decision_rule_id IS NOT h.rule_id GROUP BY h.rule_id").map_err(db_error(context))?;
    for row in related
        .query_map(params![since], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })
        .map_err(db_error(context))?
    {
        let (id, n) = row.map_err(db_error(context))?;
        stats.entry(id).or_default().related_blocks30d = n;
    }
    Ok(stats)
}

// --------------------------------------------------------------- categories

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CategoryDraft {
    pub key: String,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CategoryUpdate {
    pub expected_revision: i64,
    pub name: Option<String>,
    pub mode: Option<CategoryMode>,
    pub model_blockable: Option<bool>,
    pub rule_count_policy: Option<super::CountPolicy>,
    pub model_count_policy: Option<super::CountPolicy>,
}

fn valid_category_key(key: &str) -> bool {
    (1..=40).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

pub fn create_category(
    conn: &Connection,
    draft: &CategoryDraft,
    now_ms: i64,
) -> Result<(), AppError> {
    let context = "create request moderation category";
    let key = draft.key.trim().to_ascii_lowercase();
    let name = draft.name.trim();
    if !valid_category_key(&key) || name.is_empty() || name.chars().count() > 40 {
        return Err(invalid(
            "request_moderation_category_invalid",
            "key must be 1-40 of a-z, 0-9, _ or -, name 1-40 characters",
            Value::Null,
        ));
    }
    let tx = conn;
    let (count, existing): (i64, Option<Option<i64>>) = (
        tx.query_row(
            "SELECT COUNT(*) FROM request_moderation_categories WHERE deleted_ms IS NULL",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map_err(db_error(context))?,
        tx.query_row(
            "SELECT deleted_ms FROM request_moderation_categories WHERE key = ?1",
            params![key],
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()
        .map_err(db_error(context))?,
    );
    if count >= MAX_CATEGORIES {
        return Err(invalid(
            "request_moderation_category_limit",
            "category limit reached",
            serde_json::json!({ "max": MAX_CATEGORIES }),
        ));
    }
    match existing {
        Some(None) => {
            return Err(invalid(
                "request_moderation_category_exists",
                "category already exists",
                Value::Null,
            ));
        }
        Some(Some(_)) => {
            tx.execute(
                "UPDATE request_moderation_categories
                 SET name = ?1, mode = 'inherit',rule_count_policy='auto',model_count_policy='auto',deleted_ms = NULL, updated_ms = ?2,
                     revision = revision + 1
                 WHERE key = ?3",
                params![name, now_ms, key],
            )
            .map_err(db_error(context))?;
        }
        None => {
            tx.execute(
                "INSERT INTO request_moderation_categories
                    (key, name, builtin, mode, model_blockable, guard_category, sort, created_ms, updated_ms)
                 VALUES (?1, ?2, 0, 'inherit', 0, NULL, 100, ?3, ?3)",
                params![key, name, now_ms],
            )
            .map_err(db_error(context))?;
        }
    }
    store::bump_ruleset_version(tx)?;
    Ok(())
}

pub fn update_category(
    conn: &Connection,
    key: &str,
    update: &CategoryUpdate,
    now_ms: i64,
) -> Result<(store::CategoryRow, store::CategoryRow), AppError> {
    let context = "update request moderation category";
    let tx = conn;
    let before = store::load_categories(tx)?
        .into_iter()
        .find(|c| c.key == key)
        .ok_or_else(|| AppError::NotFound("category not found".into()))?;
    if before.revision != update.expected_revision {
        return Err(conflict("category", before.revision));
    }
    let mut after = before.clone();
    if let Some(name) = &update.name {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 40 {
            return Err(invalid(
                "request_moderation_category_invalid",
                "name must be 1-40 characters",
                Value::Null,
            ));
        }
        after.name = name.to_string();
    }
    if let Some(mode) = update.mode {
        after.mode = mode;
    }
    if let Some(blockable) = update.model_blockable {
        if blockable && after.guard_category.is_none() {
            return Err(invalid(
                "request_moderation_category_not_blockable",
                "the guard model has no matching category",
                Value::Null,
            ));
        }
        after.model_blockable = blockable;
    }
    if let Some(policy) = update.rule_count_policy {
        after.rule_count_policy = policy;
    }
    if let Some(policy) = update.model_count_policy {
        after.model_count_policy = policy;
    }
    after.revision += 1;
    tx.execute(
        "UPDATE request_moderation_categories
         SET name = ?1, mode = ?2, model_blockable = ?3, revision = ?4, updated_ms = ?5, rule_count_policy=?7, model_count_policy=?8
         WHERE key = ?6",
        params![
            after.name,
            after.mode.as_str(),
            after.model_blockable,
            after.revision,
            now_ms,
            key,after.rule_count_policy.as_str(),after.model_count_policy.as_str()
        ],
    )
    .map_err(db_error(context))?;
    store::bump_ruleset_version(tx)?;
    Ok((before, after))
}

/// Deletes an owner category that no live rule uses.
pub fn delete_category(
    conn: &Connection,
    key: &str,
    expected_revision: i64,
    now_ms: i64,
) -> Result<(), AppError> {
    let context = "delete request moderation category";
    let tx = conn;
    let category = store::load_categories(tx)?
        .into_iter()
        .find(|c| c.key == key)
        .ok_or_else(|| AppError::NotFound("category not found".into()))?;
    if category.revision != expected_revision {
        return Err(conflict("category", category.revision));
    }
    if category.builtin {
        return Err(invalid(
            "request_moderation_builtin_category",
            "built-in categories cannot be deleted",
            Value::Null,
        ));
    }
    let used: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM request_moderation_rules
                           WHERE (category = ?1 OR json_extract(trial_json, '$.category') = ?1) AND deleted_ms IS NULL)",
            params![key],
            |row| row.get::<_, bool>(0),
        )
        .map_err(db_error(context))?;
    if used {
        return Err(invalid(
            "request_moderation_category_in_use",
            "delete or move the category's rules first",
            Value::Null,
        ));
    }
    tx.execute(
        "UPDATE request_moderation_categories SET deleted_ms = ?1, updated_ms = ?1,
             revision = revision + 1
         WHERE key = ?2",
        params![now_ms, key],
    )
    .map_err(db_error(context))?;
    store::bump_ruleset_version(tx)?;
    Ok(())
}

// ------------------------------------------------------------------ samples

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Expect {
    Block,
    Signal,
    Allow,
}

impl Expect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Block => "block",
            Self::Signal => "signal",
            Self::Allow => "allow",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "block" => Some(Self::Block),
            "signal" => Some(Self::Signal),
            "allow" => Some(Self::Allow),
            _ => None,
        }
    }
}

/// A stored sample, still sealed.
#[derive(Debug, Clone)]
pub struct SampleRow {
    pub id: i64,
    pub category: String,
    pub expect: Expect,
    pub sealed: (String, String, i64),
    pub source_event_id: Option<i64>,
    pub note: String,
    pub created_by: Option<String>,
    pub created_ms: i64,
}

pub fn list_samples(conn: &Connection) -> Result<Vec<SampleRow>, AppError> {
    let context = "list request moderation samples";
    let mut statement = conn
        .prepare(
            "SELECT id, category, expect, ciphertext, nonce, key_version, source_event_id, note,
                    created_by, created_ms
             FROM request_moderation_samples ORDER BY id DESC",
        )
        .map_err(db_error(context))?;
    statement
        .query_map([], |row| {
            Ok(SampleRow {
                id: row.get(0)?,
                category: row.get(1)?,
                expect: Expect::parse(&row.get::<_, String>(2)?).unwrap_or(Expect::Allow),
                sealed: (row.get(3)?, row.get(4)?, row.get(5)?),
                source_event_id: row.get(6)?,
                note: row.get(7)?,
                created_by: row.get(8)?,
                created_ms: row.get(9)?,
            })
        })
        .map_err(db_error(context))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_error(context))
}

#[allow(clippy::too_many_arguments)]
pub fn insert_sample(
    conn: &Connection,
    category: &str,
    expect: Expect,
    sealed: &(String, String, i64),
    source_event_id: Option<i64>,
    note: &str,
    actor: &str,
    now_ms: i64,
) -> Result<i64, AppError> {
    let context = "save request moderation sample";
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM request_moderation_samples",
            [],
            |row| row.get(0),
        )
        .map_err(db_error(context))?;
    if count >= MAX_SAMPLES {
        return Err(invalid(
            "request_moderation_sample_limit",
            "sample limit reached",
            serde_json::json!({ "max": MAX_SAMPLES }),
        ));
    }
    conn.execute(
        "INSERT INTO request_moderation_samples
            (category, expect, ciphertext, nonce, key_version, source_event_id, note, created_by,
             created_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            category,
            expect.as_str(),
            sealed.0,
            sealed.1,
            sealed.2,
            source_event_id,
            note,
            actor,
            now_ms
        ],
    )
    .map_err(db_error(context))?;
    Ok(conn.last_insert_rowid())
}

pub fn delete_sample(conn: &Connection, id: i64) -> Result<bool, AppError> {
    conn.execute(
        "DELETE FROM request_moderation_samples WHERE id = ?1",
        params![id],
    )
    .map(|n| n > 0)
    .map_err(db_error("delete request moderation sample"))
}
