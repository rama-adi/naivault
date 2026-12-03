use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ImageInput<'a> {
    pub id: Option<&'a str>,
    pub metadata_comment_json: &'a str,
    pub image_type: &'a str,
    pub image_bytes: &'a [u8],
    pub thumbnail_bytes: &'a [u8],
    /// Unix timestamp seconds for the image creation date, if provided by the caller.
    pub created_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CharaCaptionPayload {
    pub chara_id: usize,
    pub captions: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub undesired_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub centers: Option<serde_json::Value>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct CommentMetadata {
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub uc: Option<String>,
    #[serde(default, alias = "v4_prompt")]
    pub prompt_structure: Option<PromptStructure>,
    #[serde(default, alias = "v4_negative_prompt")]
    pub negative_prompt_structure: Option<PromptStructure>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct PromptStructure {
    #[serde(default)]
    pub caption: Option<PromptCaption>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct PromptCaption {
    #[serde(default, rename = "base_caption")]
    pub base_caption: Option<String>,
    #[serde(default, rename = "char_captions")]
    pub char_captions: Option<Vec<CharacterCaption>>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct CharacterCaption {
    #[serde(default, rename = "char_caption")]
    pub char_caption: Option<String>,
    #[serde(default)]
    pub centers: Option<serde_json::Value>,
}

fn caption(structure: Option<&PromptStructure>) -> Option<&PromptCaption> {
    structure.and_then(|structure| structure.caption.as_ref())
}

pub fn extract_base_caption(parsed: &CommentMetadata) -> &str {
    caption(parsed.prompt_structure.as_ref())
        .and_then(|c| c.base_caption.as_deref())
        .or(parsed.prompt.as_deref())
        .unwrap_or_default()
}

pub fn extract_chara_payload(parsed: &CommentMetadata) -> Vec<CharaCaptionPayload> {
    let negative_rows = caption(parsed.negative_prompt_structure.as_ref())
        .and_then(|caption| caption.char_captions.as_ref());

    caption(parsed.prompt_structure.as_ref())
        .and_then(|caption| caption.char_captions.as_ref())
        .map(|rows| {
            rows.iter()
                .enumerate()
                .filter_map(|(idx, row)| {
                    row.char_caption
                        .as_ref()
                        .map(|caption| CharaCaptionPayload {
                            chara_id: idx,
                            captions: caption.clone(),
                            undesired_content: negative_rows
                                .and_then(|negative| negative.get(idx))
                                .and_then(|negative| negative.char_caption.clone())
                                .filter(|value| !value.trim().is_empty()),
                            centers: row.centers.clone(),
                        })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn extract_undesired_content(parsed: &CommentMetadata) -> &str {
    caption(parsed.negative_prompt_structure.as_ref())
        .and_then(|c| c.base_caption.as_deref())
        .or(parsed.uc.as_deref())
        .unwrap_or_default()
}

/// Iterates over each character's `(index, caption, optional_undesired)` without
/// cloning captions or `centers`.
pub(crate) fn for_each_chara_caption<E>(
    parsed: &CommentMetadata,
    mut f: impl FnMut(usize, &str, Option<&str>) -> Result<(), E>,
) -> Result<(), E> {
    let Some(rows) =
        caption(parsed.prompt_structure.as_ref()).and_then(|c| c.char_captions.as_deref())
    else {
        return Ok(());
    };
    let negative_rows =
        caption(parsed.negative_prompt_structure.as_ref()).and_then(|c| c.char_captions.as_deref());
    for (idx, row) in rows.iter().enumerate() {
        let Some(char_caption) = row.char_caption.as_deref() else {
            continue;
        };
        let undesired = negative_rows
            .and_then(|negative| negative.get(idx))
            .and_then(|negative| negative.char_caption.as_deref())
            .filter(|value| !value.trim().is_empty());
        f(idx, char_caption, undesired)?;
    }
    Ok(())
}

/// Visits every deduplicated, trimmed, lowercased comma-separated token in
/// `caption_text` in first-appearance order.
pub(crate) fn for_each_caption_token<E>(
    caption_text: &str,
    mut visit: impl FnMut(&str) -> Result<(), E>,
) -> Result<(), E> {
    if caption_text.is_empty() {
        return Ok(());
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut scratch = String::new();
    for part in caption_text.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let is_lower_ascii = trimmed
            .bytes()
            .all(|b| b.is_ascii() && !b.is_ascii_uppercase());
        let token = if is_lower_ascii {
            trimmed
        } else {
            scratch.clear();
            if trimmed.is_ascii() {
                scratch.reserve(trimmed.len());
                for b in trimmed.bytes() {
                    scratch.push(b.to_ascii_lowercase() as char);
                }
            } else {
                // `str::to_lowercase` handles context-sensitive Unicode casing
                // (such as Greek final sigma `ΟΔΟΣ` -> `οδος`).
                scratch.push_str(&trimmed.to_lowercase());
            }
            scratch.as_str()
        };
        if seen.contains(token) {
            continue;
        }
        visit(token)?;
        seen.insert(token.to_owned());
    }
    Ok(())
}

pub fn split_caption_tokens(caption_text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let _ = for_each_caption_token::<std::convert::Infallible>(caption_text, |token| {
        out.push(token.to_owned());
        Ok(())
    });
    out
}

#[cfg(test)]
mod tests {
    use super::split_caption_tokens;

    #[test]
    fn split_caption_tokens_deduplicates_normalized_tokens() {
        assert_eq!(
            split_caption_tokens(" Cat,cat,  DOG , dog, "),
            vec!["cat", "dog"]
        );
    }
}
