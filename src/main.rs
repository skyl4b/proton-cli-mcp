mod catalog;
mod confirmation;
mod http;
mod process;
mod server;
mod tools;

use std::process::ExitCode;
use std::sync::Arc;

const USAGE: &str = "Usage: proton-cli-mcp [--stdio | --http [IP:PORT] | --version]";

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let address = match arguments.as_slice() {
        [] => None,
        [flag] if flag == "--stdio" => None,
        [flag] if flag == "--version" => {
            println!("proton-cli-mcp {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        [flag] if flag == "--help" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        [flag] if flag == "--http" => Some(
            http::DEFAULT_ADDRESS
                .parse()
                .expect("valid default address"),
        ),
        [flag, address] if flag == "--http" => {
            let Some(address) = address.to_str().and_then(|address| address.parse().ok()) else {
                eprintln!("{USAGE}");
                return ExitCode::FAILURE;
            };
            Some(address)
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
    };

    let result = process::Settings::load().and_then(|settings| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "Could not start the MCP runtime.")?;
        let settings = Arc::new(settings);
        let result = runtime.block_on(async {
            let shutdown = shutdown_signal()?;
            let result = tokio::select! {
                _ = shutdown => Ok(()),
                result = async {
                    match address {
                        Some(address) => http::serve(settings.clone(), address).await,
                        None => server::serve(&settings).await
                            .map_err(|_| "MCP stdio connection closed with an I/O error."),
                    }
                } => result,
            };
            settings.shutdown().await;
            result
        });
        runtime.shutdown_timeout(std::time::Duration::from_millis(100));
        result
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("proton-cli-mcp: {error}");
            ExitCode::FAILURE
        }
    }
}

fn shutdown_signal() -> Result<impl Future<Output = ()>, &'static str> {
    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|_| "Could not register the shutdown signal.")?;
    Ok(async move {
        #[cfg(unix)]
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = terminate.recv() => {},
        }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
    })
}
