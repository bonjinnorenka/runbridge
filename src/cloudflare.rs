//! Cloudflare Workers向けの実装（実験的）
//!
//! `wasm32-unknown-unknown` + workers-rs (`worker` crate) 上で動作する。
//! サーバーを起動する `run_*` ではなく、`#[event(fetch)]` から呼ぶ変換関数を提供する。

use futures_util::StreamExt;
use log::{info, warn};
use std::str::FromStr;
use worker::send::SendWrapper;
use worker::{js_sys, Context, EncodeBody, Env, Headers};

use crate::common::utils::{parse_max_body_size, MAX_BODY_SIZE_ENV};
use crate::common::{
    parse_cookie_header, parse_query_string, HeaderMap, Method, Request, Response,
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

/// Workers では `std::env` が使えないため、バインディングから上限を読む
///
/// wrangler の vars は文字列と数値のどちらでも書けるので両方を受け付ける。
fn max_body_size(env: &Env) -> usize {
    let value = js_sys::Reflect::get(env, &MAX_BODY_SIZE_ENV.into()).ok();
    let value = value.and_then(|v| v.as_string().or_else(|| v.as_f64().map(|n| n.to_string())));
    parse_max_body_size(value.as_deref())
}

fn check_body_size(len: usize, max: usize) -> Result<(), Error> {
    if len > max {
        return Err(Error::PayloadTooLarge(format!(
            "Body too large (>{} bytes)",
            max
        )));
    }
    Ok(())
}

/// 上限を超えた時点で読み込みを打ち切り、残りをメモリに載せない
async fn read_body(req: &mut worker::Request, max: usize) -> Result<Vec<u8>, Error> {
    let read_error = |err: worker::Error| Error::InvalidRequestBody(err.to_string());
    let mut stream = req.stream().map_err(read_error)?;
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(read_error)?;
        check_body_size(body.len() + chunk.len(), max)?;
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

async fn convert_request(req: &mut worker::Request, max_body: usize) -> Result<Request, Error> {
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
        // Content-Length で分かる場合は読み始める前に弾く
        if let Some(len) = headers.get("content-length").and_then(|v| v.parse().ok()) {
            check_body_size(len, max_body)?;
        }
        request.body = Some(read_body(req, max_body).await?.into());
    }

    request.headers = headers;
    request.decompress_gzip_body_with_limit(max_body)?;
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

    // 範囲外のステータスでは Response コンストラクタが例外を投げ、worker crate の unwrap で
    // panic して処理中の他のリクエストも巻き込むため、500 に置き換える
    let status = if (200..=599).contains(&response.status) {
        response.status
    } else {
        warn!("Unsupported status {} replaced with 500", response.status);
        500
    };

    let mut builder = worker::Response::builder()
        .with_status(status)
        .with_headers(headers);
    // body はハンドラーがエンコード済み。既定の Automatic では Workers がもう一度圧縮してしまう
    if response.headers.contains_key("content-encoding") {
        builder = builder.with_encode_body(EncodeBody::Manual);
    }
    // これらのステータスに body を渡すと、空でも Response コンストラクタが例外を投げる
    let null_body = matches!(status, 204 | 205 | 304);
    Ok(match response.body {
        Some(body) if !null_body && !body.is_empty() => builder.fixed(body.into()),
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
    let mut request = match convert_request(&mut req, max_body_size(&env)).await {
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
