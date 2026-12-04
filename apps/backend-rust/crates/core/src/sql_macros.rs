//! Query constructors for sqlx 0.9's `SqlSafeStr` gate.
//!
//! sqlx 0.9 only accepts `&'static str` or `AssertSqlSafe` as SQL text. These
//! macros keep literal SQL on the zero-copy `&'static str` path and wrap a
//! dynamic string (column lists, fixed table names, whitelisted fragments) in
//! one audited helper. Every user value is still bound as a query parameter;
//! the only interpolated parts are compile-time constants or fixed keyword
//! fragments chosen in Rust, never request data. Do not pass user input to
//! `sql_text` or to a `format!` that feeds these macros.

/// Normalize a dynamic SQL string into owned text for `AssertSqlSafe`.
#[doc(hidden)]
pub fn sql_text(sql: impl AsRef<str>) -> String {
    sql.as_ref().to_owned()
}

#[macro_export]
macro_rules! sql_query {
    ($sql:literal $(,)?) => {
        ::sqlx::query($sql)
    };
    ($sql:expr $(,)?) => {
        ::sqlx::query(::sqlx::AssertSqlSafe($crate::sql_macros::sql_text($sql)))
    };
}

#[macro_export]
macro_rules! sql_query_as {
    ($ty:ty, $sql:literal $(,)?) => {
        ::sqlx::query_as::<_, $ty>($sql)
    };
    ($ty:ty, $sql:expr $(,)?) => {
        ::sqlx::query_as::<_, $ty>(::sqlx::AssertSqlSafe(
            $crate::sql_macros::sql_text($sql),
        ))
    };
}

#[macro_export]
macro_rules! sql_query_scalar {
    ($ty:ty, $sql:literal $(,)?) => {
        ::sqlx::query_scalar::<_, $ty>($sql)
    };
    ($ty:ty, $sql:expr $(,)?) => {
        ::sqlx::query_scalar::<_, $ty>(::sqlx::AssertSqlSafe(
            $crate::sql_macros::sql_text($sql),
        ))
    };
}

#[macro_export]
macro_rules! sql_query_as_infer {
    ($sql:literal $(,)?) => {
        ::sqlx::query_as($sql)
    };
    ($sql:expr $(,)?) => {
        ::sqlx::query_as(::sqlx::AssertSqlSafe($crate::sql_macros::sql_text(
            $sql,
        )))
    };
}

#[macro_export]
macro_rules! sql_query_scalar_infer {
    ($sql:literal $(,)?) => {
        ::sqlx::query_scalar($sql)
    };
    ($sql:expr $(,)?) => {
        ::sqlx::query_scalar(::sqlx::AssertSqlSafe($crate::sql_macros::sql_text(
            $sql,
        )))
    };
}
