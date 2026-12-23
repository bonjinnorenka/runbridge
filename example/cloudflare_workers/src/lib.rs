use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use runbridge::cloudflare::{handle_fetch, CloudflareRequestExt};
use runbridge::error::Error;
use runbridge::{handler, Cookie, Middleware, Next, Request, Response, RunBridge};
use serde::{Deserialize, Serialize};
use worker::send::IntoSendFuture;
use worker::{event, Context, Env};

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
