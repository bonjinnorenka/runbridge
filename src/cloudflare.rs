//! Cloudflare Workers向けの実装（実験的）
//!
//! `wasm32-unknown-unknown` + workers-rs (`worker` crate) 上で動作する。
//! サーバーを起動する `run_*` ではなく、`#[event(fetch)]` から呼ぶ変換関数を提供する。

use log::{info, warn};
use std::str::FromStr;
use worker::send::SendWrapper;
use worker::{Context, Env, Headers};

use crate::common::{
    get_max_body_size, parse_cookie_header, parse_query_string, HeaderMap, Method, Request,
    Response,
};
use crate::error::Error;
use crate::RunBridge;

const ENV_KEY: &str = "runbridge.cloudflare.env";

/// ハンドラーから Workers のバインディング（KV / D1 / secret 等）へアクセスするための拡張
///
/// バインディングの future は `!Send` なので、await 時に
/// `worker::send::IntoSendFuture::into_send` で包む必要がある。
pub trait CloudflareRequestExt {
    fn cf_env(&self) -> Option<&Env>;
}

impl CloudflareRequestExt for Request {
    fn cf_env(&self) -> Option<&Env> {
        self.context()
            .get::<SendWrapper<Env>>(ENV_KEY)
            .map(|env| &env.0)
    }
}

fn check_body_size(len: usize) -> Result<(), Error> {
    let max = get_max_body_size();
    if len > max {
        return Err(Error::PayloadTooLarge(format!(
            "Body too large (>{} bytes)",
            max
        )));
    }
    Ok(())
}

async fn convert_request(req: &mut worker::Request) -> Result<Request, Error> {
    let method_name = req.inner().method();
    let method = Method::from_str(&method_name).map_err(|_| {
        Error::InvalidRequestBody(format!("Unsupported HTTP method: {}", method_name))
    })?;

    let url = req
        .url()
        .map_err(|err| Error::InternalServerError(err.to_string()))?;
    let mut request = Request::new(method, url.path().to_string());
    request.query = parse_query_string(url.query().unwrap_or(""));

    let mut headers = HeaderMap::new();
    for (key, value) in req.headers().entries() {
        headers.append(key, value);
    }
    if let Some(cookie_header) = headers.get("cookie") {
        request.cookies = parse_cookie_header(cookie_header);
    }

    if req.inner().body().is_some() {
        // 巨大な body を wasm メモリへコピーする前に Content-Length で弾く
        if let Some(len) = headers.get("content-length").and_then(|v| v.parse().ok()) {
            check_body_size(len)?;
        }
        let bytes = req
            .bytes()
            .await
            .map_err(|err| Error::InvalidRequestBody(err.to_string()))?;
        check_body_size(bytes.len())?;
        request.body = Some(bytes.into());
    }

    request.headers = headers;
    request.decompress_gzip_body()?;
    Ok(request)
}

fn convert_response(response: Response) -> worker::Result<worker::Response> {
    let headers = Headers::new();
    for (key, value) in &response.headers {
        headers.append(key, value)?;
    }
    for cookie in response.cookies {
        headers.append("Set-Cookie", &cookie.to_header_value())?;
    }

    let builder = worker::Response::builder()
        .with_status(response.status)
        .with_headers(headers);
    // 204 等の null body status に空配列を渡すと Response コンストラクタが例外を投げる
    Ok(match response.body {
        Some(body) if !body.is_empty() => builder.fixed(body.into()),
        _ => builder.empty(),
    })
}

/// Workers の fetch イベントを RunBridge アプリケーションで処理する
pub async fn handle_fetch(
    app: &RunBridge,
    mut req: worker::Request,
    env: Env,
    _ctx: Context,
) -> worker::Result<worker::Response> {
    let mut request = match convert_request(&mut req).await {
        Ok(request) => request,
        Err(err) => {
            warn!("Failed to convert Workers request: {}", err);
            return convert_response(Response::from_error(&err));
        }
    };
    request.context_mut().set(ENV_KEY, SendWrapper::new(env));

    info!("Received request: {} {}", request.method, request.path);
    convert_response(app.handle_request(request).await)
}
