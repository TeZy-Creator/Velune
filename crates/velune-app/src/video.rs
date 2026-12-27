//! Writes the animation to an MP4 file (H.264). The GPU draws the next picture while other cores compress the last ones.
use crate::app::App;
use crate::tools::framed;
use anyhow::{Context, Result, bail};
use velune_render::{Camera, Clip, Options, Quality};
use glam::Vec3;
use mp4::{AvcConfig, MediaConfig, Mp4Config, Mp4Sample, Mp4Writer, TrackConfig, TrackType};
use openh264::OpenH264API;
use openh264::encoder::{BitRate, ColorPrimaries, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, RateControlMode, TransferCharacteristics, UsageType, VuiConfig};
use openh264::formats::{RgbaSliceU8, YUVBuffer};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::mpsc::sync_channel;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: PathBuf,
    #[serde(default)]
    overwrite: bool,
    /// Id of a camera; default: the first camera of the scene, or a view of everything.
    camera: Option<String>,
    eye: Option<Vec3>,
    target: Option<Vec3>,
    fov: Option<f32>,
    width: Option<u32>,
    height: Option<u32>,
    fps: Option<u32>,
    quality: Option<Quality>,
}

pub fn is_video(params: &Value) -> bool {
    params["path"].as_str().is_some_and(|p| p.to_lowercase().ends_with(".mp4"))
}

pub fn export(app: &App, params: Value) -> Result<Value> {
    let a: Args = serde_json::from_value(params).context("bad arguments (path camera eye target fov width height fps quality overwrite)")?;
    if a.path.exists() && !a.overwrite {
        bail!("{} already exists; pass overwrite:true to replace it", a.path.display());
    }
    // H.264 stores colours for blocks of 2 x 2 pixels.
    let (w, h) = (a.width.unwrap_or(1280).clamp(64, 3840) & !1, a.height.unwrap_or(720).clamp(64, 2160) & !1);
    let doc = app.session().doc().clone();
    let fps = a.fps.unwrap_or(doc.timeline.fps).clamp(1, 120);
    let camera = match (&a.camera, a.eye) {
        (Some(id), _) => match doc.object(id)?.kind {
            velune_core::doc::Kind::Camera(_) => Some(id.clone()),
            _ => bail!("'{id}' is not a camera"),
        },
        (None, Some(_)) => None,
        (None, None) => doc.objects.iter().find(|(id, o)| matches!(o.kind, velune_core::doc::Kind::Camera(_)) && doc.shown(id)).map(|x| x.0.clone()),
    };
    let count = (doc.timeline.duration * fps as f64).round().max(1.0) as u32;
    if count > 20_000 {
        bail!("{count} pictures are too many for one video");
    }
    let clip = Clip::from_bytes(&app.clip()?)?;

    let mut guard = app.renderer()?;
    let r = guard.as_mut().unwrap();
    app.load(r, clip.meshes(), &serde_json::to_value(clip.scene(Options::default()))?)?;
    r.renderer.set_clip(clip);
    r.renderer.set_options(Options { grid: false, quality: a.quality.unwrap_or_default(), ..Default::default() });

    let still = if camera.is_some() {
        Camera::default()
    } else {
        // Everything the animation passes through, so that nothing leaves the picture.
        let mut all: Option<(Vec3, Vec3)> = None;
        for i in 0..=24 {
            r.renderer.seek(doc.timeline.duration as f32 * i as f32 / 24.0, None);
            all = r.renderer.bounds(None).into_iter().chain(all).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)));
        }
        let (min, max) = all.context("nothing visible to render")?;
        let fov = a.fov.unwrap_or(35.0).clamp(5.0, 120.0);
        match a.eye {
            Some(eye) => Camera { eye: eye.into(), target: a.target.unwrap_or((min + max) / 2.0).into(), fov, ..Default::default() },
            None => framed((min, max), (w, h), fov, Vec3::new(0.75, -1.0, 0.6), a.target),
        }
    };

    let (send, receive) = sync_channel::<Vec<u8>>(3);
    let encoder = std::thread::spawn(move || encode(receive, w, h, fps));
    let started = std::time::Instant::now();
    let mut told = 0;
    for f in 0..count {
        let seen = r.renderer.seek(f as f32 / fps as f32, camera.as_deref());
        let pixels = r.pixels(&seen.unwrap_or(still.clone()), w, h)?;
        if send.send(pixels).is_err() {
            break; // the encoder says why below
        }
        let done = (f + 1) * 10 / count;
        if done > told && started.elapsed().as_secs() >= 2 {
            app.log("video", format!("{}0 %", done), true);
        }
        told = done;
    }
    drop(send);
    drop(guard);
    let bytes = encoder.join().map_err(|_| anyhow::anyhow!("the video encoder failed"))??;
    velune_core::io::write(&a.path, &bytes, false)?;
    Ok(json!({"status": "exported", "path": a.path, "bytes": bytes.len(), "frames": count, "fps": fps, "size": [w, h],
              "camera": camera, "seconds_needed": started.elapsed().as_secs_f32().round()}))
}

fn encode(pictures: std::sync::mpsc::Receiver<Vec<u8>>, w: u32, h: u32, fps: u32) -> Result<Vec<u8>> {
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).min(4) as u16;
    // The conversion below uses the BT.601 matrix; players that are not told so shift the colours.
    let colours = VuiConfig::bt601().color_primaries(ColorPrimaries::Bt709).transfer_characteristics(TransferCharacteristics::Bt709);
    let config = EncoderConfig::new()
        .bitrate(BitRate::from_bps((w * h) / 5 * fps.min(60)))
        .max_frame_rate(FrameRate::from_hz(fps as f32))
        .rate_control_mode(RateControlMode::Quality)
        .usage_type(UsageType::ScreenContentRealTime)
        .skip_frames(false)
        .intra_frame_period(IntraFramePeriod::from_num_frames(fps * 2))
        .num_threads(threads)
        .vui(colours);
    let mut encoder = Encoder::with_api_config(OpenH264API::from_source(), config)?;
    let brand = |b: &[u8; 4]| mp4::FourCC::from(*b);
    let config = Mp4Config {
        major_brand: brand(b"isom"),
        minor_version: 512,
        compatible_brands: vec![brand(b"isom"), brand(b"iso2"), brand(b"avc1"), brand(b"mp41")],
        timescale: 1000,
    };
    let mut out = Mp4Writer::write_start(std::io::Cursor::new(vec![]), &config)?;
    let mut yuv = YUVBuffer::new(w as usize, h as usize);
    for (n, picture) in pictures.iter().enumerate() {
        yuv.read_rgba8(RgbaSliceU8::new(&picture, (w as usize, h as usize)));
        let stream = encoder.encode(&yuv)?;
        let key = matches!(stream.frame_type(), FrameType::IDR | FrameType::I);
        let (mut sample, mut sps, mut pps) = (vec![], vec![], vec![]);
        for l in 0..stream.num_layers() {
            let layer = stream.layer(l).context("the encoder lost a layer")?;
            for nal in (0..layer.nal_count()).filter_map(|i| layer.nal_unit(i)) {
                // MP4 wants lengths where the stream has start codes (0 0 1 or 0 0 0 1).
                let nal = &nal[nal.iter().position(|b| *b == 1).context("the encoder gave no start code")? + 1..];
                match nal[0] & 31 {
                    7 => sps = nal.to_vec(),
                    8 => pps = nal.to_vec(),
                    _ => {
                        sample.extend((nal.len() as u32).to_be_bytes());
                        sample.extend(nal);
                    }
                }
            }
        }
        if n == 0 {
            let media = MediaConfig::AvcConfig(AvcConfig { width: w as u16, height: h as u16, seq_param_set: sps, pic_param_set: pps });
            out.add_track(&TrackConfig { track_type: TrackType::Video, timescale: fps * 1000, language: "und".into(), media_conf: media })?;
        }
        let start_time = n as u64 * 1000;
        out.write_sample(1, &Mp4Sample { start_time, duration: 1000, rendering_offset: 0, is_sync: key, bytes: sample.into() })?;
    }
    out.write_end()?;
    Ok(out.into_writer().into_inner())
}
