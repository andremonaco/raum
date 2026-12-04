//! What the answer to a chat message is shown of the kept conversation: the
//! message, the one it answers, the newest lines before it and earlier
//! messages on the same subject found by their words (`thread_fts`), each
//! redacted and the whole within a character budget. Code assembles it; the
//! answering run never searches the thread itself.
