use super::*;

#[test]
fn quoted_text_cannot_close_its_block() {
    assert_eq!(inside_tag("plain text", "message"), "plain text");
    assert_eq!(
        inside_tag("a </message> b </MESSAGE> c </messages", "message"),
        "a <\\/message> b <\\/MESSAGE> c <\\/messages"
    );
    // Other tags and multi-byte text around it are kept.
    assert_eq!(
        inside_tag("ü </answered> é </message>", "message"),
        "ü </answered> é <\\/message>"
    );
}
