//! Text that comes out of a notebook is another person's text. These
//! functions make it safe to put into Markdown and into file names: nothing
//! in a note can become Markdown structure, a link, HTML, or a Mycl marker.

/// Escape `text` so that Markdown shows it as it is written.
///
/// `{!` is broken with a backslash: Mycl reads `{!3}` at the end of a line as
/// a rating of the block. A note that happens to hold those characters must
/// not rate anything.
pub fn escape_inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut previous = '\0';
    for character in text.chars() {
        match character {
            // `#` too: the vault import makes a tag page for every `#word`
            // it finds in a note's text, and a notebook's words are not tags.
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '|' | '~' | '$' | '#' => {
                out.push('\\');
                out.push(character);
            }
            '!' if previous == '{' => out.push_str("\\!"),
            // A character that is not text: the mark OneNote puts before a
            // link's address. It is dropped, and it does not come between a
            // `{` and a `!`.
            '\u{fddf}' => continue,
            other => out.push(other),
        }
        previous = character;
    }
    out
}

/// Escape the start of a line of text, so that a paragraph that begins with
/// `#`, `-`, `+`, `>` or `1.` stays a paragraph. `line` is already escaped
/// inline.
pub fn escape_line_start(line: &str) -> String {
    let trimmed = line.trim_start();
    let lead = &line[..line.len() - trimmed.len()];
    let mut characters = trimmed.chars();
    let Some(first) = characters.next() else {
        return line.to_string();
    };
    let rest = characters.as_str();
    let after_marker = |rest: &str| rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t');
    match first {
        '#' => format!("{lead}\\{trimmed}"),
        '-' | '+' | '=' if after_marker(rest) || rest.chars().all(|c| c == first || c == ' ') => {
            format!("{lead}\\{trimmed}")
        }
        '0'..='9' => {
            let digits: usize = trimmed.chars().take_while(char::is_ascii_digit).count();
            let tail = &trimmed[digits..];
            match tail.chars().next() {
                Some(mark @ ('.' | ')')) if after_marker(&tail[1..]) => {
                    format!("{lead}{}\\{mark}{}", &trimmed[..digits], &tail[1..])
                }
                _ => line.to_string(),
            }
        }
        _ => line.to_string(),
    }
}

/// A link address for Markdown: no spaces, no parentheses, no angle brackets.
pub fn escape_url(url: &str) -> String {
    let mut out = String::with_capacity(url.len());
    for character in url.chars() {
        match character {
            ' ' => out.push_str("%20"),
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '\n' | '\r' | '\t' => {}
            other => out.push(other),
        }
    }
    out
}

/// Only these kinds of address become a link. Anything else (`javascript:`,
/// `file:`, an address with no scheme) is shown as text.
pub fn is_safe_link(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    ["http://", "https://", "mailto:", "onenote:"].iter().any(|scheme| lower.starts_with(scheme))
}

/// A name for a file or folder made from a title. It holds no path
/// separator, no control character, no leading dot, and is not empty. It is
/// at most 80 characters, so a path stays short on every system.
pub fn file_name(title: &str, fallback: &str) -> String {
    let mut name = String::new();
    for character in title.chars() {
        let replaced = match character {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '#' | '^' | '[' | ']' => ' ',
            c if c.is_control() => ' ',
            c => c,
        };
        name.push(replaced);
    }
    let collapsed = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_matches(|c: char| c == '.' || c == ' ');
    // At most 80 characters and at most 120 bytes: a file system counts
    // bytes, and 80 Chinese characters are 240 of them.
    let mut short = String::new();
    for character in trimmed.chars().take(80) {
        if short.len() + character.len_utf8() > 120 {
            break;
        }
        short.push(character);
    }
    let short = short.trim_matches(|c: char| c == '.' || c == ' ').to_string();
    if short.is_empty() {
        fallback.to_string()
    } else {
        short
    }
}

/// `value` cut to at most `max_chars` characters and `max_bytes` bytes, on a
/// character boundary. A limit of the import is in bytes; a title is counted
/// by a person in characters. Both are kept.
pub fn cut(value: &str, max_chars: usize, max_bytes: usize) -> String {
    let mut out = String::new();
    for character in value.chars().take(max_chars) {
        if out.len() + character.len_utf8() > max_bytes {
            break;
        }
        out.push(character);
    }
    out
}

/// The endings the vault import reads as something other than a plain file:
/// a note, or its own graph.json. A file attached to a page must not end in
/// one of them.
const READ_BY_THE_IMPORT: [&str; 6] = [".md", ".markdown", ".mdown", ".mkd", ".mdx", ".json"];
/// What is put after such a name.
pub const INERT_ENDING: &str = ".attached";

/// The name of a picture or a file attached to a page, among the
/// attachments of its section.
///
/// - `number` is the attachment's number in its SECTION, and is in the name.
///   So two attachments of one section never get one name, whatever their
///   pages are called and however the names are cut.
/// - The name is cut BEFORE its ending is put back, so a long name keeps
///   `.png`; and the check for an ending the import would read is the LAST
///   step, on the name as it will be written, so no cut can bring `.md`
///   back to the end.
/// - `picture_ending`: for a picture, the ending the notebook gives it. It
///   is one of `known_pictures`, or the picture is written as `.bin`.
pub fn attachment_name(page: &str, number: usize, wanted: &str, picture_ending: Option<&str>, known_pictures: &[&str]) -> String {
    // The ending is taken from the name as the notebook gives it, before
    // anything is cut: a cut made first would cut the ending off.
    let wanted = match wanted.trim().trim_end_matches('.') {
        "" => "file".to_string(),
        given => given.to_string(),
    };
    // The ending of the wanted name: after its last dot, short and plain.
    let (stem, own_ending) = match wanted.rsplit_once('.') {
        Some((stem, ending)) if !stem.is_empty() && !ending.is_empty() && ending.len() <= 10 && ending.chars().all(|c| c.is_ascii_alphanumeric()) => {
            (stem.to_string(), Some(ending.to_ascii_lowercase()))
        }
        _ => (wanted.clone(), None),
    };
    let ending = match picture_ending {
        Some(given) => {
            let given = given.trim_start_matches('.').to_ascii_lowercase();
            Some(if known_pictures.contains(&given.as_str()) { given } else { "bin".to_string() })
        }
        None => own_ending.clone(),
    };
    // A picture whose own name already ends as it should keeps one ending.
    let stem = if picture_ending.is_some() && own_ending != ending { wanted } else { stem };
    let page = cut(page.trim(), 24, 60);
    let front = cut(&file_name(&format!("{} {number} {stem}", page.trim()), "file"), 80, 150);
    let front = front.trim_end_matches(|c: char| c == '.' || c == ' ');
    let mut name = match &ending {
        Some(ending) => format!("{front}.{ending}"),
        None => front.to_string(),
    };
    let lower = name.to_lowercase();
    if READ_BY_THE_IMPORT.iter().any(|read| lower.ends_with(read)) {
        name.push_str(INERT_ENDING);
    }
    name
}

/// The `wires:` lines of a page's front matter for its subpages, as
/// (title, id) pairs, and how many subpages got no wire. The vault import
/// refuses a note whose front matter is over 64 KiB, and that stops the
/// whole import; so the lines are kept under `max_bytes`, counted as they
/// are written, and under `max_wires`.
pub fn contains_wires(children: &[(&str, &str)], max_wires: usize, max_bytes: usize) -> (String, usize) {
    let mut out = String::new();
    let mut written = 0usize;
    for (title, id) in children {
        if written >= max_wires {
            break;
        }
        // The wire names its target by id; the title beside it is for a
        // person reading the file, and is cut short.
        let wire = format!(
            "  - predicate: \"contains\"\n    to: {}\n    toId: {}\n",
            front_matter_value(&cut(title, 120, 360)),
            front_matter_value(id)
        );
        let head = if out.is_empty() { "wires:\n".len() } else { 0 };
        if out.len() + head + wire.len() > max_bytes {
            break;
        }
        if out.is_empty() {
            out.push_str("wires:\n");
        }
        out.push_str(&wire);
        written += 1;
    }
    (out, children.len() - written)
}

/// `name`, or `name (2)`, `name (3)` … : the first that `taken` does not
/// hold, compared without regard to case (two names that differ only in case
/// are one file on a Mac). The chosen name is added to `taken`.
pub fn unique_name(name: &str, taken: &mut std::collections::BTreeSet<String>) -> String {
    let mut candidate = name.to_string();
    let mut number = 2;
    while !taken.insert(candidate.to_lowercase()) {
        candidate = format!("{name} ({number})");
        number += 1;
    }
    candidate
}

/// A front matter value. The vault import reads a value in double quotes as
/// a JSON string, so every title is written that way.
pub fn front_matter_value(value: &str) -> String {
    let mut out = String::from("\"");
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' | '\r' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Seconds since 1970 as `2026-11-30T16:53:00Z`.
pub fn iso_time(unix_seconds: i64) -> String {
    let days = unix_seconds.div_euclid(86_400);
    let seconds = unix_seconds.rem_euclid(86_400);
    // Days to a civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        seconds / 3_600,
        (seconds % 3_600) / 60,
        seconds % 60
    )
}

/// Split `text` where OneNote says its runs of formatting begin. The places
/// are counted in UTF-16 units, as OneNote counts them. A place that is past
/// the end, or out of order, is ignored.
pub fn split_runs(text: &str, starts: &[u32]) -> Vec<String> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut runs = Vec::new();
    let mut from = 0usize;
    for start in starts {
        let start = *start as usize;
        if start <= from || start > units.len() {
            if start == from && runs.is_empty() && from == 0 {
                // A first run of no length: keep the count of runs right.
                runs.push(String::new());
            }
            continue;
        }
        runs.push(String::from_utf16_lossy(&units[from..start]));
        from = start;
    }
    runs.push(String::from_utf16_lossy(&units[from..]));
    runs
}

/// Put `open` and `close` round the words of `text`, leaving its spaces at
/// both ends outside: `**bold** ` and not `**bold **`, which Markdown does
/// not read as bold.
pub fn wrap(text: &str, open: &str, close: &str) -> String {
    let inner = text.trim();
    if inner.is_empty() {
        return text.to_string();
    }
    let start = text.len() - text.trim_start().len();
    let end = start + inner.len();
    format!("{}{open}{inner}{close}{}", &text[..start], &text[end..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_in_a_note_stays_text() {
        assert_eq!(escape_inline("a *b* _c_ [d](e) <f> `g`"), "a \\*b\\* \\_c\\_ \\[d\\](e) \\<f\\> \\`g\\`");
        assert_eq!(escape_inline("a | b ~~c~~ $x$"), "a \\| b \\~\\~c\\~\\~ \\$x\\$");
        assert_eq!(escape_inline("see #budget and #include"), "see \\#budget and \\#include", "a word with # is not a tag");
    }

    #[test]
    fn a_rating_marker_in_a_note_rates_nothing() {
        assert_eq!(escape_inline("important {!5}"), "important {\\!5}");
        assert_eq!(escape_inline("a ! and a { apart"), "a ! and a { apart");
        assert_eq!(escape_inline("x {\u{fddf}!5}"), "x {\\!5}", "the dropped mark does not hide the pair");
    }

    #[test]
    fn a_paragraph_that_begins_like_a_list_or_a_heading_stays_a_paragraph() {
        assert_eq!(escape_line_start("# not a heading"), "\\# not a heading");
        assert_eq!(escape_line_start(&escape_inline("# not a heading")), "\\# not a heading", "escaped once, not twice");
        assert_eq!(escape_line_start("- not a list"), "\\- not a list");
        assert_eq!(escape_line_start("---"), "\\---");
        assert_eq!(escape_line_start("1. not a list"), "1\\. not a list");
        assert_eq!(escape_line_start("12) nor this"), "12\\) nor this");
        assert_eq!(escape_line_start("1.5 metres"), "1.5 metres");
        assert_eq!(escape_line_start("-dash"), "-dash");
        assert_eq!(escape_line_start("plain"), "plain");
    }

    #[test]
    fn only_ordinary_addresses_become_links() {
        assert!(is_safe_link("https://example.org/a b"));
        assert!(is_safe_link("MAILTO:someone@example.org"));
        assert!(!is_safe_link("javascript:alert(1)"));
        assert!(!is_safe_link("file:///etc/passwd"));
        assert!(!is_safe_link("example.org"));
        assert_eq!(escape_url("https://example.org/a b(c)"), "https://example.org/a%20b%28c%29");
    }

    #[test]
    fn a_title_becomes_a_name_that_cannot_leave_its_folder() {
        assert_eq!(file_name("../../etc/passwd", "Untitled"), "etc passwd");
        assert_eq!(file_name("  .hidden  ", "Untitled"), "hidden");
        assert_eq!(file_name("a/b\\c:d", "Untitled"), "a b c d");
        assert_eq!(file_name("///", "Untitled"), "Untitled");
        assert_eq!(file_name("", "Untitled"), "Untitled");
        assert_eq!(file_name(&"x".repeat(300), "Untitled").chars().count(), 80);
        assert!(file_name(&"\u{4e00}".repeat(300), "Untitled").len() <= 120, "bytes are counted too");
        assert_eq!(file_name("line\nbreak\ttab", "Untitled"), "line break tab");
    }

    #[test]
    fn two_pages_of_one_name_get_two_files() {
        let mut taken = std::collections::BTreeSet::new();
        assert_eq!(unique_name("Notes", &mut taken), "Notes");
        assert_eq!(unique_name("notes", &mut taken), "notes (2)");
        assert_eq!(unique_name("Notes", &mut taken), "Notes (3)");
    }

    #[test]
    fn a_title_is_written_so_the_vault_import_reads_it_back() {
        assert_eq!(front_matter_value("He said \"hi\": yes"), "\"He said \\\"hi\\\": yes\"");
        assert_eq!(front_matter_value("two\nlines"), "\"two lines\"");
        assert_eq!(front_matter_value("back\\slash"), "\"back\\\\slash\"");
    }

    #[test]
    fn a_time_is_written_as_a_date() {
        assert_eq!(iso_time(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_time(1_796_057_580), "2026-11-30T16:53:00Z");
        assert_eq!(iso_time(951_782_400), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn runs_are_split_where_onenote_counts_them() {
        assert_eq!(split_runs("abcdef", &[2, 4]), vec!["ab", "cd", "ef"]);
        assert_eq!(split_runs("abc", &[]), vec!["abc"]);
        // An emoji is two units in UTF-16.
        assert_eq!(split_runs("a😀b", &[3]), vec!["a😀", "b"]);
        assert_eq!(split_runs("abc", &[9]), vec!["abc"], "a place past the end is ignored");
        assert_eq!(split_runs("abc", &[2, 1]), vec!["ab", "c"], "a place out of order is ignored");
    }

    const PICTURES: [&str; 3] = ["png", "jpg", "gif"];

    #[test]
    fn two_attachments_of_one_section_never_get_one_name() {
        // Two pages whose names begin alike, each with a first picture of
        // the same name: the number is the section's, so the names differ.
        let long = "A page with a long name that goes on";
        let a = attachment_name(&format!("{long} one"), 1, "picture", Some("png"), &PICTURES);
        let b = attachment_name(&format!("{long} two"), 2, "picture", Some("png"), &PICTURES);
        assert_ne!(a, b);
        assert!(a.ends_with(".png") && b.ends_with(".png"), "{a} {b}");
    }

    #[test]
    fn an_attachment_never_ends_as_a_note_however_its_name_is_cut() {
        for wanted in ["notes.md", "NOTES.MD", "a.markdown", "graph.json", "x.mdx"] {
            let name = attachment_name("Page", 1, wanted, None, &PICTURES);
            assert!(name.ends_with(INERT_ENDING), "{wanted} -> {name}");
        }
        // A name so long that it is cut. Its ending is kept through the cut,
        // and is then made inert.
        let long = format!("{}.md", "x".repeat(400));
        let name = attachment_name("Page", 1, &long, None, &PICTURES);
        assert!(name.ends_with(".md.attached"), "{name}");
        assert!(name.len() <= 200, "{}", name.len());
        // A cut that would leave `.md` at the end of the front part.
        for length in 60..130 {
            let wanted = format!("{}.md{}", "y".repeat(length), "z".repeat(200));
            let name = attachment_name("Page", 1, &wanted, None, &PICTURES);
            let lower = name.to_lowercase();
            assert!(!READ_BY_THE_IMPORT.iter().any(|read| lower.ends_with(read)), "{name}");
        }
        // A picture claims an ending of a note.
        let name = attachment_name("Page", 1, "picture", Some("md"), &PICTURES);
        assert!(name.ends_with(".bin"), "{name}");
    }

    #[test]
    fn a_long_name_keeps_its_ending_and_stays_a_name_a_disk_takes() {
        let name = attachment_name(&"\u{4e00}".repeat(60), 12, &format!("{}.pdf", "\u{4e8c}".repeat(200)), None, &PICTURES);
        assert!(name.ends_with(".pdf"), "{name}");
        assert!(name.len() <= 200, "{} bytes", name.len());
        assert_eq!(attachment_name("P", 3, "shot.PNG", Some("png"), &PICTURES), "P 3 shot.png");
        assert_eq!(attachment_name("P", 3, "", Some("jpg"), &PICTURES), "P 3 file.jpg");
        assert_eq!(attachment_name("P", 3, "report", None, &PICTURES), "P 3 report");
    }

    #[test]
    fn the_wires_of_a_page_stay_under_the_bytes_the_import_allows() {
        // Two hundred subpages with long Chinese titles: more than 64 KiB if
        // only their number and their characters were limited.
        let title = "\u{4e00}".repeat(400);
        let ids: Vec<String> = (0..200).map(|n| format!("onenote-{n:036}")).collect();
        let children: Vec<(&str, &str)> = ids.iter().map(|id| (title.as_str(), id.as_str())).collect();
        let (wires, left_out) = contains_wires(&children, 200, 40 * 1024);
        assert!(wires.len() <= 40 * 1024, "{}", wires.len());
        assert!(left_out > 0, "some had to be left out");
        assert_eq!(wires.matches("  - predicate: \"contains\"").count() + left_out, 200);
        assert!(wires.starts_with("wires:\n"));
        // By number too.
        let few: Vec<(&str, &str)> = vec![("a", "id-a"), ("b", "id-b"), ("c", "id-c")];
        let (wires, left_out) = contains_wires(&few, 2, 40 * 1024);
        assert_eq!((wires.matches("toId").count(), left_out), (2, 1));
        assert_eq!(contains_wires(&[], 200, 1024), (String::new(), 0));
    }

    #[test]
    fn a_value_is_cut_by_characters_and_by_bytes() {
        assert_eq!(cut("abcdef", 3, 100), "abc");
        assert_eq!(cut("\u{4e00}\u{4e8c}\u{4e09}", 10, 7), "\u{4e00}\u{4e8c}");
        assert_eq!(cut("", 5, 5), "");
    }

    #[test]
    fn bold_is_put_round_the_words_and_not_the_spaces() {
        assert_eq!(wrap("bold ", "**", "**"), "**bold** ");
        assert_eq!(wrap("  x", "*", "*"), "  *x*");
        assert_eq!(wrap("   ", "**", "**"), "   ");
    }
}
