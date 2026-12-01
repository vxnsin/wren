use bytes::Bytes;
use http_body_util::Full;
use hyper::{Response, header};

const INDEX: &str = include_str!("../web/index.html");
const JS: &str = include_str!("../web/app.js");
const CSS: &str = include_str!("../web/app.css");
const LOGO: &str = include_str!("../docs/logo.svg");
const WORDMARK: &str = include_str!("../docs/wordmark.svg");
const FAVICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="2 8 108 84"><defs><linearGradient id="g" x1="0" y1="1" x2="1" y2="0"><stop offset="0" stop-color="#ea580c"/><stop offset="1" stop-color="#fbbf24"/></linearGradient></defs><g transform="translate(6 10)"><path d="M22 50 L6 14 Q5 10 9 11 L19 15 Q24 17 26 22 L32 40 Z" fill="url(#g)"/><path d="M18 52 C18 36 32 26 48 28 C54 28.8 58 31 61 34 C62 22 70 16 78 18 C85 19.5 89 25 89 31 C89 46 78 66 52 68 C32 69.5 18 64 18 52 Z" fill="url(#g)"/><path d="M88 26 L99 29.5 L88 33 Z" fill="#f59e0b"/><circle cx="79" cy="26" r="3.6" fill="#1c1917"/><path d="M34 48 C42 40 54 40 62 46" fill="none" stroke="#fff" stroke-opacity=".6" stroke-width="4" stroke-linecap="round"/><path d="M38 56 C46 50 56 50 63 54" fill="none" stroke="#fff" stroke-opacity=".4" stroke-width="4" stroke-linecap="round"/><path d="M44 68 L40 78 M56 67 L58 78" stroke="#a8a29e" stroke-width="3.5" stroke-linecap="round"/></g></svg>"##;

/// Inline styles are needed for HTML mail shown in the reader; scripts never run there.
const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https: http:; \
                   font-src 'self' data:; connect-src 'self'; frame-src 'self' blob: data: about:; frame-ancestors 'none'; \
                   base-uri 'none'; form-action 'self'; object-src 'none'";

pub fn serve(path: &str) -> Response<Full<Bytes>> {
    let file = path.rsplit('/').next().unwrap_or("");
    let (status, ctype, body) = match path {
        "/app.js" => (200, "text/javascript; charset=utf-8", JS),
        "/app.css" => (200, "text/css; charset=utf-8", CSS),
        "/logo.svg" => (200, "image/svg+xml", LOGO),
        "/wordmark.svg" => (200, "image/svg+xml", WORDMARK),
        "/favicon.svg" => (200, "image/svg+xml", FAVICON),
        _ if file.contains('.') => (404, "text/plain; charset=utf-8", "not found"),
        _ => (200, "text/html; charset=utf-8", INDEX),
    };
    let mut r = Response::new(Full::new(Bytes::from_static(body.as_bytes())));
    *r.status_mut() = hyper::StatusCode::from_u16(status).unwrap_or(hyper::StatusCode::OK);
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, header::HeaderValue::from_static(ctype));
    h.insert(header::CONTENT_SECURITY_POLICY, header::HeaderValue::from_static(CSP));
    h.insert(header::X_FRAME_OPTIONS, header::HeaderValue::from_static("DENY"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, header::HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, header::HeaderValue::from_static("no-referrer"));
    h.insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-cache"));
    r
}
