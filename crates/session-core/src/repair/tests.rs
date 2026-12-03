use super::*;
use serde_json::json;

fn transcript(rows: &[Value]) -> String {
    rows.iter().map(|row| format!("{row}\n")).collect()
}

fn parse(text: &str) -> Vec<Value> {
    text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

fn assistant(uuid: &str, parent: &str, content: Value) -> Value {
    json!({
        "type": "assistant", "uuid": uuid, "parentUuid": parent,
        "message": { "id": "msg_1", "role": "assistant", "content": content },
    })
}

fn sample() -> Vec<Value> {
    vec![
        json!({ "type": "user", "uuid": "u1", "parentUuid": null, "message": { "role": "user", "content": "hi" } }),
        assistant("a1", "u1", json!([{ "type": "thinking", "thinking": "", "signature": "sig" }])),
        assistant("a2", "a1", json!([{ "type": "thinking", "thinking": "plan", "signature": "sig" }])),
        assistant("a3", "a2", json!([
            { "type": "thinking", "thinking": "  ", "signature": "sig" },
            { "type": "text", "text": "hello" },
        ])),
        json!({ "type": "user", "uuid": "u2", "parentUuid": "a3", "message": { "role": "user", "content": "next" } }),
    ]
}

#[test]
fn empty_mode_removes_empty_blocks_and_relinks_children() {
    let (report, output) = repair_text(&transcript(&sample()), ThinkingRepairMode::Empty).unwrap();
    assert_eq!(report.empty_thinking_blocks, 2);
    assert_eq!(report.other_thinking_blocks, 1);
    assert_eq!(report.blocks_removed, 2);
    assert_eq!(report.lines_removed, 1);
    assert_eq!(report.lines_modified, 1);
    assert_eq!(report.links_updated, 1);

    let rows = parse(&output.unwrap());
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[1]["uuid"], "a2");
    assert_eq!(rows[1]["parentUuid"], "u1", "child of the dropped line points to its parent");
    assert_eq!(rows[1]["message"]["content"][0]["thinking"], "plan");
    assert_eq!(rows[2]["message"]["content"], json!([{ "type": "text", "text": "hello" }]));
    assert_eq!(rows[3]["parentUuid"], "a3");
}

#[test]
fn all_mode_removes_every_thinking_block_across_chains() {
    let mut rows = sample();
    rows.push(json!({ "type": "summary", "leafUuid": "a2", "summary": "s" }));
    let (report, output) = repair_text(&transcript(&rows), ThinkingRepairMode::All).unwrap();
    assert_eq!(report.blocks_removed, 3);
    assert_eq!(report.lines_removed, 2);

    let rows = parse(&output.unwrap());
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[1]["uuid"], "a3");
    assert_eq!(rows[1]["parentUuid"], "u1", "chain of two dropped lines resolves to the survivor");
    assert_eq!(rows[3]["leafUuid"], "u1");
}

#[test]
fn untouched_lines_are_preserved_byte_for_byte() {
    let first = r#"{"type":"user","uuid":"u1","parentUuid":null,"zeta":1,"alpha":2}"#;
    let last = r#"{"type":"user","uuid":"u2","parentUuid":"u1","message":{"content":"thinking about it"}}"#;
    let text = format!(
        "{first}\r\n{}\r\n{last}\r\n",
        assistant("a1", "u1", json!([
            { "type": "thinking", "thinking": "", "signature": "s" },
            { "type": "text", "text": "ok" },
        ])),
    );
    let output = repair_text(&text, ThinkingRepairMode::Empty).unwrap().1.unwrap();
    let lines: Vec<&str> = output.split('\n').collect();
    assert_eq!(lines[0], format!("{first}\r"));
    assert_eq!(lines[2], format!("{last}\r"));
    assert!(output.ends_with('\n'));
}

#[test]
fn nothing_to_do_returns_no_output() {
    let rows = vec![assistant("a1", "u1", json!([{ "type": "thinking", "thinking": "x", "signature": "s" }]))];
    let (report, output) = repair_text(&transcript(&rows), ThinkingRepairMode::Empty).unwrap();
    assert_eq!(report.other_thinking_blocks, 1);
    assert!(output.is_none());
    assert!(repair_text("{\"type\":\"user\"}\n", ThinkingRepairMode::All).unwrap().1.is_none());
}

#[test]
fn rejects_corrupt_and_partially_written_transcripts() {
    let good = transcript(&sample());
    let corrupt = format!("{{\"thinking\": broken\n{good}");
    assert!(repair_text(&corrupt, ThinkingRepairMode::Empty).unwrap_err().contains("第 1 行"));
    let partial = format!("{good}{{\"type\":\"assistant\",\"thinking\":\"");
    assert!(repair_text(&partial, ThinkingRepairMode::Empty).unwrap_err().contains("未写完"));
}
