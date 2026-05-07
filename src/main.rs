use axum::{
    extract::{Multipart, Query, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use clap::Parser;
use serde::{Deserialize, Serialize};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;

#[derive(Parser, Debug)]
#[command(name = "file-server", about = "Local LAN file server")]
struct Args {
    /// Folder to share
    #[arg(short, long)]
    dir: PathBuf,

    /// Port to listen on
    #[arg(short, long, default_value_t = 8080)]
    port: u16,
}

#[derive(Clone)]
struct AppState {
    root: Arc<PathBuf>,
}

#[derive(Serialize)]
struct Entry {
    name: String,
    is_dir: bool,
    size: u64,
    modified: Option<u64>,
}

#[derive(Serialize)]
struct ListResponse {
    path: String,
    parent: Option<String>,
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct PathQuery {
    #[serde(default)]
    path: String,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt().with_target(false).init();

    let args = Args::parse();
    let root = args
        .dir
        .canonicalize()
        .expect("failed to resolve --dir path");

    if !root.is_dir() {
        eprintln!("error: {} is not a directory", root.display());
        std::process::exit(1);
    }

    let state = AppState {
        root: Arc::new(root.clone()),
    };

    let app = Router::new()
        .route("/", get(index))
        .route("/api/list", get(list_dir))
        .route("/api/download", get(download))
        .route("/api/download-zip", get(download_zip))
        .route("/api/upload", post(upload))
        .with_state(state);

    let addr = SocketAddr::from(([0, 0, 0, 0], args.port));
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();

    println!("\n📂 Sharing: {}", root.display());
    println!("🌐 Local:   http://localhost:{}", args.port);
    if let Ok(ip) = local_ip_address::local_ip() {
        let url = format!("http://{}:{}", ip, args.port);
        println!("🌐 Network: {}", url);
        println!();
        if let Ok(qr) = qrcode::QrCode::new(url.as_bytes()) {
            let colors = qr.to_colors();
            let width = qr.width();
            let height = colors.len() / width;

            // ANSI background-color rendering: two spaces per module, one row per line.
            // "\x1b[40m" = black bg (dark), "\x1b[47m" = white bg (light).
            let quiet = 2; // quiet zone
            let total = width + quiet * 2;
            for row in 0..height + quiet * 2 {
                let mut line = String::with_capacity(total * 12);
                for col in 0..total {
                    let r = row as isize - quiet as isize;
                    let c = col as isize - quiet as isize;
                    let dark = r >= 0 && (r as usize) < height
                        && c >= 0 && (c as usize) < width
                        && colors[r as usize * width + c as usize] == qrcode::Color::Dark;
                    line.push_str(if dark { "\x1b[40m  " } else { "\x1b[47m  " });
                }
                line.push_str("\x1b[0m");
                println!("{}", line);
            }
            println!("Scan the QR code above to open on your phone.");
        }
    }
    println!("\nPress Ctrl+C to stop.\n");

    axum::serve(listener, app).await.unwrap();
}

async fn index() -> Html<&'static str> {
    Html(include_str!("../static/index.html"))
}

fn safe_join(root: &Path, rel: &str) -> Result<PathBuf, StatusCode> {
    let rel = rel.trim_start_matches('/');
    let joined = root.join(rel);
    let canonical = joined.canonicalize().map_err(|_| StatusCode::NOT_FOUND)?;
    if !canonical.starts_with(root) {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(canonical)
}

async fn list_dir(
    State(state): State<AppState>,
    Query(q): Query<PathQuery>,
) -> Result<Json<ListResponse>, StatusCode> {
    let target = safe_join(&state.root, &q.path)?;
    if !target.is_dir() {
        return Err(StatusCode::BAD_REQUEST);
    }

    let mut entries = Vec::new();
    let mut rd = tokio::fs::read_dir(&target)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    while let Ok(Some(e)) = rd.next_entry().await {
        let meta = match e.metadata().await {
            Ok(m) => m,
            Err(_) => continue,
        };
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        entries.push(Entry {
            name,
            is_dir: meta.is_dir(),
            size: meta.len(),
            modified,
        });
    }

    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));

    let rel = target
        .strip_prefix(&*state.root)
        .unwrap_or(Path::new(""))
        .to_string_lossy()
        .to_string();

    let parent = if rel.is_empty() {
        None
    } else {
        Some(
            Path::new(&rel)
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default(),
        )
    };

    Ok(Json(ListResponse {
        path: rel,
        parent,
        entries,
    }))
}

async fn download(
    State(state): State<AppState>,
    Query(q): Query<PathQuery>,
) -> Result<Response, StatusCode> {
    let target = safe_join(&state.root, &q.path)?;
    if !target.is_file() {
        return Err(StatusCode::NOT_FOUND);
    }

    let file = tokio::fs::File::open(&target)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let meta = file
        .metadata()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let filename = target
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());

    let mime = mime_guess::from_path(&target)
        .first_or_octet_stream()
        .to_string();

    let stream = ReaderStream::with_capacity(file, 16 * 1024);
    let total = meta.len();
    let log_name = filename.clone();
    let start = std::time::Instant::now();
    println!("[download] start: {} ({} bytes)", log_name, total);
    let logged = futures::StreamExt::scan(
        stream,
        (0u64, 0u64),
        move |(sent, last_logged), chunk| {
            if let Ok(bytes) = &chunk {
                *sent += bytes.len() as u64;
                if *sent - *last_logged >= 1024 * 1024 || *sent == total {
                    let elapsed = start.elapsed().as_secs_f64();
                    let mbps = (*sent as f64 / 1_048_576.0) / elapsed.max(0.001);
                    println!(
                        "[download] {} {}/{} bytes ({:.2} MiB/s)",
                        log_name, sent, total, mbps
                    );
                    *last_logged = *sent;
                }
            }
            futures::future::ready(Some(chunk))
        },
    );
    let body = axum::body::Body::from_stream(logged);

    let disposition = format!(
        "attachment; filename*=UTF-8''{}",
        urlencoding::encode(&filename)
    );

    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CONTENT_LENGTH, meta.len().to_string()),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        body,
    )
        .into_response())
}

async fn download_zip(
    State(state): State<AppState>,
    Query(q): Query<PathQuery>,
) -> Result<Response, StatusCode> {
    let target = safe_join(&state.root, &q.path)?;
    if !target.is_dir() {
        return Err(StatusCode::NOT_FOUND);
    }

    let root_name = target
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "folder".to_string());

    let target_for_task = target.clone();
    let buf = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
        use std::io::Cursor;
        use walkdir::WalkDir;
        use zip::write::{FileOptions, ZipWriter};
        use zip::CompressionMethod;

        let mut cursor = Cursor::new(Vec::<u8>::new());
        {
            let mut zip = ZipWriter::new(&mut cursor);
            let opts: FileOptions<()> = FileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .unix_permissions(0o644);

            let walker = WalkDir::new(&target_for_task)
                .min_depth(1)
                .into_iter()
                .filter_entry(|e| {
                    !e.file_name()
                        .to_string_lossy()
                        .starts_with('.')
                });

            for entry in walker {
                let entry = entry.map_err(|e| e.to_string())?;
                let path = entry.path();
                let rel = path
                    .strip_prefix(&target_for_task)
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .replace('\\', "/");
                if rel.is_empty() {
                    continue;
                }
                let ft = entry.file_type();
                if ft.is_dir() {
                    zip.add_directory(rel, opts)
                        .map_err(|e| e.to_string())?;
                } else if ft.is_file() {
                    zip.start_file(rel, opts).map_err(|e| e.to_string())?;
                    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
                    std::io::copy(&mut f, &mut zip).map_err(|e| e.to_string())?;
                }
            }
            zip.finish().map_err(|e| e.to_string())?;
        }
        Ok(cursor.into_inner())
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let zip_name = if root_name.is_empty() {
        "folder.zip".to_string()
    } else {
        format!("{}.zip", root_name)
    };
    let disposition = format!(
        "attachment; filename*=UTF-8''{}",
        urlencoding::encode(&zip_name)
    );

    Ok((
        [
            (header::CONTENT_TYPE, "application/zip".to_string()),
            (header::CONTENT_LENGTH, buf.len().to_string()),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        buf,
    )
        .into_response())
}

async fn upload(
    State(state): State<AppState>,
    Query(q): Query<PathQuery>,
    mut multipart: Multipart,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let target_dir = safe_join(&state.root, &q.path)?;
    if !target_dir.is_dir() {
        return Err(StatusCode::BAD_REQUEST);
    }

    let mut saved = Vec::new();

    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|_| StatusCode::BAD_REQUEST)?
    {
        let Some(filename) = field.file_name().map(|s| s.to_string()) else {
            continue;
        };

        // Strip any path components for safety
        let safe_name = Path::new(&filename)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .ok_or(StatusCode::BAD_REQUEST)?;

        let dest = target_dir.join(&safe_name);
        // Verify dest still inside root
        if let Some(parent) = dest.parent() {
            let canon_parent = parent.canonicalize().map_err(|_| StatusCode::FORBIDDEN)?;
            if !canon_parent.starts_with(&*state.root) {
                return Err(StatusCode::FORBIDDEN);
            }
        }

        let mut file = tokio::fs::File::create(&dest)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

        while let Some(chunk) = field
            .chunk()
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        {
            file.write_all(&chunk)
                .await
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        }
        file.flush().await.ok();
        saved.push(safe_name);
    }

    Ok(Json(serde_json::json!({ "saved": saved })))
}
