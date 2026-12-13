//! Share to Device: serves the saved project over the local network for a while, at an address
//! with a random part no one can guess, shown as a QR code so a phone or tablet on the same
//! Wi-Fi can scan it and download the file.

use eframe::egui::{self, Color32};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Response, Server};

/// The port tried first (next to the remote page's 8787), so a firewall rule made once keeps
/// working. Any free port is used if it's taken.
pub const PORT: u16 = 8788;
/// How long the file stays available.
pub const OPEN_FOR: Duration = Duration::from_secs(15 * 60);

pub struct DeviceShare {
    pub url: String,
    pub name: String,
    qr: Vec<bool>,
    qr_width: usize,
    downloads: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    started: Instant,
}

/// 128 random bits as hex, for the address.
fn token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let part = |salt: u64| {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(salt);
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        h.finish()
    };
    format!("{:016x}{:016x}", part(1), part(2))
}

/// The file name as it goes in the address and the download: letters, digits, `.`, `-` and `_`.
fn safe_name(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    if s.trim_matches(['_', '.']).is_empty() { format!("design.{}", bc_doc::PROJECT_EXTENSION) } else { s }
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("valid header")
}

impl DeviceShare {
    /// Starts serving `bytes` as `name` (the project file's name).
    pub fn start(name: &str, bytes: Vec<u8>, ctx: egui::Context) -> Result<Self, String> {
        let ip = crate::remote::local_ip().ok_or("This PC doesn't seem to be connected to a network.")?;
        let server = Server::http(("0.0.0.0", PORT)).or_else(|_| Server::http(("0.0.0.0", 0))).map_err(|e| format!("Couldn't start sharing: {e}"))?;
        let port = server.server_addr().to_ip().map(|a| a.port()).ok_or_else(|| io::Error::other("no port").to_string())?;
        let file = safe_name(name);
        let path = format!("/{}/{file}", token());
        let url = format!("http://{ip}:{port}{path}");
        let qr = qrcode::QrCode::new(url.as_bytes()).map_err(|e| format!("Couldn't make the QR code: {e}"))?;
        let qr_width = qr.width();
        let qr: Vec<bool> = qr.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect();
        let (downloads, stop) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        let started = Instant::now();
        let thread = {
            let (downloads, stop) = (downloads.clone(), stop.clone());
            let disposition = format!("attachment; filename=\"{file}\"");
            std::thread::Builder::new()
                .name("share-to-device".into())
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) && started.elapsed() < OPEN_FOR {
                        let Ok(Some(request)) = server.recv_timeout(Duration::from_millis(200)) else { continue };
                        let wanted = request.url().split('?').next() == Some(path.as_str());
                        if *request.method() == Method::Get && wanted {
                            let response = Response::from_data(bytes.clone())
                                .with_header(header("Content-Type", "application/octet-stream"))
                                .with_header(header("Content-Disposition", &disposition))
                                .with_header(header("Cache-Control", "no-store"));
                            if request.respond(response).is_ok() {
                                downloads.fetch_add(1, Ordering::Relaxed);
                                ctx.request_repaint();
                            }
                        } else {
                            // Anything else gets nothing, slowly, so the address can't be guessed.
                            std::thread::sleep(Duration::from_millis(300));
                            let _ = request.respond(Response::from_string("Not found").with_status_code(404));
                        }
                    }
                })
                .map_err(|e| format!("Couldn't start sharing: {e}"))?
        };
        Ok(Self { url, name: file, qr, qr_width, downloads, stop, thread: Some(thread), started })
    }

    pub fn downloads(&self) -> usize {
        self.downloads.load(Ordering::Relaxed)
    }

    /// How long the file stays available, or None once it has stopped.
    pub fn time_left(&self) -> Option<Duration> {
        OPEN_FOR.checked_sub(self.started.elapsed()).filter(|d| !d.is_zero())
    }

    /// Draws the QR code `size` points across, dark on white with a quiet margin (so it scans in
    /// the dark theme too).
    pub fn qr_ui(&self, ui: &mut egui::Ui, size: f32) {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4.0, Color32::WHITE);
        let w = self.qr_width;
        let module = size / (w + 8) as f32;
        let origin = rect.min + egui::vec2(module * 4.0, module * 4.0);
        for (i, dark) in self.qr.iter().enumerate() {
            if *dark {
                let at = origin + egui::vec2((i % w) as f32 * module, (i / w) as f32 * module);
                // A hair larger, so neighbouring modules don't show seams.
                painter.rect_filled(egui::Rect::from_min_size(at, egui::vec2(module + 0.5, module + 0.5)), 0.0, Color32::BLACK);
            }
        }
    }
}

impl Drop for DeviceShare {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
