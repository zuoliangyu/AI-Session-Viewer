//! Literal search over the same logical message order used by range pagination.
use std::path::Path;

use serde::Serialize;

use crate::models::message::{DisplayContentBlock as Block, DisplayMessage};

/// One record per matching block, even for very repetitive tool output.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockMatch {
    pub message_index: usize,
    pub block_index: usize,
    pub count: usize,
}

pub fn find(
    source: &str,
    path: &Path,
    query: &str,
    include_details: bool,
) -> Result<Vec<BlockMatch>, String> {
    if query.trim().is_empty() {
        return Ok(Vec::new());
    }
    let messages = crate::sources::search_snapshot(source, path)?;
    Ok(scan(&messages, query, include_details))
}

fn scan(messages: &[DisplayMessage], query: &str, include_details: bool) -> Vec<BlockMatch> {
    // ASCII folding leaves non-English text and character positions unchanged.
    let fold = query.bytes().any(|b| b.is_ascii_alphabetic());
    let needle = query.to_ascii_lowercase();
    let mut scratch = String::new();
    let mut count = |value: &str| {
        if value.len() < needle.len() {
            return 0;
        }
        if !fold {
            return value.matches(needle.as_str()).count();
        }
        scratch.clear();
        scratch.push_str(value);
        scratch.make_ascii_lowercase();
        scratch.matches(needle.as_str()).count()
    };
    let mut hits = Vec::new();
    for (message_index, message) in messages.iter().enumerate() {
        for (block_index, block) in message.content.iter().enumerate() {
            let occurrences = match block {
                Block::Text { text } if matches!(message.role.as_str(), "user" | "assistant") => {
                    count(text)
                }
                _ if !include_details => continue,
                Block::Text { text } | Block::Reasoning { text } => count(text),
                Block::Thinking { thinking } => count(thinking),
                Block::ToolUse { name, input, .. } => count(name) + count(input),
                Block::FunctionCall {
                    name, arguments, ..
                } => count(name) + count(arguments),
                Block::ToolResult { content, .. } => count(content),
                Block::FunctionCallOutput { output, .. } => count(output),
                Block::Image { .. } => 0,
            };
            if occurrences > 0 {
                hits.push(BlockMatch {
                    message_index,
                    block_index,
                    count: occurrences,
                });
            }
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_indices_and_counts_without_sending_bodies() {
        let message = DisplayMessage {
            uuid: None,
            parent_uuid: None,
            role: "assistant".into(),
            timestamp: None,
            model: None,
            content: vec![
                Block::Thinking {
                    thinking: "查找".into(),
                },
                Block::Text {
                    text: "C++查找 c++".into(),
                },
                Block::FunctionCall {
                    name: "C++".into(),
                    arguments: "c++".into(),
                    call_id: "c++".into(),
                },
                Block::FunctionCallOutput {
                    call_id: "1".into(),
                    output: "c++".repeat(50_000),
                },
            ],
        };
        let messages = [message.clone(), message];
        let plain = scan(&messages, "c++", false);
        assert_eq!(plain.len(), 2);
        assert_eq!(
            plain[1],
            BlockMatch {
                message_index: 1,
                block_index: 1,
                count: 2
            }
        );
        assert_eq!(scan(&messages, "查找", true).len(), 4);
        let all = scan(&messages, "C++", true);
        assert_eq!(all.len(), 6);
        assert_eq!(all[1].count, 2);
        assert_eq!(all[2].count, 50_000);
    }
}
