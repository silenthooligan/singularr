//! Local artwork for a trusted instance data directory. Call from a blocking worker.
//! No network requests, catalog paths or viewer input determine a file name.
//! The caller decides which entries a principal may see and how long to keep them.
pub(crate) mod references;
mod retention;
pub mod source;
pub use retention::Budget;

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

fn valid_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn read_index(entry: &Path, id: &str) -> io::Result<Index> {
    let raw = read_file(&entry.join("index.json"), INDEX_LIMIT)?;
    if digest(&raw) != id {
        return Err(invalid());
    }
    serde_json::from_slice(&raw).map_err(|_| invalid())
}

/// A read never creates the store or calls the provider. Verify the index
/// and the requested rendition before returning either image or placeholder.
pub fn read(data: &Path, id: &str, size: Size) -> io::Result<Picture> {
    if !valid_id(id) {
        return Err(invalid());
    }
    let root = data.join("artwork");
    directory(&root)?;
    let entry = root.join(id);
    directory(&entry)?;
    let index = read_index(&entry, id)?;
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
pub fn keep(data: &Path, declared: &str, bytes: &[u8], budget: Budget) -> io::Result<Artwork> {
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
    let size = (raw.len() + card.len() + detail.len()) as u64;
    let reservation = retention::reserve(data, &root, &id, size, budget)?;
    if reservation.present {
        reservation.retire(&root)?;
        return Ok(Artwork {
            id,
            thumbhash: index.thumbhash,
        });
    }
    let path = root.join(format!(".pending-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&path)?;
    let pending = Pending(path);
    pending.write("card", &card)?;
    pending.write("detail", &detail)?;
    pending.write("index.json", &raw)?;
    #[cfg(unix)]
    File::open(&pending.0)?.sync_all()?;
    // Keep the lock through publication. A failed retirement leaves this
    // write private and Pending removes it before the next writer enters.
    reservation.retire(&root)?;
    fs::rename(&pending.0, root.join(&id))?;
    #[cfg(unix)]
    File::open(&root)?.sync_all()?;
    drop(pending);
    drop(reservation);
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

    fn keep(data: &Path, declared: &str, bytes: &[u8]) -> io::Result<Artwork> {
        super::keep(
            data,
            declared,
            bytes,
            Budget {
                entries: 8,
                bytes: 16 * 1024 * 1024,
            },
        )
    }

    fn bounded(data: &Path, png: &[u8], entries: usize, bytes: u64) -> io::Result<Artwork> {
        super::keep(data, "image/png", png, Budget { entries, bytes })
    }

    fn illustration(red: u8) -> Vec<u8> {
        let photo = image::RgbImage::from_pixel(16, 20, image::Rgb([red, 80, 220]));
        let mut data = Cursor::new(Vec::new());
        photo.write_to(&mut data, ImageFormat::Png).unwrap();
        data.into_inner()
    }

    fn stored(data: &Path, id: &str) -> u64 {
        let directory = data.join("artwork").join(id);
        ["card", "detail", "index.json"]
            .into_iter()
            .map(|file| fs::metadata(directory.join(file)).unwrap().len())
            .sum()
    }

    #[test]
    fn a_restart_and_a_duplicate_do_not_reset_the_image_limit() {
        let home = Scratch::new();
        let insert = |red| bounded(&home.0, &illustration(red), 2, 1_000_000).unwrap();
        let first = insert(12);
        let second = insert(130);
        let index = File::options()
            .write(true)
            .open(home.0.join("artwork").join(&first.id).join("index.json"))
            .unwrap();
        index
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1000))
            .unwrap();
        drop(index);
        assert_eq!(insert(130), second);
        assert!(read(&home.0, &first.id, Size::Card).is_ok());
        let third = insert(250);
        assert!(!home.0.join("artwork").join(&first.id).exists());
        for entry in [second, third] {
            for size in [Size::Card, Size::Detail] {
                assert_eq!(read(&home.0, &entry.id, size).unwrap().artwork, entry);
            }
        }
    }

    #[test]
    fn the_byte_limit_includes_both_sizes_and_the_index() {
        let home = Scratch::new();
        let one = illustration(12);
        let two = illustration(220);
        let first = bounded(&home.0, &one, 8, 1_000_000).unwrap();
        let separate = Scratch::new();
        let second = bounded(&separate.0, &two, 8, 1_000_000).unwrap();
        let need = stored(&separate.0, &second.id);
        let total = stored(&home.0, &first.id) + need;
        assert!(bounded(&home.0, &two, 8, need - 1).is_err());
        assert!(bounded(&home.0, &two, 0, total).is_err());
        assert!(read(&home.0, &first.id, Size::Detail).is_ok());
        assert!(read(&home.0, &second.id, Size::Card).is_err());
        assert_eq!(bounded(&home.0, &two, 8, total).unwrap(), second);
        assert!(read(&home.0, &first.id, Size::Detail).is_ok());
        assert_eq!(bounded(&home.0, &two, 8, total - 1).unwrap(), second);
        assert!(read(&home.0, &first.id, Size::Card).is_err());
        assert_eq!(stored(&home.0, &second.id), need);
    }

    #[test]
    fn one_budget_applies_to_all_writers_and_abandoned_entries() {
        let home = Scratch::new();
        let old = home
            .0
            .join("artwork")
            .join(format!(".pending-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("card"), b"partial").unwrap();
        let other = home.0.join("artwork").join("notes.txt");
        fs::write(&other, b"leave alone").unwrap();
        let ids = std::thread::scope(|scope| {
            let jobs: Vec<_> = (1..=6u8)
                .map(|i| {
                    let data = &home.0;
                    scope.spawn(move || {
                        bounded(data, &illustration(32 * i), 2, 1_000_000)
                            .unwrap()
                            .id
                    })
                })
                .collect();
            jobs.into_iter()
                .map(|j| j.join().unwrap())
                .collect::<Vec<_>>()
        });
        let mut found = 0;
        for id in ids {
            if home.0.join("artwork").join(&id).exists() {
                found += 1;
                assert!(read(&home.0, &id, Size::Card).is_ok());
                assert!(read(&home.0, &id, Size::Detail).is_ok());
            }
        }
        assert_eq!(found, 2);
        assert!(!old.exists());
        assert_eq!(fs::read(other).unwrap(), b"leave alone");
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_leaves_links_and_unrecognized_files_alone() {
        use std::os::unix::fs::symlink;
        let home = Scratch::new();
        let outside = Scratch::new();
        let old = bounded(&home.0, &poster(), 1, 1_000_000).unwrap();
        let entry = home.0.join("artwork").join(old.id);
        let unrelated = entry.join("notes.txt");
        fs::write(&unrelated, b"notes").unwrap();
        assert!(bounded(&home.0, &illustration(42), 1, 1_000_000).is_err());
        assert_eq!(fs::read(&unrelated).unwrap(), b"notes");
        fs::remove_file(unrelated).unwrap();
        fs::write(outside.0.join("card"), b"outside").unwrap();
        let fake = home.0.join("artwork").join("e".repeat(64));
        symlink(&outside.0, &fake).unwrap();
        assert!(bounded(&home.0, &illustration(42), 1, 1_000_000).is_err());
        assert!(fake.is_symlink());
        assert_eq!(fs::read(outside.0.join("card")).unwrap(), b"outside");
        assert!(entry.join("index.json").exists());
    }

    #[cfg(unix)]
    #[test]
    fn an_unusable_lock_does_not_touch_the_store_or_block_readers() {
        let home = Scratch::new();
        let first = bounded(&home.0, &poster(), 1, 1_000_000).unwrap();
        let lock = home.0.join(".artwork.lock");
        if lock.exists() {
            fs::remove_file(&lock).unwrap();
        }
        let other = home.0.join("unrelated");
        fs::write(&other, b"untouched").unwrap();
        std::os::unix::fs::symlink(&other, &lock).unwrap();
        assert!(bounded(&home.0, &illustration(2), 1, 1_000_000).is_err());
        assert_eq!(fs::read(other).unwrap(), b"untouched");
        assert_eq!(read(&home.0, &first.id, Size::Card).unwrap().artwork, first);
    }

    #[test]
    fn an_invalid_duplicate_is_refused_before_retiring_the_previous_image() {
        let home = Scratch::new();
        let first = bounded(&home.0, &poster(), 2, 1_000_000).unwrap();
        let second = bounded(&home.0, &illustration(24), 2, 1_000_000).unwrap();
        fs::write(
            home.0.join("artwork").join(second.id).join("detail"),
            b"invalid",
        )
        .unwrap();
        assert!(bounded(&home.0, &illustration(24), 1, 1_000_000).is_err());
        assert_eq!(
            read(&home.0, &first.id, Size::Detail).unwrap().artwork,
            first
        );
    }

    #[test]
    fn retirement_checks_ownership_and_both_images_before_deleting_anything() {
        for part in ["index.json", "card", "detail"] {
            let home = Scratch::new();
            let old = bounded(&home.0, &poster(), 2, 1_000_000).unwrap();
            let second = bounded(&home.0, &illustration(30), 2, 1_000_000).unwrap();
            let path = home.0.join("artwork").join(&second.id).join(part);
            fs::write(&path, b"not a stored image").unwrap();
            assert!(
                bounded(&home.0, &illustration(90), 1, 1_000_000).is_err(),
                "{part}"
            );
            assert_eq!(fs::read(path).unwrap(), b"not a stored image");
            assert_eq!(read(&home.0, &old.id, Size::Detail).unwrap().artwork, old);
            assert_eq!(fs::read_dir(home.0.join("artwork")).unwrap().count(), 2);
        }
    }

    #[test]
    fn repeated_retirement_failure_cannot_accumulate_new_images() {
        let home = Scratch::new();
        let first = bounded(&home.0, &poster(), 1, 1_000_000).unwrap();
        let bytes = stored(&home.0, &first.id);
        for red in [10, 220] {
            retention::FAIL_RETIRE.set(true);
            assert!(bounded(&home.0, &illustration(red), 1, 1_000_000).is_err());
            assert!(!retention::FAIL_RETIRE.get());
        }
        assert_eq!(fs::read_dir(home.0.join("artwork")).unwrap().count(), 1);
        assert_eq!(stored(&home.0, &first.id), bytes);
        let after = bounded(&home.0, &illustration(128), 1, 1_000_000).unwrap();
        assert_eq!(read(&home.0, &after.id, Size::Card).unwrap().artwork, after);
        assert!(!home.0.join("artwork").join(&first.id).exists());
    }

    #[test]
    fn recorded_artwork_is_one_fixed_provider_image() {
        use super::source::{Kind, Reference};
        let key = |kind, name| Reference::recorded(kind, name).map(|r| r.key());
        let path = "/Movie-421_p.jpg";
        let poster = key(Kind::Poster, path).unwrap();
        assert_eq!(poster, "https://image.tmdb.org/t/p/w500/Movie-421_p.jpg");
        assert_eq!(
            Some(poster.clone()),
            key(
                Kind::Poster,
                "https://image.tmdb.org/t/p/original/Movie-421_p.jpg"
            )
        );
        assert_ne!(Some(poster.clone()), key(Kind::Backdrop, path));
        assert_ne!(Some(poster), key(Kind::Poster, "/Updated.jpg"));
        for name in [
            "",
            "/",
            "//cdn.test/a.jpg",
            "/a%2Fb.png",
            "/a.jpg?x=1",
            "/a.png#b",
            "/a/../b.jpg",
            "/.jpg",
            "/cover.svg",
            "/a.gif",
            "http://image.tmdb.org/t/p/w500/a.jpg",
            "https://image.tmdb.org.other.test/t/p/w500/a.jpg",
            "https://image.tmdb.org/t/p/foo/a.jpg",
            "https://image.tmdb.org/t/p/original/a/b.jpeg",
        ] {
            assert!(Reference::recorded(Kind::Poster, name).is_none(), "{name}");
        }
    }

    #[tokio::test]
    async fn only_the_workspace_reads_one_bounded_provider_image_without_a_token() {
        use super::source::{Kind, Reference};
        use crate::core::outbound::{Allowlist, Method, Outbound, recorded::Recorded};
        let home = Scratch::new();
        let budget = Budget {
            entries: 2,
            bytes: 1_000_000,
        };
        let art = Reference::recorded(Kind::Backdrop, "/pier.png").unwrap();
        let url = "https://image.tmdb.org/t/p/w1280/pier.png";
        assert_eq!(art.key(), url);
        let recorded = Recorded::new();
        recorded.answer_bytes_with(
            Method::Get,
            "image.tmdb.org/t/p/w1280/pier.png",
            200,
            &poster(),
            &[("content-type", "image/png")],
        );
        let allow = Allowlist::with_metadata_providers();
        assert!(
            Allowlist::for_requests_face()
                .check(Method::Get, url)
                .is_err()
        );
        assert!(allow.check(Method::Post, url).is_err());
        assert!(allow.check(Method::Get, &format!("{url}?q=extra")).is_err());
        assert!(
            allow
                .check(Method::Get, "https://image.tmdb.org/t/p/original/pier.png")
                .is_err()
        );
        let out = Outbound::with_transport(allow, recorded.clone());
        let item = art.fetch(&out, &home.0, budget).await.unwrap().unwrap();
        assert_eq!(read(&home.0, &item.id, Size::Detail).unwrap().artwork, item);
        let sent = recorded.calls_sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].url, url);
        assert!(
            sent[0]
                .headers
                .iter()
                .all(|(name, _)| name.eq_ignore_ascii_case("accept"))
        );
    }

    #[tokio::test]
    async fn an_unusable_image_never_replaces_the_stored_one() {
        use super::source::{Kind, Reference};
        use crate::core::outbound::{Allowlist, Method, Outbound, recorded::Recorded};
        let home = Scratch::new();
        let budget = Budget {
            entries: 1,
            bytes: 1_000_000,
        };
        let old = super::keep(&home.0, "image/png", &poster(), budget).unwrap();
        let image = Reference::recorded(Kind::Poster, "/test.png").unwrap();
        for (status, kind, bytes) in [
            (404, "image/png", vec![]),
            (302, "image/png", poster()),
            (200, "text/html", poster()),
            (200, "image/jpeg", poster()),
            (200, "image/png", vec![0; SOURCE_LIMIT + 1]),
        ] {
            let recorded = Recorded::new();
            recorded.answer_bytes_with(
                Method::Get,
                "image.tmdb.org/t/p/w500/test.png",
                status,
                &bytes,
                &[
                    ("content-type", kind),
                    ("location", "https://example.org/a.jpg"),
                ],
            );
            let out =
                Outbound::with_transport(Allowlist::with_metadata_providers(), recorded.clone());
            let answer = image.fetch(&out, &home.0, budget).await;
            if bytes.len() > SOURCE_LIMIT {
                assert_eq!(answer.unwrap_err().kind(), std::io::ErrorKind::FileTooLarge);
            } else if status == 404 {
                assert_eq!(answer.unwrap(), None);
            } else {
                assert!(answer.is_err());
            }
            assert!(
                recorded
                    .calls_sent()
                    .iter()
                    .all(|call| call.url == image.key())
            );
            assert_eq!(read(&home.0, &old.id, Size::Card).unwrap().artwork, old);
        }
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
