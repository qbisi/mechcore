//! Compile-time embedded frontend assets served by standalone `mechbench serve`.

use axum::{
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
};

include!(concat!(env!("OUT_DIR"), "/embedded_web.rs"));

/// Returns true when `web/dist` was present at compile time and embedded.
#[must_use]
pub fn is_available() -> bool {
    !EMBEDDED_FILES.is_empty()
}

fn lookup(rel_path: &str) -> Option<(&'static str, &'static [u8])> {
    let idx = EMBEDDED_FILES
        .binary_search_by_key(&rel_path, |&(path, _, _)| path)
        .ok()?;
    let &(_, mime, bytes) = &EMBEDDED_FILES[idx];
    Some((mime, bytes))
}

/// Serves an embedded static file, falling back to `index.html` for extensionless
/// SPA routes.
pub async fn serve_embedded(uri: Uri) -> Response {
    let trimmed = uri.path().trim_start_matches('/');
    let key = if trimmed.is_empty() || trimmed.ends_with('/') {
        "index.html"
    } else {
        trimmed
    };

    if let Some((mime, bytes)) = lookup(key) {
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
    if !has_extension && let Some((mime, bytes)) = lookup("index.html") {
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
