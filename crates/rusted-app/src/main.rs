//! Binary entry point for RUSTED AI.

use anyhow::{Context, bail};
use std::env;
use std::path::PathBuf;
use tracing::info;

#[derive(Debug, Default)]
struct CliOptions {
    config_path: Option<PathBuf>,
    guest: rusted_app::GuestStartup,
    check_config: bool,
    check_model: bool,
    headless: bool,
}

fn parse_cli_args(mut args: impl Iterator<Item = String>) -> anyhow::Result<CliOptions> {
    let mut options = CliOptions {
        config_path: env::var_os("RUSTED_AI_CONFIG").map(PathBuf::from),
        ..CliOptions::default()
    };

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => {
                let value = args.next().context("--config requires a file path")?;
                options.config_path = Some(PathBuf::from(value));
            }
            "--check-config" => {
                options.check_config = true;
            }
            "--check-model" => {
                options.check_model = true;
            }
            "--headless" => {
                options.headless = true;
            }
            "--no-guest" => options.guest = rusted_app::GuestStartup::Skip,
            other => {
                bail!("unsupported argument: {other}");
            }
        }
    }

    if options.check_config && options.check_model {
        bail!("choose either --check-config or --check-model");
    }
    Ok(options)
}

fn main() -> anyhow::Result<()> {
    // Informational flags must work before configuration, model or VM startup.
    if env::args_os().len() == 2 {
        match env::args_os()
            .nth(1)
            .and_then(|arg| arg.into_string().ok())
            .as_deref()
        {
            Some("--version" | "-V") => {
                println!("RUSTED AI {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Some("--help" | "-h") => {
                println!(
                    "RUSTED AI {}\n\nUsage: rusted-app [--config FILE] [--check-config | --check-model] [--headless] [--no-guest]\n\n\
                     --config FILE   Read a TOML profile (overrides RUSTED_AI_CONFIG)\n\
                     --check-config  Validate settings and exit without starting the guest\n\
                     --check-model   Verify and load the configured local model, then exit\n\
                     --headless      Serve the loopback Control Room without a native window\n\
                     --no-guest      Open local projects without booting the VM for this session\n\
                     --version       Print the installed version",
                    env!("CARGO_PKG_VERSION")
                );
                return Ok(());
            }
            _ => {}
        }
    }
    let options = parse_cli_args(env::args().skip(1))?;

    if options.check_config {
        let _runtime = rusted_app::startup(options.config_path.as_deref())?;
        info!("configuration check passed; exiting cleanly");
        return Ok(());
    }

    let tokio_rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("failed creating Tokio runtime")?;

    if options.check_model {
        let runtime = rusted_app::startup(options.config_path.as_deref())?;
        let engine = runtime.inference();
        let status = tokio_rt
            .block_on(engine.load())
            .context("local model check failed")?;
        anyhow::ensure!(status.loaded, "local model did not become ready");
        println!(
            "Gemma 4 E2B and projector ready on {:?} in {} ms",
            status.backend,
            status.load_time_ms.unwrap_or_default()
        );
        return Ok(());
    }

    #[cfg(all(feature = "desktop", feature = "axum-server"))]
    if !options.headless {
        return rusted_app::desktop::run_desktop_with_guest(
            options.config_path,
            tokio_rt,
            options.guest,
        );
    }

    tokio_rt.block_on(async move {
        let mut stop = std::pin::pin!(rusted_app::shutdown_signal()?);
        let Some(runtime) = rusted_app::ApplicationRuntime::start_with_guest(
            options.config_path.as_deref(),
            &|_| {},
            &mut stop,
            options.guest,
        )
        .await?
        else {
            return Ok(());
        };
        info!(
            subsystems = runtime.scaffold_inventory().len(),
            bind_addr = %runtime.api_handler().bind_config().socket_addr(),
            "RUSTED AI runtime ready; serving Control Room on loopback"
        );

        #[cfg(feature = "axum-server")]
        {
            tokio::select! {
                server_res = runtime.serve_control_room() => {
                    if let Err(err) = server_res {
                        let _ = runtime.shutdown().await;
                        return Err(err);
                    }
                }
                () = &mut stop => {}
            }
        }
        #[cfg(not(feature = "axum-server"))]
        {
            stop.await;
        }

        info!("shutdown signal received; draining active tasks");
        runtime.shutdown().await?;
        info!("shutdown complete; exiting cleanly");
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loc_001_guest_skip_is_explicit_for_both_launch_modes() -> anyhow::Result<()> {
        use rusted_app::GuestStartup;
        let args = |input: &[&str]| parse_cli_args(input.iter().map(|arg| (*arg).to_owned()));
        assert_eq!(args(&[])?.guest, GuestStartup::Configured);
        assert_eq!(args(&["--headless"])?.guest, GuestStartup::Configured);
        assert_eq!(args(&["--no-guest"])?.guest, GuestStartup::Skip);
        assert_eq!(
            args(&["--no-guest", "--headless"])?.guest,
            GuestStartup::Skip
        );
        Ok(())
    }

    #[test]
    fn check_model_is_an_explicit_standalone_operation() -> anyhow::Result<()> {
        let args = |input: &[&str]| parse_cli_args(input.iter().map(|arg| (*arg).to_owned()));
        assert!(!args(&[])?.check_model);
        assert!(!args(&["--check-config"])?.check_model);
        let options = args(&["--check-model", "--config", "local.toml", "--headless"])?;
        assert!(options.check_model && !options.check_config);
        assert_eq!(options.config_path, Some(PathBuf::from("local.toml")));
        assert!(args(&["--check-model", "--check-config"]).is_err());
        Ok(())
    }
}
