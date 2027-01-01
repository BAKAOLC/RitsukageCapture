use ritsukage_locale::tr;
use ritsukage_settings_core::network::{NetworkSettings, ProxyKind};
use std::time::Duration;
pub use ureq::Error as HttpError;

pub struct ProxyClient(ureq::Agent);

fn client() -> ureq::AgentBuilder {
    ureq::AgentBuilder::new()
        .redirects(0)
        .try_proxy_from_env(false)
        .user_agent("RitsukageCapture")
}

fn build_client(builder: ureq::AgentBuilder) -> Result<ureq::Agent, String> {
    #[cfg(windows)]
    let builder = builder.tls_connector(std::sync::Arc::new(
        ureq::native_tls::TlsConnector::new().map_err(|_| tr!(network_system_tls_unavailable))?,
    ));
    Ok(builder.build())
}

pub fn agent(proxy: Option<&ProxyClient>) -> Result<ureq::Agent, String> {
    match proxy {
        Some(proxy) => Ok(proxy.0.clone()),
        None => build_client(client()),
    }
}

impl ProxyClient {
    pub fn configured(network: &NetworkSettings) -> Result<Option<Self>, String> {
        if network.proxy == ProxyKind::None {
            return Ok(None);
        }
        if network.pending {
            return Err(tr!(recorder_proxy_verification_required).into());
        }
        Self::for_settings(network, &network.password()?).map(Some)
    }

    pub fn for_settings(network: &NetworkSettings, password: &str) -> Result<Self, String> {
        Self::new(
            network.proxy == ProxyKind::Socks5,
            &network.host,
            network.port,
            &network.username,
            password,
        )
    }

    pub fn new(
        socks5: bool,
        host: &str,
        port: u16,
        user: &str,
        password: &str,
    ) -> Result<Self, String> {
        let invalid = || tr!(network_invalid_proxy_settings).to_string();
        if user.contains(':') || user.chars().chain(password.chars()).any(char::is_control) {
            return Err(invalid());
        }
        let scheme = if socks5 { "socks5" } else { "http" };
        let auth = if user.is_empty() && password.is_empty() {
            String::new()
        } else {
            format!("{user}:{password}@")
        };
        let mut builder = client();
        let name = if let Ok(ip) = host.parse::<std::net::Ipv6Addr>() {
            // ureq 2.x splits proxy names at ':'. Pass the literal to the socket resolver directly.
            let address = std::net::SocketAddr::new(ip.into(), port);
            builder = builder.resolver(move |name: &str| {
                if name.starts_with("proxy.invalid:") {
                    Ok(vec![address])
                } else {
                    std::net::ToSocketAddrs::to_socket_addrs(name).map(Iterator::collect)
                }
            });
            "proxy.invalid"
        } else {
            host
        };
        let proxy =
            ureq::Proxy::new(format!("{scheme}://{auth}{name}:{port}")).map_err(|_| invalid())?;
        build_client(builder.proxy(proxy)).map(Self)
    }

    pub fn verify(&self) -> Result<(), String> {
        let response = self
            .0
            .get("https://api.github.com/")
            .timeout(Duration::from_secs(15))
            .call()
            .map_err(|_| tr!(network_proxy_verification_failed))?;
        if (200..300).contains(&response.status()) {
            Ok(())
        } else {
            Err(format!("HTTP {}", response.status()))
        }
    }
}
