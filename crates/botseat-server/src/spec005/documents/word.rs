//! Convert the report syntax advertised by SendToUser into editable Word structures.
use super::{Package, escape};

const WORD: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

fn styles() -> String {
    let mut xml = format!(
        r#"<w:styles xmlns:w="{WORD}">
<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/>
<w:pPr><w:spacing w:after="150" w:line="320" w:lineRule="auto"/></w:pPr>
<w:rPr><w:sz w:val="22"/></w:rPr></w:style>"#
    );
    for (outline, size) in [36, 28, 24].into_iter().enumerate() {
        let level = outline + 1;
        xml += &format!(
            r#"<w:style w:type="paragraph" w:styleId="Heading{level}">
<w:name w:val="Heading {level}"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/>
<w:pPr><w:keepNext/><w:spacing w:before="240" w:after="120"/><w:outlineLvl w:val="{outline}"/></w:pPr>
<w:rPr><w:b/><w:color w:val="184265"/><w:sz w:val="{size}"/></w:rPr></w:style>"#
        );
    }
    xml + "</w:styles>"
}

fn numbering(lists: &[(usize, u32)]) -> String {
    let mut xml = format!(r#"<w:numbering xmlns:w="{WORD}">"#);
    for (id, format, label) in [(0, "bullet", "•"), (1, "decimal", "%1.")] {
        xml += &format!(
            r#"<w:abstractNum w:abstractNumId="{id}"><w:multiLevelType w:val="singleLevel"/>
<w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="{format}"/><w:lvlText w:val="{label}"/>
<w:lvlJc w:val="left"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl></w:abstractNum>"#
        );
    }
    for (index, (kind, start)) in lists.iter().enumerate() {
        let id = index + 1;
        xml += &format!(
            r#"<w:num w:numId="{id}"><w:abstractNumId w:val="{kind}"/>
<w:lvlOverride w:ilvl="0"><w:startOverride w:val="{start}"/></w:lvlOverride></w:num>"#
        );
    }
    xml + "</w:numbering>"
}

fn item(line: &str) -> Option<(usize, u32, &str)> {
    let (marker, text) = line.split_once(' ')?;
    if matches!(marker, "-" | "*" | "+") {
        return Some((0, 1, text));
    }
    let digits = marker.strip_suffix('.')?;
    if digits.len() > 9 || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((1, digits.parse().ok()?, text))
}

fn row(line: &str) -> Option<Vec<String>> {
    let inner = line.trim().strip_prefix('|')?.strip_suffix('|')?;
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.next_if_eq(&'|').is_some() => cell.push('|'),
            '|' => {
                if cells.len() >= 62 {
                    return None; // Word supports at most 63 columns.
                }
                cells.push(cell.trim().to_owned());
                cell.clear();
            }
            _ => cell.push(c),
        }
    }
    cells.push(cell.trim().to_owned());
    Some(cells)
}

fn table(xml: &mut String, lines: &[&str]) -> Option<usize> {
    let [head, rule, first, ..] = lines else {
        return None;
    };
    let header = row(head)?;
    let columns = header.len();
    let separator = row(rule)?;
    if separator.len() != columns
        || !separator.iter().all(|s| {
            let dashes = s.trim_matches(':');
            dashes.len() >= 3 && dashes.bytes().all(|b| b == b'-')
        })
        || row(first)?.len() != columns
    {
        return None;
    }
    *xml += r#"<w:tbl><w:tblPr><w:tblW w:w="5000" w:type="pct"/><w:tblBorders>"#;
    for side in ["top", "left", "bottom", "right", "insideH", "insideV"] {
        *xml += &format!(r#"<w:{side} w:val="single" w:sz="4" w:color="D9D9D9"/>"#);
    }
    *xml += "</w:tblBorders></w:tblPr><w:tblGrid>";
    *xml += &format!(r#"<w:gridCol w:w="{}"/>"#, 9000 / columns).repeat(columns);
    *xml += "</w:tblGrid>";
    let mut used = 2;
    let rows = lines[2..]
        .iter()
        .map_while(|line| row(line).filter(|r| r.len() == columns));
    for (i, cells) in std::iter::once(header).chain(rows).enumerate() {
        *xml += "<w:tr>";
        if i == 0 {
            *xml += "<w:trPr><w:tblHeader/></w:trPr>";
        } else {
            used += 1;
        }
        for cell in cells {
            *xml += "<w:tc>";
            if i == 0 {
                *xml += r#"<w:tcPr><w:shd w:val="clear" w:fill="F3F3F3"/></w:tcPr>"#;
            }
            *xml += r#"<w:p><w:pPr><w:spacing w:before="60" w:after="60"/></w:pPr><w:r>"#;
            if i == 0 {
                *xml += "<w:rPr><w:b/></w:rPr>";
            }
            *xml += &format!(
                r#"<w:t xml:space="preserve">{}</w:t></w:r></w:p></w:tc>"#,
                escape(&cell)
            );
        }
        *xml += "</w:tr>";
    }
    *xml += "</w:tbl>";
    Some(used)
}

pub(super) fn generate(text: &str) -> Result<Vec<u8>, String> {
    let mut xml = format!(r#"<w:document xmlns:w="{WORD}"><w:body>"#);
    let mut lists = Vec::new();
    let mut active = None;
    let lines: Vec<_> = text.lines().collect();
    let mut index = 0;
    while index < lines.len() {
        if let Some(used) = table(&mut xml, &lines[index..]) {
            active = None;
            index += used;
            continue;
        }
        let line = lines[index];
        index += 1;
        xml += "<w:p><w:pPr>";
        let body = if let Some((kind, start, body)) = item(line) {
            if active != Some(kind) {
                lists.push((kind, start));
                active = Some(kind);
            }
            xml += &format!(
                r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="{}"/></w:numPr>"#,
                lists.len()
            );
            body
        } else {
            active = None;
            if let Some((prefix @ ("#" | "##" | "###"), body)) = line.split_once(' ') {
                xml += &format!(r#"<w:pStyle w:val="Heading{}"/>"#, prefix.len());
                body
            } else {
                line
            }
        };
        xml += &format!(
            r#"</w:pPr><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#,
            escape(body)
        );
    }
    let mut pkg = Package::default();
    pkg.part(
        "word/document.xml",
        "wordprocessingml.document.main",
        xml + "</w:body></w:document>",
    );
    pkg.part("word/styles.xml", "wordprocessingml.styles", styles());
    pkg.part(
        "word/numbering.xml",
        "wordprocessingml.numbering",
        numbering(&lists),
    );
    pkg.rels(
        "word/_rels/document.xml.rels",
        &[("styles", "styles.xml"), ("numbering", "numbering.xml")],
    );
    pkg.finish("word/document.xml")
}
