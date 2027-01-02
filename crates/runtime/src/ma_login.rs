//! Resolve the clicked row against the running proxy, never a UI-supplied endpoint.
use crate::{AppSupervisor, SsoClient};
use proxy_core::{
    ma_login::{resolve, LoginTarget, BLUE, GREEN},
    CredentialRouter,
};
use serde::Deserialize;
use std::net::{IpAddr, Ipv4Addr};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum World {
    Blue,
    Green,
}

fn world_name(
    known: Option<&'static str>,
    choice: Option<World>,
) -> Result<&'static str, &'static str> {
    match (known, choice) {
        (Some(server), None) => Ok(server),
        (None, Some(World::Blue)) => Ok(BLUE),
        (None, Some(World::Green)) => Ok(GREEN),
        (None, None) => Err("choose-world"),
        (Some(_), Some(_)) => Err("The server changed. Select the row again."),
    }
}

#[derive(PartialEq, Eq)]
pub struct Route {
    /// Detect an alias reassigned during the filesystem lookup.
    pub owner: Option<String>,
    pub port: u16,
    pub login: String,
    pub server: &'static str,
    pub character: Option<String>,
}

fn listener_port(addr: std::net::SocketAddr) -> Result<u16, &'static str> {
    if matches!(addr.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST)) && addr.port() != 0 {
        Ok(addr.port())
    } else {
        Err("MA Client needs the proxy to listen on 127.0.0.1.")
    }
}

impl AppSupervisor {
    pub fn ma_route(
        &self,
        target: LoginTarget,
        choice: Option<World>,
    ) -> Result<Route, &'static str> {
        let udp = self
            .udp
            .as_ref()
            .ok_or("Start the login proxy before using MA Client.")?;
        let port = listener_port(udp.listen_addr)?;
        let client = self.sso_client();
        let config = self.proxy_config();
        if config.des_key_iv.key != protocol::DEFAULT_DES_KEY
            || config.des_key_iv.iv != protocol::DEFAULT_DES_IV
        {
            return Err("MA Client needs the default P99 login settings.");
        }
        let local = self.local_data();
        let cache = client.as_ref().map(SsoClient::cache);
        let snapshot = match &cache {
            Some(cache) => Some(
                cache
                    .try_read()
                    .map_err(|_| "The roster is updating. Try again.")?,
            ),
            None => None,
        };
        let empty = Default::default();
        let router = CredentialRouter {
            proxy_only: config.proxy_only,
            skip_sso_accounts: &config.skip_sso_accounts,
            has_token: client
                .as_ref()
                .is_some_and(|c| c.is_connected() && c.has_credentials()),
            accounts: &local.accounts,
            characters: &local.characters,
            cached_names: snapshot.as_deref().unwrap_or(&empty),
        };
        let plan = resolve(&target, self.sso_backend(), &router)?;
        let server = world_name(plan.server, choice)?;

        Ok(Route {
            owner: plan.local_username,
            port,
            login: plan.login,
            server,
            character: plan.character,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_bound_loopback_port_and_a_known_or_chosen_world() {
        assert_eq!(listener_port("127.0.0.1:6123".parse().unwrap()), Ok(6123));
        for other in ["127.0.0.1:0", "0.0.0.0:6123", "192.0.2.1:6123"] {
            assert!(listener_port(other.parse().unwrap()).is_err());
        }
        assert_eq!(world_name(None, None), Err("choose-world"));
        assert_eq!(world_name(None, Some(World::Green)), Ok(GREEN));
        assert_eq!(world_name(Some(BLUE), None), Ok(BLUE));
        assert!(world_name(Some(BLUE), Some(World::Green)).is_err());
    }
}
