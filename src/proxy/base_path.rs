use super::{infer_user_model_request_app, model_list};

/// Correct only the base URL. Keep the endpoint and the entire model suffix verbatim.
pub(crate) fn corrected(path: &str) -> Option<String> {
    fn segment(s: &str) -> (&str, &str) {
        let (head, rest) = s.split_once('/').unwrap_or((s, ""));
        (head, rest.trim_start_matches('/'))
    }

    let bare = path.strip_prefix('/')?.trim_start_matches('/');
    let (first, rest) = segment(bare);
    let (second, tail) = segment(rest);
    let (prefix, endpoint) = match (first, second) {
        ("gemini", "v1") => ("/gemini/v1/", tail),
        ("gemini", "v1beta") => ("/gemini/v1beta/", tail),
        ("v1", "v1") => ("/v1/", tail),
        ("v1" | "v1beta", "v1beta") => ("/v1beta/", tail),
        ("v1", _) => ("/v1/", rest),
        ("v1beta", _) => ("/v1beta/", rest),
        ("models", _) if rest.contains(':') => ("/v1beta/", bare),
        _ => ("/v1/", bare),
    };
    if path.strip_prefix(prefix) == Some(endpoint) {
        return None;
    }
    let candidate = format!("{prefix}{endpoint}");
    (infer_user_model_request_app(&candidate).is_some() || model_list::is_path(&candidate))
        .then_some(candidate)
}

pub(crate) fn rewritten_uri(uri: &axum::http::Uri, corrected: String) -> Option<axum::http::Uri> {
    let mut path = corrected;
    if let Some(query) = uri.query() {
        path.push('?');
        path.push_str(query);
    }
    let target = axum::http::Uri::try_from(path).ok()?;
    let mut parts = uri.clone().into_parts();
    parts.path_and_query = target.into_parts().path_and_query;
    Some(axum::http::Uri::from_parts(parts).unwrap())
}
