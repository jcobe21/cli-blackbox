# Demo

The GIF in the main README is rendered from these files, so it can be
re-recorded after any change.

The session is **simulated**: `fakebin/make` and `fakebin/st-info` print what a
loose ST-Link cable looks like (the first flash fails, the second one works), so
no board or ARM toolchain is needed. Everything `bbx` shows and writes is real.

```bash
cargo build --release --target x86_64-unknown-linux-musl
cp ../target/x86_64-unknown-linux-musl/release/bbx .
cp "$(command -v glow)" .        # https://github.com/charmbracelet/glow, renders the report
./render.sh                      # VHS in a podman container -> terminal.mp4
./compose.sh                     # title cards and captions (ffmpeg) -> bbx-demo.mp4, bbx-demo.gif
```

| File | What it is |
|---|---|
| `demo.tape` | the [VHS](https://github.com/charmbracelet/vhs) script: what is typed and when |
| `setup.sh` | runs hidden first: a plain `user`, the fake firmware folder, tools on `PATH` |
| `captions.txt` | the captions under the terminal: start, end (seconds), text |
| `Containerfile` | the VHS image plus `less` |
