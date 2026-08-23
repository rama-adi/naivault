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

pub fn extract_base_caption(parsed: &CommentMetadata) -> &str {
    parsed
        .prompt_structure
        .as_ref()
        .and_then(|p| p.caption.as_ref())
        .and_then(|c| c.base_caption.as_deref())
        .or(parsed.prompt.as_deref())
        .unwrap_or_default()
}

pub fn extract_chara_payload(parsed: &CommentMetadata) -> Vec<CharaCaptionPayload> {
    let negative_rows = parsed
        .negative_prompt_structure
        .as_ref()
        .and_then(|p| p.caption.as_ref())
        .and_then(|c| c.char_captions.as_ref());

    parsed
        .prompt_structure
        .as_ref()
        .and_then(|p| p.caption.as_ref())
        .and_then(|c| c.char_captions.as_ref())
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
    parsed
        .negative_prompt_structure
        .as_ref()
        .and_then(|p| p.caption.as_ref())
        .and_then(|c| c.base_caption.as_deref())
        .or(parsed.uc.as_deref())
        .unwrap_or_default()
}

pub fn split_caption_tokens(caption_text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    caption_text
        .split(',')
        .map(|s| s.trim().to_lowercase())
        .filter(|token| !token.is_empty() && seen.insert(token.clone()))
        .collect()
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
