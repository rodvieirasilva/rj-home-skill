use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

const OPENAPI_JSON: &str = include_str!("../../assets/openapi.json");
const SWAGGER_HTML: &str = include_str!("../../assets/swagger.html");
const LLMS_TXT: &str = include_str!("../../assets/llms.txt");

pub async fn openapi_json() -> Response {
    let mut resp = (StatusCode::OK, OPENAPI_JSON).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    resp
}

pub async fn swagger_ui() -> Response {
    let mut resp = (StatusCode::OK, SWAGGER_HTML).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    resp
}

pub async fn llms_txt() -> Response {
    let mut resp = (StatusCode::OK, LLMS_TXT).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    resp
}
