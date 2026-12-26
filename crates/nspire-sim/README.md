# nspire-sim

Device-side simulator of every TI-Nspire handheld, for testing [nspire-link](https://crates.io/crates/nspire-link)
clients without hardware.

Part of [nspire-driver](https://github.com/MattFor/nspire-driver). `SimCalculator` implements
`nspire_link::Transport` and answers byte for byte like the real handheld, for each model's USB identity, link
framing (classic or NNSE), device information, screen format and OS image extension. It keeps an in-memory
filesystem, runs on simulated time (timeouts cost no wall time), injects faults (lost, corrupted or garbage
transfers, unplugging mid-transfer, a stalled device, full storage) and simulates hotplug through `SimBus`.

## Usage

```rust
use nspire_link::{Calculator, Device};
use nspire_sim::{Model, SimCalculator};

let sim = SimCalculator::new(Model::NspireCx2TCas.profile());
sim.add_file("/School/notes.tns", b"hello").unwrap();

// The code under test owns one handle; clones share the device for inspection.
let mut calc = Device::connect(sim.clone()).unwrap();
calc.write_file("/School/new.tns", b"data", &mut |_| {}).unwrap();
assert_eq!(sim.file("/School/new.tns").as_deref(), Some(&b"data"[..]));
```

The behaviour it reproduces is specified in
[docs/protocol.md](https://github.com/MattFor/nspire-driver/blob/master/docs/protocol.md); the crate
documentation lists the faults and the inspection methods.

TI-Nspire is a trademark of Texas Instruments. This project is not affiliated with or endorsed by TI.

## License

MIT, see [LICENSE](../../LICENSE). By [MattFor](https://github.com/MattFor).
