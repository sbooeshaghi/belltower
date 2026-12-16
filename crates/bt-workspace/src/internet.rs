//! Outbound-only TCP for managed workers. A worker can send arbitrary frames:
//! authorization and DNS pinning live here, never inside the worker.
use super::Engine;
use ipnet::Ipv4Net;
use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, SocketAddr},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, lookup_host},
    process::Command,
    sync::mpsc,
    task::JoinHandle,
    time::timeout,
};

const MAX_FRAME: usize = 65536;
type Frames = mpsc::Sender<(u32, Vec<u8>)>;

fn allowed(address: Ipv4Addr, networks: &[Ipv4Net]) -> bool {
    !bt_tools::is_blocked_ip(address.into())
        && address != Ipv4Addr::new(168, 63, 129, 16) // Azure platform services
        && !networks.iter().any(|network| network.contains(&address))
}

fn connected_networks() -> io::Result<Vec<Ipv4Net>> {
    let mut networks = vec![];
    for interface in if_addrs::get_if_addrs()? {
        if let if_addrs::IfAddr::V4(v4) = interface.addr {
            networks.push(Ipv4Net::new(v4.ip, v4.prefixlen).map_err(io::Error::other)?);
        }
    }
    // When the trusted host gateway itself runs in Docker, also exclude
    // the outer host's interfaces. Workers never supply this environment.
    if let Ok(value) = std::env::var("BT_HOST_NETWORKS") {
        for network in value.split(',').filter(|s| !s.is_empty()) {
            networks.push(network.parse().map_err(io::Error::other)?);
        }
    }
    Ok(networks)
}

fn destination(bytes: &[u8]) -> Option<(&str, u16)> {
    let (host, port) = std::str::from_utf8(bytes).ok()?.rsplit_once(':')?;
    let host = host.strip_suffix('.').unwrap_or(host);
    let port = port.parse().ok()?;
    if port == 0
        || host.len() > 253
        || !host.contains('.')
        || host.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    {
        return None;
    }
    let suffix = host.rsplit('.').next()?.to_ascii_lowercase();
    if matches!(
        suffix.as_str(),
        "localhost" | "local" | "internal" | "lan" | "home" | "arpa"
    ) {
        return None;
    }
    Some((host, port))
}

// Check the whole DNS answer, even though the connector currently uses IPv4.
fn vetted(mut addresses: Vec<SocketAddr>, networks: &[Ipv4Net]) -> io::Result<Vec<SocketAddr>> {
    if addresses.iter().any(|a| match a {
        SocketAddr::V4(ip) => !allowed(*ip.ip(), networks),
        SocketAddr::V6(ip) => {
            ip.ip().to_ipv4_mapped().is_some() || bt_tools::is_blocked_ip(ip.ip().to_owned().into())
        }
    }) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    addresses.retain(SocketAddr::is_ipv4);
    if addresses.is_empty() {
        return Err(io::ErrorKind::AddrNotAvailable.into());
    }
    Ok(addresses)
}

async fn dial(bytes: &[u8]) -> io::Result<TcpStream> {
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    let (host, port) = destination(bytes).ok_or_else(denied)?;
    // Absolute names avoid applying a host's private DNS search suffixes.
    let addresses = if let Ok(ip) = host.parse::<Ipv4Addr>() {
        vec![SocketAddr::new(ip.into(), port)]
    } else {
        lookup_host((format!("{host}.").as_str(), port))
            .await?
            .collect()
    };
    let addresses = vetted(addresses, &connected_networks()?)?;
    // Never pass the original name to the connector (DNS rebinding).
    TcpStream::connect(addresses.as_slice()).await
}

async fn forward(
    id: u32,
    target: Vec<u8>,
    mut incoming: mpsc::Receiver<Vec<u8>>,
    tx: Frames,
) -> io::Result<()> {
    let mut socket = match timeout(Duration::from_secs(10), dial(&target)).await {
        Ok(Ok(socket)) => socket,
        Ok(Err(error)) if error.kind() == io::ErrorKind::PermissionDenied => return Err(error),
        _ => {
            let _ = tx.send((id, vec![2])).await;
            return Ok(());
        }
    };
    tx.send((id, vec![1]))
        .await
        .map_err(|_| io::ErrorKind::BrokenPipe)?;
    let mut buf = vec![0; MAX_FRAME];
    loop {
        tokio::select! {
            bytes = incoming.recv() => {
                let Some(bytes) = bytes else { return Ok(()); };
                timeout(Duration::from_secs(30),socket.write_all(&bytes)).await??;
            }
            amount = socket.read(&mut buf) => {
                let n = amount?;
                if n == 0 { return Ok(()); }
                tx.send((id,buf[..n].to_vec())).await.map_err(|_| io::ErrorKind::BrokenPipe)?;
            }
            _ = tokio::time::sleep(Duration::from_secs(120)) => return Ok(()),
        }
    }
}

pub(super) struct Internet {
    port: u16,
    task: JoinHandle<io::Result<()>>,
}

impl Drop for Internet {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Internet {
    pub async fn start(engine: Option<&Engine>, id: &str) -> io::Result<Self> {
        let mut child = Engine::docker(engine)
            .args([
                "exec",
                "-i",
                id,
                super::PYTHON,
                "-I",
                "-S",
                "-u",
                "-c",
                include_str!("proxy.py"),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let mut reader = child.stdout.take().unwrap();
        let mut writer = child.stdin.take().unwrap();
        let port = timeout(Duration::from_secs(8), reader.read_u16()).await??;
        if port == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let task = tokio::spawn(async move {
            let (tx, mut rx) = mpsc::channel::<(u32, Vec<u8>)>(32);
            let write_frames = async {
                while let Some((id, bytes)) = rx.recv().await {
                    writer.write_u32(id).await?;
                    writer.write_u32(bytes.len() as u32).await?;
                    writer.write_all(&bytes).await?;
                }
                Ok::<_, io::Error>(())
            };
            let read_frames = async {
                let mut channels = HashMap::<u32, mpsc::Sender<Vec<u8>>>::new();
                let mut tasks = tokio::task::JoinSet::new();
                let mut last = 0;
                loop {
                    let id = reader.read_u32().await?;
                    let len = reader.read_u32().await? as usize;
                    if len > MAX_FRAME {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    if len == 0 {
                        channels.remove(&id);
                        continue;
                    }
                    let mut bytes = vec![0; len];
                    reader.read_exact(&mut bytes).await?;
                    if let Some(channel) = channels.get(&id) {
                        if channel.send(bytes).await.is_err() {
                            channels.remove(&id);
                        }
                    } else if id > last {
                        last = id;
                        while tasks.try_join_next().is_some() {}
                        channels.retain(|_, ch| !ch.is_closed());
                        if tasks.len() >= 24 || len > 260 {
                            tx.send((id, vec![]))
                                .await
                                .map_err(|_| io::ErrorKind::BrokenPipe)?;
                            continue;
                        }
                        let (input, incoming) = mpsc::channel(4);
                        channels.insert(id, input);
                        let out = tx.clone();
                        tasks.spawn(async move {
                            let _ = forward(id, bytes, incoming, out.clone()).await;
                            let _ = out.send((id, vec![])).await;
                        });
                    }
                }
            };
            tokio::select! {
                result = read_frames => result,
                result = write_frames => result,
                _ = child.wait() => Err(io::ErrorKind::BrokenPipe.into()),
            }
        });
        Ok(Self { port, task })
    }

    pub fn active(&self) -> bool {
        !self.task.is_finished()
    }

    pub fn configure(&self, command: &mut Command) {
        for var in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
            command.args(["--env", &format!("{var}=http://127.0.0.1:{}", self.port)]);
        }
        for var in ["ALL_PROXY", "all_proxy"] {
            command.args(["--env", &format!("{var}=socks5h://127.0.0.1:{}", self.port)]);
        }
        for var in ["NO_PROXY", "no_proxy"] {
            command.args(["--env", &format!("{var}=localhost,127.0.0.1,::1")]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_local_answer_rejects_the_whole_lookup() {
        let public = "1.1.1.1:443".parse().unwrap();
        for other in [
            "[::1]:443",
            "[::ffff:127.0.0.1]:443",
            "10.1.1.5:443",
            "169.254.169.254:443",
        ] {
            assert!(vetted(vec![public, other.parse().unwrap()], &[]).is_err());
        }
        assert_eq!(vetted(vec![public], &[]).unwrap(), [public]);
        assert!(vetted(vec![], &[]).is_err());
    }

    #[test]
    fn reject_local_and_special_destinations() {
        let local = ["8.8.8.1/24".parse().unwrap()];
        for ip in [
            "127.0.0.1",
            "0.0.0.0",
            "10.0.0.1",
            "192.168.5.1",
            "172.17.0.2",
            "100.64.0.1",
            "169.254.169.254",
            "168.63.129.16",
            "8.8.8.8",
            "224.1.2.3",
        ] {
            assert!(!allowed(ip.parse().unwrap(), &local), "{ip}");
        }
        assert!(allowed("1.1.1.1".parse().unwrap(), &local));
        for target in [
            "private:80",
            "example.local:443",
            "name.internal.:80",
            "[::1]:80",
            "a..b:22",
            "x.com:0",
            "a.b:22\n",
            "user@example.org:80",
        ] {
            assert!(destination(target.as_bytes()).is_none(), "{target}");
        }
        assert_eq!(destination(b"github.com:22"), Some(("github.com", 22)));
    }
}
