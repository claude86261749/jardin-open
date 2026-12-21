//! GitHub's tables: the OAuth App (client id and secret), the one connected account (its token,
//! never shown again), and the short-lived states of sign-ins in flight.

use jardin_core::ApiResult;
use jardin_store::{Db, Step};

pub(crate) fn migrate(db: &Db) -> anyhow::Result<()> {
    db.migrate(
        "github",
        &[Step::Sql(
            "create table if not exists github_config(key text primary key, value text not null);
             create table if not exists github_account(
               id integer primary key check (id = 1),
               login text not null,
               avatar text,
               scopes text not null default '',
               token text not null,
               created real not null,
               updated real not null);
             create table if not exists github_states(
               state text primary key,
               redirect_uri text not null,
               created real not null);",
        )],
    )
}

pub(crate) fn config_get(db: &Db, key: &str) -> ApiResult<Option<String>> {
    Ok(db
        .q1("select value from github_config where key=?", [key])?
        .and_then(|r| r.get("value").and_then(|v| v.as_str()).map(str::to_string)))
}

pub(crate) fn config_set(db: &Db, key: &str, value: &str) -> ApiResult<()> {
    db.exec(
        "insert into github_config(key, value) values(?, ?)
         on conflict(key) do update set value=excluded.value",
        jardin_store::params![key, value],
    )?;
    Ok(())
}

#[derive(Debug, Clone)]
pub(crate) struct Account {
    pub login: String,
    pub avatar: Option<String>,
    pub scopes: String,
    pub token: String,
    pub created: f64,
    pub updated: f64,
}

pub(crate) fn account(db: &Db) -> ApiResult<Option<Account>> {
    Ok(db
        .q1("select * from github_account where id=1", [])?
        .map(|r| Account {
            login: r
                .get("login")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            avatar: r
                .get("avatar")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            scopes: r
                .get("scopes")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            token: r
                .get("token")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            created: r.get("created").and_then(|v| v.as_f64()).unwrap_or(0.0),
            updated: r.get("updated").and_then(|v| v.as_f64()).unwrap_or(0.0),
        }))
}

pub(crate) fn save_account(
    db: &Db,
    login: &str,
    avatar: Option<&str>,
    scopes: &str,
    token: &str,
    now: f64,
) -> ApiResult<()> {
    let prev = account(db)?;
    let created = prev.as_ref().map(|a| a.created).unwrap_or(now);
    db.exec(
        "insert into github_account(id, login, avatar, scopes, token, created, updated)
         values(1, ?, ?, ?, ?, ?, ?)
         on conflict(id) do update set login=excluded.login, avatar=excluded.avatar,
           scopes=excluded.scopes, token=excluded.token, updated=excluded.updated",
        jardin_store::params![login, avatar, scopes, token, created, now],
    )?;
    Ok(())
}

pub(crate) fn delete_account(db: &Db) -> ApiResult<()> {
    db.exec("delete from github_account where id=1", [])?;
    Ok(())
}

pub(crate) fn state_put(db: &Db, state: &str, redirect_uri: &str, now: f64) -> ApiResult<()> {
    db.exec(
        "delete from github_states where created < ?",
        jardin_store::params![now - 900.0],
    )?;
    db.exec(
        "insert into github_states(state, redirect_uri, created) values(?, ?, ?)",
        jardin_store::params![state, redirect_uri, now],
    )?;
    Ok(())
}

/// Takes a state out: one use only, whether or not the exchange works.
pub(crate) fn state_take(db: &Db, state: &str) -> ApiResult<Option<String>> {
    let row = db.q1(
        "select redirect_uri from github_states where state=?",
        [state],
    )?;
    db.exec("delete from github_states where state=?", [state])?;
    Ok(row.and_then(|r| {
        r.get("redirect_uri")
            .and_then(|v| v.as_str())
            .map(str::to_string)
    }))
}
