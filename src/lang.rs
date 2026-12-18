/// Normalize ISO 639-1, ISO 639-2/B, ISO 639-2/T, BCP-47 tags, or English language names
/// from mkvmerge, Sonarr, and Radarr into a canonical lowercase ISO 639-2/T 3-letter code.
pub fn normalize_lang(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return "und".to_string();
    }

    // Strip BCP-47 region/script subtags (e.g. "en-US", "zh-Hans", "pt-BR")
    let primary = trimmed
        .split(['-', '_'])
        .next()
        .unwrap_or(&trimmed)
        .trim();

    match primary {
        "en" | "eng" | "english" => "eng",
        "ja" | "jpn" | "japanese" => "jpn",
        "ko" | "kor" | "korean" => "kor",
        "zh" | "zho" | "chi" | "chinese" | "cmn" | "yue" | "mandarin" | "cantonese" => "zho",
        "es" | "spa" | "spanish" => "spa",
        "fr" | "fra" | "fre" | "french" => "fra",
        "de" | "deu" | "ger" | "german" => "deu",
        "it" | "ita" | "italian" => "ita",
        "pt" | "por" | "portuguese" => "por",
        "ru" | "rus" | "russian" => "rus",
        "hi" | "hin" | "hindi" => "hin",
        "ta" | "tam" | "tamil" => "tam",
        "te" | "tel" | "telugu" => "tel",
        "ml" | "mal" | "malayalam" => "mal",
        "kn" | "kan" | "kannada" => "kan",
        "mr" | "mar" | "marathi" => "mar",
        "bn" | "ben" | "bengali" => "ben",
        "gu" | "guj" | "gujarati" => "guj",
        "pa" | "pan" | "punjabi" => "pan",
        "ur" | "urd" | "urdu" => "urd",
        "ar" | "ara" | "arabic" => "ara",
        "tr" | "tur" | "turkish" => "tur",
        "pl" | "pol" | "polish" => "pol",
        "nl" | "nld" | "dut" | "dutch" => "nld",
        "sv" | "swe" | "swedish" => "swe",
        "no" | "nor" | "nob" | "nno" | "norwegian" => "nor",
        "da" | "dan" | "danish" => "dan",
        "fi" | "fin" | "finnish" => "fin",
        "is" | "isl" | "ice" | "icelandic" => "isl",
        "cs" | "ces" | "cze" | "czech" => "ces",
        "sk" | "slk" | "slo" | "slovak" => "slk",
        "hu" | "hun" | "hungarian" => "hun",
        "ro" | "ron" | "rum" | "romanian" => "ron",
        "el" | "ell" | "gre" | "greek" => "ell",
        "he" | "heb" | "hebrew" => "heb",
        "th" | "tha" | "thai" => "tha",
        "vi" | "vie" | "vietnamese" => "vie",
        "id" | "ind" | "indonesian" => "ind",
        "ms" | "msa" | "may" | "malay" => "msa",
        "tl" | "tgl" | "fil" | "tagalog" | "filipino" => "tgl",
        "uk" | "ukr" | "ukrainian" => "ukr",
        "fa" | "fas" | "per" | "persian" | "farsi" => "fas",
        "und" | "unknown" | "undetermined" | "mul" | "zxx" => "und",
        other => other,
    }
    .to_string()
}

pub fn is_english(lang: &str) -> bool {
    normalize_lang(lang) == "eng"
}

pub fn is_undetermined(lang: &str) -> bool {
    normalize_lang(lang) == "und"
}

pub fn langs_match(a: &str, b: &str) -> bool {
    normalize_lang(a) == normalize_lang(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_common_codes() {
        assert_eq!(normalize_lang("en-US"), "eng");
        assert_eq!(normalize_lang("English"), "eng");
        assert_eq!(normalize_lang("fre"), "fra");
        assert_eq!(normalize_lang("French"), "fra");
        assert_eq!(normalize_lang("ger"), "deu");
        assert_eq!(normalize_lang("Japanese"), "jpn");
        assert_eq!(normalize_lang("ja"), "jpn");
        assert_eq!(normalize_lang(""), "und");
    }
}
