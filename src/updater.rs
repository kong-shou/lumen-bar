use parking_lot::Mutex;
use serde_json::Value;
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use windows::core::{w, PCWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const RELEASES_LATEST_PATH: &str = "/repos/kong-shou/lumen-bar/releases/latest";

#[derive(Debug, Clone)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate(#[allow(dead_code)] String),
    Available { version: String, url: String },
    Failed,
}

pub struct UpdateChecker {
    pub status: Arc<Mutex<UpdateStatus>>,
    tx: Sender<()>,
}

impl UpdateChecker {
    pub fn spawn() -> Self {
        let status = Arc::new(Mutex::new(UpdateStatus::Idle));
        let status_bg = Arc::clone(&status);
        let (tx, rx) = mpsc::channel::<()>();

        thread::Builder::new()
            .name("lumen-updater".to_string())
            .spawn(move || {
                while rx.recv().is_ok() {
                    while rx.try_recv().is_ok() {}
                    *status_bg.lock() = UpdateStatus::Checking;
                    let next = check_github_latest();
                    *status_bg.lock() = next;
                }
            })
            .ok();

        Self { status, tx }
    }

    pub fn trigger_check(&self) {
        let _ = self.tx.send(());
    }

    pub fn snapshot(&self) -> UpdateStatus {
        self.status.lock().clone()
    }
}

fn check_github_latest() -> UpdateStatus {
    let headers = concat!(
        "User-Agent: LumenBar/",
        env!("CARGO_PKG_VERSION"),
        "\r\nAccept: application/vnd.github+json\r\n"
    );
    let Some(json_str) = github_https_get("api.github.com", RELEASES_LATEST_PATH, headers, 4500)
    else {
        return UpdateStatus::Failed;
    };
    let Ok(val) = serde_json::from_str::<Value>(&json_str) else {
        return UpdateStatus::Failed;
    };
    let Some(tag) = val["tag_name"].as_str() else {
        return UpdateStatus::Failed;
    };
    let url = val["html_url"]
        .as_str()
        .unwrap_or("https://github.com/kong-shou/lumen-bar/releases")
        .to_string();
    let current = env!("CARGO_PKG_VERSION");
    if is_newer_version(current, tag) {
        UpdateStatus::Available {
            version: tag.trim().to_string(),
            url,
        }
    } else {
        UpdateStatus::UpToDate(tag.trim().to_string())
    }
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    let parse_ver = |raw: &str| -> Option<((u32, u32, u32), bool)> {
        let trimmed = raw.trim().trim_start_matches(['v', 'V']);
        let (core, has_pre) = match trimmed.split_once('-') {
            Some((c, _)) => (c, true),
            None => (trimmed, false),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u32>().ok()?;
        let minor = parts.next().unwrap_or("0").parse::<u32>().ok()?;
        let patch = parts.next().unwrap_or("0").parse::<u32>().ok()?;
        Some(((major, minor, patch), has_pre))
    };

    let Some((cur_v, cur_pre)) = parse_ver(current) else {
        return false;
    };
    let Some((lat_v, lat_pre)) = parse_ver(latest) else {
        return false;
    };
    if lat_v != cur_v {
        return lat_v > cur_v;
    }
    cur_pre && !lat_pre
}

pub fn open_url_in_browser(url: &str) {
    let wide: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

fn github_https_get(host: &str, path: &str, headers: &str, timeout_ms: i32) -> Option<String> {
    unsafe {
        let ua_w: Vec<u16> = concat!("LumenBar/", env!("CARGO_PKG_VERSION"))
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let session = WinHttpOpen(
            PCWSTR(ua_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return None;
        }
        let _ = WinHttpSetTimeouts(session, timeout_ms, timeout_ms, timeout_ms, timeout_ms);

        let host_w: Vec<u16> = host.encode_utf16().chain(std::iter::once(0)).collect();
        let conn = WinHttpConnect(session, PCWSTR(host_w.as_ptr()), 443, 0);
        if conn.is_null() {
            let _ = WinHttpCloseHandle(session);
            return None;
        }

        let path_w: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let req = WinHttpOpenRequest(
            conn,
            w!("GET"),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if req.is_null() {
            let _ = WinHttpCloseHandle(conn);
            let _ = WinHttpCloseHandle(session);
            return None;
        }

        let hdr_w: Vec<u16> = headers.encode_utf16().collect();
        let hdr_slice = if hdr_w.is_empty() {
            None
        } else {
            Some(hdr_w.as_slice())
        };

        let ok = WinHttpSendRequest(req, hdr_slice, None, 0, 0, 0).is_ok()
            && WinHttpReceiveResponse(req, std::ptr::null_mut()).is_ok();

        let mut resp_bytes = Vec::new();
        if ok {
            loop {
                let mut avail = 0u32;
                if WinHttpQueryDataAvailable(req, &mut avail).is_err() || avail == 0 {
                    break;
                }
                let to_read = avail.min(16384) as usize;
                let mut chunk = vec![0u8; to_read];
                let mut read = 0u32;
                if WinHttpReadData(req, chunk.as_mut_ptr() as *mut _, to_read as u32, &mut read)
                    .is_err()
                    || read == 0
                {
                    break;
                }
                resp_bytes.extend_from_slice(&chunk[..read as usize]);
                if resp_bytes.len() > 512 * 1024 {
                    break;
                }
            }
        }

        let _ = WinHttpCloseHandle(req);
        let _ = WinHttpCloseHandle(conn);
        let _ = WinHttpCloseHandle(session);

        if resp_bytes.is_empty() {
            None
        } else {
            String::from_utf8(resp_bytes).ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix_and_prerelease() {
        assert!(is_newer_version("0.1.0", "v0.2.0"));
        assert!(is_newer_version("0.2.0", "v0.2.1"));
        assert!(is_newer_version("0.2.0-beta.1", "v0.2.0"));
        assert!(!is_newer_version("0.2.0", "v0.2.0"));
        assert!(!is_newer_version("0.2.0", "v0.1.9"));
    }
}
