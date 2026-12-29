use axum::body::Body;
use axum::http::{header, HeaderValue, Request, Response, StatusCode};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../web/dist"]
pub struct EmbeddedWebAssets;

const WEB_UI_CSP: &str = "default-src 'self'; img-src 'self' https://i.ytimg.com https://*.ggpht.com data:; style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline'; connect-src 'self'";

/// Serve the SPA entrypoint (`index.html`) for `/` and `/ui`.
pub async fn serve_index() -> Response<Body> {
    serve_embedded_path("index.html")
}

/// Serve static files embedded from `web/dist` (hashed JS/CSS bundles, favicon, manifest, robots).
/// Never serves paths under `/alexa/*`.
pub async fn serve_static_asset(req: Request<Body>) -> Response<Body> {
    let raw_path = req.uri().path().trim_start_matches('/');
    if raw_path.is_empty() || raw_path == "ui" {
        return serve_embedded_path("index.html");
    }
    if raw_path.starts_with("alexa/") || raw_path == "alexa" {
        return not_found_response();
    }
    serve_embedded_path(raw_path)
}

fn serve_embedded_path(path: &str) -> Response<Body> {
    let Some(file) = EmbeddedWebAssets::get(path) else {
        return not_found_response();
    };

    let mime = mime_for_path(path);
    let cache_control = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };

    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, HeaderValue::from_static(mime))
        .header(
            header::CACHE_CONTROL,
            HeaderValue::from_static(cache_control),
        )
        .header(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        );

    if mime.starts_with("text/html") {
        builder = builder.header(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(WEB_UI_CSP),
        );
    }

    builder
        .body(Body::from(file.data.into_owned()))
        .unwrap_or_else(|_| not_found_response())
}

fn not_found_response() -> Response<Body> {
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        )
        .body(Body::from("Not Found"))
        .unwrap_or_else(|_| Response::new(Body::from("Not Found")))
}

fn mime_for_path(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "ico" => "image/x-icon",
        "json" => "application/json; charset=utf-8",
        "webmanifest" => "application/manifest+json; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn serves_index_with_csp_and_no_cache() {
        let resp = serve_index().await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/html; charset=utf-8"
        );
        assert_eq!(
            resp.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-cache"
        );
        assert!(resp.headers().contains_key(header::CONTENT_SECURITY_POLICY));
        assert_eq!(
            resp.headers().get(header::REFERRER_POLICY).unwrap(),
            "no-referrer"
        );
    }

    #[tokio::test]
    async fn serves_favicon_manifest_robots_and_blocks_alexa_or_missing_paths() {
        for (uri, expected_ct) in [
            ("/favicon.svg", "image/svg+xml"),
            (
                "/manifest.webmanifest",
                "application/manifest+json; charset=utf-8",
            ),
            ("/robots.txt", "text/plain; charset=utf-8"),
            ("/ui", "text/html; charset=utf-8"),
        ] {
            let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
            let resp = serve_static_asset(req).await;
            assert_eq!(resp.status(), StatusCode::OK, "failed for {uri}");
            assert_eq!(
                resp.headers().get(header::CONTENT_TYPE).unwrap(),
                expected_ct
            );
        }

        for blocked in ["/alexa/ui", "/alexa", "/does-not-exist.xyz"] {
            let req = Request::builder().uri(blocked).body(Body::empty()).unwrap();
            let resp = serve_static_asset(req).await;
            assert_eq!(
                resp.status(),
                StatusCode::NOT_FOUND,
                "expected 404 for {blocked}"
            );
        }
    }

    #[test]
    fn maps_common_asset_mime_types() {
        assert_eq!(
            mime_for_path("app.js"),
            "application/javascript; charset=utf-8"
        );
        assert_eq!(mime_for_path("style.css"), "text/css; charset=utf-8");
        assert_eq!(mime_for_path("logo.png"), "image/png");
        assert_eq!(mime_for_path("photo.jpg"), "image/jpeg");
        assert_eq!(mime_for_path("fav.ico"), "image/x-icon");
        assert_eq!(
            mime_for_path("data.json"),
            "application/json; charset=utf-8"
        );
        assert_eq!(mime_for_path("font.woff2"), "font/woff2");
        assert_eq!(mime_for_path("blob.bin"), "application/octet-stream");
    }
}
