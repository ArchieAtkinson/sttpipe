//! Reading the compositor's xkb keymap from the fd handed over with the
//! `wl_keyboard.keymap` event.
//!
//! The fd is transferred over `SCM_RIGHTS`, which shares the whole file
//! description with the compositor, including its file offset. A compositor
//! that leaves the offset at the end of the keymap (or re-sends a keymap it
//! has already sent) makes a plain read come back empty, so the offset is
//! rewound before reading.

use std::io::{self, Read, Seek, SeekFrom};

/// Largest keymap we are willing to read. Real keymaps are tens of kilobytes;
/// this only guards against a nonsensical size on the wire.
pub const MAX_KEYMAP_BYTES: u32 = 4 * 1024 * 1024;

/// What a `wl_keyboard.keymap` fd yielded.
#[derive(Debug, PartialEq, Eq)]
pub enum KeymapBytes {
    /// Usable keymap text, with the trailing NUL padding removed.
    Text(Vec<u8>),
    /// The fd held nothing: a zero-length keymap, or the shared offset was
    /// already at the end.
    Empty,
    /// The event described a keymap larger than [`MAX_KEYMAP_BYTES`].
    TooLarge(u32),
}

/// Rewinds `reader` and reads up to `size` bytes of keymap text.
///
/// A seek failure is not fatal: if the offset already happens to be zero the
/// read still succeeds, and otherwise the result is reported as
/// [`KeymapBytes::Empty`].
pub fn read_keymap<R: Read + Seek>(reader: &mut R, size: u32) -> io::Result<KeymapBytes> {
    if size == 0 {
        return Ok(KeymapBytes::Empty);
    }
    if size > MAX_KEYMAP_BYTES {
        return Ok(KeymapBytes::TooLarge(size));
    }
    let _ = reader.seek(SeekFrom::Start(0));
    let mut bytes = Vec::with_capacity(size as usize);
    reader
        .by_ref()
        .take(u64::from(size))
        .read_to_end(&mut bytes)?;
    let trimmed = trim_trailing_nuls(&bytes);
    if trimmed.is_empty() {
        return Ok(KeymapBytes::Empty);
    }
    Ok(KeymapBytes::Text(trimmed.to_vec()))
}

/// Strips the NUL padding the compositor appends to the keymap text.
pub fn trim_trailing_nuls(bytes: &[u8]) -> &[u8] {
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == 0 {
        end -= 1;
    }
    &bytes[..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const KEYMAP: &[u8] = b"xkb_keymap {\n};\n";

    #[test]
    fn reads_a_keymap_whose_offset_is_already_at_the_end() {
        // The fd is shared with the compositor, which may have left the file
        // offset at the end after writing the keymap. This is the case that
        // used to come back empty and abort the leader.
        let mut file = Cursor::new(KEYMAP.to_vec());
        file.set_position(KEYMAP.len() as u64);
        assert_eq!(
            read_keymap(&mut file, KEYMAP.len() as u32).unwrap(),
            KeymapBytes::Text(KEYMAP.to_vec())
        );
    }

    #[test]
    fn reads_a_keymap_whose_offset_is_at_the_start() {
        let mut file = Cursor::new(KEYMAP.to_vec());
        assert_eq!(
            read_keymap(&mut file, KEYMAP.len() as u32).unwrap(),
            KeymapBytes::Text(KEYMAP.to_vec())
        );
    }

    #[test]
    fn a_zero_length_keymap_is_empty_not_an_error() {
        let mut file = Cursor::new(KEYMAP.to_vec());
        assert_eq!(read_keymap(&mut file, 0).unwrap(), KeymapBytes::Empty);
    }

    #[test]
    fn an_all_nul_keymap_is_empty() {
        let mut file = Cursor::new(vec![0u8; 8]);
        assert_eq!(read_keymap(&mut file, 8).unwrap(), KeymapBytes::Empty);
    }

    #[test]
    fn a_size_larger_than_the_file_reads_what_is_there() {
        let mut file = Cursor::new(KEYMAP.to_vec());
        assert_eq!(
            read_keymap(&mut file, 4096).unwrap(),
            KeymapBytes::Text(KEYMAP.to_vec())
        );
    }

    #[test]
    fn an_absurd_size_is_rejected_without_allocating() {
        let mut file = Cursor::new(KEYMAP.to_vec());
        assert_eq!(
            read_keymap(&mut file, MAX_KEYMAP_BYTES + 1).unwrap(),
            KeymapBytes::TooLarge(MAX_KEYMAP_BYTES + 1)
        );
    }

    #[test]
    fn trailing_nuls_are_trimmed_but_interior_ones_are_kept() {
        assert_eq!(trim_trailing_nuls(b"a\0b\0\0"), b"a\0b");
        assert_eq!(trim_trailing_nuls(b"\0\0"), b"");
        assert_eq!(trim_trailing_nuls(b"abc"), b"abc");
    }
}
