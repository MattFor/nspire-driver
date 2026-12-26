//! Stands in for the Unix socket on Windows, where no daemon runs: connecting always fails as for a missing one.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::path::Path;
use std::time::Duration;

#[derive(Debug)]
pub(crate) enum UnixStream {}

impl UnixStream {
	pub fn connect(_: &Path) -> io::Result<UnixStream> {
		Err(io::ErrorKind::NotFound.into())
	}

	pub fn set_read_timeout(&self, _: Option<Duration>) -> io::Result<()> {
		match *self {}
	}

	pub fn set_write_timeout(&self, _: Option<Duration>) -> io::Result<()> {
		match *self {}
	}

	pub fn shutdown(&self, _: Shutdown) -> io::Result<()> {
		match *self {}
	}
}

impl Read for &UnixStream {
	fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
		match **self {}
	}
}

impl Write for UnixStream {
	fn write(&mut self, _: &[u8]) -> io::Result<usize> {
		match *self {}
	}

	fn flush(&mut self) -> io::Result<()> {
		match *self {}
	}
}
