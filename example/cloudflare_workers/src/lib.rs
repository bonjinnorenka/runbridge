use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use runbridge::cloudflare::{handle_fetch, CloudflareRequestExt};
use runbridge::error::Error;
use runbridge::{handler, Cookie, Middleware, Next, Request, Response, RunBridge};
use serde::{Deserialize, Serialize};
use worker::send::IntoSendFuture;
use worker::{event, Context, Env};

/// `hello gzip` を gzip 圧縮したもの
const HELLO_GZIP: &[u8] = &[
    0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0xff, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x57,
    0x48, 0xaf, 0xca, 0x2c, 0x00, 0x00, 0x19, 0x6a, 0xd2, 0xdf, 0x0a, 0x00, 0x00, 0x00,
];

struct AppState {
    greeting: &'static str,
}

struct Checked;

#[async_trait]
impl Middleware for Checked {
    async fn handle(&self, req: Request, next: Next<'_>) -> Result<Response, Error> {
        let mut res = next.run(req).await?;
        res.headers.append("X-Checked", "true");
        Ok(res)
    }
}

#[derive(Serialize, Deserialize)]
struct Item {
    id: u32,
    name: String,
    tags: Vec<String>,
    price: f64,
}

fn count(req: &Request) -> u32 {
    req.query.get("n").and_then(|v| v.parse().ok()).unwrap_or(1)
}

fn kv_err(err: impl std::fmt::Display) -> Error {
    Error::ExternalServiceError(err.to_string())
}

fn build_app() -> RunBridge {
    RunBridge::builder()
        .state(Arc::new(AppState { greeting: "Hello" }))
        .middleware(Checked)
        .handler(handler::get("/hello", |req: Request| {
            let state = req.context().app_state::<AppState>().unwrap();
            let name = req.query.get("name").unwrap_or("World");
            Ok(format!("{}, {}!", state.greeting, name))
        }))
        .handler(handler::get("/users/{id}", |req: Request| {
            Response::ok()
                .with_cookie(Cookie::new("a", "1"))
                .with_cookie(Cookie::new("b", "2"))
                .json(&serde_json::json!({ "id": req.path_params["id"] }))
        }))
        .handler(handler::get("/empty", |_req: Request| {
            Ok(Response::no_content())
        }))
        // body を付けてはいけないステータスに body が付いていても 304 として返る
        .handler(handler::get("/not-modified", |_req: Request| {
            Ok(Response::new(304)
                .with_header("ETag", "\"v1\"")
                .with_body("ignored"))
        }))
        // Workers が受け付けない 200〜599 以外のステータスは 500 として返る
        .handler(handler::get("/status/{code}", |req: Request| {
            let code = req.path_params["code"]
                .parse()
                .map_err(|_| Error::ValidationError("invalid status code".into()))?;
            Ok(Response::new(code).with_body("body"))
        }))
        // 圧縮済みの body はそのまま送られる
        .handler(handler::get("/precompressed", |_req: Request| {
            Ok(Response::ok()
                .with_header("Content-Type", "text/plain")
                .with_header("Content-Encoding", "gzip")
                .with_body(HELLO_GZIP))
        }))
        // body のデシリアライズ + 再シリアライズ
        .handler(handler::post(
            "/items",
            |_req: Request, items: Vec<Item>| Response::ok().json(&items),
        ))
        // CPU時間の感覚を掴むための純粋な計算（FNV-1a を n * 1000 回）
        .handler(handler::get("/cpu", |req: Request| {
            let mut h: u64 = 0xcbf29ce484222325;
            for i in 0..u64::from(count(&req)) * 1000 {
                h = (h ^ (i & 0xff)).wrapping_mul(0x100000001b3);
            }
            Ok(format!("{h:x}"))
        }))
        // バインディング利用例: !Send な JS future を into_send() で包む
        .handler(handler::async_get("/kv/{key}", |req: Request| {
            async move {
                let kv = req
                    .cf_env()
                    .ok_or_else(|| kv_err("env missing"))?
                    .kv("KV")
                    .map_err(kv_err)?;
                let key = &req.path_params["key"];
                let n: u32 = kv
                    .get(key)
                    .text()
                    .await
                    .map_err(kv_err)?
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                kv.put(key, (n + 1).to_string())
                    .map_err(kv_err)?
                    .execute()
                    .await
                    .map_err(kv_err)?;
                Ok((n + 1).to_string())
            }
            .into_send()
        }))
        .build()
}

#[event(fetch)]
async fn fetch(req: worker::Request, env: Env, ctx: Context) -> worker::Result<worker::Response> {
    // isolate ごとに1回だけ構築し、以降のリクエストで使い回す
    static APP: OnceLock<RunBridge> = OnceLock::new();
    handle_fetch(APP.get_or_init(build_app), req, env, ctx).await
}
