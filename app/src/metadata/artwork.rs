//! Local artwork for a trusted instance data directory. Call from a blocking worker.
//! No network requests, catalog paths or viewer input determine a file name.
//! The caller decides which entries a principal may see and how long to keep them.
use super::thumbhash;
use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Cursor, Read, Write},
    path::{Path, PathBuf},
};

const SOURCE_LIMIT: usize = 4 * 1024 * 1024;
const FILE_LIMIT: usize = 8 * 1024 * 1024;
const INDEX_LIMIT: usize = 2048;

#[derive(Clone, Copy)]
pub enum Size {
    Card,
    Detail,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Artwork {
    /// An opaque content identifier. An identifier alone does not authorize a read.
    pub id: String,
    pub thumbhash: Vec<u8>,
}

pub struct Picture {
    pub artwork: Artwork,
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
struct Index {
    thumbhash: Vec<u8>,
    card: String,
    detail: String,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid artwork")
}

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn mime(format: ImageFormat) -> io::Result<&'static str> {
    match format {
        ImageFormat::Png => Ok("image/png"),
        ImageFormat::Jpeg => Ok("image/jpeg"),
        ImageFormat::WebP => Ok("image/webp"),
        _ => Err(invalid()),
    }
}

fn decode(declared: &str, bytes: &[u8]) -> io::Result<DynamicImage> {
    if bytes.len() > SOURCE_LIMIT {
        return Err(invalid());
    }
    let format = image::guess_format(bytes).map_err(|_| invalid())?;
    if !declared
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .eq_ignore_ascii_case(mime(format)?)
    {
        return Err(invalid());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(32 * 1024 * 1024);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    reader.decode().map_err(|_| invalid())
}

// The thumbnail filter averages color channels independently. Weight
// colors once before all three reductions. Sixteen bits retain the hue
// even in a pixel with only one part of opacity in 255.
fn premultiply(source: DynamicImage) -> DynamicImage {
    if !source.color().has_alpha() {
        return source;
    }
    let mut pixels = source.into_rgba16();
    for pixel in pixels.pixels_mut() {
        let alpha = u32::from(pixel[3]);
        for value in &mut pixel.0[..3] {
            *value = ((u32::from(*value) * alpha + 32767) / 65535) as u16;
        }
    }
    DynamicImage::ImageRgba16(pixels)
}

fn resize(source: &DynamicImage, width: u32, height: u32) -> DynamicImage {
    let mut small = source.thumbnail(width.min(source.width()), height.min(source.height()));
    // The hash and the PNG encoder both expect straight RGBA.
    if let DynamicImage::ImageRgba16(pixels) = &mut small {
        for pixel in pixels.pixels_mut() {
            let alpha = u32::from(pixel[3]);
            for value in &mut pixel.0[..3] {
                *value = (u32::from(*value) * 65535 + alpha / 2)
                    .checked_div(alpha)
                    .unwrap_or(0)
                    .min(65535) as u16;
            }
        }
    }
    small
}

fn render(source: &DynamicImage) -> io::Result<Vec<u8>> {
    let mut buf = Cursor::new(Vec::new());
    if source.color().has_alpha() {
        source.to_rgba8().write_to(&mut buf, ImageFormat::Png)
    } else {
        source.to_rgb8().write_to(&mut buf, ImageFormat::Jpeg)
    }
    .map_err(|_| invalid())?;
    let bytes = buf.into_inner();
    if bytes.len() > FILE_LIMIT {
        return Err(invalid());
    }
    Ok(bytes)
}

fn directory(path: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(invalid());
    }
    Ok(())
}

fn read_file(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid());
    }
    Ok(bytes)
}

/// A read never creates the store or calls the provider. Verify the index
/// and the requested rendition before returning either image or placeholder.
pub fn read(data: &Path, id: &str, size: Size) -> io::Result<Picture> {
    if id.len() != 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(invalid());
    }
    let root = data.join("artwork");
    directory(&root)?;
    let entry = root.join(id);
    directory(&entry)?;
    let raw = read_file(&entry.join("index.json"), INDEX_LIMIT)?;
    if digest(&raw) != id {
        return Err(invalid());
    }
    let index: Index = serde_json::from_slice(&raw).map_err(|_| invalid())?;
    let (name, expected) = match size {
        Size::Card => ("card", index.card),
        Size::Detail => ("detail", index.detail),
    };
    let bytes = read_file(&entry.join(name), FILE_LIMIT)?;
    if digest(&bytes) != expected {
        return Err(invalid());
    }
    let mime = mime(image::guess_format(&bytes).map_err(|_| invalid())?)?;
    Ok(Picture {
        artwork: Artwork {
            id: id.to_owned(),
            thumbhash: index.thumbhash,
        },
        mime,
        bytes,
    })
}

struct Pending(PathBuf);

impl Drop for Pending {
    fn drop(&mut self) {
        // Only this writer's temporary names, never an existing entry.
        for name in ["card", "detail", "index.json"] {
            let _ = fs::remove_file(self.0.join(name));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

impl Pending {
    fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        let mut file = File::create_new(self.0.join(name))?;
        file.write_all(bytes)?;
        file.sync_all()
    }
}

/// Publish both sizes and the placeholder by a single rename on the same
/// volume. An interrupted write never provides a readable content id.
pub fn keep(data: &Path, declared: &str, bytes: &[u8]) -> io::Result<Artwork> {
    let source = premultiply(decode(declared, bytes)?);
    let tiny = resize(&source, 100, 100).into_rgba8();
    let thumbhash = thumbhash::encode(tiny.width() as usize, tiny.height() as usize, &tiny)
        .ok_or_else(invalid)?;
    let card = render(&resize(&source, 342, 512))?;
    let detail = render(&resize(&source, 1280, 1280))?;
    let index = Index {
        thumbhash,
        card: digest(&card),
        detail: digest(&detail),
    };
    let raw = serde_json::to_vec(&index).map_err(|_| invalid())?;
    let id = digest(&raw);
    let root = data.join("artwork");
    match fs::create_dir(&root) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => directory(&root)?,
        Err(e) => return Err(e),
    }
    #[cfg(unix)]
    File::open(data)?.sync_all()?;
    let path = root.join(format!(".pending-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&path)?;
    let pending = Pending(path);
    pending.write("card", &card)?;
    pending.write("detail", &detail)?;
    pending.write("index.json", &raw)?;
    #[cfg(unix)]
    File::open(&pending.0)?.sync_all()?;
    if let Err(error) = fs::rename(&pending.0, root.join(&id)) {
        // Existing entry or another writer won. Accept only an intact pair.
        if read(data, &id, Size::Card).is_err() || read(data, &id, Size::Detail).is_err() {
            return Err(error);
        }
    }
    #[cfg(unix)]
    File::open(&root)?.sync_all()?;
    Ok(Artwork {
        id,
        thumbhash: index.thumbhash,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("artwork-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn poster() -> Vec<u8> {
        let mut pixels = [200, 40, 40, 255].repeat(20 * 15);
        pixels.extend([40, 60, 200, 255].repeat(20 * 15));
        let source = image::RgbaImage::from_raw(20, 30, pixels).unwrap();
        let mut png = Cursor::new(Vec::new());
        source.write_to(&mut png, ImageFormat::Png).unwrap();
        png.into_inner()
    }

    #[test]
    fn poster_is_read_with_its_reference_hash_after_reopening() {
        let data = Scratch::new();
        let id = keep(&data.0, "image/png; charset=binary", &poster())
            .unwrap()
            .id;
        for size in [Size::Card, Size::Detail] {
            let picture = read(&data.0, &id, size).unwrap();
            assert_eq!(picture.mime, "image/png");
            assert_eq!(picture.artwork.id, id);
            let hash = singularr_platform::smtp::base64(&picture.artwork.thumbhash);
            assert!(
                matches!(
                    hash.as_str(),
                    "2IYClRx4eIB4eIenh4dnd4iPiPeI" | "2IYClRx4eICIeIinh4dnd4iPiPeI"
                ),
                "{hash}"
            );
            let decoded = image::load_from_memory(&picture.bytes).unwrap();
            assert_eq!((decoded.width(), decoded.height()), (20, 30));
        }
    }

    #[test]
    fn backdrop_has_two_bounded_widths_and_preserves_alpha() {
        let data = Scratch::new();
        let source = image::RgbaImage::from_pixel(1440, 720, image::Rgba([40, 60, 200, 128]));
        let mut webp = Cursor::new(Vec::new());
        source.write_to(&mut webp, ImageFormat::WebP).unwrap();
        let art = keep(&data.0, "image/webp", webp.get_ref()).unwrap();
        for (size, width) in [(Size::Card, 342), (Size::Detail, 1280)] {
            let picture = read(&data.0, &art.id, size).unwrap();
            assert_eq!(picture.artwork, art);
            let image = image::load_from_memory(&picture.bytes)
                .unwrap()
                .into_rgba8();
            assert_eq!(image.dimensions(), (width, width / 2));
            assert_eq!(image.get_pixel(0, 0)[3], 128);
        }
    }

    #[test]
    fn transparent_pixels_never_tint_the_card_or_its_placeholder() {
        let data = Scratch::new();
        let store = |hidden: [u8; 4]| {
            let image = image::RgbaImage::from_fn(684, 342, |x, _| {
                image::Rgba(if x % 2 == 0 { [255, 0, 0, 255] } else { hidden })
            });
            let mut png = Cursor::new(Vec::new());
            image.write_to(&mut png, ImageFormat::Png).unwrap();
            let art = keep(&data.0, "image/png", png.get_ref()).unwrap();
            read(&data.0, &art.id, Size::Card).unwrap()
        };
        let blue = store([0, 0, 255, 0]);
        let green = store([0, 255, 0, 0]);
        let card = image::load_from_memory(&blue.bytes).unwrap().into_rgba8();
        assert_eq!(card.dimensions(), (342, 171));
        let pixel = card.get_pixel(0, 0).0;
        assert_eq!(pixel[..3], [255, 0, 0]);
        assert!((127..=128).contains(&pixel[3]));
        assert_eq!(blue.artwork.thumbhash, green.artwork.thumbhash);
        assert_eq!(blue.bytes, green.bytes);
        assert_eq!(blue.artwork.id, green.artwork.id);
    }

    #[test]
    fn missing_invalid_and_oversized_data_create_no_store() {
        let data = Scratch::new();
        assert!(read(&data.0, &"f".repeat(64), Size::Card).is_err());
        assert!(read(&data.0, &"../a".repeat(16), Size::Detail).is_err());
        assert!(keep(&data.0, "image/jpeg", &poster()).is_err());
        assert!(keep(&data.0, "image/png", &poster()[..25]).is_err());
        assert!(keep(&data.0, "image/png", &vec![0; SOURCE_LIMIT + 1]).is_err());
        let mut jpeg = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(4097, 3)
            .write_to(&mut jpeg, ImageFormat::Jpeg)
            .unwrap();
        assert!(keep(&data.0, "image/jpeg", jpeg.get_ref()).is_err());
        assert!(!data.0.join("artwork").exists());
    }

    #[test]
    fn simultaneous_keeps_publish_one_complete_entry() {
        let data = Scratch::new();
        let png = poster();
        let art = std::thread::scope(|scope| {
            let save = || keep(&data.0, "image/png", &png).unwrap();
            let other = scope.spawn(save);
            let saved = save();
            assert_eq!(other.join().unwrap(), saved);
            saved
        });
        let root = data.0.join("artwork");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        let pending = root.join(".pending-abandoned");
        fs::create_dir(&pending).unwrap();
        fs::write(pending.join("card"), b"incomplete").unwrap();
        assert!(read(&data.0, ".pending-abandoned", Size::Card).is_err());
        assert_eq!(read(&data.0, &art.id, Size::Card).unwrap().artwork, art);
        assert_eq!(read(&data.0, &art.id, Size::Detail).unwrap().artwork, art);
    }

    #[test]
    fn mismatched_file_or_index_never_yields_a_placeholder() {
        let data = Scratch::new();
        let art = keep(&data.0, "image/png", &poster()).unwrap();
        let path = data.0.join("artwork").join(&art.id);
        fs::write(path.join("card"), b"damaged").unwrap();
        assert!(read(&data.0, &art.id, Size::Card).is_err());
        assert!(keep(&data.0, "image/png", &poster()).is_err());
        fs::write(path.join("index.json"), b"{}").unwrap();
        assert!(read(&data.0, &art.id, Size::Detail).is_err());
    }
    #[test]
    fn read_only_portal_can_reopen_a_jpeg_without_writing() {
        let data = Scratch::new();
        let mut jpeg = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(50, 90)
            .write_to(&mut jpeg, ImageFormat::Jpeg)
            .unwrap();
        let art = keep(&data.0, "image/jpeg", jpeg.get_ref()).unwrap();
        let path = data.0.join("artwork").join(&art.id);
        let original = fs::metadata(&path).unwrap().permissions();
        let mut readonly = original.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&path, readonly).unwrap();
        let result = read(&data.0, &art.id, Size::Detail);
        fs::set_permissions(&path, original).unwrap();
        let picture = result.unwrap();
        assert_eq!(picture.artwork, art);
        assert_eq!(picture.mime, "image/jpeg");
        let decoded = image::load_from_memory(&picture.bytes).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (50, 90));
    }

    #[cfg(unix)]
    #[test]
    fn store_rejects_links_for_the_directory_and_files() {
        use std::os::unix::fs::symlink;
        let data = Scratch::new();
        let other = Scratch::new();
        let root = data.0.join("artwork");
        symlink(&other.0, &root).unwrap();
        assert!(keep(&data.0, "image/png", &poster()).is_err());
        assert_eq!(fs::read_dir(&other.0).unwrap().count(), 0);
        fs::remove_file(&root).unwrap();
        let art = keep(&data.0, "image/png", &poster()).unwrap();
        let entry = root.join(&art.id);
        fs::remove_file(entry.join("card")).unwrap();
        symlink(entry.join("detail"), entry.join("card")).unwrap();
        assert!(read(&data.0, &art.id, Size::Card).is_err());
    }
}
