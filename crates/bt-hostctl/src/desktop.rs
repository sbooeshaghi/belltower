use crate::{
    engine::Container,
    host::{Host, Status, read_json},
};
use reqwest::{Certificate, StatusCode, blocking::Client, redirect::Policy, tls::Version};
use serde::Deserialize;
use std::{
    fs,
    io::Read,
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};

#[derive(Deserialize)]
struct Device {
    port: u16,
    token: String,
    #[serde(default)]
    container: bool,
}

impl Host {
    // Confirm the loopback peer against this installation’s certificate before using the device token.
    fn device_endpoint(&self) -> Option<String> {
        let device: Device = read_json(&self.dir.join("desktop-device.json")).ok()?;
        if device.token.len() != 43 || device.port == 0 {
            return None;
        }
        let port = if device.container {
            self.engine
                .output(&["port", &self.name, &format!("{}/tcp", device.port)])
                .ok()?
                .strip_prefix("127.0.0.1:")?
                .parse()
                .ok()?
        } else {
            device.port
        };
        let cert =
            Certificate::from_pem(&fs::read(self.dir.join("identity/host.pem")).ok()?).ok()?;
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(2))
            .tls_built_in_root_certs(false)
            .add_root_certificate(cert)
            .min_tls_version(Version::TLS_1_3)
            .resolve(
                "workspace.invalid",
                SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            )
            .build()
            .ok()?;
        let response = client
            .get(format!("https://workspace.invalid:{port}/api/workspace"))
            // TLS verifies the certificate's DNS name. The device listener checks
            // that the HTTP authority is the loopback origin opened by the app.
            .header(reqwest::header::HOST, format!("127.0.0.1:{port}"))
            .bearer_auth(device.token)
            .send()
            .ok()?;
        (response.status() == StatusCode::OK).then(|| format!("https://127.0.0.1:{port}/workspace"))
    }

    pub fn desktop_status(&self, container: &Container) -> Status {
        let workspace = self.workspace().unwrap_or_default();
        if let Some(local) = self.device_endpoint() {
            return Status {
                local,
                workspace,
                ..Status::new(
                    "local",
                    container.owner == self.label && container.phase == "running",
                )
            };
        }
        let mut st: Status = read_json(&self.dir.join("desktop-status.json")).unwrap_or_default();
        st.workspace = workspace;
        st.managed = !container.phase.is_empty();
        match container.phase.as_str() {
            "" if st.workspace.is_empty() => return Status::new("new", false),
            "" => {
                return Status {
                    workspace: st.workspace,
                    ..Status::new("existing", false)
                };
            }
            "running" | "restarting" => {
                if st.stage.is_empty() || st.stage == "local" {
                    st.stage = "connecting".into();
                }
            }
            _ if st.stage != "error" && st.stage != "external" => st.stage = "stopped".into(),
            _ => {}
        }
        st
    }

    pub fn external_online(&self) -> bool {
        #[derive(Deserialize)]
        struct Online {
            online: bool,
        }
        let check = || -> Option<bool> {
            let workspace = self.workspace()?;
            let pin = workspace.strip_suffix("/workspace")?.rsplit('/').next()?;
            let secret = fs::read_to_string(self.dir.join("identity/enrollment")).ok()?;
            let client = Client::builder()
                .timeout(Duration::from_secs(5))
                .redirect(Policy::none())
                .build()
                .ok()?;
            let response = client
                .get(format!(
                    "{}/connect/desktop/hosts/{pin}",
                    self.config.origin
                ))
                .bearer_auth(secret.trim())
                .send()
                .ok()?;
            if response.status() != StatusCode::OK {
                return None;
            }
            Some(
                serde_json::from_reader::<_, Online>(response.take(4096))
                    .ok()?
                    .online,
            )
        };
        check().unwrap_or(false)
    }
}
