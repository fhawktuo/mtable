use axum::{
    body::Body,
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};

fn asset(path: &str) -> Option<(&'static str, &'static [u8])> {
    include!(concat!(env!("OUT_DIR"), "/web.rs"))
}

pub fn serve(method: &Method, path: &str) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, "GET, HEAD")],
        )
            .into_response();
    }
    let file = match asset(path) {
        Some(file) => file,
        None if ["/assets/", "/report/", "/licenses/"]
            .iter()
            .any(|prefix| path.starts_with(prefix)) =>
        {
            return StatusCode::NOT_FOUND.into_response();
        }
        None => asset("/index.html").expect("embedded index.html"),
    };
    let (mime, bytes) = file;
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from(bytes)
    };
    Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_LENGTH, bytes.len())
        .body(body)
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_spa_and_files_without_exposing_the_build_directory() {
        let page = serve(&Method::GET, "/bases/123");
        assert_eq!(
            page.headers()[header::CONTENT_TYPE],
            "text/html; charset=utf-8"
        );
        assert_eq!(serve(&Method::GET, "/assets/missing.js").status(), 404);
        assert_eq!(serve(&Method::POST, "/").status(), 405);
        assert_eq!(
            serve(&Method::HEAD, "/report/report.js").headers()[header::CONTENT_LENGTH],
            asset("/report/report.js").unwrap().1.len().to_string()
        );
        assert!(asset("/.vite/manifest.json").is_none());
        assert!(asset("/licenses/NOTICE.txt").is_some());
    }
}
