use angel_core::protocol::HEALTH;
use anyhow::Result;
use axum::{
    Router,
    extract::Path,
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use include_dir::{Dir, include_dir};
use laravel::{
    http::middleware::TrustHosts,
    prelude::{Application, Router as LaravelRouter},
};

static WEB: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/web");

async fn asset(Path(path): Path<String>) -> Response {
    let Some(file) = WEB.get_file(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = match file.path().extension().and_then(|s| s.to_str()) {
        Some("css") => "text/css",
        Some("svg") => "image/svg+xml",
        Some("js") => "text/javascript",
        Some("woff2") => "font/woff2",
        _ => "text/plain; charset=utf-8",
    };
    ([(header::CONTENT_TYPE, mime)], file.contents()).into_response()
}

pub async fn router(api: Router) -> Result<Router> {
    let application = Application::configure()
        .with_routing(|routing, _| {
            routing.routes(|routes: &mut LaravelRouter| {
                routes.get(HEALTH, || async { "ok" });
            });
        })
        .with_middleware(|middleware, _| {
            middleware.remove::<TrustHosts>();
        })
        .try_create()
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    application
        .boot()
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(application
        .into_router()
        .route(
            "/",
            get(|| async {
                Html(
                    include_str!("../web/index.html")
                        .replace("__HUB_VERSION__", env!("CARGO_PKG_VERSION")),
                )
            }),
        )
        .route("/assets/{*path}", get(asset))
        .merge(api))
}
