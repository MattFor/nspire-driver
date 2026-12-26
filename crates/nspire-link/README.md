# nspire-link

USB link protocol for TI-Nspire calculators, from the original Clickpad to the CX II family, in pure Rust.

Part of [nspire-driver](https://github.com/MattFor/nspire-driver). `Device` implements the `Calculator` trait
(files, folders, device information, screenshots, key presses, OS installation) over any `Transport`: real
hardware through `usb::UsbTransport` (`nusb`, no libusb), or the
[nspire-sim](https://crates.io/crates/nspire-sim) simulator in tests. Both link framings are covered: classic
for every model before the CX II, NNSE for the CX II family. No device input can make it panic, and every wait
has a timeout.

## Usage

```rust
use nspire_link::{Calculator, Device, usb};

fn main() -> nspire_link::Result<()> {
    let found = usb::list()?.into_iter().next().expect("no calculator plugged in");
    let mut calc = Device::open_usb(&found, usb::Config::Nnse)?;
    let info = calc.info()?;
    println!("{} ({}), {} bytes free", info.name, info.id, info.free_storage);
    for entry in calc.list_dir("/")? {
        println!("{}", entry.name);
    }
    std::fs::write("screen.png", calc.screenshot()?.to_png().expect("encodable")).expect("writable");
    Ok(())
}
```

Opening a calculator needs access to its USB device: see the udev rule in the
[repository README](https://github.com/MattFor/nspire-driver#requirements). The default `png` feature provides
`Screenshot::to_png`. The wire format is specified in
[docs/protocol.md](https://github.com/MattFor/nspire-driver/blob/master/docs/protocol.md).

TI-Nspire is a trademark of Texas Instruments. This project is not affiliated with or endorsed by TI.

## License

MIT, see [LICENSE](../../LICENSE). By [MattFor](https://github.com/MattFor).
