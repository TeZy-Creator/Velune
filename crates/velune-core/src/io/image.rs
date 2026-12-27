//! Pictures for materials: read once, stored in the project by content.
use crate::eval::Evaluator;
use anyhow::{Context, Result, bail};
use image::imageops::FilterType;
use serde_json::{Value, json};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::Arc;

pub const SIZE: u32 = velune_texture::SIZE as u32;

/// Replaces `"image": path` in set_material by a stored picture, so that the recorded command no longer needs the file.
pub fn load_into(c: &mut Value, ev: &Evaluator) -> Result<()> {
    if let Some(inner) = c.get_mut("commands").and_then(Value::as_array_mut) {
        return inner.iter_mut().try_for_each(|c| load_into(c, ev));
    }
    let Some(set) = c.get_mut("set").and_then(Value::as_object_mut).filter(|s| s.contains_key("image")) else { return Ok(()) };
    let path = set.shift_remove("image").unwrap();
    let path = Path::new(path.as_str().context("image must be a file path")?);
    if !path.is_absolute() {
        bail!("image must be an absolute path");
    }
    let open = || -> Result<image::DynamicImage> {
        let mut r = image::ImageReader::open(path)?.with_guessed_format()?;
        r.limits(limits());
        Ok(r.decode()?)
    };
    let img = open().with_context(|| format!("cannot read the picture {}", path.display()))?;
    let rgba = img.resize_exact(SIZE, SIZE, FilterType::Triangle).to_rgba8().into_raw();
    set.insert("texture".into(), json!(format!("image:{}", put(ev, rgba))));
    set.entry("color").or_insert(json!("#ffffff"));
    Ok(())
}

fn limits() -> image::Limits {
    let mut l = image::Limits::default();
    (l.max_image_width, l.max_image_height) = (Some(16_384), Some(16_384));
    l
}

pub fn put(ev: &Evaluator, rgba: Vec<u8>) -> String {
    let mut h = DefaultHasher::new();
    rgba.hash(&mut h);
    let id = format!("p{:016x}", h.finish());
    ev.images.lock().unwrap().entry(id.clone()).or_insert_with(|| Arc::new(rgba));
    id
}

/// Quick rather than small: files are a tenth larger and written several times faster.
pub fn encode(w: u32, h: u32, pixels: &[u8], kind: image::ExtendedColorType) -> Result<Vec<u8>> {
    use image::{ImageEncoder, codecs::png};
    let mut out = vec![];
    png::PngEncoder::new_with_quality(&mut out, png::CompressionType::Fast, png::FilterType::Sub).write_image(pixels, w, h, kind)?;
    Ok(out)
}

pub fn png(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    encode(w, h, rgba, image::ExtendedColorType::Rgba8)
}

pub fn from_png(bytes: &[u8]) -> Result<Vec<u8>> {
    let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)?.to_rgba8();
    if img.dimensions() != (SIZE, SIZE) {
        bail!("a stored picture has the wrong size");
    }
    Ok(img.into_raw())
}
