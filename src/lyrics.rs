//
// lyrics.rs
// Distributed under terms of the GPL-3.0-or-later license.
//

use std::collections::HashMap;

/// Parse an ASCII LRC timestamp in milliseconds, including the legacy colon
/// form [mm:ss:ff] that the cache writer already normalizes to [mm:ss.ff].
fn timestamp_ms(tag: &str) -> Option<u64> {
    fn ascii_number(s: &str) -> Option<u64> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    }

    let (minutes, rest) = tag.split_once(':')?;
    let (seconds, millis) = match rest.split_once(['.', ':']) {
        Some((seconds, fraction)) if (1..=3).contains(&fraction.len()) => {
            let fraction_ms = ascii_number(fraction)? * 10u64.pow((3 - fraction.len()) as u32);
            (seconds, fraction_ms)
        }
        Some(_) => return None,
        None => (rest, 0),
    };
    let seconds = ascii_number(seconds)?;
    if seconds >= 60 {
        return None;
    }

    ascii_number(minutes)?
        .checked_mul(60)?
        .checked_add(seconds)?
        .checked_mul(1000)?
        .checked_add(millis)
}

/// Only consume valid leading timestamps. Metadata, malformed tags and literal
/// brackets inside the lyric text must not be treated as timestamps.
fn timed_line(line: &str) -> (Vec<u64>, &str) {
    let mut text = line.strip_prefix('\u{feff}').unwrap_or(line);
    text = text.trim_end_matches('\r');
    let mut times = Vec::new();
    while let Some((tag, rest)) = text.strip_prefix('[').and_then(|s| s.split_once(']')) {
        let Some(time) = timestamp_ms(tag) else {
            break;
        };
        if !times.contains(&time) {
            times.push(time);
        }
        text = rest;
    }
    (times, text)
}

/// Use the same parser for freshly fetched and cached lyrics. Match
/// translations by their actual timestamp instead of a fixed byte prefix.
pub(crate) fn merge_lyrics<'a>(
    lyrics: impl IntoIterator<Item = &'a str>,
    translations: impl IntoIterator<Item = &'a str>,
) -> Vec<(u64, String)> {
    let mut translations_by_time: HashMap<u64, Vec<&str>> = HashMap::new();
    for line in translations {
        let (times, text) = timed_line(line);
        for time in times {
            translations_by_time.entry(time).or_default().push(text);
        }
    }
    let mut merged = Vec::new();
    for line in lyrics {
        let (times, text) = timed_line(line);
        for time in times {
            merged.push((time, format!("{}\n", text)));
            if let Some(translations) = translations_by_time.get(&time) {
                for translation in translations {
                    merged.push((time, format!("{}\n", translation)));
                }
            }
        }
    }
    // The highlight code expects chronological timestamps. Stable sorting
    // keeps each original and translation adjacent when timestamps coincide.
    merged.sort_by_key(|(time, _)| *time);
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variable_precision_and_legacy_separator() {
        for (tag, expected) in [
            ("0:1", 1000),
            ("00:01.2", 1200),
            ("00:01.23", 1230),
            ("00:01.234", 1234),
            ("00:01:23", 1230),
            ("125:59.999", 7_559_999),
        ] {
            assert_eq!(timestamp_ms(tag), Some(expected), "{tag}");
        }
    }

    #[test]
    fn malformed_and_overflow_timestamps_are_rejected() {
        for tag in [
            "ti:metadata",
            "００:１２.３４",
            "00:60.12",
            "00:00x12",
            "00:00.",
            "00:00.1234",
            "00:00.1:2",
            "00:00.甲",
            "00:-1.2",
            "18446744073709551615:00.0",
            "9999999999999999999999999:00.0",
            ":01.2",
        ] {
            assert_eq!(timestamp_ms(tag), None, "{tag}");
        }
    }

    #[test]
    fn untimed_unicode_lines_and_malformed_prefixes_do_not_panic() {
        let lyrics = [
            "没有时间戳的中文占位符",
            "[ti:测试元数据]",
            "前缀[00:01.20]不是有效的行首",
            "[００:０１.２０]无效",
            "[00:60.20]无效",
            "[00:01.20]有效占位符",
        ];
        let translations = [
            "[00:01.20]对应的合成翻译",
            "无时间戳的翻译占位",
            "[00:03.20]不对应",
        ];
        assert_eq!(
            merge_lyrics(lyrics, translations),
            vec![
                (1200, "有效占位符\n".to_string()),
                (1200, "对应的合成翻译\n".to_string()),
            ],
        );
    }

    #[test]
    fn translations_match_milliseconds_not_prefix_bytes() {
        let lyrics = ["[00:01.2]synthetic one", "[0:02.345]合成二"];
        let translations = ["[00:01.200]合成一", "[00:02.345]synthetic two", "[00:03.0]extra"];
        assert_eq!(
            merge_lyrics(lyrics, translations),
            vec![
                (1200, "synthetic one\n".into()),
                (1200, "合成一\n".into()),
                (2345, "合成二\n".into()),
                (2345, "synthetic two\n".into()),
            ],
        );
    }

    #[test]
    fn multiple_leading_timestamps_and_literal_brackets() {
        let lyrics = [
            "[00:05.00][00:01.00][00:01.0]same [00:02.3] text",
            "[00:03.00][literal] label",
        ];
        let translations = ["[00:05.00]late", "[00:01.00]early"];
        assert_eq!(
            merge_lyrics(lyrics, translations),
            vec![
                (1000, "same [00:02.3] text\n".into()),
                (1000, "early\n".into()),
                (3000, "[literal] label\n".into()),
                (5000, "same [00:02.3] text\n".into()),
                (5000, "late\n".into()),
            ],
        );
    }

    #[test]
    fn legacy_fresh_and_normalized_cached_are_equivalent() {
        let fresh = ["[00:11:22]合成占位符", "[00:12]synthetic"];
        let cached = "\u{feff}[00:11.22]合成占位符\r\n[00:12.000]synthetic\r\n";
        let fresh_translation = ["[00:11:22]synthetic translation"];
        let cache_translation = "[00:11.220]synthetic translation\r\n";
        assert_eq!(
            merge_lyrics(fresh, fresh_translation),
            merge_lyrics(cached.lines(), cache_translation.lines())
        );
    }
}
