//! Limit the declared canvas before handing an image to the webview decoder.
//! The decoder remains responsible for the actual pixels and malformed streams.
use super::Result;

// An HEIC still has an ISO BMFF file-type box. Accept a HEVC still brand
// directly or as a compatibility brand of the generic HEIF container.
// Never scan unstructured image data for a marker or accept arbitrary MP4s.
pub fn heic_header(data: &[u8]) -> bool {
    if data.len() < 16 || &data[4..8] != b"ftyp" {
        return false;
    }
    let len = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
    if !(16..=data.len()).contains(&len) || len % 4 != 0 {
        return false;
    }
    let still = |b: &[u8]| matches!(b, b"heic" | b"heix" | b"heim" | b"heis");
    still(&data[8..12]) || (&data[8..12] == b"mif1" && data[16..len].chunks_exact(4).any(still))
}

#[test]
fn only_heic_still_brands_inside_the_file_type_box() {
    assert!(heic_header(b"\0\0\0\x10ftypheix\0\0\0\0"));
    let generic = b"\0\0\0\x14ftypmif1\0\0\0\0heic";
    assert!(heic_header(generic));
    for i in 0..generic.len() {
        assert!(!heic_header(&generic[..i]));
    }
    assert!(!heic_header(b"\0\0\0\x10ftypmif1\0\0\0\0heic"));
    assert!(!heic_header(b"\0\0\0\x14ftypavif\0\0\0\0heic"));
    assert!(!heic_header(b"\0\0\0\x14ftypmp42\0\0\0\0heic"));
}

pub(super) fn check(name: &str, data: &[u8]) -> Result<()> {
    let ext = name.rsplit_once('.').map(|(_, s)| s.to_ascii_lowercase());
    let (w, h) = ext
        .as_deref()
        .and_then(|s| dimensions(s, data))
        .ok_or("Preview needs a JPEG, PNG, GIF or WebP image with a matching extension.")?;
    if w == 0 || h == 0 {
        return Err("The image dimensions are invalid.".into());
    }
    if w > 16_384 || h > 16_384 || w * h > 32_000_000 {
        return Err("Preview is limited to 32 megapixels and 16,384 pixels per side.".into());
    }
    Ok(())
}

fn read<const N: usize>(data: &[u8], at: usize) -> Option<[u8; N]> {
    data.get(at..)?.first_chunk().copied()
}

fn dimensions(ext: &str, data: &[u8]) -> Option<(u32, u32)> {
    match ext {
        "png" if data.len() >= 33 && data.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") => Some((
            u32::from_be_bytes(read(data, 16)?),
            u32::from_be_bytes(read(data, 20)?),
        )),
        "gif" if data.len() >= 13 && matches!(data.get(..6)?, b"GIF87a" | b"GIF89a") => Some((
            u16::from_le_bytes(read(data, 6)?) as u32,
            u16::from_le_bytes(read(data, 8)?) as u32,
        )),
        "jpg" | "jpeg" => jpeg(data),
        "webp" => webp(data),
        _ => None,
    }
}

// Walk length-prefixed segments up to the first start-of-frame marker.
// Do not search for marker bytes inside metadata or compressed data.
fn jpeg(data: &[u8]) -> Option<(u32, u32)> {
    let mut rest = data.strip_prefix(b"\xff\xd8")?;
    loop {
        let mut marker = rest.strip_prefix(b"\xff")?;
        while let Some(next) = marker.strip_prefix(b"\xff") {
            marker = next;
        }
        let (&kind, body) = marker.split_first()?;
        if matches!(kind, 0 | 1 | 0xd0..=0xda) {
            return None;
        }
        let len = u16::from_be_bytes(read(body, 0)?) as usize;
        if len < 2 {
            return None;
        }
        let (segment, next) = body.split_at_checked(len)?;
        if matches!(kind, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            if len < 11 || len != 8 + 3 * segment[7] as usize {
                return None;
            }
            return Some((
                u16::from_be_bytes(read(segment, 5)?) as u32,
                u16::from_be_bytes(read(segment, 3)?) as u32,
            ));
        }
        rest = next;
    }
}

fn webp(data: &[u8]) -> Option<(u32, u32)> {
    if data.get(..4)? != b"RIFF"
        || data.get(8..12)? != b"WEBP"
        || u32::from_le_bytes(read(data, 4)?) as usize != data.len() - 8
    {
        return None;
    }
    let length = u32::from_le_bytes(read(data, 16)?) as usize;
    let body = data.get(20..)?.get(..length)?;
    match data.get(12..16)? {
        b"VP8 " if body.get(3..6)? == b"\x9d\x01\x2a" && body[0] & 1 == 0 => Some((
            (u16::from_le_bytes(read(body, 6)?) & 0x3fff) as u32,
            (u16::from_le_bytes(read(body, 8)?) & 0x3fff) as u32,
        )),
        b"VP8L" if body.first()? == &0x2f => {
            let bits = u32::from_le_bytes(read(body, 1)?);
            (bits >> 29 == 0).then_some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        b"VP8X" if length == 10 => {
            let side = |i: usize| u32::from_le_bytes([body[i], body[i + 1], body[i + 2], 0]) + 1;
            Some((side(4), side(7)))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::prelude::{Engine as _, BASE64_STANDARD};

    #[test]
    fn reads_real_two_by_three_images_including_all_webp_headers() {
        for (ext, sample) in [
            ("png", "iVBORw0KGgoAAAANSUhEUgAAAAIAAAADCAAAAACcgYFdAAAAEUlEQVR4nGOsZ2BiYGBiYAAABBwAhRlTPf0AAAAASUVORK5CYII="),
            ("gif", "R0lGODdhAgADAIEAAH9/fwAAAAAAAAAAACwAAAAAAgADAAAIBgABCBwYEAA7"),
            ("jpeg", "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/wAALCAADAAIBAREA/8QAFAABAAAAAAAAAAAAAAAAAAAAAf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AH//Z"),
            ("webp", "UklGRiQAAABXRUJQVlA4IBgAAABQAQCdASoCAAMAAUAmJaQABHQAAP4AAAA="),
            ("webp", "UklGRh4AAABXRUJQVlA4TBEAAAAvAYAAAAfQv/71r/+BiOh/AAA="),
            ("webp", "UklGRkQAAABXRUJQVlA4WAoAAAAIAAAAAQAAAgAAVlA4IBgAAABQAQCdASoCAAMAAUAmJaQABHQAAP4AAABFWElGBgAAAGhlbGxvIQ=="),
        ] {
            let data = BASE64_STANDARD.decode(sample).unwrap();
            assert_eq!(dimensions(ext, &data), Some((2,3)));
            if ext == "jpeg" {
                check("Ski trip.JPG", &data).unwrap();
            }
            for n in 0..12 {
                assert_eq!(dimensions(ext, &data[..n]), None);
            }
        }
        assert!(check("a.jpg", b"\xff\xd8\xff\xe0\x00\x00").is_err());
        assert!(check("a.jpg", b"\xff\xd8\xff\xc0\xff\xff").is_err());
        assert!(check("a.png", b"<svg/>").is_err());
    }

    #[test]
    fn bounds_the_canvas_before_decode() {
        let mut header = [0; 33];
        header[..16].copy_from_slice(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR");
        let mut allowed = |w: u32, h: u32| {
            header[16..20].copy_from_slice(&w.to_be_bytes());
            header[20..24].copy_from_slice(&h.to_be_bytes());
            check("x.png", &header).is_ok()
        };
        assert!(allowed(8000, 4000));
        assert!(allowed(16384, 1));
        assert!(!allowed(8001, 4000));
        assert!(!allowed(1, 16385));
        assert!(!allowed(u32::MAX, u32::MAX));
        assert!(!allowed(0, 1));
    }
}
