//! Kept apart so the spelling check can skip the German words.

/// Words too common to find a subject by (English and German).
pub(super) const STOP_WORDS: &[&str] = &[
    "the", "and", "for", "that", "this", "with", "you", "your", "are", "was", "what", "have",
    "not", "but", "can", "all", "any", "from", "about", "there", "they", "them", "then", "just",
    "please", "doppel", "der", "die", "das", "und", "ist", "nicht", "ein", "eine", "mit", "für",
    "auf", "den", "dem", "des", "ich", "du", "wir", "sie", "was", "wie", "auch", "noch", "bitte",
    "aber", "oder",
];
