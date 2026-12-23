//! `koharu-server --bind 0.0.0.0:47823`, with `KOHARU_SERVER_TOKEN` set.
//! Secrets, a hosted translator's key among them, come from the environment,
//! as `KOHARU_SECRET_<NAME>`.

use std::net::SocketAddr;

use anyhow::{Context as _, bail};
use clap::Parser;
use koharu_pipeline::{Pipeline, PipelineConfig};
use tracing_subscriber::EnvFilter;

/// The variable holding the token every request must bring.
const TOKEN: &str = "KOHARU_SERVER_TOKEN";

#[derive(Debug, Parser)]
#[command(about = "Run Koharu's models for the desktop app on another machine")]
struct Cli {
    /// The address to listen on. Anything but this machine needs a token.
    #[arg(long, default_value = "127.0.0.1:47823")]
    bind: SocketAddr,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
    let cli = Cli::parse();
    koharu_config::secrets::from_environment();
    let token = bind_token(cli.bind, std::env::var(TOKEN).ok())?;
    let app = koharu_server::router(Pipeline::new(PipelineConfig::default()), token);
    let listener = tokio::net::TcpListener::bind(cli.bind)
        .await
        .with_context(|| format!("couldn't listen on {}", cli.bind))?;
    tracing::info!("listening on http://{}", listener.local_addr()?);
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

/// The token a server listens with; an empty value counts as unset, and
/// anything but a loopback address needs one.
fn bind_token(bind: SocketAddr, token: Option<String>) -> anyhow::Result<Option<String>> {
    let token = token.filter(|token| !token.is_empty());
    if token.is_none() && !bind.ip().is_loopback() {
        bail!("listening on {} needs {TOKEN} set", bind);
    }
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(text: &str) -> SocketAddr {
        text.parse().expect("an address")
    }

    #[test]
    fn a_loopback_bind_needs_no_token() {
        for bind in ["127.0.0.1:47823", "[::1]:47823"] {
            assert_eq!(
                bind_token(address(bind), None).expect("loopback"),
                None,
                "{bind}"
            );
        }
    }

    #[test]
    fn an_empty_token_counts_as_unset() {
        assert_eq!(
            bind_token(address("127.0.0.1:47823"), Some(String::new())).expect("loopback"),
            None
        );
        let error = bind_token(address("0.0.0.0:47823"), Some(String::new()))
            .expect_err("an empty token isn't a token");
        assert!(error.to_string().contains(TOKEN), "{error}");
    }

    #[test]
    fn a_non_loopback_bind_needs_a_token() {
        for bind in ["0.0.0.0:47823", "192.168.1.10:47823", "[::]:47823"] {
            let error = bind_token(address(bind), None).expect_err("no token");
            assert!(error.to_string().contains(TOKEN), "{error}");
            assert!(
                bind_token(address(bind), Some("secret".to_owned()))
                    .expect("a token")
                    .as_deref()
                    == Some("secret"),
                "{bind}"
            );
        }
    }
}
