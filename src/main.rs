mod catalog;
mod http;
mod process;
mod server;

use std::process::ExitCode;

const USAGE: &str = "Usage: proton-cli-mcp [--http [LOOPBACK_IP:PORT] | --version]";

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let address = match arguments.as_slice() {
        [] => None,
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
        let result = match address {
            Some(address) => runtime.block_on(http::serve(settings, address)),
            None => runtime
                .block_on(server::serve(settings))
                .map_err(|_| "MCP stdio connection closed with an I/O error."),
        };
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
