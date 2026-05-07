# Local File Server

A simple Rust-based file server with a web UI. Share a folder from your MacBook to any device on your Wi-Fi.

## Features

- Browse folders and download files in a web UI
- Upload files via the browser
- Path-traversal protection (can't escape the shared root)
- Accessible from any device on your LAN

## Build

```bash
cargo build --release
```

The binary will be at `target/release/file-server`.

## Run

```bash
./target/release/file-server --dir ~/Documents/Share --port 8080
```

Arguments:
- `--dir` (`-d`): folder to share (required)
- `--port` (`-p`): port to listen on (default `8080`)

On startup it prints both the `localhost` URL and your LAN URL, e.g.:

```
📂 Sharing: /Users/you/Documents/Share
🌐 Local:   http://localhost:8080
🌐 Network: http://192.168.1.42:8080
```

Open the **Network** URL on your phone/tablet/another Mac connected to the same Wi-Fi.

## Notes

- The server binds to `0.0.0.0`, so macOS may prompt for firewall permission the first time you run it — click **Allow**.
- If nothing loads from other devices, check **System Settings → Network → Firewall** and make sure incoming connections for `file-server` are allowed.
- This server has **no authentication** — only run it on trusted networks.
- Hidden files (starting with `.`) are not listed.

## Endpoints

- `GET /` — web UI
- `GET /api/list?path=<rel>` — JSON directory listing
- `GET /api/download?path=<rel>` — download a file
- `POST /api/upload?path=<rel>` — multipart upload
