//! 로컬 서버 보호: 다른 웹사이트(CSRF, DNS 리바인딩)와 토큰을 모르는 프로세스를 막는다.

use crate::App;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use std::fs::File;
use std::io::Read;
use std::sync::Arc;

/// 실행할 때마다 새로 만드는 256비트 토큰.
pub fn new_token() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn text(headers: &HeaderMap, name: HeaderName) -> &str {
    headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default()
}

pub(crate) async fn guard(State(app): State<Arc<App>>, request: Request, next: Next) -> Response {
    let mut response = check(&app, request, next).await;
    for (name, value) in [
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; style-src 'self'; script-src 'self'; connect-src 'self'; \
             form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
        ),
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ] {
        response.headers_mut().insert(name, HeaderValue::from_static(value));
    }
    response
}

async fn check(app: &App, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let host = text(headers, header::HOST);
    let known = ["127.0.0.1", "localhost"].iter().any(|h| host == format!("{h}:{}", app.port));
    if !known {
        return (StatusCode::FORBIDDEN, "허용하지 않는 주소입니다").into_response();
    }
    if request.method() != Method::GET && text(headers, header::ORIGIN) != format!("http://{host}")
    {
        return (StatusCode::FORBIDDEN, "다른 사이트에서 보낸 요청입니다").into_response();
    }

    let cookie = format!("pgdesk_{}", app.port);
    let signed_in = text(headers, header::COOKIE)
        .split("; ")
        .filter_map(|pair| pair.split_once('='))
        .any(|(name, value)| name == cookie && same(value, &app.token));
    let offered = (request.uri().path() == "/")
        .then(|| request.uri().query()?.strip_prefix("token="))
        .flatten();
    if let Some(offered) = offered
        && same(offered, &app.token)
    {
        // 주소창과 이후 요청에 토큰이 남지 않도록 쿠키로 옮긴다.
        let value = format!("{cookie}={}; HttpOnly; SameSite=Strict; Path=/", app.token);
        return ([(header::SET_COOKIE, value)], Redirect::to("/")).into_response();
    }
    if !signed_in {
        let message = "터미널에 나온 주소로 여세요";
        return (StatusCode::UNAUTHORIZED, message).into_response();
    }
    next.run(request).await
}
