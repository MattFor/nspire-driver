# nspire-tns

Read, preview and write TI-Nspire `.tns` documents.

Part of [nspire-driver](https://github.com/MattFor/nspire-driver). `Document::read` parses a document into
problems and pages (Notes, Python, Lua and TI-Basic source, Calculator history, spreadsheet cells) for preview;
`python_program`, `python_module`, `notes` and `lua_script` write new documents the handheld opens; `Package`
edits an existing document losslessly, writing untouched entries back byte for byte. Password-protected
documents are refused with `Error::Protected`.

## Usage

```rust
fn main() -> Result<(), nspire_tns::Error> {
    let tns = nspire_tns::python_program("hello", "print('Hello')\n")?;
    std::fs::write("hello.tns", &tns).expect("writable");

    let doc = nspire_tns::Document::read(&tns)?;
    for page in doc.problems.iter().flat_map(|p| &p.pages) {
        println!("{}", page.kind());
    }
    Ok(())
}
```

The format is specified in
[docs/tns-format.md](https://github.com/MattFor/nspire-driver/blob/master/docs/tns-format.md).

TI-Nspire is a trademark of Texas Instruments. This project is not affiliated with or endorsed by TI.

## License

MIT, see [LICENSE](../../LICENSE). By [MattFor](https://github.com/MattFor).
