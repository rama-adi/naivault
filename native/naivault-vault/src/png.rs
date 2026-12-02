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
}

fn invalid(message: impl Into<String>) -> StoreError {
    StoreError::InvalidImage(message.into())
}

fn chunks(png: &[u8]) -> Result<Vec<Chunk<'_>>, StoreError> {
    if png.len() < 24 || png[..8] != SIGNATURE {
        return Err(invalid("file is not a PNG image"));
    }
    let mut out = Vec::new();
    let mut at = 8;
    while at + 12 <= png.len() {
        let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
        let kind: [u8; 4] = png[at + 4..at + 8].try_into().unwrap();
        let end = at + 8 + len;
        if end + 4 > png.len() {
            break;
        }
        out.push(Chunk {
            kind,
            data: &png[at + 8..end],
        });
        at = end + 4;
        if &kind == b"IEND" {
            break;
        }
    }
    Ok(out)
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
            parsed.width = u32::from_be_bytes(chunk.data[0..4].try_into().unwrap());
            parsed.height = u32::from_be_bytes(chunk.data[4..8].try_into().unwrap());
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

fn write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = flate2::Crc::new();
    crc.update(kind);
    crc.update(data);
    out.extend_from_slice(&crc.sum().to_be_bytes());
}

/// Rewrites `png`, letting `keep` drop chunks.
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
            write_chunk(&mut out, &chunk.kind, chunk.data);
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

/// The PNG with `metadata_json` as its `Comment`, unless it already has it.
pub fn attach_metadata(png: &[u8], metadata_json: &str) -> Result<Vec<u8>, StoreError> {
    if novelai_metadata_json(&parse(png)?).as_deref() == Some(metadata_json.trim()) {
        return Ok(png.to_vec());
    }
    let mut data = b"Comment\0".to_vec();
    data.extend_from_slice(metadata_json.as_bytes());
    let mut chunk = Vec::new();
    write_chunk(&mut chunk, b"tEXt", &data);
    rewrite(png, |_| true, &chunk)
}
