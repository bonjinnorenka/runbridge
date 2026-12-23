#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(all(
    not(target_arch = "wasm32"),
    not(any(feature = "lambda", feature = "cloud_run", feature = "cgi"))
))]
fn main() {
    eprintln!("Build with one of: --features lambda | cloud_run | cgi");
    std::process::exit(1);
}

#[cfg(all(
    not(target_arch = "wasm32"),
    any(feature = "lambda", feature = "cloud_run", feature = "cgi")
))]
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    use runbridge_multicloud_s3::{build_app, s3::S3Config};

    env_logger::init();
    let app = build_app(S3Config::load(|name| std::env::var(name).ok())?);

    #[cfg(feature = "lambda")]
    runbridge::lambda::run_lambda(app)
        .await
        .map_err(|err| err.to_string())?;

    #[cfg(feature = "cloud_run")]
    {
        let port = std::env::var("PORT").map_or(Ok(8080), |port| port.parse())?;
        runbridge::cloudrun::run_cloud_run(app, "0.0.0.0", port).await?;
    }

    #[cfg(feature = "cgi")]
    runbridge::cgi::run_cgi(app).await?;

    Ok(())
}
