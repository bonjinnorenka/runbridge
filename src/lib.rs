//! RunBridge: AWS LambdaとGoogle Cloud Run向けの統一サーバレスAPIフレームワーク
//!
//! 単一のコードベースで異なるサーバレス環境に対応するためのライブラリ

#[cfg(all(
    not(feature = "allow_feature_conflicts"),
    feature = "lambda",
    feature = "cloud_run"
))]
compile_error!(
    "Conflicting features: 'lambda' and 'cloud_run' cannot be enabled together. Choose exactly one."
);

#[cfg(all(
    not(feature = "allow_feature_conflicts"),
    feature = "lambda",
    feature = "cgi"
))]
compile_error!(
    "Conflicting features: 'lambda' and 'cgi' cannot be enabled together. Choose exactly one."
);

#[cfg(all(
    not(feature = "allow_feature_conflicts"),
    feature = "cloud_run",
    feature = "cgi"
))]
compile_error!(
    "Conflicting features: 'cloud_run' and 'cgi' cannot be enabled together. Choose exactly one."
);

#[cfg(all(
    not(feature = "lambda"),
    not(feature = "cloud_run"),
    not(feature = "cgi"),
    not(feature = "cloudflare")
))]
#[deprecated(
    note = "No target feature enabled. Enable one of: 'lambda', 'cloud_run', 'cgi', or 'cloudflare'."
)]
pub const _RUNBRIDGE_NO_TARGET_FEATURE_WARNING: () = ();

#[cfg(all(
    not(feature = "lambda"),
    not(feature = "cloud_run"),
    not(feature = "cgi"),
    not(feature = "cloudflare")
))]
#[allow(deprecated)]
const _: () = {
    let _ = _RUNBRIDGE_NO_TARGET_FEATURE_WARNING;
};

pub mod common;
pub mod cors;
pub mod error;
pub mod error_handler;
pub mod handler;
pub mod router;

#[cfg(feature = "lambda")]
pub mod lambda;

#[cfg(feature = "cloud_run")]
pub mod cloudrun;

#[cfg(feature = "cgi")]
pub mod cgi;

// --all-features のネイティブテストを壊さないよう wasm32 に限定する
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
pub mod cloudflare;

pub use common::*;
pub use cors::*;
pub use error::*;
pub use error_handler::*;
pub use handler::*;
pub use router::Router;

use async_trait::async_trait;
use std::any::Any;
use std::collections::HashSet;
use std::sync::Arc;

/// リクエストを処理するアプリケーションを構築するためのビルダー
pub struct RunBridgeBuilder {
    routes: Vec<handler::Route>,
    router_scopes: Vec<router::RouterScope>,
    middlewares: Vec<Arc<dyn common::Middleware>>,
    fallback: Option<Arc<dyn common::Handler>>,
    state: Option<Arc<dyn Any + Send + Sync>>,
    error_handler: Arc<dyn error_handler::ErrorHandler>,
}

impl Default for RunBridgeBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl RunBridgeBuilder {
    pub fn new() -> Self {
        Self {
            routes: Vec::new(),
            router_scopes: Vec::new(),
            middlewares: Vec::new(),
            fallback: None,
            state: None,
            error_handler: error_handler::default_error_handler(),
        }
    }

    pub fn handler(mut self, route: handler::Route) -> Self {
        if self
            .routes
            .iter()
            .any(|existing| existing.method() == route.method() && existing.path() == route.path())
        {
            log::warn!(
                "Duplicate route registration ignored: {} {}",
                route.method(),
                route.path()
            );
            return self;
        }

        self.routes.push(route);
        self
    }

    fn has_route(&self, method: common::Method, path: &str) -> bool {
        self.routes
            .iter()
            .any(|existing| existing.method() == method && existing.path() == path)
    }

    pub fn try_fixed_file<P>(
        self,
        route_path: impl Into<String>,
        file_path: P,
    ) -> Result<Self, error::Error>
    where
        P: AsRef<std::path::Path>,
    {
        self.try_fixed_file_with(route_path, file_path, handler::FixedFileOptions::new())
    }

    pub fn fixed_file<P>(self, route_path: impl Into<String>, file_path: P) -> Self
    where
        P: AsRef<std::path::Path>,
    {
        self.try_fixed_file(route_path, file_path)
            .unwrap_or_else(|err| panic!("Failed to register fixed file: {}", err))
    }

    pub fn try_fixed_file_with<P>(
        mut self,
        route_path: impl Into<String>,
        file_path: P,
        options: handler::FixedFileOptions,
    ) -> Result<Self, error::Error>
    where
        P: AsRef<std::path::Path>,
    {
        let route_path = route_path.into();
        handler::fixed_file::validate_fixed_file_route_path(&route_path)?;
        handler::fixed_file::validate_fixed_file_options(&options)?;

        if self.has_route(common::Method::GET, &route_path) {
            return Err(error::Error::ConfigurationError(format!(
                "fixed file route conflicts with an existing GET route: {}",
                route_path
            )));
        }

        if options.register_head && self.has_route(common::Method::HEAD, &route_path) {
            return Err(error::Error::ConfigurationError(format!(
                "fixed file route conflicts with an existing HEAD route: {}",
                route_path
            )));
        }

        let loaded = handler::fixed_file::load_fixed_file(file_path.as_ref(), options)?;
        let register_head = loaded.register_head;
        let asset = Arc::new(loaded.asset);

        self = self.handler(handler::try_route(
            common::Method::GET,
            route_path.clone(),
            handler::fixed_file::FixedFileHandler::new(Arc::clone(&asset)),
        )?);

        if register_head {
            self = self.handler(handler::try_route(
                common::Method::HEAD,
                route_path,
                handler::fixed_file::FixedFileHandler::new(asset),
            )?);
        }

        Ok(self)
    }

    pub fn fixed_file_with<P>(
        self,
        route_path: impl Into<String>,
        file_path: P,
        options: handler::FixedFileOptions,
    ) -> Self
    where
        P: AsRef<std::path::Path>,
    {
        self.try_fixed_file_with(route_path, file_path, options)
            .unwrap_or_else(|err| panic!("Failed to register fixed file: {}", err))
    }

    pub fn middleware<M>(mut self, middleware: M) -> Self
    where
        M: common::Middleware + 'static,
    {
        self.middlewares.push(Arc::new(middleware));
        self
    }

    pub fn fallback<H>(mut self, handler: H) -> Self
    where
        H: common::Handler + 'static,
    {
        self.fallback = Some(Arc::new(handler));
        self
    }

    pub fn state<T>(mut self, state: Arc<T>) -> Self
    where
        T: Send + Sync + 'static,
    {
        self.state = Some(state);
        self
    }

    pub fn router(mut self, router: router::Router) -> Self {
        let (routes, scopes) = router.into_parts();
        self.router_scopes.extend(scopes);
        for route in routes {
            self = self.handler(route);
        }
        self
    }

    pub fn nest(self, prefix: impl Into<String>, router: router::Router) -> Self {
        let prefix = prefix.into();
        let router = router::Router::new()
            .try_nest(prefix, router)
            .unwrap_or_else(|err| panic!("Failed to nest router: {}", err));
        self.router(router)
    }

    pub fn error_handler<E>(mut self, handler: E) -> Self
    where
        E: error_handler::ErrorHandler + 'static,
    {
        self.error_handler = Arc::new(handler);
        self
    }

    pub fn build(self) -> RunBridge {
        RunBridge {
            routes: self.routes,
            router_scopes: self.router_scopes,
            middlewares: self.middlewares,
            fallback: self.fallback,
            state: self.state,
            error_handler: self.error_handler,
        }
    }
}

/// リクエストを処理するアプリケーション
pub struct RunBridge {
    routes: Vec<handler::Route>,
    router_scopes: Vec<router::RouterScope>,
    middlewares: Vec<Arc<dyn common::Middleware>>,
    fallback: Option<Arc<dyn common::Handler>>,
    state: Option<Arc<dyn Any + Send + Sync>>,
    error_handler: Arc<dyn error_handler::ErrorHandler>,
}

#[derive(Clone)]
struct StaticResponseHandler {
    response: common::Response,
}

#[async_trait]
impl common::Handler for StaticResponseHandler {
    async fn handle(&self, _req: common::Request) -> Result<common::Response, error::Error> {
        Ok(self.response.clone())
    }
}

impl RunBridge {
    pub fn builder() -> RunBridgeBuilder {
        RunBridgeBuilder::new()
    }

    pub fn resolve(&self, path: &str, method: &common::Method) -> handler::RouteMatch<'_> {
        let mut best_score: Option<(usize, usize)> = None;
        let mut candidates: Vec<(&handler::Route, std::collections::HashMap<String, String>)> =
            Vec::new();

        for route in &self.routes {
            let Some(path_params) = route.match_path(path) else {
                continue;
            };
            let score = route.path_score();
            match best_score {
                None => {
                    best_score = Some(score);
                    candidates.push((route, path_params));
                }
                Some(current) if score > current => {
                    best_score = Some(score);
                    candidates.clear();
                    candidates.push((route, path_params));
                }
                Some(current) if score == current => {
                    candidates.push((route, path_params));
                }
                Some(_) => {}
            }
        }

        if candidates.is_empty() {
            return handler::RouteMatch::NotFound;
        }

        for (route, path_params) in &candidates {
            if route.method() == *method {
                return handler::RouteMatch::Matched {
                    route,
                    path_params: path_params.clone(),
                };
            }
        }

        let mut seen = HashSet::new();
        let mut allow = Vec::new();
        for candidate_method in common::Method::ALL {
            for (route, _) in &candidates {
                if route.method() == candidate_method && seen.insert(candidate_method) {
                    allow.push(candidate_method);
                }
            }
        }

        handler::RouteMatch::MethodNotAllowed { allow }
    }

    fn collect_router_middlewares(&self, path: &str) -> Vec<Arc<dyn common::Middleware>> {
        let mut scopes = self
            .router_scopes
            .iter()
            .filter(|scope| scope.matches(path) && !scope.middlewares().is_empty())
            .collect::<Vec<_>>();
        scopes.sort_by_key(|scope| scope.depth());

        let mut middlewares = Vec::new();
        for scope in scopes {
            middlewares.extend(scope.middlewares().iter().cloned());
        }

        middlewares
    }

    pub async fn handle_request(&self, mut request: common::Request) -> common::Response {
        let is_head_request = request.method == common::Method::HEAD;
        request.path_params.clear();
        request
            .context_mut()
            .set_app_state(self.state.as_ref().map(Arc::clone));

        let static_handler;
        let route_middlewares: Vec<Arc<dyn common::Middleware>>;
        let endpoint: &dyn common::Handler = match self.resolve(&request.path, &request.method) {
            handler::RouteMatch::Matched { route, path_params } => {
                request.path_params = path_params;
                route_middlewares = route.middlewares().to_vec();
                route.handler().as_ref()
            }
            handler::RouteMatch::MethodNotAllowed { allow } => {
                route_middlewares = self.collect_router_middlewares(&request.path);
                let allow_header = allow
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                static_handler = StaticResponseHandler {
                    response: common::Response::method_not_allowed()
                        .with_header("Content-Type", "text/plain")
                        .with_header("Allow", allow_header)
                        .with_body("Method Not Allowed".as_bytes().to_vec()),
                };
                &static_handler
            }
            handler::RouteMatch::NotFound => {
                route_middlewares = self.collect_router_middlewares(&request.path);
                if let Some(fallback) = &self.fallback {
                    fallback.as_ref()
                } else {
                    static_handler = StaticResponseHandler {
                        response: common::Response::not_found()
                            .with_header("Content-Type", "text/plain")
                            .with_body("Not Found".as_bytes().to_vec()),
                    };
                    &static_handler
                }
            }
        };

        let error_request = request.clone_without_context();
        let mut middlewares = self.middlewares.clone();
        middlewares.extend(route_middlewares.iter().cloned());
        let next = common::Next {
            middlewares: &middlewares,
            endpoint,
            error_handler: self.error_handler.as_ref(),
            error_request: &error_request,
        };

        let mut response = match next.run(request).await {
            Ok(response) => response,
            Err(error) => self.error_handler.handle(&error_request, &error).await,
        };

        // 本文を持てないステータス。残すと actix-web はそのまま送信して keep-alive 接続の
        // 次の応答を壊し、Workers は例外を投げる
        let is_null_body_status = matches!(response.status, 204 | 205 | 304);
        if is_head_request || is_null_body_status {
            response.body = None;
        }

        response
    }

    pub fn middlewares(&self) -> &[Arc<dyn common::Middleware>] {
        &self.middlewares
    }
}
