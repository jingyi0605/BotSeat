//! Generate downloadable documents in memory, without a sandbox or an Office installation.
use rust_xlsxwriter::{Format, Workbook};
use serde_json::Value;
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};

mod word;

fn validate_file_name_ext(name: &str) -> Result<String, String> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.starts_with("LPT") || stem.starts_with("COM"))
            && stem.len() == 4
            && stem.ends_with(|c: char| c.is_ascii_digit())
        || name.ends_with('.')
        || name.len() > 200
        || name.starts_with('.')
        || name.trim() != name
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(char::is_control)
    {
        return Err("Expected a plain file name without a path".into());
    }
    let ext = name
        .rsplit_once('.')
        .ok_or("Missing file extension")?
        .1
        .to_ascii_lowercase();
    if ext.is_empty() {
        return Err("Missing file extension".into());
    }
    Ok(ext)
}

pub(super) fn mime(name: &str) -> Result<&'static str, String> {
    Ok(match validate_file_name_ext(name)?.as_str() {
        "txt" => "text/plain",
        "md" | "markdown" => "text/markdown",
        "csv" => "text/csv",
        "json" => "application/json",
        "html" | "htm" => "text/html",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "zip" => "application/zip",
        "odt" => "application/vnd.oasis.opendocument.text",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "odp" => "application/vnd.oasis.opendocument.presentation",
        _ => return Err("Unsupported file extension".into()),
    })
}

/// Resolve MIME type for arbitrary binary files delivered directly from a sandbox or cloud
/// computer (`SendToUser(type='file', sourcePath=...)`), enforcing the same filename safety
/// rules as `mime()` while supporting common media, office, archive, and text formats.
pub(super) fn mime_for_binary_delivery(name: &str) -> Result<&'static str, String> {
    Ok(match validate_file_name_ext(name)?.as_str() {
        "txt" | "log" => "text/plain",
        "md" | "markdown" => "text/markdown",
        "csv" => "text/csv",
        "tsv" => "text/tab-separated-values",
        "json" | "jsonl" => "application/json",
        "yaml" | "yml" => "application/yaml",
        "xml" => "application/xml",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "ts" => "text/typescript",
        "py" => "text/x-python",
        "sql" => "application/sql",
        "ics" => "text/calendar",
        "vcf" => "text/vcard",
        "rtf" => "application/rtf",
        "doc" => "application/msword",
        "xls" => "application/vnd.ms-excel",
        "ppt" => "application/vnd.ms-powerpoint",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "odt" => "application/vnd.oasis.opendocument.text",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "odp" => "application/vnd.oasis.opendocument.presentation",
        "pdf" => "application/pdf",
        "epub" => "application/epub+zip",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "zip" => "application/zip",
        "tar" => "application/x-tar",
        "gz" | "tgz" => "application/gzip",
        "7z" => "application/x-7z-compressed",
        _ => "application/octet-stream",
    })
}

pub(super) fn generate(name: &str, args: &Value) -> Result<Vec<u8>, String> {
    let mime = mime(name)?;
    match name
        .to_ascii_lowercase()
        .rsplit('.')
        .next()
        .unwrap_or_default()
    {
        "xlsx" => xlsx(&args["sheets"]),
        "pptx" => pptx(&args["slides"]),
        ext => {
            let content = args["content"].as_str().ok_or("Expected string content")?;
            if ext == "docx" {
                return word::generate(content);
            }
            if ext == "json" {
                serde_json::from_str::<Value>(content).map_err(|e| e.to_string())?;
            } else if !mime.starts_with("text/") {
                return Err("Use desktop_job for this format".into());
            }
            Ok(content.as_bytes().to_vec())
        }
    }
}

fn list<'a>(v: &'a Value, field: &str, max: usize) -> Result<&'a [Value], String> {
    v.as_array()
        .filter(|a| !a.is_empty() && a.len() <= max)
        .map(Vec::as_slice)
        .ok_or_else(|| format!("Expected 1..={max} entries for {field}"))
}

fn xlsx(sheets: &Value) -> Result<Vec<u8>, String> {
    let mut book = Workbook::new();
    let header = Format::new()
        .set_bold()
        .set_font_color(0xffffff)
        .set_background_color(0x184265);
    for sheet in list(sheets, "sheets", 128)? {
        let ws = book.add_worksheet();
        if let Some(name) = sheet["name"].as_str() {
            ws.set_name(name).map_err(|e| e.to_string())?;
        }
        for (r, row) in list(&sheet["rows"], "rows", 1048576)?.iter().enumerate() {
            let cells = row
                .as_array()
                .filter(|items| items.len() <= 16384)
                .ok_or("Invalid row")?;
            for (c, cell) in cells.iter().enumerate() {
                let (r, c) = (r as u32, c as u16);
                match cell {
                    Value::Null => continue,
                    Value::String(s) if r == 0 => ws.write_string_with_format(r, c, s, &header),
                    Value::String(s) => ws.write_string(r, c, s),
                    Value::Bool(b) => ws.write_boolean(r, c, *b),
                    Value::Number(n) => ws.write_number(r, c, n.as_f64().ok_or("Invalid number")?),
                    _ => return Err("Cells must be strings, numbers, booleans or null".into()),
                }
                .map_err(|e| e.to_string())?;
            }
        }
        ws.autofit();
    }
    book.save_to_buffer().map_err(|e| e.to_string())
}

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const NS: &str = r#"xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
const GROUP: &str =
    r#"<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>"#;

#[derive(Default)]
struct Package {
    parts: Vec<(String, String)>,
    types: String,
}
impl Package {
    fn part(&mut self, path: &str, kind: &str, body: String) {
        self.types += &format!(
            r#"<Override PartName="/{path}" ContentType="application/vnd.openxmlformats-officedocument.{kind}+xml"/>"#
        );
        self.parts.push((path.to_owned(), body));
    }
    fn rels(&mut self, path: &str, targets: &[(&str, &str)]) {
        let mut xml = String::from(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
        );
        for (i, (kind, target)) in targets.iter().enumerate() {
            xml += &format!(r#"<Relationship Id="rId{i}" Type="{REL}/{kind}" Target="{target}"/>"#);
        }
        self.parts.push((path.to_owned(), xml + "</Relationships>"));
    }
    fn finish(mut self, root: &str) -> Result<Vec<u8>, String> {
        self.rels("_rels/.rels", &[("officeDocument", root)]);
        self.parts.push(("[Content_Types].xml".into(),format!(r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>{}</Types>"#,self.types)));
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, xml) in self.parts {
            zip.start_file(name, SimpleFileOptions::default())
                .map_err(|e| e.to_string())?;
            zip.write_all(xml.as_bytes()).map_err(|e| e.to_string())?;
        }
        Ok(zip.finish().map_err(|e| e.to_string())?.into_inner())
    }
}
fn escape(text: &str) -> String {
    quick_xml::escape::escape(text.replace(|c: char| c.is_control() && !c.is_whitespace(), ""))
        .into_owned()
}

fn textbox(title: bool, text: &str) -> String {
    let (id, y, height, size, color) = if title {
        (2, 480000, 1200000, 3400, "143451")
    } else {
        (3, 1850000, 4500000, 2100, "284C60")
    };
    let mut xml = format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="Text {id}"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="700000" y="{y}"/><a:ext cx="10800000" cy="{height}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:noFill/></p:spPr><p:txBody><a:bodyPr><a:normAutofit/></a:bodyPr><a:lstStyle/>"#
    );
    for line in text.split('\n') {
        xml += &format!(
            r#"<a:p><a:r><a:rPr sz="{size}" b="{title}"><a:solidFill><a:srgbClr val="{color}"/></a:solidFill></a:rPr><a:t>{}</a:t></a:r></a:p>"#,
            escape(line)
        );
    }
    xml + "</p:txBody></p:sp>"
}
fn pptx(slides: &Value) -> Result<Vec<u8>, String> {
    let mut pkg = Package::default();
    let mut ids = String::new();
    let mut paths = Vec::new();
    for (i, slide) in list(slides, "slides", 256)?.iter().enumerate() {
        let n = i + 1;
        let title = textbox(true, slide["title"].as_str().ok_or("Missing slide title")?);
        let body = textbox(false, slide["body"].as_str().ok_or("Missing slide body")?);
        ids += &format!(r#"<p:sldId id="{}" r:id="rId{n}"/>"#, 256 + i);
        let path = format!("slides/slide{n}.xml");
        pkg.part(
            &format!("ppt/{path}"),
            "presentationml.slide",
            format!(
                r#"<p:sld {NS}><p:cSld><p:spTree>{GROUP}{title}{body}</p:spTree></p:cSld></p:sld>"#
            ),
        );
        pkg.rels(
            &format!("ppt/slides/_rels/slide{n}.xml.rels"),
            &[("slideLayout", "../slideLayouts/slideLayout1.xml")],
        );
        paths.push(path);
    }
    let mut targets = vec![("slideMaster", "slideMasters/slideMaster1.xml")];
    targets.extend(paths.iter().map(|p| ("slide", p.as_str())));
    pkg.rels("ppt/_rels/presentation.xml.rels", &targets);
    pkg.part("ppt/presentation.xml","presentationml.presentation.main",format!(r#"<p:presentation {NS}><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId0"/></p:sldMasterIdLst><p:sldIdLst>{ids}</p:sldIdLst><p:sldSz cx="12192000" cy="6858000"/><p:notesSz cx="6858000" cy="9144000"/></p:presentation>"#));
    pkg.part("ppt/slideMasters/slideMaster1.xml","presentationml.slideMaster",format!(r#"<p:sldMaster {NS}><p:cSld><p:spTree>{GROUP}</p:spTree></p:cSld><p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/><p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId0"/></p:sldLayoutIdLst></p:sldMaster>"#));
    pkg.rels(
        "ppt/slideMasters/_rels/slideMaster1.xml.rels",
        &[
            ("slideLayout", "../slideLayouts/slideLayout1.xml"),
            ("theme", "../theme/theme1.xml"),
        ],
    );
    pkg.part("ppt/slideLayouts/slideLayout1.xml","presentationml.slideLayout",format!(r#"<p:sldLayout {NS} type="blank"><p:cSld name="Blank"><p:spTree>{GROUP}</p:spTree></p:cSld></p:sldLayout>"#));
    pkg.rels(
        "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
        &[("slideMaster", "../slideMasters/slideMaster1.xml")],
    );
    pkg.part(
        "ppt/theme/theme1.xml",
        "theme",
        include_str!("office-theme.xml").into(),
    );
    pkg.finish("ppt/presentation.xml")
}
