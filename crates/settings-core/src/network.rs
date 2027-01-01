use crate::{credentials, property, string_property, u32_property};
use ritsukage_locale::tr;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProxyKind {
    #[default]
    None,
    Http,
    Socks5,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkSettings {
    pub proxy: ProxyKind,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub pending: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    credential_id: String,
}

impl NetworkSettings {
    pub fn from_legacy(settings: &Value) -> Self {
        let Some(network) = property(settings, "Network") else {
            return Self::default();
        };
        let proxy = match u32_property(network, "Proxy") {
            Some(1) => ProxyKind::Http,
            Some(2) => ProxyKind::Socks5,
            _ => match property(network, "Proxy").and_then(Value::as_str) {
                Some(name) if name.eq_ignore_ascii_case("Http") => ProxyKind::Http,
                Some(name) if name.eq_ignore_ascii_case("Socks5") => ProxyKind::Socks5,
                _ => ProxyKind::None,
            },
        };
        let mut candidate = Self {
            proxy,
            host: string_property(network, "Host").unwrap_or_default(),
            port: u32_property(network, "Port")
                .and_then(|n| n.try_into().ok())
                .unwrap_or_default(),
            username: string_property(network, "Username").unwrap_or_default(),
            pending: true,
            ..Default::default()
        };
        candidate.normalize();
        candidate
    }

    pub fn normalize(&mut self) {
        self.host = self.host.trim().to_owned();
        if self.proxy == ProxyKind::None {
            *self = Self::default();
        } else if !self.valid_address()
            || (!self.credential_id.is_empty()
                && (self.credential_id.len() != 32
                    || uuid::Uuid::parse_str(&self.credential_id).is_err()))
        {
            self.mark_unverified();
        }
    }

    pub fn valid_address(&self) -> bool {
        self.port != 0
            && !self.host.is_empty()
            && (self.host.parse::<std::net::IpAddr>().is_ok()
                || self.host.split('.').all(|label| {
                    !label.is_empty()
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label.chars().all(|c| c.is_alphanumeric() || c == '-')
                }))
    }

    pub fn mark_unverified(&mut self) {
        self.pending = self.proxy != ProxyKind::None;
        self.credential_id.clear();
    }

    pub fn has_password(&self) -> bool {
        !self.credential_id.is_empty()
    }

    fn key(&self) -> String {
        let identity = Sha256::new()
            .chain_update([self.proxy as u8])
            .chain_update(self.host.as_bytes())
            .chain_update([0])
            .chain_update(self.port.to_le_bytes())
            .chain_update(self.username.as_bytes())
            .finalize();
        format!("network/proxy/{identity:X}/{}", self.credential_id)
    }

    pub fn password(&self) -> Result<String, String> {
        if !self.has_password() {
            return Ok(String::new());
        }
        credentials::read(&self.key())?
            .ok_or_else(|| tr!(credential_saved_password_unavailable).into())
    }

    pub fn save_verified(&mut self, password: &str) -> Result<(), String> {
        self.credential_id.clear();
        if !password.is_empty() {
            self.credential_id = uuid::Uuid::new_v4().simple().to_string();
            credentials::write(&self.key(), password)?;
        }
        self.pending = false;
        Ok(())
    }

    pub fn remove_password(&self) -> Result<(), String> {
        if self.has_password() {
            credentials::delete(&self.key())
        } else {
            Ok(())
        }
    }
}
