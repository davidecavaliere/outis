//! `*.localhost` resolves to loopback (RFC 6761).
//!
//! glibc and browsers do this; hickory, libp2p's resolver, sends the name
//! upstream, where it fails. Local stacks serve the relay at
//! `relay.<slug>.outis.localhost`, so the peer maps those names to
//! 127.0.0.1 / ::1 itself, below the WebSocket layer — the WebSocket still
//! sends the original name as its Host header, which is what the proxy
//! routes on.

use std::net::{Ipv4Addr, Ipv6Addr};
use std::pin::Pin;
use std::task::{Context, Poll};

use libp2p::Multiaddr;
use libp2p::core::transport::{DialOpts, ListenerId, Transport, TransportError, TransportEvent};
use libp2p::multiaddr::Protocol;

pub struct Loopback<T>(pub T);

impl<T: Transport + Unpin> Transport for Loopback<T> {
    type Output = T::Output;
    type Error = T::Error;
    type ListenerUpgrade = T::ListenerUpgrade;
    type Dial = T::Dial;

    fn listen_on(
        &mut self,
        id: ListenerId,
        addr: Multiaddr,
    ) -> Result<(), TransportError<Self::Error>> {
        self.0.listen_on(id, addr)
    }

    fn remove_listener(&mut self, id: ListenerId) -> bool {
        self.0.remove_listener(id)
    }

    fn dial(
        &mut self,
        addr: Multiaddr,
        opts: DialOpts,
    ) -> Result<Self::Dial, TransportError<Self::Error>> {
        self.0.dial(rewrite(addr), opts)
    }

    fn poll(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<TransportEvent<Self::ListenerUpgrade, Self::Error>> {
        Pin::new(&mut self.get_mut().0).poll(cx)
    }
}

fn is_localhost(name: &str) -> bool {
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    name == "localhost" || name.ends_with(".localhost")
}

/// Replaces a leading `/dns*/<…>.localhost` with the loopback address.
pub fn rewrite(addr: Multiaddr) -> Multiaddr {
    let loopback = match addr.iter().next() {
        Some(Protocol::Dns(name) | Protocol::Dns4(name)) if is_localhost(&name) => {
            Protocol::Ip4(Ipv4Addr::LOCALHOST)
        }
        Some(Protocol::Dns6(name)) if is_localhost(&name) => Protocol::Ip6(Ipv6Addr::LOCALHOST),
        _ => return addr,
    };
    std::iter::once(loopback).chain(addr.iter().skip(1)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rewritten(addr: &str) -> String {
        rewrite(addr.parse().unwrap()).to_string()
    }

    #[test]
    fn maps_localhost_names_to_loopback() {
        assert_eq!(
            rewritten("/dns4/relay.main.outis.localhost/tcp/8104/ws"),
            "/ip4/127.0.0.1/tcp/8104/ws"
        );
        assert_eq!(rewritten("/dns/localhost/tcp/1"), "/ip4/127.0.0.1/tcp/1");
        assert_eq!(rewritten("/dns6/a.LOCALHOST./tcp/1"), "/ip6/::1/tcp/1");
    }

    #[test]
    fn leaves_everything_else_alone() {
        for addr in
            ["/dns4/example.com/tcp/1/ws", "/dns4/notlocalhost/tcp/1", "/ip4/10.0.0.1/tcp/1"]
        {
            assert_eq!(rewritten(addr), addr);
        }
    }
}
