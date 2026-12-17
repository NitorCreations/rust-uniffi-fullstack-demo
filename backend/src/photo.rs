//! Validate uploads without rewriting their bytes, so retries can compare the stored JPEG exactly.

use std::sync::Arc;

use api_types::{PHOTO_MAX_BYTES, PHOTO_MAX_DIMENSION};
use oxiarc_jpeg::{DecodeOptions, Decoder};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::errors::ApiError;
use crate::upload::PHOTO_TOO_LARGE;

const MAX_SCANS: u32 = 32;
const INVALID_JPEG: ApiError = ApiError::InvalidPhoto("photo must be a complete grayscale or RGB JPEG");
const UNSUPPORTED_METADATA: ApiError = ApiError::InvalidPhoto("photo must not contain JPEG metadata or thumbnails");

static VALIDATION_SLOTS: Semaphore = Semaphore::const_new(2);

/// Remove non-essential JPEG metadata (`APP0`–`APP15` and `COM` segments) without re-encoding image data.
///
/// # Errors
/// Returns an invalid-photo error if the bytes are not a structurally complete JPEG.
pub fn strip_metadata(jpeg: &[u8]) -> Result<Vec<u8>, ApiError> {
    if jpeg.len() > PHOTO_MAX_BYTES {
        return Err(PHOTO_TOO_LARGE);
    }
    let mut remaining = jpeg.strip_prefix(&[0xff, 0xd8]).ok_or(INVALID_JPEG)?;
    let mut out = Vec::with_capacity(jpeg.len());
    out.extend_from_slice(&[0xff, 0xd8]);
    let mut has_frame = false;
    let mut scans = 0_u32;
    loop {
        let after_prefix = remaining.strip_prefix(&[0xff]).ok_or(INVALID_JPEG)?;
        let (&marker, rest) = skip_fill(after_prefix).split_first().ok_or(INVALID_JPEG)?;
        match marker {
            0xd9 if scans > 0 && rest.is_empty() => {
                out.extend_from_slice(&[0xff, 0xd9]);
                return Ok(out);
            }
            0xe0..=0xef | 0xfe => {
                let (length, rest) = rest.split_first_chunk::<2>().ok_or(INVALID_JPEG)?;
                let length = usize::from(u16::from_be_bytes(*length))
                    .checked_sub(2)
                    .ok_or(INVALID_JPEG)?;
                let (_segment, rest) = rest.split_at_checked(length).ok_or(INVALID_JPEG)?;
                remaining = rest;
            }
            0xc0..=0xc2 | 0xc4 | 0xdb | 0xdd => {
                let (length_bytes, rest) = rest.split_first_chunk::<2>().ok_or(INVALID_JPEG)?;
                let length = usize::from(u16::from_be_bytes(*length_bytes))
                    .checked_sub(2)
                    .ok_or(INVALID_JPEG)?;
                let (segment, rest) = rest.split_at_checked(length).ok_or(INVALID_JPEG)?;
                if matches!(marker, 0xc0..=0xc2) {
                    if has_frame {
                        return Err(INVALID_JPEG);
                    }
                    check_dimensions(segment)?;
                    has_frame = true;
                }
                out.extend_from_slice(&[0xff, marker]);
                out.extend_from_slice(length_bytes);
                out.extend_from_slice(segment);
                remaining = rest;
            }
            0xda => {
                if !has_frame || scans >= MAX_SCANS {
                    return Err(INVALID_JPEG);
                }
                let (length_bytes, rest) = rest.split_first_chunk::<2>().ok_or(INVALID_JPEG)?;
                let length = usize::from(u16::from_be_bytes(*length_bytes))
                    .checked_sub(2)
                    .ok_or(INVALID_JPEG)?;
                let (segment, after_header) = rest.split_at_checked(length).ok_or(INVALID_JPEG)?;
                scans = scans.saturating_add(1);
                let next_marker = scan_end(after_header)?;
                let entropy_len = after_header.len().checked_sub(next_marker.len()).ok_or(INVALID_JPEG)?;
                if entropy_len == 0 {
                    return Err(INVALID_JPEG);
                }
                let entropy = after_header.get(..entropy_len).ok_or(INVALID_JPEG)?;
                out.extend_from_slice(&[0xff, 0xda]);
                out.extend_from_slice(length_bytes);
                out.extend_from_slice(segment);
                out.extend_from_slice(entropy);
                remaining = next_marker;
            }
            _ => return Err(INVALID_JPEG),
        }
    }
}

/// Decode and validate the uploaded JPEG off the async executor.
/// The upload and decoder permits stay with the blocking worker even if the request times out.
///
/// # Errors
/// Returns a validation error for unsupported input or an availability error if the worker fails.
pub async fn validate(jpeg: Vec<u8>, upload_permit: Arc<OwnedSemaphorePermit>) -> Result<Vec<u8>, ApiError> {
    let decoder_permit = VALIDATION_SLOTS
        .acquire()
        .await
        .map_err(|_| ApiError::PhotoValidationUnavailable)?;
    tokio::task::spawn_blocking(move || {
        let (_upload_permit, _decoder_permit) = (upload_permit, decoder_permit);
        validate_jpeg(&jpeg)?;
        Ok(jpeg)
    })
    .await
    .map_err(|_| {
        tracing::error!("photo validation worker failed");
        ApiError::PhotoValidationUnavailable
    })?
}

/// Check the size and marker structure of a JPEG, then decode it strictly within the photo limits.
///
/// # Errors
/// Returns a payload-too-large error for an oversized photo, or an invalid-photo error for one that does not decode.
pub fn validate_jpeg(jpeg: &[u8]) -> Result<(), ApiError> {
    if jpeg.len() > PHOTO_MAX_BYTES {
        return Err(PHOTO_TOO_LARGE);
    }
    check_markers(jpeg)?;

    let max_dimension = u32::from(PHOTO_MAX_DIMENSION);
    let mut options = DecodeOptions::strict();
    options.limits.max_width = max_dimension;
    options.limits.max_height = max_dimension;
    options.limits.max_components = 3;
    options.limits.max_scans = MAX_SCANS;
    // A square 2560 px progressive RGB JPEG with 4:4:4 sampling can need 75 MiB of coefficients.
    options.limits.max_coefficient_bytes = 80 * 1024 * 1024;
    Decoder::with_options(jpeg, options)
        .decode()
        .map_err(|_| INVALID_JPEG)?;
    Ok(())
}

/// Check that a JPEG is structurally complete, has one frame within the photo dimensions,
/// and carries no metadata beyond a plain JFIF header.
///
/// # Errors
/// Returns an invalid-photo error naming the first rule the bytes break.
pub fn check_markers(jpeg: &[u8]) -> Result<(), ApiError> {
    let mut remaining = jpeg.strip_prefix(&[0xff, 0xd8]).ok_or(INVALID_JPEG)?;
    let mut has_jfif = false;
    let mut has_frame = false;
    let mut scans = 0_u32;
    loop {
        let after_prefix = remaining.strip_prefix(&[0xff]).ok_or(INVALID_JPEG)?;
        let (&marker, rest) = skip_fill(after_prefix).split_first().ok_or(INVALID_JPEG)?;
        match marker {
            // No trailing bytes, which could otherwise carry another image or arbitrary data.
            0xd9 if scans > 0 && rest.is_empty() => return Ok(()),
            0xe1..=0xef | 0xfe => return Err(UNSUPPORTED_METADATA),
            0xc0..=0xc2 | 0xc4 | 0xda | 0xdb | 0xdd | 0xe0 => {}
            _ => return Err(INVALID_JPEG),
        }
        let (length, rest) = rest.split_first_chunk::<2>().ok_or(INVALID_JPEG)?;
        let length = usize::from(u16::from_be_bytes(*length))
            .checked_sub(2)
            .ok_or(INVALID_JPEG)?;
        let (segment, rest) = rest.split_at_checked(length).ok_or(INVALID_JPEG)?;
        remaining = rest;
        match marker {
            0xe0 => {
                // Accept only a fixed-size JFIF header with no thumbnail (not JFXX or arbitrary APP0).
                if has_jfif
                    || has_frame
                    || !matches!(segment, [b'J', b'F', b'I', b'F', 0, 1, 0..=2, 0..=2, _, _, _, _, 0, 0])
                {
                    return Err(UNSUPPORTED_METADATA);
                }
                has_jfif = true;
            }
            0xc0..=0xc2 => {
                if has_frame {
                    return Err(INVALID_JPEG);
                }
                check_dimensions(segment)?;
                has_frame = true;
            }
            0xda => {
                if !has_frame || scans >= MAX_SCANS {
                    return Err(INVALID_JPEG);
                }
                scans = scans.saturating_add(1);
                remaining = scan_end(rest)?;
                if remaining.len() == rest.len() {
                    return Err(INVALID_JPEG);
                }
            }
            _ => {}
        }
    }
}

fn check_dimensions(frame: &[u8]) -> Result<(), ApiError> {
    let [8, h1, h2, w1, w2, 1 | 3, ..] = frame else {
        return Err(INVALID_JPEG);
    };
    let height = u16::from_be_bytes([*h1, *h2]);
    let width = u16::from_be_bytes([*w1, *w2]);
    if !(1..=PHOTO_MAX_DIMENSION).contains(&width) || !(1..=PHOTO_MAX_DIMENSION).contains(&height) {
        return Err(ApiError::InvalidPhoto("photo dimensions exceed the JPEG limits"));
    }
    Ok(())
}

fn skip_fill(mut bytes: &[u8]) -> &[u8] {
    while let Some(rest) = bytes.strip_prefix(&[0xff]) {
        bytes = rest;
    }
    bytes
}

fn scan_end(mut bytes: &[u8]) -> Result<&[u8], ApiError> {
    loop {
        let start = bytes.iter().position(|&byte| byte == 0xff).ok_or(INVALID_JPEG)?;
        let marker = bytes.get(start..).ok_or(INVALID_JPEG)?;
        let after_prefix = marker.strip_prefix(&[0xff]).ok_or(INVALID_JPEG)?;
        // FF 00 encodes an entropy byte. Restart markers also remain inside the scan.
        if let Some(rest) = after_prefix.strip_prefix(&[0]) {
            bytes = rest;
        } else if let Some((0xd0..=0xd7, rest)) = skip_fill(after_prefix).split_first() {
            bytes = rest;
        } else {
            return Ok(marker);
        }
    }
}

#[cfg(test)]
mod tests {
    use api_types::PHOTO_MAX_DIMENSION;
    use oxiarc_jpeg::{Encoder, InputColor};

    use super::{INVALID_JPEG, UNSUPPORTED_METADATA, check_markers, strip_metadata, validate_jpeg};
    use crate::errors::ApiError;
    use crate::upload::PHOTO_TOO_LARGE;

    const SOI: [u8; 2] = [0xff, 0xd8];
    const EOI: [u8; 2] = [0xff, 0xd9];
    const JFIF: [u8; 14] = [b'J', b'F', b'I', b'F', 0, 1, 1, 0, 0, 1, 0, 1, 0, 0];
    const SCAN: [u8; 4] = [0x01, 0x01, 0x00, 0x3f];

    #[test]
    fn accepts_complete_baseline_and_progressive_jpegs() {
        validate_jpeg(include_bytes!("../tests/fixtures/photos/red.jpg")).unwrap();
        validate_jpeg(include_bytes!("../tests/fixtures/photos/blue-progressive.jpg")).unwrap();
    }

    #[test]
    fn rejects_truncated_or_appended_jpeg_data() {
        let jpeg = include_bytes!("../tests/fixtures/photos/red.jpg");
        assert!(validate_jpeg(jpeg.strip_suffix(&[0xff, 0xd9]).unwrap()).is_err());
        assert!(validate_jpeg(&[jpeg.as_slice(), b"extra"].concat()).is_err());
    }

    #[test]
    fn rejects_jfif_headers_that_are_repeated_late_or_extended() {
        let with_thumbnail = [&JFIF[..12], &[1, 1, 0, 0, 0]].concat();
        for markers in [
            [segment(0xe0, &JFIF), segment(0xe0, &JFIF)].concat(),
            [segment(0xc0, &sof(1, 1, 1)), segment(0xe0, &JFIF)].concat(),
            segment(0xe0, &with_thumbnail),
            segment(0xe0, b"JFXX\0\x10"),
        ] {
            assert_error(&jpeg(&markers), &UNSUPPORTED_METADATA);
        }
    }

    #[test]
    fn rejects_missing_repeated_or_malformed_frames() {
        for markers in [
            [segment(0xc0, &sof(1, 1, 1)), segment(0xc2, &sof(1, 1, 1))].concat(),
            Vec::new(),
            segment(0xc0, &[8, 0, 1]),
            segment(0xc0, &[12, 0, 1, 0, 1, 1]),
            segment(0xc0, &sof(1, 1, 4)),
        ] {
            assert_error(&jpeg(&markers), &INVALID_JPEG);
        }
    }

    #[test]
    fn rejects_empty_or_oversized_dimensions() {
        let too_large = PHOTO_MAX_DIMENSION.saturating_add(1);
        for (height, width) in [(0, 1), (1, 0), (too_large, 1), (1, too_large)] {
            let markers = segment(0xc0, &sof(height, width, 3));
            assert_error(
                &jpeg(&markers),
                &ApiError::InvalidPhoto("photo dimensions exceed the JPEG limits"),
            );
        }
        check_markers(&jpeg(&segment(0xc0, &sof(PHOTO_MAX_DIMENSION, PHOTO_MAX_DIMENSION, 3)))).unwrap();
    }

    #[test]
    fn skips_fill_bytes_and_keeps_restart_markers_inside_scans() {
        let markers = [
            segment(0xe0, &JFIF),
            vec![0xff],
            segment(0xc0, &sof(1, 1, 1)),
            segment(0xda, &SCAN),
        ]
        .concat();
        let entropy = [0x12, 0xff, 0x00, 0x34, 0xff, 0xd0, 0x56, 0xff, 0xff, 0xd7, 0x78];
        check_markers(&[&SOI[..], &markers, &entropy, &EOI].concat()).unwrap();
    }

    #[test]
    fn strip_metadata_removes_app_and_comment_segments_and_passes_validation() {
        let base = include_bytes!("../tests/fixtures/photos/red.jpg");
        let after_soi = base.strip_prefix(&SOI).unwrap();
        let with_metadata = [
            &SOI[..],
            &segment(0xe1, b"Exif\0\0fake-gps-metadata"),
            &segment(0xe2, b"ICC_PROFILE\0\x01\x01"),
            &segment(0xfe, b"camera comment"),
            after_soi,
        ]
        .concat();
        assert!(validate_jpeg(&with_metadata).is_err());
        let stripped = strip_metadata(&with_metadata).unwrap();
        validate_jpeg(&stripped).unwrap();
        assert!(strip_metadata(b"not a jpeg").is_err());
    }

    #[test]
    fn photos_are_refused_above_3_000_000_bytes_before_parsing() {
        for check in [validate_jpeg, |bytes: &[u8]| strip_metadata(bytes).map(drop)] {
            let at_limit = check(&vec![0; 3_000_000]).unwrap_err();
            assert_eq!(at_limit.to_string(), INVALID_JPEG.to_string());
            let over = check(&vec![0; 3_000_001]).unwrap_err();
            assert_eq!(over.to_string(), PHOTO_TOO_LARGE.to_string());
        }
    }

    #[test]
    fn metadata_segments_are_refused_by_name() {
        for marker in [0xe1, 0xe2, 0xef, 0xfe] {
            assert_error(&jpeg(&segment(marker, b"metadata")), &UNSUPPORTED_METADATA);
        }
    }

    #[test]
    fn an_image_needs_a_scan_before_it_ends() {
        let no_scan = [&SOI[..], &segment(0xc0, &sof(1, 1, 1)), &EOI].concat();
        assert_error(&no_scan, &INVALID_JPEG);
        assert!(strip_metadata(&no_scan).is_err());
    }

    #[test]
    fn strip_metadata_keeps_the_structure_rules() {
        let red = include_bytes!("../tests/fixtures/photos/red.jpg");
        assert_eq!(strip_metadata(red).unwrap(), [&red[..2], &red[20..]].concat());
        let trailing = [red.as_slice(), &[0xff, 0xd9]].concat();
        assert!(strip_metadata(&trailing).is_err());
        let scan_without_frame = [&SOI[..], &segment(0xda, &SCAN), &[0x12, 0x34], &EOI].concat();
        assert!(strip_metadata(&scan_without_frame).is_err());
        let scans = |count: usize| {
            let scan = [segment(0xda, &SCAN), vec![0x12, 0x34]].concat();
            [&SOI[..], &segment(0xc0, &sof(1, 1, 1)), &scan.repeat(count), &EOI].concat()
        };
        strip_metadata(&scans(32)).unwrap();
        assert!(strip_metadata(&scans(33)).is_err());
        check_markers(&scans(32)).unwrap();
        assert_error(&scans(33), &INVALID_JPEG);
    }

    #[test]
    fn a_large_progressive_photo_fits_the_coefficient_budget() {
        let pixels: Vec<u8> = (0..1024 * 1024_u32)
            .flat_map(|index| [index.to_le_bytes()[0], 90, 160])
            .collect();
        let mut jpeg = Vec::new();
        Encoder::new(&mut jpeg)
            .set_progressive(true)
            .encode(&pixels, 1024, 1024, InputColor::Rgb)
            .unwrap();
        validate_jpeg(&jpeg).unwrap();
    }

    fn assert_error(jpeg: &[u8], expected: &ApiError) {
        let error = check_markers(jpeg).unwrap_err();
        assert_eq!(error.to_string(), expected.to_string(), "{jpeg:02x?}");
    }

    /// Wrap frame and header `markers` in a JPEG with one short scan.
    fn jpeg(markers: &[u8]) -> Vec<u8> {
        [&SOI[..], markers, &segment(0xda, &SCAN), &[0x12, 0x34], &EOI].concat()
    }

    fn segment(marker: u8, payload: &[u8]) -> Vec<u8> {
        let length = u16::try_from(payload.len())
            .unwrap()
            .checked_add(2)
            .unwrap()
            .to_be_bytes();
        [&[0xff, marker], &length[..], payload].concat()
    }

    /// A start-of-frame payload with 8-bit precision.
    fn sof(height: u16, width: u16, components: u8) -> Vec<u8> {
        let [h1, h2] = height.to_be_bytes();
        let [w1, w2] = width.to_be_bytes();
        let mut frame = vec![8, h1, h2, w1, w2, components];
        for id in 1..=components {
            frame.extend([id, 0x11, 0]);
        }
        frame
    }
}
