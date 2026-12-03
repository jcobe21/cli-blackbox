# Demo

The GIF in the main README is rendered from these files, so it can be
re-recorded after any change.

The session is **simulated**: `fakebin/npm` and `fakebin/docker` play a Node API
whose tests fail because its Postgres container is down, until
`docker compose up -d db` runs. No Node, Docker or database is needed.
Everything `bbx` shows and writes is real.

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
| `setup.sh` | runs hidden first: a plain `user`, the fake project folder, tools on `PATH` |
| `captions.txt` | the captions under the terminal: start, end (seconds), text |
| `cut.txt` | optional: stretches of the recording to drop (start, end), timed before captions |
| `Containerfile` | the VHS image plus `less` |
