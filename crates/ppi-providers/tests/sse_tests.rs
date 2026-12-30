use ppi_providers::{SseEvent, SseParser};

#[test]
fn sse_parses_crlf_lf_comments_and_done() {
    let input = concat!(
        ": keep-alive comment\r\n",
        "\r\n",
        "data: {\"step\":1}\r\n",
        "\r\n",
        ": another comment\n",
        "event: message\n",
        "data: {\"step\":2}\n",
        "\n",
        "data: [DONE]\r\n",
        "\r\n",
    );

    let mut parser = SseParser::new();
    let mut events = parser.feed(input.as_bytes()).expect("parse should succeed");
    events.extend(parser.finish().expect("finish should succeed"));

    assert_eq!(
        events,
        vec![
            SseEvent::Data("{\"step\":1}".to_string()),
            SseEvent::Data("{\"step\":2}".to_string()),
            SseEvent::Done,
        ]
    );
}

#[test]
fn sse_handles_arbitrary_byte_boundaries_and_split_utf8() {
    // Includes multi-byte UTF-8 ("你好🚀") and CRLF split across every single byte boundary.
    let payload = "\u{feff}data: {\"text\":\"你好🚀\"}\r\n\r\ndata: line1\ndata: line2\n\ndata: [DONE]\n\n";
    let bytes = payload.as_bytes();

    for chunk_size in [1, 2, 3, 5, 7, 13] {
        let mut parser = SseParser::new();
        let mut events = Vec::new();
        for chunk in bytes.chunks(chunk_size) {
            events.extend(parser.feed(chunk).expect("chunk feed should succeed"));
        }
        events.extend(parser.finish().expect("finish should succeed"));

        assert_eq!(
            events,
            vec![
                SseEvent::Data("{\"text\":\"你好🚀\"}".to_string()),
                SseEvent::Data("line1\nline2".to_string()),
                SseEvent::Done,
            ],
            "failed for chunk_size={chunk_size}"
        );
    }
}

#[test]
fn sse_flushes_trailing_event_at_eof_without_blank_line() {
    let mut parser = SseParser::new();
    let first = parser.feed(b"data: {\"final\":true}").expect("feed");
    assert!(first.is_empty());

    let flushed = parser.finish().expect("finish");
    assert_eq!(flushed, vec![SseEvent::Data("{\"final\":true}".to_string())]);
}

#[test]
fn sse_handles_large_line_in_small_chunks_linearly() {
    let big_body = "x".repeat(200_000);
    let wire = format!("data: {{\"blob\":\"{big_body}\"}}\n\ndata: [DONE]\n\n");

    let mut parser = SseParser::new();
    let mut events = Vec::new();
    for chunk in wire.as_bytes().chunks(257) {
        events.extend(parser.feed(chunk).expect("feed"));
    }
    events.extend(parser.finish().expect("finish"));

    assert_eq!(events.len(), 2);
    assert_eq!(events[0], SseEvent::Data(format!("{{\"blob\":\"{big_body}\"}}")));
    assert_eq!(events[1], SseEvent::Done);
}

#[test]
fn sse_rejects_invalid_utf8() {
    let mut parser = SseParser::new();
    let err = parser
        .feed(b"data: \xff\xfe\n\n")
        .expect_err("invalid UTF-8 must error");
    assert!(err.to_string().contains("Invalid UTF-8"));
}
