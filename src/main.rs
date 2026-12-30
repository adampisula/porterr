mod api;
mod art;
mod arrange;
mod assist;
mod auth;
mod checks;
mod conn;
mod db;
mod deliver;
mod engine;
mod epub;
mod layout;
mod matcher;
mod media;
mod recording;
mod shelf;
mod torrent;

use anyhow::{Context, Result, bail};
use std::time::Duration;
use tracing::info;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// Milliseconds since 1970.
pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

/// 192 bits from the operating system's generator.
pub fn random_token() -> String {
    hex(&rand::random::<[u8; 24]>())
}

/// Trusts the system's certificates, and those in `PORTERR_CA` for a home network's own CA.
pub fn http_client() -> Result<reqwest::Client> {
    let mut certs = rustls_native_certs::load_native_certs().certs;
    // The compose file mounts the server's own certificates here.
    let usual = "/etc/porterr/ca.crt";
    if let Some(file) = env("PORTERR_CA").or_else(|| std::path::Path::new(usual).is_file().then(|| usual.into())) {
        let more = rustls_native_certs::load_certs_from_paths(Some(file.as_ref()), None);
        if let Some(e) = more.errors.first() {
            tracing::warn!("{file}: {e}");
        }
        certs.extend(more.certs);
    }
    if certs.is_empty() {
        tracing::warn!("no certificates found, so nothing over HTTPS will work");
    }
    let certs: Vec<_> = certs.iter().filter_map(|c| reqwest::Certificate::from_der(c).ok()).collect();
    Ok(reqwest::Client::builder().tls_certs_only(certs).connect_timeout(Duration::from_secs(10)).timeout(Duration::from_secs(60)).user_agent(concat!("Porterr/", env!("CARGO_PKG_VERSION"))).build()?)
}

/// Resolves on SIGTERM or Ctrl-C. Needed because PID 1 in a container ignores both by default.
async fn stopped() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal handler");
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let filter = tracing_subscriber::EnvFilter::try_from_env("PORTERR_LOG").unwrap_or_else(|_| "info".into());
    tracing_subscriber::fmt().with_env_filter(filter).with_target(false).init();
    let listen = env("PORTERR_LISTEN").unwrap_or("0.0.0.0:8080".into());
    match std::env::args().nth(1).as_deref() {
        None | Some("serve") => {
            let data = std::path::PathBuf::from(env("PORTERR_DATA").unwrap_or("/data".into()));
            std::fs::create_dir_all(&data).with_context(|| format!("can't create {}", data.display()))?;
            let file = data.join("porterr.db");
            let db = db::Db::open(&file).with_context(|| format!("can't open {}. Does the folder belong to the user Porterr runs as?", file.display()))?;
            let app = api::App::new(db, http_client()?, env("PORTERR_PUBLIC_URL").map(|u| u.trim_end_matches('/').to_owned()), data);
            assist::resume(&app);
            let listener = tokio::net::TcpListener::bind(&listen).await.with_context(|| format!("can't listen on {listen}"))?;
            info!("Porterr {VERSION} listens on {listen}");
            let router = api::router(app.clone());
            // Browsers hold the event stream open forever, so stopping does not wait for them.
            tokio::select! {
                r = async { axum::serve(listener, router).await } => r?,
                () = engine::run(app.clone()) => {}
                () = shelf::run(app) => {}
                () = stopped() => info!("stopping"),
            }
            Ok(())
        }
        Some("healthcheck") => {
            let port = listen.rsplit(':').next().unwrap_or("8080");
            reqwest::get(format!("http://127.0.0.1:{port}/healthz")).await?.error_for_status().map(|_| ()).context("unhealthy")
        }
        _ => bail!("Usage: porterr [serve | healthcheck]"),
    }
}
