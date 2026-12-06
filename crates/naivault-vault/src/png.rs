//! PNG text chunks: where NovelAI keeps an image's generation metadata.
//!
//! Matches the app's reader: `tEXt`, `zTXt` and `iTXt` chunks, and the
//! metadata is the JSON object under `Comment` (or `Description`,
//! `parameters`), else any text value that looks like NovelAI JSON.

use std::io::Read;

use crate::error::StoreError;

const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPng {
    pub width: u32,
    pub height: u32,
    /// `(keyword, text)` of every text chunk, in file order.
    pub text: Vec<(String, String)>,
}

/// Whether `bytes` start with the PNG signature.
pub fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(&SIGNATURE)
}

/// The file extension for an image's bytes (by signature, then by its
/// recorded type), e.g. `png`; `bin` when unknown.
pub fn file_extension(kind: &str, bytes: &[u8]) -> &'static str {
    if is_png(bytes) {
        "png"
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "jpg"
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else {
        let kind = kind.to_ascii_lowercase();
        ["png", "webp"]
            .into_iter()
            .find(|ext| kind.contains(ext))
            .or_else(|| (kind.contains("jpeg") || kind.contains("jpg")).then_some("jpg"))
            .unwrap_or("bin")
    }
}

struct Chunk<'a> {
    kind: [u8; 4],
    data: &'a [u8],
    /// The complete raw PNG chunk (`length || kind || data || crc`), copied
    /// verbatim by [`rewrite`] without recomputing CRC32 over pixel data.
    raw: &'a [u8],
}

fn invalid(message: impl Into<String>) -> StoreError {
    StoreError::InvalidImage(message.into())
}

struct ChunkIter<'a> {
    png: &'a [u8],
    at: usize,
    done: bool,
}

impl<'a> Iterator for ChunkIter<'a> {
    type Item = Chunk<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done || self.at + 12 > self.png.len() {
            return None;
        }
        let len_bytes: [u8; 4] = self.png[self.at..self.at + 4].try_into().ok()?;
        let kind: [u8; 4] = self.png[self.at + 4..self.at + 8].try_into().ok()?;
        let len = u32::from_be_bytes(len_bytes) as usize;
        let data_start = self.at + 8;
        let data_end = data_start.checked_add(len)?;
        let chunk_end = data_end.checked_add(4)?;
        if chunk_end > self.png.len() {
            self.done = true;
            return None;
        }
        let raw = &self.png[self.at..chunk_end];
        let data = &self.png[data_start..data_end];
        self.at = chunk_end;
        if &kind == b"IEND" {
            self.done = true;
        }
        Some(Chunk { kind, data, raw })
    }
}

fn chunks(png: &[u8]) -> Result<ChunkIter<'_>, StoreError> {
    if png.len() < 24 || png[..8] != SIGNATURE {
        return Err(invalid("file is not a PNG image"));
    }
    Ok(ChunkIter {
        png,
        at: 8,
        done: false,
    })
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|b| char::from(*b)).collect()
}

fn inflate(bytes: &[u8]) -> Option<String> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(bytes)
        .read_to_end(&mut out)
        .ok()?;
    String::from_utf8(out).ok()
}

/// A text chunk's `(keyword, text)`, for `tEXt`, `zTXt` and `iTXt`.
fn text_entry(chunk: &Chunk<'_>) -> Option<(String, String)> {
    let data = chunk.data;
    let keyword_end = data.iter().position(|b| *b == 0).filter(|end| *end > 0)?;
    let keyword = latin1(&data[..keyword_end]);
    match &chunk.kind {
        b"tEXt" => Some((
            keyword,
            String::from_utf8_lossy(&data[keyword_end + 1..]).into_owned(),
        )),
        b"zTXt" if data.get(keyword_end + 1) == Some(&0) => {
            Some((keyword, inflate(&data[keyword_end + 2..])?))
        }
        b"iTXt" => {
            let compressed = *data.get(keyword_end + 1)? == 1;
            let mut cursor = keyword_end + 3;
            for _ in 0..2 {
                cursor += data.get(cursor..)?.iter().position(|b| *b == 0)? + 1;
            }
            let value = data.get(cursor..)?;
            let text = if compressed {
                inflate(value)?
            } else {
                String::from_utf8(value.to_vec()).ok()?
            };
            Some((keyword, text))
        }
        _ => None,
    }
}

pub fn parse(png: &[u8]) -> Result<ParsedPng, StoreError> {
    let mut parsed = ParsedPng {
        width: 0,
        height: 0,
        text: Vec::new(),
    };
    for chunk in chunks(png)? {
        if &chunk.kind == b"IHDR" && chunk.data.len() >= 8 {
            if let (Ok(w), Ok(h)) = (chunk.data[0..4].try_into(), chunk.data[4..8].try_into()) {
                parsed.width = u32::from_be_bytes(w);
                parsed.height = u32::from_be_bytes(h);
            }
        } else if let Some(entry) = text_entry(&chunk) {
            parsed.text.push(entry);
        }
    }
    if parsed.width == 0 || parsed.height == 0 {
        return Err(invalid("PNG is missing dimensions"));
    }
    Ok(parsed)
}

fn looks_like_json_object(value: &str) -> bool {
    value.starts_with('{') && value.ends_with('}')
}

/// The NovelAI metadata JSON of a parsed PNG, if it has any.
pub fn novelai_metadata_json(png: &ParsedPng) -> Option<String> {
    let value_of = |key: &str| {
        png.text
            .iter()
            .rev()
            .find(|(keyword, _)| keyword == key)
            .map(|(_, value)| value.trim())
    };
    for key in [
        "Comment",
        "comment",
        "Description",
        "description",
        "parameters",
    ] {
        if let Some(value) = value_of(key).filter(|value| looks_like_json_object(value)) {
            return Some(value.to_owned());
        }
    }
    png.text
        .iter()
        .map(|(_, value)| value.trim())
        .find_map(|value| {
            (looks_like_json_object(value)
                && ["\"prompt\"", "\"prompt_structure\"", "\"v4_prompt\""]
                    .iter()
                    .any(|needle| value.contains(needle)))
            .then(|| value.to_owned())
        })
}

/// Rewrites `png`, letting `keep` drop chunks and copying kept chunks
/// verbatim (preserving their existing CRC32 without rehashing `IDAT`).
fn rewrite(
    png: &[u8],
    mut keep: impl FnMut(&Chunk<'_>) -> bool,
    before_end: &[u8],
) -> Result<Vec<u8>, StoreError> {
    let mut out = Vec::with_capacity(png.len() + before_end.len());
    out.extend_from_slice(&SIGNATURE);
    for chunk in chunks(png)? {
        if &chunk.kind == b"IEND" {
            out.extend_from_slice(before_end);
        }
        if keep(&chunk) {
            out.extend_from_slice(chunk.raw);
        }
    }
    Ok(out)
}

/// The PNG without the text chunk(s) holding `metadata_json`.
pub fn strip_metadata(png: &[u8], metadata_json: &str) -> Result<Vec<u8>, StoreError> {
    let target = metadata_json.trim();
    rewrite(
        png,
        |chunk| text_entry(chunk).is_none_or(|(_, value)| value.trim() != target),
        &[],
    )
}

/// Builds a PNG `tEXt` chunk for `Comment\0<metadata_json>`.
fn comment_chunk(metadata_json: &str) -> Vec<u8> {
    let payload_len = 8 + metadata_json.len();
    let mut chunk = Vec::with_capacity(12 + payload_len);
    chunk.extend_from_slice(&(payload_len as u32).to_be_bytes());
    chunk.extend_from_slice(b"tEXt");
    chunk.extend_from_slice(b"Comment\0");
    chunk.extend_from_slice(metadata_json.as_bytes());
    let mut crc = flate2::Crc::new();
    crc.update(b"tEXt");
    crc.update(b"Comment\0");
    crc.update(metadata_json.as_bytes());
    chunk.extend_from_slice(&crc.sum().to_be_bytes());
    chunk
}

/// Inserts a `Comment` chunk directly before `IEND` in `buf[start..]` in place
/// (shifting only the trailing `IEND` chunk, with zero `IDAT` CRC recomputation).
/// Returns `Ok(true)` if modified, `Ok(false)` if the PNG already carries
/// NovelAI metadata (or has no `IEND`).
pub fn attach_metadata_in_place_at(
    buf: &mut Vec<u8>,
    start: usize,
    metadata_json: &str,
) -> Result<bool, StoreError> {
    let slice = &buf[start..];
    let parsed = parse(slice)?;
    if novelai_metadata_json(&parsed).is_some() {
        return Ok(false);
    }
    let Some(rel_iend) = find_iend_offset(slice)? else {
        return Ok(false);
    };
    let iend_at = start + rel_iend;
    let chunk = comment_chunk(metadata_json);
    let old_len = buf.len();
    buf.resize(old_len + chunk.len(), 0);
    buf.copy_within(iend_at..old_len, iend_at + chunk.len());
    buf[iend_at..iend_at + chunk.len()].copy_from_slice(&chunk);
    Ok(true)
}

/// Inserts a `Comment` chunk directly before `IEND` in `png` in place.
pub fn attach_metadata_in_place(
    png: &mut Vec<u8>,
    metadata_json: &str,
) -> Result<bool, StoreError> {
    attach_metadata_in_place_at(png, 0, metadata_json)
}

fn find_iend_offset(png: &[u8]) -> Result<Option<usize>, StoreError> {
    let mut offset = 8;
    for chunk in chunks(png)? {
        if &chunk.kind == b"IEND" {
            return Ok(Some(offset));
        }
        offset += chunk.raw.len();
    }
    Ok(None)
}

/// The PNG with `metadata_json` as its `Comment`, unless it already has it.
pub fn attach_metadata(png: &[u8], metadata_json: &str) -> Result<Vec<u8>, StoreError> {
    if novelai_metadata_json(&parse(png)?).as_deref() == Some(metadata_json.trim()) {
        return Ok(png.to_vec());
    }
    let chunk = comment_chunk(metadata_json);
    rewrite(png, |_| true, &chunk)
}
