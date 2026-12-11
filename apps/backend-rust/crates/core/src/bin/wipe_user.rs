//! `wipe-user` - reset one user's data and keep the account.
//!
//! Run against the system (BYPASSRLS) database URL, because the app role cannot
//! see another user's rows:
//!
//! ```bash
//! SYSTEM_DATABASE_URL=postgres://prysm_system:...@host:5432/prysm_note \
//!   cargo run -p prysm-core --bin wipe-user -- --email user@example.com
//! # add --yes to actually delete
//! ```
//!
//! The run is a dry run unless `--yes` is passed: it prints the rows per table
//! and changes nothing. A real run deletes those rows and anonymizes the
//! `users` row (placeholder email, no password, `token_version` bumped) in a
//! single transaction. For a full deletion use `DELETE /api/auth/me` instead.

use std::io::Write;
use std::process::ExitCode;

use prysm_core::data_wipe::{preview_user_data, reset_user_data, user_id_by_email, TableWipe};
use prysm_core::{data_wipe, db};
use uuid::Uuid;

const USAGE: &str = "\
usage: wipe-user (--email <address> | --id <uuid>) [--yes] [--force]

  Deletes every user-scoped row and anonymizes the account, keeping the
  users row and ee_subscriptions row (the plan) so the same identity can
  start over.

  --email <address>  resolve the user by email (case-insensitive)
  --id <uuid>        resolve the user by id
  --yes              actually delete; without it the run is a dry run
  --force            with --yes, skip typing the user id to confirm

Database: SYSTEM_DATABASE_URL (BYPASSRLS role), falling back to DATABASE_URL.
";

struct Args {
    email: Option<String>,
    id: Option<Uuid>,
    yes: bool,
    force: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut email = None;
    let mut id = None;
    let mut yes = false;
    let mut force = false;
    let mut rest = std::env::args().skip(1);

    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--email" => {
                email = Some(
                    rest.next()
                        .ok_or_else(|| "--email needs a value".to_string())?,
                );
            }
            "--id" => {
                let raw = rest.next().ok_or_else(|| "--id needs a uuid".to_string())?;
                id = Some(
                    Uuid::parse_str(raw.trim())
                        .map_err(|_| format!("--id is not a uuid: {raw}"))?,
                );
            }
            "--yes" => yes = true,
            "--force" => force = true,
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    match (email, id) {
        (Some(email), None) => Ok(Args {
            email: Some(email),
            id: None,
            yes,
            force,
        }),
        (None, Some(id)) => Ok(Args {
            email: None,
            id: Some(id),
            yes,
            force,
        }),
        _ => Err("pass exactly one of --email or --id".to_string()),
    }
}

/// Show host, port and database without leaking the password.
fn describe_target(database_url: &str) -> String {
    let normalized = db::normalize_database_url(database_url);
    match url::Url::parse(&normalized) {
        Ok(parsed) => format!(
            "{}:{}/{}",
            parsed.host_str().unwrap_or("unknown-host"),
            parsed.port().unwrap_or(5432),
            parsed.path().trim_start_matches('/')
        ),
        Err(_) => "<unparsable database url>".to_string(),
    }
}

fn print_rows(report: &[TableWipe]) {
    let touched: Vec<&TableWipe> = report.iter().filter(|row| row.rows > 0).collect();
    if touched.is_empty() {
        println!("  (no user-scoped rows)");
    }
    for row in touched {
        println!("  {:<32} {:>8}", row.table, row.rows);
    }
    let total: u64 = report.iter().map(|row| row.rows).sum();
    println!("  {:<32} {:>8}", "total", total);
}

async fn run() -> Result<(), ExitCode> {
    if std::env::args().any(|arg| arg == "-h" || arg == "--help") {
        print!("{USAGE}");
        return Ok(());
    }

    let args = match parse_args() {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}\n");
            eprintln!("{USAGE}");
            return Err(ExitCode::from(2));
        }
    };

    let database_url =
        match std::env::var("SYSTEM_DATABASE_URL").or_else(|_| std::env::var("DATABASE_URL")) {
            Ok(url) if !url.trim().is_empty() => url,
            _ => {
                eprintln!("SYSTEM_DATABASE_URL (or DATABASE_URL) must be set");
                return Err(ExitCode::FAILURE);
            }
        };
    if std::env::var("SYSTEM_DATABASE_URL").is_err() {
        eprintln!(
            "warning: SYSTEM_DATABASE_URL is unset, so RLS may hide the user's rows. \
             Use the BYPASSRLS role."
        );
    }

    let pool = db::connect(&database_url).await.map_err(|error| {
        eprintln!("cannot connect: {error}");
        ExitCode::FAILURE
    })?;

    let user_id = match (args.email.as_deref(), args.id) {
        (Some(email), _) => match user_id_by_email(&pool, email).await {
            Ok(Some(id)) => id,
            Ok(None) => {
                eprintln!("no user with email {email}");
                return Err(ExitCode::FAILURE);
            }
            Err(error) => {
                eprintln!("lookup failed: {error}");
                return Err(ExitCode::FAILURE);
            }
        },
        (None, Some(id)) => id,
        (None, None) => unreachable!("parse_args enforces one selector"),
    };

    let existing: Option<(String,)> = sqlx::query_as("SELECT email FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_optional(&pool)
        .await
        .map_err(|error| {
            eprintln!("lookup failed: {error}");
            ExitCode::FAILURE
        })?;
    let Some((email,)) = existing else {
        eprintln!("no user with id {user_id}");
        return Err(ExitCode::FAILURE);
    };

    println!("target: {user_id} <{email}>");
    println!("database: {}", describe_target(&database_url));

    if !args.yes {
        println!("\nDRY RUN (pass --yes to delete)");
        let report = preview_user_data(&pool, user_id).await.map_err(|error| {
            eprintln!("preview failed: {error}");
            ExitCode::FAILURE
        })?;
        print_rows(&report);
        println!(
            "\nthe users row would be anonymized as {}",
            data_wipe::anonymized_email(user_id)
        );
        return Ok(());
    }

    if !args.force {
        println!("\nThis permanently deletes every row above; the account and plan stay.");
        print!("Type the user id ({user_id}) to confirm, or anything else to abort: ");
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        let read = std::io::stdin().read_line(&mut answer);
        if read.is_err() || answer.trim() != user_id.to_string() {
            println!("aborted, nothing was changed");
            return Ok(());
        }
    }

    let report = reset_user_data(&pool, user_id).await.map_err(|error| {
        eprintln!("reset failed, nothing was changed: {error}");
        ExitCode::FAILURE
    })?;
    print_rows(&report);
    println!(
        "\naccount kept: users row anonymized as {}, password cleared, \
         every session revoked. It can sign up again only with a new address.",
        data_wipe::anonymized_email(user_id)
    );
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => code,
    }
}
