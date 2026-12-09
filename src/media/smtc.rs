use crate::audio::IconBitmap;
use crate::media::{extract_optical_palette, MediaCommand, SmtcSnapshot};
use parking_lot::Mutex;
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const VALID_FILETIME_MIN: i64 = 116_444_736_000_000_000;

fn now_utc_filetime_ticks() -> i64 {
    let unix_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    (unix_ns / 100) as i64 + VALID_FILETIME_MIN
}
use windows::core::Interface;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Storage::Streams::{Buffer, DataReader, InputStreamOptions};
use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

pub type SharedSmtc = Arc<Mutex<SmtcSnapshot>>;

pub fn spawn_smtc_thread() -> (SharedSmtc, Sender<MediaCommand>) {
    let shared = Arc::new(Mutex::new(SmtcSnapshot::default()));
    let shared_bg = Arc::clone(&shared);
    let (tx, rx) = mpsc::channel::<MediaCommand>();

    thread::Builder::new()
        .name("lumen-smtc-reader".to_string())
        .spawn(move || unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

            let wic: Option<IWICImagingFactory> =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok();

            let mut manager: Option<GlobalSystemMediaTransportControlsSessionManager> = None;
            let mut last_track_key = String::new();
            let mut track_revision = 0u64;
            let mut cached_thumb: Option<Arc<IconBitmap>> = None;
            let mut last_raw_pos_ticks: i64 = -1;
            let mut last_raw_updated_ticks: i64 = -1;
            let mut anchor_pos_secs: f64 = 0.0;
            let mut anchor_instant = Instant::now();
            let mut was_playing = false;

            loop {
                if manager.is_none() {
                    if let Ok(op) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                    {
                        if let Ok(mgr) = op.get() {
                            manager = Some(mgr);
                        }
                    }
                }

                // Process media control commands if any
                while let Ok(cmd) = rx.try_recv() {
                    if let Some(mgr) = &manager {
                        if let Some(session) = pick_best_session(mgr) {
                            match cmd {
                                MediaCommand::PlayPause => {
                                    if let Ok(op) = session.TryTogglePlayPauseAsync() {
                                        let _ = op.get();
                                    }
                                }
                                MediaCommand::Next => {
                                    if let Ok(op) = session.TrySkipNextAsync() {
                                        let _ = op.get();
                                    }
                                }
                                MediaCommand::Previous => {
                                    if let Ok(op) = session.TrySkipPreviousAsync() {
                                        let _ = op.get();
                                    }
                                }
                            }
                        }
                    }
                }

                let mut next_snap = SmtcSnapshot::default();
                if let Some(mgr) = &manager {
                    if let Some(session) = pick_best_session(mgr) {
                        let source_id = session
                            .SourceAppUserModelId()
                            .map(|s| s.to_string_lossy())
                            .unwrap_or_default();
                        let source_app = friendly_aumid(&source_id);

                        let playback_info = session.GetPlaybackInfo().ok();
                        let is_playing = playback_info
                            .as_ref()
                            .and_then(|pi| pi.PlaybackStatus().ok())
                            .map(|st| {
                                st == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing
                            })
                            .unwrap_or(false);
                        let playback_rate = playback_info
                            .as_ref()
                            .and_then(|pi| pi.PlaybackRate().ok())
                            .and_then(|r| r.Value().ok())
                            .unwrap_or(1.0)
                            .clamp(0.25, 4.0);

                        if let Ok(op) = session.TryGetMediaPropertiesAsync() {
                            if let Ok(props) = op.get() {
                                let title = props
                                    .Title()
                                    .map(|s| s.to_string_lossy())
                                    .unwrap_or_default();
                                let artist = props
                                    .Artist()
                                    .map(|s| s.to_string_lossy())
                                    .unwrap_or_default();
                                let album = props
                                    .AlbumTitle()
                                    .map(|s| s.to_string_lossy())
                                    .unwrap_or_default();

                                if !title.trim().is_empty() {
                                    let track_key = format!("{source_id}||{title}||{artist}");
                                    let track_changed = track_key != last_track_key;
                                    if track_changed {
                                        last_track_key = track_key;
                                        track_revision = track_revision.saturating_add(1);
                                        cached_thumb = props
                                            .Thumbnail()
                                            .ok()
                                            .and_then(|tref| decode_thumbnail(wic.as_ref(), &tref))
                                            .map(Arc::new);
                                    }

                                    let (duration_secs, raw_pos_secs, raw_pos_ticks, raw_upd_ticks) =
                                        session
                                            .GetTimelineProperties()
                                            .map(|tl| {
                                                let start =
                                                    tl.StartTime().map(|d| d.Duration).unwrap_or(0);
                                                let end =
                                                    tl.EndTime().map(|d| d.Duration).unwrap_or(0);
                                                let pos =
                                                    tl.Position().map(|d| d.Duration).unwrap_or(0);
                                                let upd = tl
                                                    .LastUpdatedTime()
                                                    .map(|dt| dt.UniversalTime)
                                                    .unwrap_or(0);
                                                let dur =
                                                    ((end - start).max(0) as f64) / 10_000_000.0;
                                                let cur =
                                                    ((pos - start).max(0) as f64) / 10_000_000.0;
                                                (dur, cur, pos, upd)
                                            })
                                            .unwrap_or((0.0, 0.0, 0, 0));

                                    let now = Instant::now();
                                    let tl_changed = raw_pos_ticks != last_raw_pos_ticks
                                        || raw_upd_ticks != last_raw_updated_ticks;
                                    let has_smtc_timeline = duration_secs > 1.0
                                        && (raw_upd_ticks > VALID_FILETIME_MIN || raw_pos_ticks > 0);
                                    let has_valid_tl = raw_upd_ticks > VALID_FILETIME_MIN
                                        || raw_pos_ticks > 0
                                        || (last_raw_pos_ticks > 0 && raw_pos_ticks == 0);
                                    if track_changed || (tl_changed && has_valid_tl) {
                                        let upd_changed = raw_upd_ticks != last_raw_updated_ticks;
                                        let pos_changed = raw_pos_ticks != last_raw_pos_ticks;
                                        let age_secs = if is_playing
                                            && duration_secs > 1.0
                                            && raw_upd_ticks > VALID_FILETIME_MIN
                                        {
                                            let now_ft = now_utc_filetime_ticks();
                                            let raw_age = (((now_ft - raw_upd_ticks) as f64)
                                                / 10_000_000.0)
                                                .max(0.0);
                                            if track_changed {
                                                raw_age.min(600.0) * playback_rate
                                            } else if pos_changed && !upd_changed {
                                                // Player updated Position on seek without bumping LastUpdatedTime
                                                0.0
                                            } else {
                                                // Clamp age after in-track seek/update so skewed LastUpdatedTime never overshoots
                                                raw_age.min(2.5) * playback_rate
                                            }
                                        } else {
                                            0.0
                                        };
                                        let effective_pos = if duration_secs > 1.0 {
                                            (raw_pos_secs + age_secs).clamp(0.0, duration_secs)
                                        } else {
                                            (raw_pos_secs + age_secs).max(0.0)
                                        };
                                        anchor_pos_secs = effective_pos;
                                        anchor_instant = now;
                                        last_raw_pos_ticks = raw_pos_ticks;
                                        last_raw_updated_ticks = raw_upd_ticks;
                                    } else if is_playing != was_playing {
                                        if was_playing && !is_playing {
                                            // Freeze interpolated position when pausing
                                            anchor_pos_secs += now
                                                .saturating_duration_since(anchor_instant)
                                                .as_secs_f64()
                                                * playback_rate;
                                        }
                                        anchor_instant = now;
                                    }
                                    was_playing = is_playing;

                                    let (pal_dark, pal_light) = if let Some(bmp) = &cached_thumb {
                                        (
                                            extract_optical_palette(
                                                &bmp.pixels,
                                                bmp.width,
                                                bmp.height,
                                                false,
                                            ),
                                            extract_optical_palette(
                                                &bmp.pixels,
                                                bmp.width,
                                                bmp.height,
                                                true,
                                            ),
                                        )
                                    } else {
                                        (None, None)
                                    };

                                    next_snap = SmtcSnapshot {
                                        active: true,
                                        is_playing,
                                        playback_rate,
                                        has_smtc_timeline,
                                        title,
                                        artist,
                                        album,
                                        source_id: source_id.clone(),
                                        source_app,
                                        duration_secs,
                                        position_secs: anchor_pos_secs,
                                        updated_at: anchor_instant,
                                        track_revision,
                                        thumbnail: cached_thumb.clone(),
                                        album_palette_dark: pal_dark,
                                        album_palette_light: pal_light,
                                    };
                                }
                            }
                        }
                    } else {
                        last_track_key.clear();
                        cached_thumb = None;
                        last_raw_pos_ticks = -1;
                        last_raw_updated_ticks = -1;
                        anchor_pos_secs = 0.0;
                        was_playing = false;
                    }
                }

                *shared_bg.lock() = next_snap;
                thread::sleep(Duration::from_millis(100));
            }
        })
        .ok();

    (shared, tx)
}

fn pick_best_session(
    mgr: &GlobalSystemMediaTransportControlsSessionManager,
) -> Option<GlobalSystemMediaTransportControlsSession> {
    if let Ok(sessions) = mgr.GetSessions() {
        let count = sessions.Size().unwrap_or(0);
        for i in 0..count {
            if let Ok(s) = sessions.GetAt(i) {
                if let Ok(info) = s.GetPlaybackInfo() {
                    if let Ok(status) = info.PlaybackStatus() {
                        if status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing
                        {
                            return Some(s);
                        }
                    }
                }
            }
        }
    }
    mgr.GetCurrentSession().ok()
}

pub fn friendly_aumid(aumid: &str) -> String {
    let lower = aumid.to_ascii_lowercase();
    if lower.contains("cloudmusic") {
        "网易云音乐".to_string()
    } else if lower.contains("kugou") || lower.contains("kgmusic") {
        "酷狗音乐".to_string()
    } else if lower.contains("qqmusic") {
        "QQ音乐".to_string()
    } else if lower.contains("kwmusic") || lower.contains("kuwo") {
        "酷我音乐".to_string()
    } else if lower.contains("yesplaymusic") {
        "YesPlayMusic".to_string()
    } else if lower.contains("lx-music") {
        "LX Music".to_string()
    } else if lower.contains("echo") {
        "Echo".to_string()
    } else if lower.contains("spotify") {
        "Spotify".to_string()
    } else if lower.contains("applemusic") || lower.contains("appleinc.applemusic") {
        "Apple Music".to_string()
    } else if lower.contains("msedge") {
        "Edge".to_string()
    } else if lower.contains("chrome") {
        "Chrome".to_string()
    } else if lower.contains("firefox") {
        "Firefox".to_string()
    } else if lower.contains("potplayer") {
        "PotPlayer".to_string()
    } else if lower.contains("foobar") {
        "Foobar2000".to_string()
    } else if lower.contains("bilibili") {
        "哔哩哔哩".to_string()
    } else if lower.contains("vlc") {
        "VLC".to_string()
    } else {
        let clean = aumid
            .split('!')
            .next()
            .unwrap_or(aumid)
            .split('\\')
            .last()
            .unwrap_or(aumid)
            .trim_end_matches(".exe");
        if clean.is_empty() {
            "媒体播放".to_string()
        } else {
            clean.to_string()
        }
    }
}

unsafe fn decode_thumbnail(
    wic: Option<&IWICImagingFactory>,
    tref: &windows::Storage::Streams::IRandomAccessStreamReference,
) -> Option<IconBitmap> {
    let wic = wic?;
    let stream = tref.OpenReadAsync().ok()?.get().ok()?;
    let size = stream.Size().ok()? as u32;
    if size == 0 || size > 4 * 1024 * 1024 {
        return None;
    }

    let buffer = Buffer::Create(size).ok()?;
    let read_buf = stream
        .ReadAsync(&buffer, size, InputStreamOptions::None)
        .ok()?
        .get()
        .ok()?;
    let len = read_buf.Length().ok()? as usize;
    if len == 0 {
        return None;
    }

    let reader = DataReader::FromBuffer(&read_buf).ok()?;
    let mut bytes = vec![0u8; len];
    reader.ReadBytes(&mut bytes).ok()?;

    // Feed raw encoded image bytes into an in-memory COM IStream for WIC decoding
    let com_stream = CreateStreamOnHGlobal(HGLOBAL::default(), true).ok()?;
    let mut written = 0u32;
    let hr = com_stream.Write(bytes.as_ptr() as *const _, len as u32, Some(&mut written));
    if hr.is_err() || written == 0 {
        return None;
    }
    let _ = com_stream.Seek(0, windows::Win32::System::Com::STREAM_SEEK_SET, None);

    let decoder = wic
        .CreateDecoderFromStream(
            &com_stream,
            std::ptr::null(),
            windows::Win32::Graphics::Imaging::WICDecodeMetadataCacheOnDemand,
        )
        .ok()?;
    let frame = decoder.GetFrame(0).ok()?;

    let mut orig_w = 0u32;
    let mut orig_h = 0u32;
    frame.GetSize(&mut orig_w, &mut orig_h).ok()?;
    if orig_w == 0 || orig_h == 0 {
        return None;
    }

    let target_size = 64u32;
    let scaler = wic.CreateBitmapScaler().ok()?;
    scaler
        .Initialize(
            &frame,
            target_size,
            target_size,
            WICBitmapInterpolationModeFant,
        )
        .ok()?;

    let converter = wic.CreateFormatConverter().ok()?;
    converter
        .Initialize(
            &scaler.cast::<windows::Win32::Graphics::Imaging::IWICBitmapSource>().ok()?,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;

    let stride = target_size * 4;
    let mut pixels = vec![0u8; (stride * target_size) as usize];
    converter
        .CopyPixels(std::ptr::null(), stride, &mut pixels)
        .ok()?;

    Some(IconBitmap {
        width: target_size,
        height: target_size,
        pixels,
    })
}
