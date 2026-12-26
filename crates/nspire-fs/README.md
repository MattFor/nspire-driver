# nspire-fs

FUSE filesystem that mounts a TI-Nspire calculator as a folder.

Part of [nspire-driver](https://github.com/MattFor/nspire-driver). `mount` serves any
`nspire_link::Calculator` (a USB `Device`, the `nspired` client, or the simulator in tests) at a mount point:
documents are files, folders are folders. The calculator moves whole files only, so a file is fetched on its
first read and uploaded when the writer closes it. Tools' temporary files (`.goutputstream-*`, rsync's
`.name.XXXXXX`, `*.part`, ...) stay in memory until they are renamed to a `.tns` name; any still there when the
mount ends are saved to `~/.cache/nspire/unsaved/`, as are changes the calculator never got. A file there is deleted
only once the calculator has taken the same bytes at the same path. Names the calculator
cannot store are refused. The crate
documentation describes how each file operation maps onto the calculator.

## Usage

```rust
use std::path::Path;
use std::sync::{Arc, Mutex};

use nspire_fs::{MountOptions, SharedCalculator};
use nspire_link::{Device, usb};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let found = usb::list()?.into_iter().next().ok_or("no calculator")?;
    let calc: SharedCalculator = Arc::new(Mutex::new(Box::new(Device::open_usb(&found, usb::Config::Nnse)?)));
    let mount = nspire_fs::mount(calc, Path::new("/run/media/me/Nspire"), MountOptions::default())?;
    // The calculator's documents are files and folders below the mount point until it is unmounted.
    mount.unmount()?;
    Ok(())
}
```

Linux only. Mounting needs `/dev/fuse` and `fusermount3` (the `fuse3` package); libfuse is not linked.

TI-Nspire is a trademark of Texas Instruments. This project is not affiliated with or endorsed by TI.

## License

MIT, see [LICENSE](../../LICENSE). By [MattFor](https://github.com/MattFor).
