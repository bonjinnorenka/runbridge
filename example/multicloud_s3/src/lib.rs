//! 同じハンドラーを Lambda / Cloud Run / CGI / Cloudflare Workers で動かすサンプル

pub mod s3;

use std::sync::Arc;

use async_trait::async_trait;
use runbridge::error::Error;
use runbridge::{handler, Handler, Method, Request, Response, RunBridge};
use s3::S3Config;

// Workers の future は !Send なので wasm32 でだけ包む。ネイティブでは何もしない
#[cfg(target_arch = "wasm32")]
use worker::send::IntoSendFuture;

#[cfg(not(target_arch = "wasm32"))]
trait IntoSendFuture: Sized {
    fn into_send(self) -> Self {
        self
    }
}
#[cfg(not(target_arch = "wasm32"))]
impl<F: std::future::Future> IntoSendFuture for F {}

const PRESIGN_EXPIRES_SECS: u32 = 300;

impl S3Config {
    /// 環境変数 (ネイティブ) または vars / secrets (Workers) から設定を読む
    pub fn load(get: impl Fn(&str) -> Option<String>) -> Result<Self, Error> {
        let required = |name: &str| {
            get(name).ok_or_else(|| Error::ConfigurationError(format!("{name} is not set")))
        };
        Ok(Self {
            endpoint: required("S3_ENDPOINT")?.trim_end_matches('/').to_string(),
            region: required("S3_REGION")?,
            bucket: required("S3_BUCKET")?,
            // AWS_* は Lambda が実行ロールの一時認証情報を入れる名前
            access_key_id: required("AWS_ACCESS_KEY_ID")?,
            secret_access_key: required("AWS_SECRET_ACCESS_KEY")?,
            session_token: get("AWS_SESSION_TOKEN").filter(|token| !token.is_empty()),
        })
    }
}

fn s3(req: &Request) -> Result<Arc<S3Config>, Error> {
    req.context()
        .app_state()
        .ok_or_else(|| Error::ConfigurationError("S3Config is not registered".into()))
}

async fn object(req: Request, method: reqwest::Method) -> Result<Response, Error> {
    let key = &req.path_params["key"];
    let body = req.body.clone().unwrap_or_default();
    let (status, body) = s3(&req)?
        .send(method, key, body)
        .await
        .map_err(|err| Error::ExternalServiceError(err.to_string()))?;
    match status {
        200 => Ok(Response::ok()
            .with_header("Content-Type", "application/octet-stream")
            .with_body(body)),
        404 => Err(Error::ResourceNotFound(key.clone())),
        // S3 のエラー本文にはアクセスキー ID などが含まれるため、クライアントへ返さない
        _ => Err(Error::ExternalServiceError(format!("S3 returned {status}"))),
    }
}

// handler::put は JSON body 用なので、生の body を扱うために Handler を直接実装する
struct PutObject;

#[async_trait]
impl Handler for PutObject {
    async fn handle(&self, req: Request) -> Result<Response, Error> {
        object(req, reqwest::Method::PUT).into_send().await
    }
}

fn presign(req: Request) -> Result<Response, Error> {
    let method = match req.path_params["method"].as_str() {
        "get" => "GET",
        "put" => "PUT",
        other => return Err(Error::ValidationError(format!("unsupported: {other}"))),
    };
    let url = s3(&req)?.presign(method, &req.path_params["key"], PRESIGN_EXPIRES_SECS);
    Ok(Response::ok()
        .with_header("Content-Type", "text/plain")
        .with_header("Cache-Control", "no-store")
        .with_body(url))
}

pub fn build_app(config: S3Config) -> RunBridge {
    RunBridge::builder()
        .state(Arc::new(config))
        .handler(handler::async_get("/objects/{key}", |req: Request| {
            object(req, reqwest::Method::GET).into_send()
        }))
        .handler(handler::route(Method::PUT, "/objects/{key}", PutObject))
        .handler(handler::get("/presign/{method}/{key}", presign))
        .build()
}

#[cfg(target_arch = "wasm32")]
#[worker::event(fetch)]
async fn fetch(
    req: worker::Request,
    env: worker::Env,
    ctx: worker::Context,
) -> worker::Result<worker::Response> {
    static APP: std::sync::OnceLock<RunBridge> = std::sync::OnceLock::new();
    let app = match APP.get() {
        Some(app) => app,
        None => {
            let config = S3Config::load(|name| env.var(name).ok().map(|value| value.to_string()))
                .map_err(|err| worker::Error::RustError(err.to_string()))?;
            APP.get_or_init(|| build_app(config))
        }
    };
    runbridge::cloudflare::handle_fetch(app, req, env, ctx).await
}
