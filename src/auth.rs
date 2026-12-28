//! Accounts. People sign in with a password, tools send a token that acts for its owner. Members
//! can add and sort things. Admins also manage connections and users, which tokens never can.

use crate::api::{Api, App, Error};
use crate::db;
use argon2::Argon2;
use argon2::password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash};
use axum::Json;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::{HeaderMap, StatusCode, header, request::Parts};
use axum::response::{AppendHeaders, IntoResponse};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

const COOKIE: &str = "porterr";
const SESSION_MS: i64 = 180 * 86_400_000;

#[derive(Clone, Debug)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub admin: bool,
    /// The token's name, when a tool is asking.
    pub token: Option<String>,
}
impl User {
    /// The name for the history.
    pub fn who(&self) -> String {
        self.token.as_ref().map_or(self.name.clone(), |t| format!("{} ({t})", self.name))
    }
}
/// Signed in with a password, so not a tool.
pub struct Person(pub User);
/// A person who may change connections and users.
pub struct Admin(pub User);

fn session(h: &HeaderMap) -> Option<&str> {
    h.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|c| c.trim().strip_prefix(COOKIE)?.strip_prefix('='))
}

/// Other sites on the same home domain count as "same-site" to browsers, so SameSite cookies
/// alone would let them act as you. Compare the origin too.
fn foreign_origin(p: &Parts) -> bool {
    let host = |s: &str| s.rsplit_once(':').filter(|(_, port)| port.chars().all(|c| c.is_ascii_digit())).map_or(s, |(h, _)| h).to_ascii_lowercase();
    let Some(origin) = p.headers.get(header::ORIGIN).and_then(|o| o.to_str().ok()) else { return false };
    let Some(own) = p.headers.get(header::HOST).and_then(|o| o.to_str().ok()) else { return true };
    origin.split_once("://").is_none_or(|(_, o)| host(o) != host(own))
}

impl FromRequestParts<Arc<App>> for User {
    type Rejection = Error;
    async fn from_request_parts(p: &mut Parts, app: &Arc<App>) -> Result<Self, Error> {
        let c = app.db.lock();
        if let Some(token) = p.headers.get(header::AUTHORIZATION).and_then(|h| h.to_str().ok()?.strip_prefix("Bearer ").map(str::trim)).or(p.headers.get("x-api-key").and_then(|h| h.to_str().ok())) {
            let hash = db::hash(token);
            let found = c.query_row("SELECT users.id, users.name, admin, tokens.name FROM tokens JOIN users ON users.id = user_id WHERE hash = ?1", [&hash], |r| Ok(User { id: r.get(0)?, name: r.get(1)?, admin: r.get(2)?, token: r.get(3)? })).optional()?;
            let user = found.ok_or_else(|| Error::new(StatusCode::UNAUTHORIZED, "This token is not valid. It may have been revoked."))?;
            c.execute("UPDATE tokens SET used_at = ?2 WHERE hash = ?1", params![hash, crate::now()])?;
            return Ok(user);
        }
        if let Some(s) = session(&p.headers).filter(|_| p.method.is_safe() || !foreign_origin(p)) {
            let found = c.query_row("SELECT users.id, name, admin FROM sessions JOIN users ON users.id = user_id WHERE hash = ?1 AND expires_at > ?2", params![db::hash(s), crate::now()], |r| Ok(User { id: r.get(0)?, name: r.get(1)?, admin: r.get(2)?, token: None })).optional()?;
            if let Some(u) = found {
                return Ok(u);
            }
        }
        Err(Error::new(StatusCode::UNAUTHORIZED, "Sign in, or send a token, to do this."))
    }
}
impl FromRequestParts<Arc<App>> for Person {
    type Rejection = Error;
    async fn from_request_parts(p: &mut Parts, app: &Arc<App>) -> Result<Self, Error> {
        let u = User::from_request_parts(p, app).await?;
        if u.token.is_some() { Err(Error::new(StatusCode::FORBIDDEN, "Tokens can’t do this. Sign in with your password.")) } else { Ok(Person(u)) }
    }
}
impl FromRequestParts<Arc<App>> for Admin {
    type Rejection = Error;
    async fn from_request_parts(p: &mut Parts, app: &Arc<App>) -> Result<Self, Error> {
        let Person(u) = Person::from_request_parts(p, app).await?;
        if u.admin { Ok(Admin(u)) } else { Err(Error::new(StatusCode::FORBIDDEN, "Only an admin can do this.")) }
    }
}

// ---- passwords ----

async fn hash_password(password: String) -> Result<String, Error> {
    if password.chars().count() < 8 {
        return Err(Error::bad("Use at least 8 characters for the password."));
    }
    Ok(tokio::task::spawn_blocking(move || Argon2::default().hash_password(password.as_bytes()).map(|h| h.to_string()).map_err(|e| anyhow::anyhow!("{e}"))).await.map_err(anyhow::Error::from)??)
}
async fn verify(password: String, hash: Option<String>) -> bool {
    // An unknown name takes as long as a wrong password.
    const NOBODY: &str = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$Zm9yIHRpbWluZyBvbmx5LCBuZXZlciBtYXRjaGVzISE";
    let known = hash.is_some();
    let hash = hash.unwrap_or_else(|| NOBODY.into());
    let ok = tokio::task::spawn_blocking(move || PasswordHash::new(&hash).is_ok_and(|h| Argon2::default().verify_password(password.as_bytes(), &h).is_ok())).await.unwrap_or(false);
    ok && known
}

fn check_name(name: &str) -> Result<String, Error> {
    let name = name.trim();
    let ok = (1..=40).contains(&name.chars().count()) && !name.chars().any(char::is_control);
    if ok { Ok(name.to_owned()) } else { Err(Error::bad("Use a name of 1 to 40 characters.")) }
}

fn start_session(app: &App, user: i64, headers: &HeaderMap) -> Api<impl IntoResponse + use<>> {
    let token = crate::random_token();
    let c = app.db.lock();
    c.execute("DELETE FROM sessions WHERE expires_at < ?1", [crate::now()])?;
    c.execute("INSERT INTO sessions (hash, user_id, expires_at) VALUES (?1, ?2, ?3)", params![db::hash(&token), user, crate::now() + SESSION_MS])?;
    let secure = if headers.get("x-forwarded-proto").is_some_and(|p| p == "https") { "; Secure" } else { "" };
    // Lax rather than Strict, so a link from a notification opens signed in.
    let cookie = format!("{COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}{secure}", SESSION_MS / 1000);
    Ok((AppendHeaders([(header::SET_COOKIE, cookie)]), Json(json!({ "ok": true }))))
}

#[derive(Deserialize)]
pub struct Login {
    name: String,
    password: String,
}

/// Creates the first account. Works only while there is none.
pub async fn setup(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<Login>) -> Api<impl IntoResponse> {
    let name = check_name(&b.name)?;
    let hash = hash_password(b.password).await?;
    let id = {
        let c = app.db.lock();
        let n = c.execute("INSERT INTO users (name, password, admin, created_at) SELECT ?1, ?2, 1, ?3 WHERE NOT EXISTS (SELECT 1 FROM users)", params![name, hash, crate::now()])?;
        if n == 0 {
            return Err(Error::new(StatusCode::CONFLICT, "Porterr is already set up. Sign in instead."));
        }
        c.last_insert_rowid()
    };
    start_session(&app, id, &headers)
}

pub async fn login(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<Login>) -> Api<impl IntoResponse> {
    {
        let mut fails = app.login_failures.lock().unwrap();
        fails.retain(|t| *t > crate::now() - 60_000);
        if fails.len() >= 10 {
            return Err(Error::new(StatusCode::TOO_MANY_REQUESTS, "Too many wrong passwords. Wait a minute and try again."));
        }
    }
    let user: Option<(i64, String)> = app.db.lock().query_row("SELECT id, password FROM users WHERE name = ?1", [b.name.trim()], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let (id, hash) = user.map_or((0, None), |(id, h)| (id, Some(h)));
    if !verify(b.password, hash).await {
        app.login_failures.lock().unwrap().push(crate::now());
        return Err(Error::new(StatusCode::UNAUTHORIZED, "That name and password don’t match."));
    }
    start_session(&app, id, &headers)
}

pub async fn logout(State(app): State<Arc<App>>, headers: HeaderMap) -> Api<impl IntoResponse> {
    if let Some(s) = session(&headers) {
        app.db.lock().execute("DELETE FROM sessions WHERE hash = ?1", [db::hash(s)])?;
    }
    Ok((AppendHeaders([(header::SET_COOKIE, format!("{COOKIE}=; Path=/; Max-Age=0"))]), Json(json!({ "ok": true }))))
}

/// Open to everyone, so the web page knows which screen to show.
pub async fn me(State(app): State<Arc<App>>, user: Result<User, Error>) -> Api<Json<Value>> {
    let empty: bool = app.db.lock().query_row("SELECT NOT EXISTS (SELECT 1 FROM users)", [], |r| r.get(0))?;
    let user = user.ok().map(|u| json!({ "id": u.id, "name": u.name, "admin": u.admin }));
    Ok(Json(json!({ "setup": empty, "user": user, "version": crate::VERSION })))
}

// ---- users ----

pub async fn users(State(app): State<Arc<App>>, _: Admin) -> Api<Json<Value>> {
    let c = app.db.lock();
    let mut q = c.prepare("SELECT id, name, admin, created_at FROM users ORDER BY id")?;
    let all: Vec<Value> = q.query_map([], |r| Ok(json!({ "id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "admin": r.get::<_, bool>(2)?, "created_at": r.get::<_, i64>(3)? })))?.collect::<Result<_, _>>()?;
    Ok(Json(all.into()))
}

#[derive(Deserialize)]
pub struct NewUser {
    name: String,
    password: String,
    #[serde(default)]
    admin: bool,
}
pub async fn add_user(State(app): State<Arc<App>>, _: Admin, Json(b): Json<NewUser>) -> Api<Json<Value>> {
    let name = check_name(&b.name)?;
    let hash = hash_password(b.password).await?;
    let n = app.db.lock().execute("INSERT OR IGNORE INTO users (name, password, admin, created_at) VALUES (?1, ?2, ?3, ?4)", params![name, hash, b.admin, crate::now()])?;
    if n == 0 { Err(Error::new(StatusCode::CONFLICT, format!("There is already a user called {name}."))) } else { Ok(Json(json!({ "ok": true }))) }
}

#[derive(Deserialize)]
pub struct EditUser {
    admin: Option<bool>,
    password: Option<String>,
}
const LAST_ADMIN: &str = "Porterr needs at least one admin. Make someone else an admin first.";

pub async fn edit_user(State(app): State<Arc<App>>, Admin(me): Admin, Path(id): Path<i64>, headers: HeaderMap, Json(b): Json<EditUser>) -> Api<Json<Value>> {
    if id == me.id && b.password.is_some() {
        return Err(Error::bad("Change your own password under “Your account”."));
    }
    let hash = match b.password {
        Some(p) => Some(hash_password(p).await?),
        None => None,
    };
    let c = app.db.lock();
    if let Some(admin) = b.admin {
        let n = c.execute("UPDATE users SET admin = ?2 WHERE id = ?1 AND (?2 OR EXISTS (SELECT 1 FROM users WHERE admin AND id != ?1))", params![id, admin])?;
        if n == 0 {
            return Err(Error::bad(LAST_ADMIN));
        }
    }
    if let Some(h) = hash {
        c.execute("UPDATE users SET password = ?2 WHERE id = ?1", params![id, h])?;
        sign_out(&c, id, &headers)?;
    }
    Ok(Json(json!({ "ok": true })))
}
pub async fn delete_user(State(app): State<Arc<App>>, _: Admin, Path(id): Path<i64>) -> Api<Json<Value>> {
    let n = app.db.lock().execute("DELETE FROM users WHERE id = ?1 AND (NOT admin OR EXISTS (SELECT 1 FROM users WHERE admin AND id != ?1))", [id])?;
    if n == 0 { Err(Error::bad(LAST_ADMIN)) } else { Ok(Json(json!({ "ok": true }))) }
}

/// Ends every session of a user but the one that is asking.
fn sign_out(c: &rusqlite::Connection, user: i64, headers: &HeaderMap) -> rusqlite::Result<usize> {
    c.execute("DELETE FROM sessions WHERE user_id = ?1 AND hash != ?2", params![user, session(headers).map(db::hash).unwrap_or_default()])
}

#[derive(Deserialize)]
pub struct NewPassword {
    old: String,
    new: String,
}
pub async fn change_password(State(app): State<Arc<App>>, Person(me): Person, headers: HeaderMap, Json(b): Json<NewPassword>) -> Api<Json<Value>> {
    let old: String = app.db.lock().query_row("SELECT password FROM users WHERE id = ?1", [me.id], |r| r.get(0))?;
    if !verify(b.old, Some(old)).await {
        return Err(Error::bad("Your current password is not right."));
    }
    let hash = hash_password(b.new).await?;
    let c = app.db.lock();
    c.execute("UPDATE users SET password = ?2 WHERE id = ?1", params![me.id, hash])?;
    sign_out(&c, me.id, &headers)?;
    Ok(Json(json!({ "ok": true })))
}

// ---- tokens ----

pub async fn tokens(State(app): State<Arc<App>>, Person(me): Person) -> Api<Json<Value>> {
    let c = app.db.lock();
    let mut q = c.prepare("SELECT id, name, created_at, used_at FROM tokens WHERE user_id = ?1 ORDER BY id")?;
    let all: Vec<Value> = q.query_map([me.id], |r| Ok(json!({ "id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "created_at": r.get::<_, i64>(2)?, "used_at": r.get::<_, Option<i64>>(3)? })))?.collect::<Result<_, _>>()?;
    Ok(Json(all.into()))
}
#[derive(Deserialize)]
pub struct Named {
    name: String,
}
pub async fn add_token(State(app): State<Arc<App>>, Person(me): Person, Json(b): Json<Named>) -> Api<Json<Value>> {
    let name = check_name(&b.name)?;
    let token = format!("ptr_{}", crate::random_token());
    app.db.lock().execute("INSERT INTO tokens (user_id, name, hash, created_at) VALUES (?1, ?2, ?3, ?4)", params![me.id, name, db::hash(&token), crate::now()])?;
    Ok(Json(json!({ "token": token })))
}
pub async fn delete_token(State(app): State<Arc<App>>, Person(me): Person, Path(id): Path<i64>) -> Api<Json<Value>> {
    app.db.lock().execute("DELETE FROM tokens WHERE id = ?1 AND user_id = ?2", [id, me.id])?;
    Ok(Json(json!({ "ok": true })))
}
