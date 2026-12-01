//! One OneNote page as one Markdown note.

use crate::{text, Output, MAX_ALL_ATTACHMENT_BYTES, MAX_ATTACHMENTS, MAX_ATTACHMENT_BYTES, MAX_FIELD_BYTES, MAX_FIELD_CHARS, MAX_WIRED_SUBPAGES, MAX_WIRE_BYTES};
use onenote_parser::contents::{Content, EmbeddedFile, FileDataStatus, Image, Outline, OutlineElement, OutlineItem, RichText, Table};
use onenote_parser::page::{Page, PageContent};
use onenote_parser::property::note_tag::NoteTagShape;
use std::collections::BTreeSet;
use std::io::Read;

/// What OneNote puts first in a list's format when the list is numbered.
const NUMBERED_LIST: char = '\u{fffd}';
/// What a link's hidden run begins with; the address follows in quotes.
const LINK_MARK: &str = "\u{fddf}HYPERLINK \"";

/// A piece of a page: a paragraph, a list item, a table. Pieces are joined
/// with a blank line, but two list items that follow each other are not.
struct Piece {
    text: String,
    list_item: bool,
}

struct Renderer<'a> {
    output: &'a mut Output,
    /// The page's section folder, and the page's own file name: where its
    /// attachments go and what they are named after.
    section_folder: &'a str,
    page_name: &'a str,
    /// How deep the walk of the page is now, and whether it met its limit.
    nesting: usize,
    too_deep: bool,
    // Conservative per-page scratch allowance, independent of committed files.
    work: usize,
}

/// How deep outlines, groups and tables are followed into each other.
const MAX_NESTING: usize = 96;
/// The deepest a list item is indented.
const MAX_LIST_DEPTH: usize = 12;
/// The most columns a table is given. A table says how many columns it has
/// in a number of its own, which can be any number; the rows say how many
/// there are.
const MAX_TABLE_COLUMNS: usize = 64;
/// File endings a picture may have. Anything else is written as `.bin`.
const PICTURE_ENDINGS: [&str; 10] = ["png", "jpg", "jpeg", "gif", "bmp", "tif", "tiff", "webp", "emf", "wmf"];

/// A page as the notebook lists it: its title, how deep it sits (1 for a
/// page, 2 for a subpage, 3 for a subpage of a subpage), and an identity
/// that no other page of this export has.
pub(crate) struct Listed {
    pub title: String,
    pub level: i32,
    pub id: String,
}

impl Listed {
    /// The identity is OneNote's own for the page when it has one that is
    /// plain and not used yet, so the same page gets the same identity in a
    /// later export. Otherwise it is the page's number in this export.
    pub(crate) fn new(page: &Page, number: usize, taken: &mut BTreeSet<String>) -> Self {
        let own: String = page
            .link_target_id()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect::<String>()
            .to_ascii_lowercase();
        let mut id = if own.len() >= 8 { format!("onenote-{own}") } else { format!("onenote-page-{number}") };
        if !taken.insert(id.clone()) {
            id = format!("onenote-page-{number}");
            taken.insert(id.clone());
        }
        Listed { title: title_of(page), level: page.level().max(1), id }
    }
}

fn title_of(page: &Page) -> String {
    page.title_text().map(str::trim).filter(|title| !title.is_empty()).unwrap_or("Untitled page").to_string()
}

/// For each page, the places in `pages` of its own subpages. A subpage
/// belongs to the nearest page before it that sits less deep. A subpage with
/// no page before it (OneNote allows a section to begin with one) belongs to
/// nothing.
pub(crate) fn children_of(pages: &[Listed]) -> Vec<Vec<usize>> {
    let mut children = vec![Vec::new(); pages.len()];
    // The pages that can still take a subpage, the deepest last.
    let mut open: Vec<usize> = Vec::new();
    for (index, page) in pages.iter().enumerate() {
        while open.last().is_some_and(|last| pages[*last].level >= page.level) {
            open.pop();
        }
        if let Some(parent) = open.last() {
            children[*parent].push(index);
        }
        open.push(index);
    }
    children
}

pub(crate) fn write_page(
    page: &Page,
    listed: &Listed,
    contained: &[&Listed],
    section_name: &str,
    section_folder: &str,
    page_names: &mut BTreeSet<String>,
    output: &mut Output,
) -> String {
    let title = listed.title.clone();
    let name = text::unique_name(&text::file_name(&title, "Untitled page"), page_names);
    output.report.pages += 1;

    let mut renderer = Renderer { output, section_folder, page_name: &name, nesting: 0, too_deep: false, work: 0 };
    if !renderer.charge(page.contents().len().saturating_mul(64)) { return String::new(); }

    // The boxes of a page, from the top down, then from the left. A box with
    // no place keeps the order the file has it in, after the placed ones.
    let mut placed: Vec<(f32, f32, usize, &PageContent)> = page
        .contents()
        .iter()
        .enumerate()
        .map(|(index, content)| {
            let (down, across) = match content {
                PageContent::Outline(outline) => (outline.offset_vertical(), outline.offset_horizontal()),
                PageContent::Image(image) => (image.offset_vertical(), image.offset_horizontal()),
                PageContent::EmbeddedFile(file) => (file.offset_vertical(), file.offset_horizontal()),
                PageContent::Ink(ink) => (ink.offset_vertical(), ink.offset_horizontal()),
                PageContent::Unknown => (None, None),
            };
            (down.unwrap_or(f32::MAX), across.unwrap_or(0.0), index, content)
        })
        .collect();
    placed.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)));

    let mut pieces: Vec<Piece> = Vec::new();
    for (_, _, _, content) in placed {
        if !renderer.charge(1) { return String::new(); }
        match content {
            PageContent::Outline(outline) => renderer.outline(outline, &mut pieces),
            PageContent::Image(image) => {
                let text = renderer.image(image);
                pieces.push(Piece { text, list_item: false });
            }
            PageContent::EmbeddedFile(file) => {
                let text = renderer.embedded_file(file);
                pieces.push(Piece { text, list_item: false });
            }
            PageContent::Ink(_) => {
                renderer.output.report.ink += 1;
                pieces.push(Piece { text: "*(Handwriting or a drawing was here in OneNote. It was not carried over.)*".into(), list_item: false });
            }
            PageContent::Unknown => {
                renderer.output.report.unknown += 1;
                pieces.push(Piece { text: "*(Something was here in OneNote that this converter does not know. It was not carried over.)*".into(), list_item: false });
            }
        }
    }

    if renderer.output.check().is_err() { return String::new(); }
    if renderer.output.budget.is_some() {
        let len = pieces.iter().fold(0usize, |n,p| n.saturating_add(p.text.len()).saturating_add(2));
        if len > renderer.output.text_room() { renderer.output.fail(); return String::new(); }
    }
    let mut body = String::new();
    let mut previous_was_list = false;
    for piece in pieces.iter().filter(|piece| !piece.text.trim().is_empty()) {
        if !body.is_empty() {
            body.push_str(if piece.list_item && previous_was_list { "\n" } else { "\n\n" });
        }
        body.push_str(&piece.text);
        previous_was_list = piece.list_item;
    }

    let mut note = String::from("---\n");
    // Every value of the front matter has a length the import takes. A
    // title that is cut is said so in the report; the page's words are whole.
    let field = |value: &str| text::front_matter_value(&text::cut(value, MAX_FIELD_CHARS, MAX_FIELD_BYTES));
    if text::cut(&title, MAX_FIELD_CHARS, MAX_FIELD_BYTES) != title {
        output.remark(format!("The title of the page \"{}\" was longer than a title can be here, and was cut.", text::cut(&title, 60, 180)));
    }
    note.push_str(&format!("title: {}\n", field(&title)));
    note.push_str(&format!("created: {}\n", text::iso_time(page.created_time().unix_timestamp())));
    note.push_str(&format!("updated: {}\n", text::iso_time(page.updated_time().unix_timestamp())));
    note.push_str("source: OneNote\n");
    note.push_str(&format!("importer: {}\n", text::front_matter_value(crate::IMPORTER)));
    note.push_str(&format!("onenote_section: {}\n", field(section_name)));
    if let Some(author) = page.author().map(str::trim).filter(|author| !author.is_empty()) {
        note.push_str(&format!("onenote_author: {}\n", field(author)));
    }
    if listed.level > 1 {
        // A subpage in OneNote. Here it is a note like the others; its
        // parent page has a `contains` wire to it.
        note.push_str(&format!("onenote_subpage_level: {}\n", listed.level));
    }
    // The two fields of Mycl's Markdown-folder format, written exactly as
    // the vault import reads them: an identity, and the wires from this
    // note. A page contains its subpages.
    note.push_str(&format!("id: {}\n", text::front_matter_value(&listed.id)));
    let children: Vec<(&str, &str)> = contained.iter().map(|child| (child.title.as_str(), child.id.as_str())).collect();
    let (wires, left_out) = text::contains_wires(&children, MAX_WIRED_SUBPAGES, MAX_WIRE_BYTES);
    note.push_str(&wires);
    if left_out > 0 {
        output.remark(format!(
            "The page \"{}\" has {} subpages. It is wired to the first {}; the other {left_out} are notes in the same folder with no wire from it.",
            text::cut(&title, 60, 180),
            contained.len(),
            contained.len() - left_out
        ));
    }
    note.push_str("---\n\n");
    if note.len().saturating_add(body.len()).saturating_add(1) > output.text_room() {
        output.fail(); return String::new();
    }
    note.push_str(&body);
    note.push('\n');
    let path = format!("{section_folder}/{name}.md");
    if !output.put(path.clone(), note.into_bytes()) {
        // `page_names` gives every page of a section a name of its own, so
        // this cannot be. If it ever is, it is said and not hidden.
        output.remark(format!("Two pages of one section came to the same file, \"{name}\". The second was left out."));
    }
    path
}

impl Renderer<'_> {
    fn charge(&mut self, bytes: usize) -> bool {
        if self.output.budget.is_none() { return true; }
        self.work = self.work.saturating_add(bytes);
        if self.work > self.output.text_room() { self.output.fail(); }
        self.output.check().is_ok()
    }
    fn outline(&mut self, outline: &Outline, pieces: &mut Vec<Piece>) {
        self.items(outline.items(), 0, pieces);
    }

    fn items(&mut self, items: &[OutlineItem], depth: usize, pieces: &mut Vec<Piece>) {
        // A notebook can nest without end. Past this depth what is nested is
        // still read, at this depth.
        self.nesting += 1;
        if self.nesting <= MAX_NESTING {
            for item in items {
                if !self.charge(32) { break; }
                match item {
                    OutlineItem::Element(element) => self.element(element, depth.min(MAX_LIST_DEPTH), pieces),
                    OutlineItem::Group(group) => self.items(group.outlines(), depth, pieces),
                }
            }
        } else if !self.too_deep {
            self.too_deep = true;
            self.output.remark(format!("On the page \"{}\", something is nested deeper than this converter follows, and was left out.", self.page_name));
        }
        self.nesting -= 1;
    }

    /// One paragraph of an outline, with what is indented under it. `depth`
    /// is how many list items it sits under.
    fn element(&mut self, element: &OutlineElement, depth: usize, pieces: &mut Vec<Piece>) {
        let indent = "    ".repeat(depth);
        let mut inline: Vec<String> = Vec::new();
        let mut heading = None;
        for content in element.contents() {
            if !self.charge(64) { return; }
            match content {
                Content::RichText(rich) => {
                    if heading.is_none() {
                        heading = heading_level(rich);
                    }
                    inline.push(self.rich_text(rich));
                }
                Content::Table(table) => {
                    // A table is a piece of its own. What came before it in
                    // this paragraph goes first.
                    self.flush(&mut inline, &indent, depth, None, pieces);
                    let table = self.table(table);
                    pieces.push(Piece { text: table, list_item: false });
                }
                Content::Image(image) => inline.push(self.image(image)),
                Content::EmbeddedFile(file) => inline.push(self.embedded_file(file)),
                Content::Ink(_) => {
                    self.output.report.ink += 1;
                    inline.push("*(Handwriting was here in OneNote. It was not carried over.)*".into());
                }
                Content::Unknown => {
                    self.output.report.unknown += 1;
                    inline.push("*(Something was here in OneNote that this converter does not know.)*".into());
                }
            }
        }

        // A OneNote tag that is not a checkbox ("Important", "Question", one
        // the person made) is kept as words after the paragraph. It does not
        // become a Mycl tag: that would make a page for every tag.
        let definitions = element
            .contents()
            .iter()
            .filter_map(Content::rich_text)
            .flat_map(RichText::note_tags)
            .filter_map(|tag| tag.definition())
            .filter(|definition| !is_checkbox(definition.shape()))
            .map(|definition| definition.label().trim()).filter(|label| !label.is_empty());
        let mut labels = Vec::new();
        for label in definitions {
            if !self.charge(label.len().saturating_mul(2).saturating_add(2)) { return; }
            labels.push(label);
        }
        if !labels.is_empty() && !inline.is_empty() {
            inline.push(format!("*(OneNote tag: {})*", text::escape_inline(&labels.join(", "))));
        }

        let marker = self.list_marker(element);
        let is_list_item = marker.is_some();
        let heading = if is_list_item || depth > 0 { None } else { heading };
        self.flush_with(&mut inline, &indent, depth, marker, heading, pieces);
        // What is indented under a list item is part of the item. What is
        // indented under a paragraph is a paragraph: four spaces in front of
        // it would make it a block of code in Markdown.
        let child_depth = if is_list_item { depth + 1 } else { depth };
        self.items(element.children(), child_depth, pieces);
    }

    fn flush(&mut self, inline: &mut Vec<String>, indent: &str, depth: usize, marker: Option<String>, pieces: &mut Vec<Piece>) {
        self.flush_with(inline, indent, depth, marker, None, pieces);
    }

    fn flush_with(&mut self, inline: &mut Vec<String>, indent: &str, depth: usize, marker: Option<String>, heading: Option<usize>, pieces: &mut Vec<Piece>) {
        let joined = inline.drain(..).collect::<Vec<_>>().join(" ");
        let joined = joined.trim();
        if joined.is_empty() {
            return;
        }
        // Lines after the first sit under the first, so a line break inside
        // a list item stays in the item.
        let hang = match &marker {
            Some(marker) => format!("{indent}{}", " ".repeat(marker.chars().count())),
            None => indent.to_string(),
        };
        let mut text = String::new();
        for (index, line) in joined.split('\n').enumerate() {
            if !self.charge(hang.len() + 4) { return; }
            if index == 0 {
                text.push_str(indent);
                match (&marker, heading) {
                    (Some(marker), _) => {
                        text.push_str(marker);
                        text.push_str(line);
                    }
                    (None, Some(level)) => {
                        text.push_str(&"#".repeat(level));
                        text.push(' ');
                        text.push_str(line);
                    }
                    (None, None) => text.push_str(&text::escape_line_start(line)),
                }
            } else {
                text.push_str("  \n");
                text.push_str(&hang);
                text.push_str(&text::escape_line_start(line));
            }
        }
        pieces.push(Piece { text, list_item: marker.is_some() || depth > 0 });
    }

    /// `- `, `1. `, `- [ ] ` or `- [x] ` when the paragraph is a list item
    /// or carries a checkbox tag; None when it is a plain paragraph.
    fn list_marker(&self, element: &OutlineElement) -> Option<String> {
        let checkbox = element
            .contents()
            .iter()
            .filter_map(Content::rich_text)
            .flat_map(RichText::note_tags)
            .find_map(|tag| {
                let shape = tag.definition()?.shape();
                is_checkbox(shape).then(|| tag.item_status().completed())
            });
        if let Some(done) = checkbox {
            return Some(if done { "- [x] ".into() } else { "- [ ] ".into() });
        }
        let list = element.list_contents().first()?;
        Some(if list.list_format().first() == Some(&NUMBERED_LIST) { "1. ".into() } else { "- ".into() })
    }

    /// The words of one paragraph, with bold, italic, struck-through text and
    /// links. Line breaks inside it come back as `\n`.
    fn rich_text(&mut self, rich: &RichText) -> String {
        if !rich.embedded_objects().is_empty() {
            self.output.report.ink += 1;
            return "*(Handwriting was here in OneNote. It was not carried over.)*".into();
        }
        if !rich.math_inline_objects().is_empty() {
            self.output.report.math += 1;
        }
        if !self.charge(rich.text().len().saturating_mul(2)
            .saturating_add(rich.text_run_indices().len().saturating_mul(24))) { return String::new(); }
        let runs = text::split_runs(rich.text(), rich.text_run_indices());
        let styles = rich.text_run_formatting();
        let mut out = String::new();
        // The address of the link being read. It is set by the hidden run
        // before a link, taken by the first run shown after it, and kept by
        // the runs that follow while they are still marked as a link (a
        // link whose words are partly bold is several runs).
        let mut pending_link: Option<String> = None;
        let mut link_goes_on: Option<String> = None;
        for (index, run) in runs.iter().enumerate() {
            let Some(style) = styles.get(index) else {
                out.push_str(&text::escape_inline(run));
                continue;
            };
            if style.hidden() {
                // The hidden run before a link holds its address.
                if let Some(address) = run.strip_prefix(LINK_MARK).and_then(|rest| rest.strip_suffix('"')) {
                    pending_link = Some(address.to_string());
                }
                continue;
            }
            let mut shown = text::escape_inline(run);
            if style.bold() && style.italic() {
                shown = text::wrap(&shown, "***", "***");
            } else if style.bold() {
                shown = text::wrap(&shown, "**", "**");
            } else if style.italic() {
                shown = text::wrap(&shown, "*", "*");
            }
            if style.strikethrough() {
                shown = text::wrap(&shown, "~~", "~~");
            }
            let marked = style.hyperlink() || style.hyperlink_protected();
            let address = pending_link.take().or_else(|| link_goes_on.take().filter(|_| marked));
            // A single hidden URL may be repeated in every styled run.
            if !self.charge(address.as_ref().map_or(0, |s| s.len().saturating_mul(3)).saturating_add(16)) { return String::new(); }
            link_goes_on = address.clone().filter(|_| marked);
            match address {
                Some(address) if text::is_safe_link(&address) && !shown.trim().is_empty() => {
                    out.push_str(&text::wrap(&shown, "[", &format!("]({})", text::escape_url(address.trim()))));
                }
                Some(address) => {
                    // An address of a kind that does not become a link is
                    // shown beside the words.
                    out.push_str(&shown);
                    out.push_str(&format!(" ({})", text::escape_inline(address.trim())));
                }
                None => out.push_str(&shown),
            }
        }
        // Once more over the whole paragraph: a `{` at the end of one run
        // and a `!` at the start of the next were escaped apart and now sit
        // together.
        let out = out.replace("{!", "{\\!");
        out.replace("\r\n", "\n").replace(['\r', '\u{000b}'], "\n").trim_end_matches('\n').to_string()
    }

    fn table(&mut self, table: &Table) -> String {
        self.output.report.tables += 1;
        // The rows say how many columns there are. The table's own number
        // is not used: it can be any number, and four thousand million empty
        // cells is the end of the converter.
        let widest = table.contents().iter().map(|row| row.contents().len()).max().unwrap_or(0);
        let columns = widest.min(MAX_TABLE_COLUMNS);
        if columns == 0 {
            return String::new();
        }
        if widest > MAX_TABLE_COLUMNS {
            self.output.remark(format!("On the page \"{}\", a table has {widest} columns; the first {MAX_TABLE_COLUMNS} were carried over.", self.page_name));
        }
        let row = |cells: &[String]| format!("| {} |", cells.join(" | "));
        // A Markdown table must have a heading row and a OneNote table has
        // none. An empty one is written, so no row of the note is made bold.
        let mut lines = vec![row(&vec![" ".to_string(); columns]), row(&vec!["---".to_string(); columns])];
        for table_row in table.contents() {
            if !self.charge(columns * 8) { return String::new(); }
            let mut cells: Vec<String> = Vec::new();
            for cell in table_row.contents().iter().take(columns) {
                let mut pieces: Vec<Piece> = Vec::new();
                self.nesting += 1;
                if self.nesting <= MAX_NESTING {
                    for element in cell.contents() {
                        self.element(element, 0, &mut pieces);
                    }
                }
                self.nesting -= 1;
                let raw = pieces.iter().fold(0usize, |n,p| n.saturating_add(p.text.len()).saturating_add(4));
                if !self.charge(raw.saturating_mul(4)) { return String::new(); }
                let text = pieces
                    .iter()
                    .map(|piece| piece.text.trim())
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
                    .join("<br>")
                    .replace("  \n", "<br>")
                    .replace('\n', "<br>")
                    // A table inside a cell has bars of its own. In a cell
                    // they are text.
                    .replace("| ", "\\| ")
                    .replace(" |", " \\|");
                cells.push(if text.is_empty() { " ".into() } else { text });
            }
            cells.resize(columns, " ".into());
            lines.push(row(&cells));
        }
        lines.join("\n")
    }

    /// Put `bytes` among the page's attachments and give the path to link
    /// to, from the page.
    fn attach(&mut self, wanted_name: &str, extension: Option<&str>, bytes: Vec<u8>) -> String {
        self.output.attachment_count += 1;
        self.output.attachment_bytes += bytes.len() as u64;
        // The attachments of a section share one folder, so the number in
        // the name is the SECTION's: see `text::attachment_name`. The vault
        // import reads every `.md` file as a note wherever it sits, and a
        // file attached to a page is not a note; that function sees to it
        // as its last step.
        let mut bytes = Some(bytes);
        loop {
            let number = self.output.section_attachments.entry(self.section_folder.to_string()).or_default();
            *number += 1;
            let name = text::attachment_name(self.page_name, *number, wanted_name, extension, &PICTURE_ENDINGS);
            let path = format!("{}/attachments/{name}", self.section_folder);
            if self.output.files.contains_key(&path) {
                // Cannot be, since the number is new each time. The next
                // number is tried; nothing is ever replaced.
                continue;
            }
            self.output.put(path, bytes.take().unwrap_or_default());
            return text::escape_url(&format!("attachments/{name}"));
        }
    }

    fn read(&mut self, what: &str, size: Option<u64>, status: FileDataStatus, reader: impl FnOnce()->Option<Box<dyn Read>>) -> Option<Vec<u8>> {
        if !matches!(status, FileDataStatus::Available) {
            self.output.remark(format!("On the page \"{}\", {what} has no data in the export, and was left out.", self.page_name));
            return None;
        }
        let so_far = self.output.attachment_bytes;
        if self.output.attachment_count >= MAX_ATTACHMENTS || so_far.saturating_add(size.unwrap_or(0)) > MAX_ALL_ATTACHMENT_BYTES {
            if !self.output.report.notes.iter().any(|note| note.starts_with("The notebook holds more pictures and files")) {
                self.output.remark("The notebook holds more pictures and files than this converter carries over in one run. Those past the limit were left out; each is marked in its page.".to_string());
            }
            return None;
        }
        if size.is_some_and(|size| size > MAX_ATTACHMENT_BYTES) {
            self.output.remark(format!("On the page \"{}\", {what} is larger than this tool carries over, and was left out.", self.page_name));
            return None;
        }
        if let Some(b) = &self.output.budget {
            let cap = self.output.remaining().min(b.limits.attachment_bytes)
                .min(MAX_ALL_ATTACHMENT_BYTES.saturating_sub(so_far).min(MAX_ATTACHMENT_BYTES) as usize);
            if size.is_some_and(|n| n > cap as u64) || !self.output.fits_entry(&format!("{}/attachments/file", self.section_folder)) {
                self.output.fail(); return None;
            }
            match read_capped(reader()?, cap) {
                Ok(Some(bytes)) => return Some(bytes),
                Ok(None) => { self.output.fail(); return None; }
                Err(_) => { self.output.remark(format!("On the page \"{}\", {what} could not be read, and was left out.", self.page_name)); return None; }
            }
        }
        let mut bytes = Vec::new();
        match reader()?.take(MAX_ATTACHMENT_BYTES + 1).read_to_end(&mut bytes) {
            Ok(_) if bytes.len() as u64 <= MAX_ATTACHMENT_BYTES => Some(bytes),
            _ => {
                self.output.remark(format!("On the page \"{}\", {what} could not be read, and was left out.", self.page_name));
                None
            }
        }
    }

    fn image(&mut self, image: &Image) -> String {
        let label = image.alt_text().map(str::trim).filter(|alt| !alt.is_empty()).unwrap_or("picture");
        if !self.charge(label.len().saturating_mul(2)) { return String::new(); }
        let Some(bytes) = self.read("a picture", image.size(), image.data_status(), || image.read()) else {
            return format!("*(A picture was here in OneNote: {}. It was not carried over.)*", text::escape_inline(label));
        };
        self.output.report.pictures += 1;
        let wanted = image.image_filename().map(str::trim).filter(|name| !name.is_empty()).unwrap_or("picture");
        if !self.charge(wanted.len()) { return String::new(); }
        let path = self.attach(wanted, image.extension().or(Some("png")), bytes);
        format!("![{}]({path})", text::escape_inline(label).replace('\n', " "))
    }

    fn embedded_file(&mut self, file: &EmbeddedFile) -> String {
        let shown = file.filename().trim();
        let shown = if shown.is_empty() { "attached file" } else { shown };
        if !self.charge(shown.len().saturating_mul(2)) { return String::new(); }
        let Some(bytes) = self.read("an attached file", Some(file.size()), file.data_status(), || Some(file.read())) else {
            return format!("*(A file was attached here in OneNote: {}. It was not carried over.)*", text::escape_inline(shown));
        };
        self.output.report.attached_files += 1;
        let path = self.attach(shown, None, bytes);
        format!("[{}]({path})", text::escape_inline(shown).replace('\n', " "))
    }
}

// Unknown or understated metadata never controls allocation. Probe EOF in a
// stack buffer: even the extra byte used to detect overflow is not retained.
fn read_capped(mut reader: impl Read, cap: usize) -> std::io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    let mut chunk = [0; 32 * 1024];
    loop {
        let room = cap - bytes.len();
        let want = chunk.len().min(room.saturating_add(1));
        let n = match reader.read(&mut chunk[..want]) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if n == 0 { return Ok(Some(bytes)); }
        if n > room { return Ok(None); }
        if bytes.len() + n > bytes.capacity() {
            let target = bytes.capacity().saturating_mul(2).max(bytes.len()+n).min(cap);
            bytes.try_reserve_exact(target - bytes.len()).map_err(std::io::Error::other)?;
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
}

/// The heading level of a paragraph, from the name of its style.
fn heading_level(rich: &RichText) -> Option<usize> {
    match rich.paragraph_style().style_id()? {
        "h1" => Some(1),
        "h2" => Some(2),
        "h3" => Some(3),
        "h4" => Some(4),
        "h5" => Some(5),
        "h6" => Some(6),
        _ => None,
    }
}

/// Every shape of tag that is a box to tick: the plain ones, the ones with a
/// star or an exclamation mark, and the numbered ones (`BlueCheckBox1`).
fn is_checkbox(shape: NoteTagShape) -> bool {
    format!("{shape:?}").contains("CheckBox")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limited(bytes: usize) -> Output {
        let limits = crate::OutputLimits { bytes, entries: 4, note_bytes: bytes, attachment_bytes: bytes };
        Output { budget: Some(crate::Budget::new(limits)), ..Output::default() }
    }

    #[test]
    fn repeated_attachments_share_remaining_bytes_even_without_reliable_sizes() {
        for size in [None, Some(1), Some(4)] {
            let mut output = limited(7);
            let mut r = Renderer { output: &mut output, section_folder: "s", page_name: "p", nesting: 0, too_deep: false, work: 0 };
            let mut opened = 0;
            for i in 0..2 {
                let bytes = r.read("a file", size, FileDataStatus::Available, || {
                    opened += 1; Some(Box::new(&b"abcd"[..]))
                });
                if i == 0 { r.attach("a", None, bytes.unwrap()); } else { assert!(bytes.is_none()); }
            }
            assert_eq!(opened, if size == Some(4) { 1 } else { 2 });
            assert_eq!(r.output.check().unwrap_err(), crate::OUTPUT_LIMIT);
            assert_eq!(r.output.files.len(), 1);
            assert_eq!(r.output.remaining(), 3);
        }
    }

    #[test]
    fn attachment_entry_limit_is_checked_before_opening_reader() {
        let mut output = limited(16);
        output.budget.as_mut().unwrap().limits.entries = 2;
        let mut r = Renderer { output: &mut output, section_folder: "s", page_name: "p", nesting: 0, too_deep: false, work: 0 };
        assert!(r.read("a file", None, FileDataStatus::Available, || panic!("two directories and a file cannot fit")).is_none());
        assert!(r.output.check().is_err());
    }

    #[test]
    fn page_work_is_cumulative_and_limited_by_previous_output() {
        let mut output = limited(12);
        assert!(output.put("other.md".into(), vec![0; 4]));
        let mut r = Renderer { output: &mut output, section_folder: "s", page_name: "p", nesting: 0, too_deep: false, work: 0 };
        assert!(r.charge(4));
        assert!(r.charge(4));
        assert!(!r.charge(1));
    }

    fn pages(levels: &[i32]) -> Vec<Listed> {
        levels.iter().enumerate().map(|(index, level)| Listed { title: format!("p{index}"), level: *level, id: format!("id{index}") }).collect()
    }

    #[test]
    fn a_subpage_belongs_to_the_nearest_page_above_it() {
        // page, subpage, sub-subpage, subpage, page, subpage
        assert_eq!(children_of(&pages(&[1, 2, 3, 2, 1, 2])), vec![vec![1, 3], vec![2], vec![], vec![], vec![5], vec![]]);
    }

    #[test]
    fn a_subpage_with_no_page_before_it_belongs_to_nothing() {
        assert_eq!(children_of(&pages(&[2, 1, 3])), vec![vec![], vec![2], vec![]]);
        assert_eq!(children_of(&pages(&[])), Vec::<Vec<usize>>::new());
    }

    #[test]
    fn every_checkbox_shape_is_a_checkbox_and_a_star_is_not() {
        assert!(is_checkbox(NoteTagShape::GreenCheckBox));
        assert!(is_checkbox(NoteTagShape::BlueStarCheckBox));
        assert!(is_checkbox(NoteTagShape::YellowExclamationCheckBox));
        assert!(is_checkbox(NoteTagShape::BlueCheckBox1), "the numbered boxes too");
        assert!(!is_checkbox(NoteTagShape::NoIcon));
    }

    #[test]
    fn a_level_that_skips_one_still_finds_its_parent() {
        // A sub-subpage directly under a page.
        assert_eq!(children_of(&pages(&[1, 3, 2])), vec![vec![1, 2], vec![], vec![]]);
    }
}
