//! Compile-time embedded frontend assets served by standalone `mechbench`.

use axum::{
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
};

include!(concat!(env!("OUT_DIR"), "/embedded_web.rs"));

type EmbeddedEntry = (&'static str, &'static str, &'static [u8]);

/// Returns true when `web/dist` was present at compile time and embedded.
#[must_use]
pub fn is_available() -> bool {
    !EMBEDDED_FILES.is_empty()
}

fn lookup_in(files: &[EmbeddedEntry], rel_path: &str) -> Option<(&'static str, &'static [u8])> {
    let idx = files
        .binary_search_by_key(&rel_path, |&(path, _, _)| path)
        .ok()?;
    let &(_, mime, bytes) = &files[idx];
    Some((mime, bytes))
}

fn serve_from_table(files: &[EmbeddedEntry], uri: &Uri) -> Response {
    let trimmed = uri.path().trim_start_matches('/');
    let key = if trimmed.is_empty() || trimmed.ends_with('/') {
        "index.html"
    } else {
        trimmed
    };

    if let Some((mime, bytes)) = lookup_in(files, key) {
        let cache = if key.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else if std::path::Path::new(key)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("html"))
        {
            "no-cache"
        } else {
            "public, max-age=3600"
        };
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, cache)],
            bytes,
        )
            .into_response();
    }

    // SPA fallback for extensionless client paths; real missing assets get 404.
    let has_extension = key
        .rsplit('/')
        .next()
        .is_some_and(|segment| segment.contains('.'));
    if !has_extension && let Some((mime, bytes)) = lookup_in(files, "index.html") {
        return (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, mime),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            bytes,
        )
            .into_response();
    }

    StatusCode::NOT_FOUND.into_response()
}

/// Serves an embedded static file, falling back to `index.html` for extensionless
/// SPA routes.
pub async fn serve_embedded(uri: Uri) -> Response {
    serve_from_table(EMBEDDED_FILES, &uri)
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    const SAMPLE_FILES: &[EmbeddedEntry] = &[
        (
            "assets/app.js",
            "text/javascript; charset=utf-8",
            b"console.log(1);",
        ),
        ("favicon.svg", "image/svg+xml", b"<svg/>"),
        (
            "index.html",
            "text/html; charset=utf-8",
            b"<!doctype html>index",
        ),
        (
            "player-stage.html",
            "text/html; charset=utf-8",
            b"<!doctype html>stage",
        ),
    ];

    async fn read_body(resp: Response) -> (StatusCode, Option<String>, Option<String>, Vec<u8>) {
        let status = resp.status();
        let content_type = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let cache = resp
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let bytes = resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        (status, content_type, cache, bytes)
    }

    #[tokio::test]
    async fn serves_index_assets_spa_fallback_and_404_from_table() {
        let (status, ct, cache, body) =
            read_body(serve_from_table(SAMPLE_FILES, &Uri::from_static("/"))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ct.as_deref(), Some("text/html; charset=utf-8"));
        assert_eq!(cache.as_deref(), Some("no-cache"));
        assert_eq!(body, b"<!doctype html>index");

        let (status, ct, cache, body) = read_body(serve_from_table(
            SAMPLE_FILES,
            &Uri::from_static("/assets/app.js"),
        ))
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ct.as_deref(), Some("text/javascript; charset=utf-8"));
        assert_eq!(
            cache.as_deref(),
            Some("public, max-age=31536000, immutable")
        );
        assert_eq!(body, b"console.log(1);");

        let (status, ct, cache, body) = read_body(serve_from_table(
            SAMPLE_FILES,
            &Uri::from_static("/player-stage.html"),
        ))
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ct.as_deref(), Some("text/html; charset=utf-8"));
        assert_eq!(cache.as_deref(), Some("no-cache"));
        assert_eq!(body, b"<!doctype html>stage");

        let (status, ct, cache, _) = read_body(serve_from_table(
            SAMPLE_FILES,
            &Uri::from_static("/favicon.svg"),
        ))
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ct.as_deref(), Some("image/svg+xml"));
        assert_eq!(cache.as_deref(), Some("public, max-age=3600"));

        // Extensionless client routes fall back to index.html.
        let (status, ct, cache, body) = read_body(serve_from_table(
            SAMPLE_FILES,
            &Uri::from_static("/codex/sniper"),
        ))
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ct.as_deref(), Some("text/html; charset=utf-8"));
        assert_eq!(cache.as_deref(), Some("no-cache"));
        assert_eq!(body, b"<!doctype html>index");

        // Missing files with extensions return 404 instead of index.html.
        let (status, _, _, _) = read_body(serve_from_table(
            SAMPLE_FILES,
            &Uri::from_static("/missing.js"),
        ))
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Empty table returns 404 even for root.
        let (status, _, _, _) = read_body(serve_from_table(&[], &Uri::from_static("/"))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}
