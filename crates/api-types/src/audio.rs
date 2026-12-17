//! Validation of the AAC audio clips that notes carry.
//!
//! Clips are MPEG-4 files (ISO base media format) with one AAC sound track,
//! as written by `AVAudioRecorder` on Apple platforms and `MediaRecorder` on Android.
//! The mobile core checks a clip before queuing it and the backend checks it again on receipt,
//! both with [`inspect_m4a`], so they accept exactly the same files.
//! The check reads the container structure only and never decodes the audio.

use crate::{AUDIO_MAX_BYTES, AUDIO_MAX_DURATION_MS};

/// Length of a box header with a 32-bit size.
const BOX_HEADER_BYTES: usize = 8;

/// Length of the 64-bit size that follows a header whose 32-bit size is one.
const LARGE_SIZE_BYTES: usize = 8;

/// Length of the version and flags that start a full box.
const FULL_BOX_HEADER_BYTES: usize = 4;

/// Milliseconds per second, for converting media durations.
const MILLIS_PER_SECOND: u64 = 1000;

/// What [`inspect_m4a`] learned about a valid clip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioClipInfo {
    /// Playing time in milliseconds, at most [`AUDIO_MAX_DURATION_MS`].
    pub duration_ms: u32,
}

/// Reasons a clip is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AudioError {
    /// The clip is empty or larger than [`AUDIO_MAX_BYTES`].
    #[error("audio clips must be 1 to {AUDIO_MAX_BYTES} bytes")]
    InvalidSize,
    /// The bytes are not a complete MPEG-4 file.
    #[error("audio clips must be complete MPEG-4 audio files")]
    NotMp4,
    /// The file does not hold exactly one AAC sound track.
    #[error("audio clips must hold exactly one AAC sound track")]
    NotAac,
    /// The clip has no playing time, or plays longer than [`AUDIO_MAX_DURATION_MS`].
    #[error("audio clips must be at most {} seconds long", crate::AUDIO_MAX_SECONDS)]
    InvalidDuration,
}

/// One box of an MPEG-4 file: its four-character type and the bytes after its header.
#[derive(Debug, Clone, Copy)]
struct Mp4Box<'a> {
    kind: [u8; 4],
    body: &'a [u8],
}

/// Walks the sibling boxes of one level, failing on any size that runs past the data.
struct BoxIter<'a> {
    data: &'a [u8],
}

impl<'a> Iterator for BoxIter<'a> {
    type Item = Result<Mp4Box<'a>, AudioError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.data.is_empty() {
            return None;
        }
        let parsed = split_box(self.data);
        match parsed {
            Ok((mp4_box, rest)) => {
                self.data = rest;
                Some(Ok(mp4_box))
            }
            Err(error) => {
                self.data = &[];
                Some(Err(error))
            }
        }
    }
}

/// Check that `bytes` is a short AAC clip in an MPEG-4 container and report its duration.
///
/// The top-level boxes must cover the whole file, so a truncated upload is refused.
/// The movie must hold exactly one track, and that track must be a sound track with one `mp4a` sample entry.
///
/// # Errors
/// Returns [`AudioError::InvalidSize`] for an empty or oversized clip,
/// [`AudioError::NotMp4`] for a malformed or incomplete container,
/// [`AudioError::NotAac`] when the tracks are not a single AAC sound track,
/// and [`AudioError::InvalidDuration`] when the clip has no playing time or plays too long.
pub fn inspect_m4a(bytes: &[u8]) -> Result<AudioClipInfo, AudioError> {
    if bytes.is_empty() || bytes.len() > AUDIO_MAX_BYTES {
        return Err(AudioError::InvalidSize);
    }
    let mut saw_file_type = false;
    let mut saw_media_data = false;
    let mut movie = None;
    for (index, mp4_box) in boxes(bytes).enumerate() {
        let mp4_box = mp4_box?;
        match &mp4_box.kind {
            b"ftyp" if index == 0 => saw_file_type = true,
            b"moov" if movie.is_none() => movie = Some(mp4_box.body),
            // The file type comes first, and a file has one movie.
            b"ftyp" | b"moov" => return Err(AudioError::NotMp4),
            b"mdat" => saw_media_data = true,
            _ => {}
        }
    }
    let Some(movie) = movie.filter(|_| saw_file_type && saw_media_data) else {
        return Err(AudioError::NotMp4);
    };
    let mut movie_duration = None;
    let mut track = None;
    for mp4_box in boxes(movie) {
        let mp4_box = mp4_box?;
        match &mp4_box.kind {
            b"mvhd" => movie_duration = Some(header_duration_ms(mp4_box.body)?),
            b"trak" if track.is_none() => track = Some(mp4_box.body),
            b"trak" => return Err(AudioError::NotAac),
            _ => {}
        }
    }
    let movie_duration = movie_duration.ok_or(AudioError::NotMp4)?;
    let track_duration = sound_track_duration_ms(track.ok_or(AudioError::NotAac)?)?;
    let duration_ms = movie_duration.max(track_duration);
    if duration_ms == 0 || duration_ms > u64::from(AUDIO_MAX_DURATION_MS) {
        return Err(AudioError::InvalidDuration);
    }
    let duration_ms = u32::try_from(duration_ms).map_err(|_| AudioError::InvalidDuration)?;
    Ok(AudioClipInfo { duration_ms })
}

const fn boxes(data: &[u8]) -> BoxIter<'_> {
    BoxIter { data }
}

/// Split the first box off `data`, returning it and the bytes after it.
fn split_box(data: &[u8]) -> Result<(Mp4Box<'_>, &[u8]), AudioError> {
    let header = data.get(..BOX_HEADER_BYTES).ok_or(AudioError::NotMp4)?;
    let (size, kind) = header.split_at(4);
    let size = u32::from_be_bytes(size.try_into().map_err(|_| AudioError::NotMp4)?);
    let kind: [u8; 4] = kind.try_into().map_err(|_| AudioError::NotMp4)?;
    let (header_len, total_len) = match size {
        // A size of zero extends the box to the end of the data.
        0 => (BOX_HEADER_BYTES, data.len()),
        1 => {
            let header_len = BOX_HEADER_BYTES
                .checked_add(LARGE_SIZE_BYTES)
                .ok_or(AudioError::NotMp4)?;
            let large = data.get(BOX_HEADER_BYTES..header_len).ok_or(AudioError::NotMp4)?;
            let large = u64::from_be_bytes(large.try_into().map_err(|_| AudioError::NotMp4)?);
            (header_len, usize::try_from(large).map_err(|_| AudioError::NotMp4)?)
        }
        size => (BOX_HEADER_BYTES, usize::try_from(size).map_err(|_| AudioError::NotMp4)?),
    };
    if total_len < header_len {
        return Err(AudioError::NotMp4);
    }
    let body = data.get(header_len..total_len).ok_or(AudioError::NotMp4)?;
    let rest = data.get(total_len..).ok_or(AudioError::NotMp4)?;
    Ok((Mp4Box { kind, body }, rest))
}

/// Find the only child box of the given type in `parent`.
fn child(parent: &[u8], kind: [u8; 4]) -> Result<&[u8], AudioError> {
    let mut found = None;
    for mp4_box in boxes(parent) {
        let mp4_box = mp4_box?;
        if mp4_box.kind == kind {
            if found.is_some() {
                return Err(AudioError::NotMp4);
            }
            found = Some(mp4_box.body);
        }
    }
    found.ok_or(AudioError::NotMp4)
}

/// Check that a `trak` box is one AAC sound track and return its media duration.
fn sound_track_duration_ms(track: &[u8]) -> Result<u64, AudioError> {
    let media = child(track, *b"mdia")?;
    let handler = child(media, *b"hdlr")?;
    // Version and flags, then a predefined word, then the handler type.
    let handler_type = handler.get(8..12).ok_or(AudioError::NotMp4)?;
    if handler_type != b"soun" {
        return Err(AudioError::NotAac);
    }
    let sample_table = child(child(media, *b"minf")?, *b"stbl")?;
    let descriptions = child(sample_table, *b"stsd")?;
    let count = descriptions.get(4..8).ok_or(AudioError::NotMp4)?;
    let count = u32::from_be_bytes(count.try_into().map_err(|_| AudioError::NotMp4)?);
    let entries = descriptions.get(8..).ok_or(AudioError::NotMp4)?;
    let mut entries = boxes(entries);
    let first = entries.next().ok_or(AudioError::NotAac)??;
    if count != 1 || entries.next().is_some() || &first.kind != b"mp4a" {
        return Err(AudioError::NotAac);
    }
    header_duration_ms(child(media, *b"mdhd")?)
}

/// Read the timescale and duration of an `mvhd` or `mdhd` box body and convert them to milliseconds.
fn header_duration_ms(body: &[u8]) -> Result<u64, AudioError> {
    let version = *body.first().ok_or(AudioError::NotMp4)?;
    let fields = body.get(FULL_BOX_HEADER_BYTES..).ok_or(AudioError::NotMp4)?;
    let (timescale, duration) = match version {
        // Creation and modification times, then the timescale and duration, all 32 bits.
        0 => (be_u32(fields, 8)?, u64::from(be_u32(fields, 12)?)),
        // The times and the duration widen to 64 bits.
        1 => (be_u32(fields, 16)?, be_u64(fields, 20)?),
        _ => return Err(AudioError::NotMp4),
    };
    if timescale == 0 {
        return Err(AudioError::NotMp4);
    }
    // An all-ones duration means unknown, which a recorded clip never has.
    if (version == 0 && duration == u64::from(u32::MAX)) || duration == u64::MAX {
        return Err(AudioError::InvalidDuration);
    }
    let millis = duration
        .checked_mul(MILLIS_PER_SECOND)
        .ok_or(AudioError::InvalidDuration)?;
    Ok(millis.div_ceil(u64::from(timescale)))
}

fn be_u32(data: &[u8], offset: usize) -> Result<u32, AudioError> {
    let end = offset.checked_add(4).ok_or(AudioError::NotMp4)?;
    let bytes = data.get(offset..end).ok_or(AudioError::NotMp4)?;
    Ok(u32::from_be_bytes(bytes.try_into().map_err(|_| AudioError::NotMp4)?))
}

fn be_u64(data: &[u8], offset: usize) -> Result<u64, AudioError> {
    let end = offset.checked_add(8).ok_or(AudioError::NotMp4)?;
    let bytes = data.get(offset..end).ok_or(AudioError::NotMp4)?;
    Ok(u64::from_be_bytes(bytes.try_into().map_err(|_| AudioError::NotMp4)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO_SECONDS: &[u8] = include_bytes!("../tests/fixtures/audio/two-seconds.m4a");
    const THIRTY_ONE_SECONDS: &[u8] = include_bytes!("../tests/fixtures/audio/thirty-one-seconds.m4a");
    const TRUNCATED: &[u8] = include_bytes!("../tests/fixtures/audio/truncated.m4a");
    const WITH_VIDEO: &[u8] = include_bytes!("../tests/fixtures/audio/with-video.mp4");

    /// Build a box from its type and body.
    fn mp4_box(kind: [u8; 4], body: &[u8]) -> Vec<u8> {
        let size = u32::try_from(body.len().checked_add(BOX_HEADER_BYTES).unwrap()).unwrap();
        [&size.to_be_bytes()[..], &kind, body].concat()
    }

    /// A version 0 `mvhd` or `mdhd` body with the given timescale and duration.
    fn header(timescale: u32, duration: u32) -> Vec<u8> {
        [&[0; 12][..], &timescale.to_be_bytes(), &duration.to_be_bytes(), &[0; 8]].concat()
    }

    /// A version 1 `mvhd` or `mdhd` body with the given timescale and 64-bit duration.
    fn header_v1(timescale: u32, duration: u64) -> Vec<u8> {
        [
            &[1, 0, 0, 0][..],
            &[0; 16],
            &timescale.to_be_bytes(),
            &duration.to_be_bytes(),
            &[0; 8],
        ]
        .concat()
    }

    /// A `trak` box using the given handler, declared sample entry count, sample entries, and `mdhd` body.
    fn track(handler: [u8; 4], entry_count: u32, entries: &[[u8; 4]], media_header: &[u8]) -> Vec<u8> {
        let sample_entries: Vec<u8> = entries.iter().flat_map(|entry| mp4_box(*entry, &[0; 28])).collect();
        let descriptions = mp4_box(
            *b"stsd",
            &[&[0, 0, 0, 0][..], &entry_count.to_be_bytes(), &sample_entries].concat(),
        );
        let media = [
            mp4_box(*b"mdhd", media_header),
            mp4_box(*b"hdlr", &[&[0; 8][..], &handler, &[0; 12]].concat()),
            mp4_box(*b"minf", &mp4_box(*b"stbl", &descriptions)),
        ]
        .concat();
        mp4_box(*b"trak", &mp4_box(*b"mdia", &media))
    }

    /// A `moov` box with the given `mvhd` body and tracks.
    fn movie(movie_header: &[u8], tracks: &[Vec<u8>]) -> Vec<u8> {
        mp4_box(*b"moov", &[mp4_box(*b"mvhd", movie_header), tracks.concat()].concat())
    }

    /// The `ftyp` box of an M4A file.
    fn file_type() -> Vec<u8> {
        mp4_box(*b"ftyp", b"M4A \0\0\0\0M4A isom")
    }

    /// A small `mdat` box.
    fn media_data() -> Vec<u8> {
        mp4_box(*b"mdat", &[1, 2, 3])
    }

    /// A file with the given `mvhd` and `mdhd` bodies and one AAC sound track.
    fn with_headers(movie_header: &[u8], media_header: &[u8]) -> Vec<u8> {
        [
            file_type(),
            movie(movie_header, &[track(*b"soun", 1, &[*b"mp4a"], media_header)]),
            media_data(),
        ]
        .concat()
    }

    /// A minimal file with one track using the given handler, sample entry, and duration in seconds.
    fn synthetic(handler: [u8; 4], entry: [u8; 4], seconds: u32) -> Vec<u8> {
        let track = track(handler, 1, &[entry], &header(1000, seconds.checked_mul(1000).unwrap()));
        [
            file_type(),
            movie(&header(600, seconds.checked_mul(600).unwrap()), &[track]),
            media_data(),
        ]
        .concat()
    }

    /// A valid two-second sound track.
    fn sound_track() -> Vec<u8> {
        track(*b"soun", 1, &[*b"mp4a"], &header(1000, 2000))
    }

    #[test]
    fn accepts_a_recorded_clip_and_reports_its_duration() {
        let info = inspect_m4a(TWO_SECONDS).unwrap();
        assert!((2000..2100).contains(&info.duration_ms), "{info:?}");
        assert_eq!(
            inspect_m4a(&synthetic(*b"soun", *b"mp4a", 30)).unwrap().duration_ms,
            30_000
        );
    }

    #[test]
    fn refuses_clips_longer_than_the_limit_or_without_length() {
        assert_eq!(inspect_m4a(THIRTY_ONE_SECONDS), Err(AudioError::InvalidDuration));
        assert_eq!(
            inspect_m4a(&synthetic(*b"soun", *b"mp4a", 31)),
            Err(AudioError::InvalidDuration)
        );
        assert_eq!(
            inspect_m4a(&synthetic(*b"soun", *b"mp4a", 0)),
            Err(AudioError::InvalidDuration)
        );
    }

    #[test]
    fn refuses_incomplete_or_foreign_files() {
        assert_eq!(inspect_m4a(TRUNCATED), Err(AudioError::NotMp4));
        assert_eq!(inspect_m4a(b"\xff\xd8\xff\xe0 not audio"), Err(AudioError::NotMp4));
        let mut trailing = TWO_SECONDS.to_vec();
        trailing.extend_from_slice(&[0, 0, 0]);
        assert_eq!(inspect_m4a(&trailing), Err(AudioError::NotMp4));
        let without_file_type = synthetic(*b"soun", *b"mp4a", 2).split_off(24);
        assert_eq!(inspect_m4a(&without_file_type), Err(AudioError::NotMp4));
    }

    #[test]
    fn refuses_video_and_other_codecs() {
        assert_eq!(inspect_m4a(WITH_VIDEO), Err(AudioError::NotAac));
        assert_eq!(inspect_m4a(&synthetic(*b"vide", *b"avc1", 2)), Err(AudioError::NotAac));
        assert_eq!(inspect_m4a(&synthetic(*b"soun", *b"Opus", 2)), Err(AudioError::NotAac));
    }

    #[test]
    fn refuses_empty_or_oversized_clips() {
        assert_eq!(inspect_m4a(&[]), Err(AudioError::InvalidSize));
        assert_eq!(inspect_m4a(&vec![0; AUDIO_MAX_BYTES + 1]), Err(AudioError::InvalidSize));
    }

    #[test]
    fn refuses_box_sizes_that_overrun_the_data() {
        let mut overrun = synthetic(*b"soun", *b"mp4a", 2);
        overrun.splice(0..4, u32::MAX.to_be_bytes());
        assert_eq!(inspect_m4a(&overrun), Err(AudioError::NotMp4));
        let mut undersized = synthetic(*b"soun", *b"mp4a", 2);
        undersized.splice(0..4, 4_u32.to_be_bytes());
        assert_eq!(inspect_m4a(&undersized), Err(AudioError::NotMp4));
    }

    #[test]
    fn accepts_exactly_the_longest_duration_and_refuses_one_millisecond_more() {
        let longest = with_headers(&header(1000, 30_500), &header(1000, 30_500));
        assert_eq!(inspect_m4a(&longest), Ok(AudioClipInfo { duration_ms: 30_500 }));
        let too_long = with_headers(&header(1000, 30_501), &header(1000, 30_500));
        assert_eq!(inspect_m4a(&too_long), Err(AudioError::InvalidDuration));
    }

    #[test]
    fn a_clip_of_exactly_the_largest_size_is_inspected_rather_than_refused_for_size() {
        assert_eq!(inspect_m4a(&vec![0; 640_000]), Err(AudioError::NotMp4));
        assert_eq!(inspect_m4a(&vec![0; 640_001]), Err(AudioError::InvalidSize));
    }

    #[test]
    fn the_file_type_comes_first_and_only_once() {
        let movie = movie(&header(1000, 2000), &[sound_track()]);
        let late_file_type = [media_data(), file_type(), movie.clone()].concat();
        assert_eq!(inspect_m4a(&late_file_type), Err(AudioError::NotMp4));
        let repeated_file_type = [file_type(), movie.clone(), media_data(), file_type()].concat();
        assert_eq!(inspect_m4a(&repeated_file_type), Err(AudioError::NotMp4));
        let valid = [file_type(), movie, media_data()].concat();
        assert_eq!(inspect_m4a(&valid), Ok(AudioClipInfo { duration_ms: 2000 }));
    }

    #[test]
    fn a_file_holds_one_movie() {
        let movie = movie(&header(1000, 2000), &[sound_track()]);
        let two_movies = [file_type(), movie.clone(), movie, media_data()].concat();
        assert_eq!(inspect_m4a(&two_movies), Err(AudioError::NotMp4));
    }

    #[test]
    fn a_movie_holds_one_track() {
        let two_tracks = [
            file_type(),
            movie(&header(1000, 2000), &[sound_track(), sound_track()]),
            media_data(),
        ]
        .concat();
        assert_eq!(inspect_m4a(&two_tracks), Err(AudioError::NotAac));
    }

    #[test]
    fn the_sample_descriptions_declare_and_hold_exactly_one_entry() {
        let media_header = header(1000, 2000);
        for track in [
            track(*b"soun", 2, &[*b"mp4a"], &media_header),
            track(*b"soun", 1, &[*b"mp4a", *b"mp4a"], &media_header),
            track(*b"soun", 0, &[*b"mp4a"], &media_header),
        ] {
            let file = [file_type(), movie(&header(1000, 2000), &[track]), media_data()].concat();
            assert_eq!(inspect_m4a(&file), Err(AudioError::NotAac));
        }
    }

    #[test]
    fn version_one_headers_carry_64_bit_durations() {
        let file = with_headers(&header_v1(1000, 2500), &header_v1(48_000, 120_000));
        assert_eq!(inspect_m4a(&file), Ok(AudioClipInfo { duration_ms: 2500 }));
        // In a version 1 header, a duration of 32 ones is an ordinary length.
        let long_timescale = with_headers(&header_v1(u32::MAX, u64::from(u32::MAX)), &header(1000, 1000));
        assert_eq!(inspect_m4a(&long_timescale), Ok(AudioClipInfo { duration_ms: 1000 }));
        let unknown = with_headers(&header_v1(1000, u64::MAX), &header(1000, 1000));
        assert_eq!(inspect_m4a(&unknown), Err(AudioError::InvalidDuration));
    }

    #[test]
    fn an_unknown_version_zero_duration_is_refused_even_when_it_would_be_short() {
        // All ones over the largest timescale would be one second.
        let unknown = with_headers(&header(u32::MAX, u32::MAX), &header(1000, 1000));
        assert_eq!(inspect_m4a(&unknown), Err(AudioError::InvalidDuration));
        let known = with_headers(&header(u32::MAX, u32::MAX - 1), &header(1000, 1000));
        assert_eq!(inspect_m4a(&known), Ok(AudioClipInfo { duration_ms: 1000 }));
    }
}
