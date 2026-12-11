//! Operator-only data reset: delete one user's personal rows but keep the
//! `users` row, so the same account (and its plan) can start over.
//!
//! This is deliberately **not** an HTTP route. It runs from the `wipe-user`
//! binary on the BYPASSRLS system pool, because the app role cannot see or
//! delete rows for a user it is not impersonating.
//!
//! Tables are discovered from the catalog at runtime, so core and Enterprise
//! tables are both covered without a hardcoded list that silently goes stale.
//! Only the identifier comes from the catalog (and is quote-escaped); every
//! value is bound as a query parameter.
//!
//! For a full deletion use [`crate::lifecycle::delete_user_account`] instead:
//! that path removes the account, writes the `account_deletions` audit
//! tombstone and keeps the billing tombstone.

use sqlx::PgPool;
use uuid::Uuid;

/// Tables that carry a `user_id` but must survive a reset, because they are
/// billing or audit history rather than personal content. `ee_subscriptions`
/// is what keeps the account's plan, so the reset never downgrades it.
const KEEP_TABLES: &[&str] = &["account_deletions", "ee_subscriptions"];

/// One table touched by a reset and how many rows it holds for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableWipe {
    pub table: String,
    pub rows: u64,
}

/// Quote a PostgreSQL identifier. The input comes from `information_schema`,
/// never from a request, but escaping keeps the generated SQL well-formed even
/// for a mixed-case or unconventional table name.
pub fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// The placeholder address left on a reset account. `.invalid` is reserved by
/// RFC 2606, so it can never receive mail or collide with a real signup.
pub fn anonymized_email(user_id: Uuid) -> String {
    format!("deleted+{user_id}@prysmnote.invalid")
}

/// Every public table with a `user_id` column, minus [`KEEP_TABLES`], sorted.
pub async fn user_tables(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT table_name::text FROM information_schema.columns \
         WHERE table_schema = 'public' AND column_name = 'user_id' \
         ORDER BY table_name",
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|(table,)| table)
        .filter(|table| !KEEP_TABLES.contains(&table.as_str()))
        .collect())
}

/// Resolve a user id by email, case-insensitively.
pub async fn user_id_by_email(pool: &PgPool, email: &str) -> Result<Option<Uuid>, sqlx::Error> {
    let row: Option<(Uuid,)> =
        sqlx::query_as("SELECT id FROM users WHERE lower(email) = lower($1)")
            .bind(email.trim())
            .fetch_optional(pool)
            .await?;
    Ok(row.map(|(id,)| id))
}

/// Count rows per table without changing anything.
pub async fn preview_user_data(
    pool: &PgPool,
    user_id: Uuid,
) -> Result<Vec<TableWipe>, sqlx::Error> {
    let mut report = Vec::new();
    for table in user_tables(pool).await? {
        let sql = format!(
            "SELECT count(*)::bigint FROM {} WHERE user_id = $1",
            quote_ident(&table)
        );
        let count: i64 = crate::sql_query_scalar!(i64, &sql)
            .bind(user_id)
            .fetch_one(pool)
            .await?;
        report.push(TableWipe {
            table,
            rows: count.max(0) as u64,
        });
    }
    Ok(report)
}

/// Delete every user-scoped row and anonymize the account in one transaction.
///
/// The `users` row survives with a placeholder email, no password, no provider
/// and a bumped `token_version`, so every existing session is revoked. All
/// deletes and the account update commit together: a failure leaves the account
/// untouched.
pub async fn reset_user_data(pool: &PgPool, user_id: Uuid) -> Result<Vec<TableWipe>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let mut report = Vec::new();

    for table in user_tables(pool).await? {
        let sql = format!("DELETE FROM {} WHERE user_id = $1", quote_ident(&table));
        let rows = crate::sql_query!(&sql)
            .bind(user_id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        report.push(TableWipe { table, rows });
    }

    crate::sql_query!(
        "UPDATE users SET email = $2, password_hash = NULL, display_name = NULL, \
         provider = NULL, email_verified = false, token_version = token_version + 1, \
         last_active_at = NULL, inactivity_warned_at = NULL, updated_at = now() \
         WHERE id = $1",
    )
    .bind(user_id)
    .bind(anonymized_email(user_id))
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_are_quote_escaped() {
        assert_eq!(quote_ident("tasks"), "\"tasks\"");
        assert_eq!(quote_ident("odd\"name"), "\"odd\"\"name\"");
    }

    #[test]
    fn anonymized_email_is_reserved_and_stable() {
        let id = Uuid::nil();
        assert_eq!(
            anonymized_email(id),
            "deleted+00000000-0000-0000-0000-000000000000@prysmnote.invalid"
        );
    }

    #[test]
    fn audit_and_billing_rows_are_kept() {
        assert!(KEEP_TABLES.contains(&"account_deletions"));
        assert!(KEEP_TABLES.contains(&"ee_subscriptions"));
        assert!(!KEEP_TABLES.contains(&"tasks"));
    }
}
