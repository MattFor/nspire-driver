//! Which user owns the other end of a loopback TCP connection, so the Wine bridge can refuse other users before
//! reading a byte from them (TCP has no `SO_PEERCRED`). Asks the kernel through `NETLINK_SOCK_DIAG` (inet_diag,
//! what `ss` uses), and falls back to `nspire_wine::server::peer_uid` (`/proc/net/tcp`) if that fails.

use std::io;
use std::net::{SocketAddr, SocketAddrV4, TcpStream};
use std::time::Duration;

use log::debug;
use rustix::net::netlink::{self, SocketAddrNetlink};
use rustix::net::sockopt::{Timeout, set_socket_timeout};
use rustix::net::{AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, recv, sendto, socket_with};

/// The UID that owns the client socket of `stream` (an accepted connection on 127.0.0.1).
pub fn tcp_peer_uid(stream: &TcpStream) -> io::Result<u32> {
	let (SocketAddr::V4(local), SocketAddr::V4(peer)) = (stream.local_addr()?, stream.peer_addr()?) else {
		return Err(io::Error::new(io::ErrorKind::Unsupported, "not an IPv4 connection"));
	};
	sock_diag_uid(peer, local).or_else(|e| {
		debug!("inet_diag lookup failed ({e}); reading /proc/net/tcp");
		nspire_wine::server::peer_uid(stream)
	})
}

const SOCK_DIAG_BY_FAMILY: u16 = 20;
const NLMSG_ERROR: u16 = 2;
const NLM_F_REQUEST: u16 = 1;
/// `nlmsghdr` (16) + `inet_diag_req_v2` (8 + `inet_diag_sockid` 48).
const REQUEST_LEN: usize = 72;
/// In a reply: `nlmsghdr` (16), then `inet_diag_msg`: family, state, timer, retrans (4), sockid (48), expires,
/// rqueue, wqueue (12), uid.
const UID_AT: usize = 16 + 4 + 48 + 12;

/// Look up the TCP socket whose local end is `src` and remote end `dst` (exact match, no dump).
fn sock_diag_uid(src: SocketAddrV4, dst: SocketAddrV4) -> io::Result<u32> {
	let fd = socket_with(
		AddressFamily::NETLINK,
		SocketType::DGRAM,
		SocketFlags::CLOEXEC,
		Some(netlink::SOCK_DIAG),
	)?;
	set_socket_timeout(&fd, Timeout::Recv, Some(Duration::from_secs(1)))?;
	let mut req = Vec::with_capacity(REQUEST_LEN);
	req.extend_from_slice(&(REQUEST_LEN as u32).to_ne_bytes());
	req.extend_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
	req.extend_from_slice(&NLM_F_REQUEST.to_ne_bytes());
	req.extend_from_slice(&1u32.to_ne_bytes()); // sequence
	req.extend_from_slice(&0u32.to_ne_bytes()); // port ID: the kernel fills it in
	req.extend_from_slice(&[2, 6, 0, 0]); // AF_INET, IPPROTO_TCP, no extensions, padding
	req.extend_from_slice(&u32::MAX.to_ne_bytes()); // any state
	req.extend_from_slice(&src.port().to_be_bytes());
	req.extend_from_slice(&dst.port().to_be_bytes());
	req.extend_from_slice(&src.ip().octets());
	req.extend_from_slice(&[0; 12]);
	req.extend_from_slice(&dst.ip().octets());
	req.extend_from_slice(&[0; 12]);
	req.extend_from_slice(&0u32.to_ne_bytes()); // any interface
	req.extend_from_slice(&[0xFF; 8]); // INET_DIAG_NOCOOKIE
	sendto(&fd, &req, SendFlags::empty(), &SocketAddrNetlink::new(0, 0))?;
	let mut buf = [0u8; 1024];
	let (n, _) = recv(&fd, &mut buf[..], RecvFlags::empty())?;
	parse_reply(&buf[..n])
}

fn parse_reply(b: &[u8]) -> io::Result<u32> {
	let u16_at = |i: usize| b.get(i..i + 2).map(|s| u16::from_ne_bytes([s[0], s[1]]));
	let u32_at = |i: usize| b.get(i..i + 4).map(|s| u32::from_ne_bytes([s[0], s[1], s[2], s[3]]));
	match u16_at(4) {
		Some(SOCK_DIAG_BY_FAMILY) => u32_at(UID_AT).ok_or_else(|| io::Error::other("short inet_diag reply")),
		Some(NLMSG_ERROR) => {
			let errno = u32_at(16).map_or(0, |e| (e as i32).unsigned_abs());
			Err(io::Error::from_raw_os_error(i32::try_from(errno).unwrap_or(i32::MAX)))
		}
		_ => Err(io::Error::other("unexpected inet_diag reply")),
	}
}

#[cfg(test)]
mod tests {
	use std::net::TcpListener;

	use super::*;

	fn pair() -> (TcpStream, TcpStream) {
		let l = TcpListener::bind("127.0.0.1:0").unwrap();
		let client = TcpStream::connect(l.local_addr().unwrap()).unwrap();
		let (server, _) = l.accept().unwrap();
		(client, server)
	}

	fn addrs(server: &TcpStream) -> (SocketAddrV4, SocketAddrV4) {
		match (server.peer_addr().unwrap(), server.local_addr().unwrap()) {
			(SocketAddr::V4(p), SocketAddr::V4(l)) => (p, l),
			_ => unreachable!(),
		}
	}

	#[test]
	fn both_lookups_find_this_user() {
		let me = rustix::process::getuid().as_raw();
		let (_client, server) = pair();
		assert_eq!(tcp_peer_uid(&server).unwrap(), me);
		let (peer, local) = addrs(&server);
		assert_eq!(sock_diag_uid(peer, local).unwrap(), me);
		assert_eq!(nspire_wine::server::peer_uid(&server).unwrap(), me);
		// A connection that does not exist is not found.
		assert!(sock_diag_uid(local, SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, 1)).is_err());
	}

	#[test]
	fn malformed_replies() {
		assert!(parse_reply(&[]).is_err());
		let mut err = vec![0u8; 20];
		err[4..6].copy_from_slice(&NLMSG_ERROR.to_ne_bytes());
		err[16..20].copy_from_slice(&(-2i32).to_ne_bytes());
		assert_eq!(parse_reply(&err).unwrap_err().raw_os_error(), Some(2));
		let mut short = vec![0u8; 40];
		short[4..6].copy_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
		assert!(parse_reply(&short).is_err());
		let mut ok = vec![0u8; UID_AT + 8];
		ok[4..6].copy_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
		ok[UID_AT..UID_AT + 4].copy_from_slice(&1234u32.to_ne_bytes());
		assert_eq!(parse_reply(&ok).unwrap(), 1234);
	}
}
