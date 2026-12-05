//! The high-level operations every backend offers: a direct USB link, the simulator, or the daemon client.

use crate::error::Result;
use crate::types::{DeviceInfo, DirEntry, Key, Progress, Screenshot};

/// Operations on one connected calculator. Paths are absolute calculator paths such as `/School/notes.tns`;
/// `/` is the calculator's document root ("My Documents").
///
/// Errors name the path or operation: [`crate::Error::NotFound`] for a missing path (or parent folder),
/// [`crate::Error::AlreadyExists`], [`crate::Error::NotEmpty`], [`crate::Error::IsDirectory`] /
/// [`crate::Error::NotDirectory`] for the wrong kind, [`crate::Error::InvalidPath`] for names the calculator
/// refuses or the library considers unsafe, and [`crate::Error::Transport`] when the link fails.
pub trait Calculator: Send {
	/// Read device information.
	fn info(&mut self) -> Result<DeviceInfo>;

	/// List one directory (not recursive). Order is the calculator's own; `.` and `..` are not listed.
	fn list_dir(&mut self, path: &str) -> Result<Vec<DirEntry>>;

	/// Attributes of one path (`/` is a directory).
	fn stat(&mut self, path: &str) -> Result<DirEntry>;

	/// Read a whole file.
	fn read_file(&mut self, path: &str, progress: &mut dyn FnMut(Progress)) -> Result<Vec<u8>>;

	/// Create or replace a whole file. The parent folder must exist. Calculators store only `.tns` documents (a
	/// lower-case extension). Calculator names ignore case: writing `A.tns` where `a.tns` exists fails with
	/// [`crate::Error::AlreadyExists`] instead of replacing `a.tns`; writing `a.tns` again replaces it.
	fn write_file(&mut self, path: &str, data: &[u8], progress: &mut dyn FnMut(Progress)) -> Result<()>;

	/// Delete a file.
	fn delete_file(&mut self, path: &str) -> Result<()>;

	/// Create a directory (parent must exist).
	fn create_dir(&mut self, path: &str) -> Result<()>;

	/// Delete an empty directory.
	fn delete_dir(&mut self, path: &str) -> Result<()>;

	/// Move or rename a file or directory. Fails with [`crate::Error::AlreadyExists`] if `to` exists; names ignore
	/// case, so a rename that changes only the case of a name fails that way too.
	fn rename(&mut self, from: &str, to: &str) -> Result<()>;

	/// Copy a file on the calculator. If `to` exists it is replaced only when `overwrite` is true; otherwise the
	/// copy fails with [`crate::Error::AlreadyExists`].
	fn copy_file(&mut self, from: &str, to: &str, overwrite: bool) -> Result<()>;

	/// Capture the screen.
	fn screenshot(&mut self) -> Result<Screenshot>;

	/// Press one key on the handheld. [`crate::Device`] then waits [`crate::KEY_PAUSE`] before it does anything
	/// else: faster keys can restart the handheld.
	fn send_key(&mut self, key: Key) -> Result<()>;

	/// Send and install an operating system image. The calculator reboots afterwards. Progress covers the
	/// upload in its first half and the installation in its second.
	fn install_os(&mut self, image: &[u8], progress: &mut dyn FnMut(Progress)) -> Result<()>;
}
