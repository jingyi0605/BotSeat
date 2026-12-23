export type OfficeKind = "docx" | "spreadsheet" | "slides";
export type OfficePreview =
  | { kind: "docx"; html: string; legacyReport?: boolean }
  | { kind: "slides"; slides: string[][] }
  | { kind: "spreadsheet"; sheets: { name: string; rows: string[][] }[]; clipped: boolean };

// Inspect the central directory before passing compressed documents to Office parsers.
function checkArchive(buffer: ArrayBuffer) {
  const view = new DataView(buffer);
  if (buffer.byteLength < 4 || view.getUint32(0, true) !== 0x04034b50) return null;
  const invalid = new Error("Invalid or oversized Office archive");
  let end = buffer.byteLength - 22;
  const first = Math.max(0, end - 65535);
  while (end >= first && view.getUint32(end, true) !== 0x06054b50) end--;
  if (end < first) throw invalid;
  const count = view.getUint16(end + 10, true);
  // The original SendToUser writer emitted exactly these parts, in this order.
  const legacyParts = ["word/document.xml", "_rels/.rels", "[Content_Types].xml"];
  let legacyReport = count === legacyParts.length;
  let cursor = view.getUint32(end + 16, true);
  let size = 0;
  if (count > 4096) throw invalid;
  for (let i = 0; i < count; i++) {
    if (cursor + 46 > end || view.getUint32(cursor, true) !== 0x02014b50) throw invalid;
    size += view.getUint32(cursor + 24, true);
    if (size > 96 * 1024 * 1024) throw invalid;
    const nameLength = view.getUint16(cursor + 28, true);
    if (legacyReport) {
      const name = new TextDecoder().decode(new Uint8Array(buffer, cursor + 46, nameLength));
      legacyReport = name === legacyParts[i];
    }
    cursor += 46 + nameLength + view.getUint16(cursor + 30, true) + view.getUint16(cursor + 32, true);
  }
  if (cursor > end) throw invalid;
  return { legacyReport };
}

async function slideContents(buffer: ArrayBuffer) {
  const { DOMParser: XmlParser } = await import("@xmldom/xmldom");
  const { default: JSZip } = await import("jszip");
  const archive = await JSZip.loadAsync(buffer);
  async function xml(path: string) {
    const source = await archive.file(path)?.async("string");
    if (!source || /<!DOCTYPE/i.test(source)) throw new Error("Invalid slide package");
    return new XmlParser().parseFromString(source, "application/xml");
  }
  const relationships = await xml("ppt/_rels/presentation.xml.rels");
  const files = new Map(
    Array.from(
      relationships.getElementsByTagNameNS("*", "Relationship"),
      (node) => [node.getAttribute("Id"), node.getAttribute("Target")] as const,
    ),
  );
  const deck = await xml("ppt/presentation.xml");
  const slides: string[][] = [];
  for (const id of Array.from(deck.getElementsByTagNameNS("*", "sldId"))) {
    const path = files.get(id.getAttribute("r:id"));
    if (!path) continue;
    const slide = await xml(path.startsWith("/") ? path.slice(1) : "ppt/" + path);
    const paragraphs = Array.from(slide.getElementsByTagNameNS("*", "p"), (paragraph) =>
      Array.from(paragraph.getElementsByTagNameNS("*", "t"), (run) => run.textContent).join(""),
    ).filter(Boolean);
    slides.push(paragraphs);
  }
  if (!slides.some((slide) => slide.length)) throw new Error("No slide text");
  return slides;
}

export async function parseOffice(kind: OfficeKind, buffer: ArrayBuffer): Promise<OfficePreview> {
  const zipped = checkArchive(buffer);
  if (kind === "docx") {
    if (!zipped) throw new Error("Invalid Word archive");
    // The Node entry point expects a path or Buffer. Web previews always supply an ArrayBuffer.
    const { default: mammoth } = await import("mammoth/mammoth.browser.js");
    const { value } = await mammoth.convertToHtml({ arrayBuffer: buffer });
    if (value.length > 8 * 1024 * 1024) throw new Error("Document too large");
    return { kind, html: value, legacyReport: zipped.legacyReport };
  }
  if (kind === "slides") return { kind, slides: await slideContents(buffer) };
  const XLSX = await import("xlsx");
  const binary = zipped !== null || new Uint8Array(buffer)[0] === 0xd0;
  const book = binary
    ? XLSX.read(buffer, { type: "array", sheetRows: 10001 })
    : XLSX.read(new TextDecoder().decode(buffer), { type: "string", raw: true, sheetRows: 10001 });
  if (!book.SheetNames.length) throw new Error("Empty workbook");
  let remaining = 400000;
  let clipped = book.SheetNames.length > 32;
  const sheets = book.SheetNames.slice(0, 32).map((name) => {
    const sheet = book.Sheets[name];
    const range = XLSX.utils.decode_range(sheet["!ref"] || "A1");
    const width = Math.min(range.e.c - range.s.c + 1, 128);
    const height = Math.min(range.e.r - range.s.r + 1, Math.floor(remaining / width));
    remaining -= width * height;
    if (sheet["!fullref"] || width + range.s.c <= range.e.c || height + range.s.r <= range.e.r)
      clipped = true;
    const rows = height
      ? XLSX.utils.sheet_to_json<string[]>(sheet, {
          header: 1,
          raw: false,
          defval: "",
          range: { s: range.s, e: { r: range.s.r + height - 1, c: range.s.c + width - 1 } },
        })
      : [];
    return { name, rows };
  });
  return { kind, sheets, clipped };
}
