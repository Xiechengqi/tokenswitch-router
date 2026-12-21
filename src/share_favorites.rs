//! Shares a signed-in user starred on the dashboard (`/v1/me/share-favorites`).

use chrono::Utc;
use serde::Serialize;

use crate::db::params;
use crate::error::AppError;
use crate::store::AppStore;

/// Bounds one account's list so the table cannot grow without limit.
pub(crate) const MAX_SHARE_FAVORITES: i64 = 500;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ShareFavoritesResponse {
    /// Newest first. Ids of deleted Shares are left out.
    pub share_ids: Vec<String>,
}

fn normalize_email(value: &str) -> Result<String, AppError> {
    let email = value.trim().to_ascii_lowercase();
    match email.split_once('@') {
        Some((local, domain))
            if !local.is_empty() && domain.contains('.') && email.len() <= 254 =>
        {
            Ok(email)
        }
        _ => Err(AppError::BadRequest("invalid email".into())),
    }
}

fn normalize_share_id(value: &str) -> Result<&str, AppError> {
    let share_id = value.trim();
    if share_id.is_empty() || share_id.len() > 128 {
        return Err(AppError::BadRequest("invalid share id".into()));
    }
    Ok(share_id)
}

fn list(conn: &crate::db::Connection, email: &str) -> Result<ShareFavoritesResponse, AppError> {
    let mut statement = conn
        .prepare(
            "SELECT f.share_id FROM user_share_favorites f
             JOIN shares s ON s.share_id = f.share_id
             WHERE f.email_normalized = ?1
             ORDER BY f.created_at DESC, f.share_id",
        )
        .map_err(|e| AppError::Internal(format!("prepare share favorites failed: {e}")))?;
    let share_ids = statement
        .query_map(params![email], |row| row.get::<_, String>(0))
        .map_err(|e| AppError::Internal(format!("query share favorites failed: {e}")))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| AppError::Internal(format!("read share favorites failed: {e}")))?;
    Ok(ShareFavoritesResponse { share_ids })
}

impl AppStore {
    pub async fn share_favorites(&self, email: &str) -> Result<ShareFavoritesResponse, AppError> {
        let email = normalize_email(email)?;
        let conn = self.conn.lock().await;
        list(&conn, &email)
    }

    pub async fn add_share_favorite(
        &self,
        email: &str,
        share_id: &str,
    ) -> Result<ShareFavoritesResponse, AppError> {
        let email = normalize_email(email)?;
        let share_id = normalize_share_id(share_id)?;
        let conn = self.conn.lock().await;
        let exists = conn
            .query_row(
                "SELECT COUNT(*) FROM shares WHERE share_id = ?1",
                params![share_id],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|e| AppError::Internal(format!("query share failed: {e}")))?;
        if exists == 0 {
            return Err(AppError::NotFound("share not found".into()));
        }
        let current = list(&conn, &email)?;
        if current.share_ids.iter().any(|id| id == share_id) {
            return Ok(current);
        }
        if current.share_ids.len() as i64 >= MAX_SHARE_FAVORITES {
            return Err(AppError::Conflict(format!(
                "at most {MAX_SHARE_FAVORITES} favorite shares"
            )));
        }
        conn.execute(
            "INSERT OR IGNORE INTO user_share_favorites (email_normalized, share_id, created_at)
             VALUES (?1, ?2, ?3)",
            params![email, share_id, Utc::now().to_rfc3339()],
        )
        .map_err(|e| AppError::Internal(format!("insert share favorite failed: {e}")))?;
        list(&conn, &email)
    }

    pub async fn remove_share_favorite(
        &self,
        email: &str,
        share_id: &str,
    ) -> Result<ShareFavoritesResponse, AppError> {
        let email = normalize_email(email)?;
        let share_id = normalize_share_id(share_id)?;
        let conn = self.conn.lock().await;
        conn.execute(
            "DELETE FROM user_share_favorites WHERE email_normalized = ?1 AND share_id = ?2",
            params![email, share_id],
        )
        .map_err(|e| AppError::Internal(format!("delete share favorite failed: {e}")))?;
        list(&conn, &email)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn insert_share(conn: &crate::db::Connection, share_id: &str) {
        conn.execute(
            "INSERT INTO shares (
                share_id, capacity_pool_id, installation_id, share_name, app_type, token_limit,
                tokens_used, requests_count, share_status, created_at, expires_at, updated_at
             ) VALUES (?1, ?1, 'inst', ?1, 'proxy', 1000, 0, 0, 'active',
                       '2026-01-01T00:00:00Z', '2099-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            params![share_id],
        )
        .expect("insert share");
    }

    #[tokio::test]
    async fn favorites_are_per_account_and_skip_deleted_shares() {
        let store = AppStore::new_in_memory_for_tests().expect("test store");
        {
            let conn = store.conn.lock().await;
            insert_share(&conn, "s1");
            insert_share(&conn, "s2");
        }
        assert!(
            store
                .share_favorites("A@Example.com")
                .await
                .unwrap()
                .share_ids
                .is_empty()
        );

        store
            .add_share_favorite("A@Example.com", "s1")
            .await
            .unwrap();
        let both = store
            .add_share_favorite("a@example.com", " s2 ")
            .await
            .unwrap();
        assert_eq!(both.share_ids.len(), 2);
        // Adding twice is a no-op.
        assert_eq!(
            store
                .add_share_favorite("a@example.com", "s1")
                .await
                .unwrap(),
            both
        );
        assert!(
            store
                .share_favorites("b@example.com")
                .await
                .unwrap()
                .share_ids
                .is_empty()
        );

        assert!(matches!(
            store.add_share_favorite("a@example.com", "missing").await,
            Err(AppError::NotFound(_))
        ));

        {
            let conn = store.conn.lock().await;
            conn.execute("DELETE FROM shares WHERE share_id = 's2'", [])
                .unwrap();
        }
        assert_eq!(
            store
                .share_favorites("a@example.com")
                .await
                .unwrap()
                .share_ids,
            vec!["s1"]
        );

        let removed = store
            .remove_share_favorite("a@example.com", "s1")
            .await
            .unwrap();
        assert!(removed.share_ids.is_empty());
    }
}
