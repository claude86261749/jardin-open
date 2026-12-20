//! The sign-ins: `google_credentials` in the server's database (`state.db`, in the data folder
//! only you can open). The refresh token and client secret are read from here only to refresh,
//! and are never part of what the API answers ([`Credential::to_json`]).

use jardin_core::{ApiError, ApiResult};
use jardin_store::rusqlite::{self, OptionalExtension, Row};
use jardin_store::{Db, Step};
use serde_json::{Value, json};

use crate::oauth::{self, DriveAccess};
use crate::secret::Secret;

pub(crate) fn migrate(db: &Db) -> anyhow::Result<()> {
    db.migrate(
        "google",
        &[Step::Sql(
            "create table if not exists google_credentials(
               id text primary key,
               label text not null,
               client_id text not null,
               client_secret text not null,
               refresh_token text not null,
               scopes text not null default '',
               email text,
               status text not null default 'ok',
               detail text,
               created real not null,
               updated real not null,
               checked_at real,
               used_at real);",
        )],
    )
}

/// A sign-in, with its secrets (in memory only while it's used).
#[derive(Debug, Clone)]
pub struct Credential {
    pub id: String,
    pub label: String,
    pub client_id: String,
    pub client_secret: Secret,
    pub refresh_token: Secret,
    pub scopes: Vec<String>,
    pub email: Option<String>,
    /// `ok`, or `reconnect` when Google no longer accepts it.
    pub status: String,
    pub detail: Option<String>,
    pub created: f64,
    pub updated: f64,
    pub checked_at: Option<f64>,
    pub used_at: Option<f64>,
}

impl Credential {
    fn from_row(r: &Row) -> rusqlite::Result<Self> {
        Ok(Self {
            id: r.get("id")?,
            label: r.get("label")?,
            client_id: r.get("client_id")?,
            client_secret: Secret::new(r.get::<_, String>("client_secret")?),
            refresh_token: Secret::new(r.get::<_, String>("refresh_token")?),
            scopes: oauth::scopes(&r.get::<_, String>("scopes")?),
            email: r.get("email")?,
            status: r.get("status")?,
            detail: r.get("detail")?,
            created: r.get("created")?,
            updated: r.get("updated")?,
            checked_at: r.get("checked_at")?,
            used_at: r.get("used_at")?,
        })
    }

    pub fn drive(&self) -> Option<DriveAccess> {
        oauth::drive_access(&self.scopes)
    }

    pub fn colab(&self) -> bool {
        oauth::colab_access(&self.scopes)
    }

    pub fn rclone_client(&self) -> bool {
        self.client_id == oauth::RCLONE_CLIENT_ID
    }

    /// What the API shows: never the refresh token or the client secret.
    pub fn to_json(&self) -> Value {
        let mut services = Vec::new();
        if self.drive().is_some() {
            services.push("drive");
        }
        if self.colab() {
            services.push("colab");
        }
        json!({
            "id": self.id, "label": self.label,
            "client_id": self.client_id, "client": if self.rclone_client() { "rclone" } else { "own" },
            "scopes": self.scopes, "services": services,
            "drive_access": self.drive().map(DriveAccess::as_str),
            "email": self.email, "status": self.status, "detail": self.detail,
            "created": self.created, "updated": self.updated,
            "checked_at": self.checked_at, "used_at": self.used_at,
        })
    }
}

fn db_err(e: anyhow::Error) -> ApiError {
    ApiError::internal(format!("{e:#}"))
}

pub(crate) fn list(db: &Db) -> ApiResult<Vec<Credential>> {
    db.with(|c| {
        let mut st = c.prepare("select * from google_credentials order by created, id")?;
        let rows = st.query_map([], Credential::from_row)?;
        rows.collect()
    })
    .map_err(db_err)
}

pub(crate) fn get(db: &Db, id: &str) -> ApiResult<Credential> {
    db.with(|c| {
        c.query_row(
            "select * from google_credentials where id=?",
            [id],
            Credential::from_row,
        )
        .optional()
    })
    .map_err(db_err)?
    .ok_or_else(|| ApiError::not_found("No such Google sign-in"))
}

pub(crate) fn insert(db: &Db, c: &Credential) -> ApiResult<()> {
    db.exec(
        "insert into google_credentials(id, label, client_id, client_secret, refresh_token, scopes,
           email, status, detail, created, updated, checked_at, used_at)
         values(?,?,?,?,?,?,?,?,?,?,?,?,?)",
        jardin_store::params![
            c.id,
            c.label,
            c.client_id,
            c.client_secret.expose(),
            c.refresh_token.expose(),
            c.scopes.join(" "),
            c.email,
            c.status,
            c.detail,
            c.created,
            c.updated,
            c.checked_at,
            c.used_at
        ],
    )
    .map_err(db_err)?;
    Ok(())
}

/// Writes every field of `c` but `id` and `created`.
pub(crate) fn save(db: &Db, c: &Credential) -> ApiResult<()> {
    let n = db
        .exec(
            "update google_credentials set label=?, client_id=?, client_secret=?, refresh_token=?,
               scopes=?, email=?, status=?, detail=?, updated=?, checked_at=?, used_at=?
             where id=?",
            jardin_store::params![
                c.label,
                c.client_id,
                c.client_secret.expose(),
                c.refresh_token.expose(),
                c.scopes.join(" "),
                c.email,
                c.status,
                c.detail,
                c.updated,
                c.checked_at,
                c.used_at,
                c.id
            ],
        )
        .map_err(db_err)?;
    if n == 0 {
        return Err(ApiError::not_found("No such Google sign-in"));
    }
    Ok(())
}

pub(crate) fn delete(db: &Db, id: &str) -> ApiResult<()> {
    let n = db
        .exec("delete from google_credentials where id=?", [id])
        .map_err(db_err)?;
    if n == 0 {
        return Err(ApiError::not_found("No such Google sign-in"));
    }
    Ok(())
}

pub(crate) fn touch_used(db: &Db, id: &str, at: f64) {
    let _ = db.exec(
        "update google_credentials set used_at=? where id=?",
        jardin_store::params![at, id],
    );
}
