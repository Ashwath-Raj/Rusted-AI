//! Binary entry point for RUSTED AI.

use anyhow::{Context, bail};
use std::env;
use std::path::PathBuf;
use tracing::info;

#[derive(Debug, Default)]
struct CliOptions {
    config_path: Option<PathBuf>,
    check_config: bool,
    headless: bool,
}

fn parse_cli_args() -> anyhow::Result<CliOptions> {
    let mut options = CliOptions {
        config_path: env::var_os("RUSTED_AI_CONFIG").map(PathBuf::from),
        check_config: false,
        headless: false,
    };

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => {
                let value = args.next().context("--config requires a file path")?;
                options.config_path = Some(PathBuf::from(value));
            }
            "--check-config" => {
                options.check_config = true;
            }
            "--headless" => {
                options.headless = true;
            }
            other => {
                bail!("unsupported argument: {other}");
            }
        }
    }

    Ok(options)
}

fn main() -> anyhow::Result<()> {
    let options = parse_cli_args()?;

    if options.check_config {
        let _runtime = rusted_app::startup(options.config_path.as_deref())?;
        info!("configuration check passed; exiting cleanly");
        return Ok(());
    }

    let tokio_rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("failed creating Tokio runtime")?;

    #[cfg(all(feature = "desktop", feature = "axum-server"))]
    if !options.headless {
        return rusted_app::desktop::run_desktop_with_splash(options.config_path, tokio_rt);
    }

    let runtime = tokio_rt.block_on(rusted_app::ApplicationRuntime::start(
        options.config_path.as_deref(),
    ))?;
    let bind_addr = runtime.api_handler().bind_config().socket_addr();

    info!(
        subsystems = runtime.scaffold_inventory().len(),
        bind_addr = %bind_addr,
        "RUSTED AI runtime ready; serving Control Room on loopback"
    );

    tokio_rt.block_on(async move {
        #[cfg(feature = "axum-server")]
        {
            tokio::select! {
                server_res = runtime.serve_control_room() => {
                    if let Err(err) = server_res {
                        let _ = runtime.shutdown().await;
                        return Err(err);
                    }
                }
                sig_res = tokio::signal::ctrl_c() => {
                    sig_res.context("failed waiting for shutdown signal")?;
                }
            }
        }
        #[cfg(not(feature = "axum-server"))]
        {
            tokio::signal::ctrl_c()
                .await
                .context("failed waiting for shutdown signal")?;
        }

        info!("shutdown signal received; draining active tasks");
        runtime.shutdown().await?;
        info!("shutdown complete; exiting cleanly");
        Ok(())
    })
}
