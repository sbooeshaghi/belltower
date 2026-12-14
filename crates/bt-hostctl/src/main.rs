//! Desktop gateway lifecycle and Linux workspace image preparation.
#![forbid(unsafe_code)]

#[cfg(unix)]
mod desktop;
#[cfg(unix)]
mod engine;
#[cfg(unix)]
mod host;
#[cfg(unix)]
mod provision;

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    use host::{Host, Status};
    use std::{env, io, path::Path, process::ExitCode};
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [action, resources, state] = &args[..] else {
        eprintln!(
            "Usage: hostctl start|status|stop|ensure-engine|private-image|headless-containers RESOURCE_DIR STATE_DIR"
        );
        return ExitCode::from(2);
    };
    let action = action.to_string_lossy();
    if action == "ensure-engine" {
        return match provision::ensure(Path::new(state)) {
            Ok(endpoint) => {
                println!("{}", serde_json::to_string(&endpoint).unwrap());
                ExitCode::SUCCESS
            }
            Err(e) => {
                if Path::new(state).join("scope.json").exists() {
                    eprintln!(
                        "Cannot reach the original Docker engine for these files. Reconnect it and retry."
                    );
                } else {
                    eprintln!("{e}");
                }
                ExitCode::FAILURE
            }
        };
    }
    let container_setup = matches!(action.as_ref(), "headless-containers" | "private-image");
    let host = Host::load(Path::new(resources), Path::new(state), container_setup);
    let result = if container_setup {
        host.and_then(|h| {
            let mut h = h;
            if action == "headless-containers" {
                let endpoint = provision::ensure(Path::new(state))?;
                h.engine = engine::Engine::configured(endpoint.clone());
                h.enable_containers()?;
                println!("{}", serde_json::to_string(&endpoint).unwrap());
            } else {
                h.enable_containers()?;
                let image = h.engine.output(&[
                    "image",
                    "inspect",
                    "--format",
                    "{{.Id}}",
                    &h.tag("workspace"),
                ])?;
                println!("{image}");
            }
            Ok(())
        })
    } else {
        let status = host.and_then(|h| match action.as_ref() {
            "status" => Ok(h.status()),
            "start" => {
                let mut h = h;
                h.engine = engine::Engine::configured(provision::ensure(Path::new(state))?);
                h.start()
            }
            "stop" => h.stop().map(|()| h.status()),
            _ => Err(io::Error::other("Unknown host action.")),
        });
        let response = status
            .as_ref()
            .cloned()
            .unwrap_or_else(|e| Status::error(e.to_string()));
        println!(
            "{}",
            serde_json::to_string(&response).expect("serialize host status")
        );
        status.map(|_| ())
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    eprintln!("Belltower hosting requires Linux or macOS.");
    std::process::ExitCode::FAILURE
}
