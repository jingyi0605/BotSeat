//! Pure Rust zero-C-dependency read-only SQLite 3 database file reader (`FP-095`).
//!
//! Strictly implements the official SQLite 3 file format (header, `sqlite_master` table schema
//! parsing, table B-Tree interior `0x05` / leaf `0x0D` traversal, overflow page chains, varint
//! & record serial-type decoding) so Chrome `Cookies` SQLite files can be read safely on
//! macOS/Windows/Linux without linking `libsqlite3` or locking Chrome's live database.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";

#[derive(Debug, Clone, PartialEq)]
pub enum SqliteValue {
    Null,
    Integer(i64),
    Float(f64),
    Blob(Vec<u8>),
    Text(String),
}

impl SqliteValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Integer(v) => Some(*v),
            Self::Text(s) => s.trim().parse::<i64>().ok(),
            _ => None,
        }
    }

    pub fn as_blob(&self) -> Option<&[u8]> {
        match self {
            Self::Blob(b) => Some(b.as_slice()),
            Self::Text(s) => Some(s.as_bytes()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
struct TableSchema {
    root_page: u32,
    columns: Vec<String>,
}

/// Read-only in-memory snapshot of a SQLite 3 database file.
pub struct ReadonlySqliteDb {
    data: Vec<u8>,
    page_size: usize,
    usable_size: usize,
    tables: HashMap<String, TableSchema>,
}

impl ReadonlySqliteDb {
    pub fn open(path: &Path) -> Result<Self, String> {
        let data = fs::read(path).map_err(|e| format!("Failed to read SQLite file: {e}"))?;
        Self::from_bytes(data)
    }

    pub fn from_bytes(data: Vec<u8>) -> Result<Self, String> {
        if data.len() < 100 || &data[0..16] != SQLITE_MAGIC {
            return Err("Not a valid SQLite 3 database file".to_owned());
        }
        let raw_ps = u16::from_be_bytes([data[16], data[17]]);
        let page_size = if raw_ps == 1 {
            65_536usize
        } else {
            usize::from(raw_ps)
        };
        if page_size < 512 || !page_size.is_power_of_two() {
            return Err(format!("Invalid SQLite page size {page_size}"));
        }
        let reserved = usize::from(data[20]);
        if reserved >= page_size {
            return Err("Invalid SQLite reserved page space".to_owned());
        }
        let usable_size = page_size - reserved;

        let mut db = Self {
            data,
            page_size,
            usable_size,
            tables: HashMap::new(),
        };

        // Parse `sqlite_master` rooted at page 1
        let schema_rows = db.read_table_records(1)?;
        for row in schema_rows {
            if row.len() < 5 {
                continue;
            }
            let obj_type = row[0].as_str().unwrap_or("");
            let tbl_name = row[2].as_str().unwrap_or("");
            let root_page = row[3].as_i64().unwrap_or(0);
            let create_sql = row[4].as_str().unwrap_or("");
            if obj_type == "table" && root_page > 0 && !tbl_name.is_empty() {
                let columns = parse_create_table_columns(create_sql);
                db.tables.insert(
                    tbl_name.to_ascii_lowercase(),
                    TableSchema {
                        root_page: root_page as u32,
                        columns,
                    },
                );
            }
        }

        Ok(db)
    }

    /// Return all rows of `table_name` mapped by lowercase column name.
    pub fn read_table_rows(
        &self,
        table_name: &str,
    ) -> Result<Vec<HashMap<String, SqliteValue>>, String> {
        let Some(schema) = self.tables.get(&table_name.to_ascii_lowercase()) else {
            return Err(format!("Table '{table_name}' not found in SQLite database"));
        };
        let raw_rows = self.read_table_records(schema.root_page)?;
        let mut out = Vec::with_capacity(raw_rows.len());
        for vals in raw_rows {
            let mut map = HashMap::with_capacity(schema.columns.len());
            for (i, col) in schema.columns.iter().enumerate() {
                let v = vals.get(i).cloned().unwrap_or(SqliteValue::Null);
                map.insert(col.clone(), v);
            }
            out.push(map);
        }
        Ok(out)
    }

    fn page_slice(&self, page_no: u32) -> Result<&[u8], String> {
        if page_no == 0 {
            return Err("Invalid SQLite page number 0".to_owned());
        }
        let start = (page_no as usize - 1)
            .checked_mul(self.page_size)
            .ok_or_else(|| "Page offset overflow".to_owned())?;
        let end = start
            .checked_add(self.page_size)
            .ok_or_else(|| "Page end overflow".to_owned())?;
        if end > self.data.len() {
            return Err(format!("SQLite page {page_no} out of file bounds"));
        }
        Ok(&self.data[start..end])
    }

    fn read_table_records(&self, root_page: u32) -> Result<Vec<Vec<SqliteValue>>, String> {
        let mut out = Vec::new();
        self.visit_table_page(root_page, 0, &mut out)?;
        Ok(out)
    }

    fn visit_table_page(
        &self,
        page_no: u32,
        depth: usize,
        out: &mut Vec<Vec<SqliteValue>>,
    ) -> Result<(), String> {
        if depth > 64 {
            return Err("SQLite B-tree depth exceeded safety ceiling".to_owned());
        }
        let page = self.page_slice(page_no)?;
        let header_off = if page_no == 1 { 100usize } else { 0usize };
        if header_off + 8 > page.len() {
            return Err("Truncated SQLite B-tree page header".to_owned());
        }
        let page_type = page[header_off];
        let cell_count = usize::from(u16::from_be_bytes([
            page[header_off + 3],
            page[header_off + 4],
        ]));

        match page_type {
            // Table B-Tree Interior Page
            0x05 => {
                if header_off + 12 > page.len() {
                    return Err("Truncated interior B-tree page header".to_owned());
                }
                let right_most = u32::from_be_bytes([
                    page[header_off + 8],
                    page[header_off + 9],
                    page[header_off + 10],
                    page[header_off + 11],
                ]);
                let ptr_base = header_off + 12;
                for i in 0..cell_count {
                    let p_off = ptr_base + i * 2;
                    if p_off + 2 > page.len() {
                        return Err("Truncated interior cell pointer array".to_owned());
                    }
                    let cell_off = usize::from(u16::from_be_bytes([page[p_off], page[p_off + 1]]));
                    if cell_off + 4 > page.len() {
                        return Err("Truncated interior cell".to_owned());
                    }
                    let left_child = u32::from_be_bytes([
                        page[cell_off],
                        page[cell_off + 1],
                        page[cell_off + 2],
                        page[cell_off + 3],
                    ]);
                    self.visit_table_page(left_child, depth + 1, out)?;
                }
                self.visit_table_page(right_most, depth + 1, out)?;
                Ok(())
            }
            // Table B-Tree Leaf Page
            0x0D => {
                let ptr_base = header_off + 8;
                for i in 0..cell_count {
                    let p_off = ptr_base + i * 2;
                    if p_off + 2 > page.len() {
                        return Err("Truncated leaf cell pointer array".to_owned());
                    }
                    let cell_off = usize::from(u16::from_be_bytes([page[p_off], page[p_off + 1]]));
                    if cell_off >= page.len() {
                        return Err("Leaf cell offset out of bounds".to_owned());
                    }
                    let (payload_len_u64, n1) = read_varint(&page[cell_off..])?;
                    let (_rowid, n2) = read_varint(&page[cell_off + n1..])?;
                    let payload_start = cell_off + n1 + n2;
                    let payload_len = usize::try_from(payload_len_u64)
                        .map_err(|_| "Record payload length overflow".to_owned())?;
                    let payload = self.assemble_leaf_payload(page, payload_start, payload_len)?;
                    let record = decode_sqlite_record(&payload)?;
                    out.push(record);
                }
                Ok(())
            }
            other => Err(format!(
                "Unexpected SQLite table B-tree page type 0x{other:02x}"
            )),
        }
    }

    fn assemble_leaf_payload(
        &self,
        page: &[u8],
        payload_start: usize,
        payload_len: usize,
    ) -> Result<Vec<u8>, String> {
        let u = self.usable_size;
        let x = u.saturating_sub(35);
        if payload_len <= x {
            let end = payload_start
                .checked_add(payload_len)
                .ok_or_else(|| "Payload end overflow".to_owned())?;
            if end > page.len() {
                return Err("Inline leaf payload exceeds page size".to_owned());
            }
            return Ok(page[payload_start..end].to_vec());
        }

        // SQLite overflow formula for table leaf B-tree cells:
        let m = ((u.saturating_sub(12)) * 32 / 255).saturating_sub(23);
        let k = m + ((payload_len - m) % (u.saturating_sub(4)));
        let local_len = if k <= x { k } else { m };

        if payload_start + local_len + 4 > page.len() {
            return Err("Overflow leaf payload header out of bounds".to_owned());
        }
        let mut out = Vec::with_capacity(payload_len);
        out.extend_from_slice(&page[payload_start..payload_start + local_len]);
        let ptr_off = payload_start + local_len;
        let mut next_page = u32::from_be_bytes([
            page[ptr_off],
            page[ptr_off + 1],
            page[ptr_off + 2],
            page[ptr_off + 3],
        ]);

        let mut hops = 0usize;
        while out.len() < payload_len && next_page != 0 {
            hops += 1;
            if hops > 4096 {
                return Err("Overflow page chain exceeded safety limit".to_owned());
            }
            let ov = self.page_slice(next_page)?;
            let next = u32::from_be_bytes([ov[0], ov[1], ov[2], ov[3]]);
            let remaining = payload_len - out.len();
            let take = remaining.min(u.saturating_sub(4));
            out.extend_from_slice(&ov[4..4 + take]);
            next_page = next;
        }
        if out.len() != payload_len {
            return Err("Truncated SQLite overflow payload".to_owned());
        }
        Ok(out)
    }
}

fn read_varint(buf: &[u8]) -> Result<(u64, usize), String> {
    let mut val = 0u64;
    for (i, &b) in buf.iter().take(9).enumerate() {
        if i == 8 {
            val = (val << 8) | u64::from(b);
            return Ok((val, 9));
        }
        val = (val << 7) | u64::from(b & 0x7F);
        if (b & 0x80) == 0 {
            return Ok((val, i + 1));
        }
    }
    Err("Truncated SQLite varint".to_owned())
}

fn decode_sqlite_record(payload: &[u8]) -> Result<Vec<SqliteValue>, String> {
    let (hdr_len_u64, mut hdr_pos) = read_varint(payload)?;
    let hdr_len =
        usize::try_from(hdr_len_u64).map_err(|_| "Record header length overflow".to_owned())?;
    if hdr_len > payload.len() {
        return Err("Record header exceeds payload length".to_owned());
    }

    let mut serial_types = Vec::new();
    while hdr_pos < hdr_len {
        let (st, n) = read_varint(&payload[hdr_pos..hdr_len])?;
        serial_types.push(st);
        hdr_pos += n;
    }

    let mut body_pos = hdr_len;
    let mut values = Vec::with_capacity(serial_types.len());
    for st in serial_types {
        match st {
            0 => values.push(SqliteValue::Null),
            1 => {
                ensure_avail(payload, body_pos, 1)?;
                values.push(SqliteValue::Integer(i64::from(payload[body_pos] as i8)));
                body_pos += 1;
            }
            2 => {
                ensure_avail(payload, body_pos, 2)?;
                let v = i16::from_be_bytes([payload[body_pos], payload[body_pos + 1]]);
                values.push(SqliteValue::Integer(i64::from(v)));
                body_pos += 2;
            }
            3 => {
                ensure_avail(payload, body_pos, 3)?;
                let v = sign_extend_be(&payload[body_pos..body_pos + 3]);
                values.push(SqliteValue::Integer(v));
                body_pos += 3;
            }
            4 => {
                ensure_avail(payload, body_pos, 4)?;
                let v = i32::from_be_bytes([
                    payload[body_pos],
                    payload[body_pos + 1],
                    payload[body_pos + 2],
                    payload[body_pos + 3],
                ]);
                values.push(SqliteValue::Integer(i64::from(v)));
                body_pos += 4;
            }
            5 => {
                ensure_avail(payload, body_pos, 6)?;
                let v = sign_extend_be(&payload[body_pos..body_pos + 6]);
                values.push(SqliteValue::Integer(v));
                body_pos += 6;
            }
            6 => {
                ensure_avail(payload, body_pos, 8)?;
                let mut arr = [0u8; 8];
                arr.copy_from_slice(&payload[body_pos..body_pos + 8]);
                values.push(SqliteValue::Integer(i64::from_be_bytes(arr)));
                body_pos += 8;
            }
            7 => {
                ensure_avail(payload, body_pos, 8)?;
                let mut arr = [0u8; 8];
                arr.copy_from_slice(&payload[body_pos..body_pos + 8]);
                values.push(SqliteValue::Float(f64::from_be_bytes(arr)));
                body_pos += 8;
            }
            8 => values.push(SqliteValue::Integer(0)),
            9 => values.push(SqliteValue::Integer(1)),
            10 | 11 => values.push(SqliteValue::Null),
            n if n >= 12 && n % 2 == 0 => {
                let len = ((n - 12) / 2) as usize;
                ensure_avail(payload, body_pos, len)?;
                values.push(SqliteValue::Blob(
                    payload[body_pos..body_pos + len].to_vec(),
                ));
                body_pos += len;
            }
            n => {
                let len = ((n - 13) / 2) as usize;
                ensure_avail(payload, body_pos, len)?;
                let s = String::from_utf8_lossy(&payload[body_pos..body_pos + len]).into_owned();
                values.push(SqliteValue::Text(s));
                body_pos += len;
            }
        }
    }
    Ok(values)
}

fn ensure_avail(buf: &[u8], pos: usize, need: usize) -> Result<(), String> {
    if pos.checked_add(need).is_none_or(|end| end > buf.len()) {
        return Err("Truncated SQLite record field".to_owned());
    }
    Ok(())
}

fn sign_extend_be(bytes: &[u8]) -> i64 {
    let neg = !bytes.is_empty() && (bytes[0] & 0x80) != 0;
    let mut acc: u64 = if neg { u64::MAX } else { 0 };
    for &b in bytes {
        acc = (acc << 8) | u64::from(b);
    }
    acc as i64
}

/// Extract ordered lowercase column names from a `CREATE TABLE ... (col1 ..., col2 ...)` SQL string.
fn parse_create_table_columns(sql: &str) -> Vec<String> {
    let Some(open_idx) = sql.find('(') else {
        return Vec::new();
    };
    let Some(close_idx) = sql.rfind(')') else {
        return Vec::new();
    };
    if close_idx <= open_idx {
        return Vec::new();
    }
    let body = &sql[open_idx + 1..close_idx];

    let mut defs = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    let mut in_quote: Option<char> = None;

    for ch in body.chars() {
        if let Some(q) = in_quote {
            cur.push(ch);
            if ch == q {
                in_quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' | '`' => {
                in_quote = Some(ch);
                cur.push(ch);
            }
            '(' => {
                depth += 1;
                cur.push(ch);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                cur.push(ch);
            }
            ',' if depth == 0 => {
                defs.push(std::mem::take(&mut cur));
            }
            _ => cur.push(ch),
        }
    }
    if !cur.trim().is_empty() {
        defs.push(cur);
    }

    let mut cols = Vec::new();
    for def in defs {
        let trimmed = def.trim();
        if trimmed.is_empty() {
            continue;
        }
        let first_word = extract_first_identifier(trimmed);
        let upper = first_word.to_ascii_uppercase();
        if matches!(
            upper.as_str(),
            "PRIMARY" | "UNIQUE" | "FOREIGN" | "CHECK" | "CONSTRAINT"
        ) {
            continue;
        }
        if !first_word.is_empty() {
            cols.push(first_word.to_ascii_lowercase());
        }
    }
    cols
}

fn extract_first_identifier(s: &str) -> String {
    let trimmed = s.trim();
    if let Some(first) = trimmed.chars().next()
        && matches!(first, '"' | '`' | '[')
    {
        let end_char = if first == '[' { ']' } else { first };
        if let Some(end) = trimmed[1..].find(end_char) {
            return trimmed[1..1 + end].to_owned();
        }
    }
    trimmed
        .split(|c: char| c.is_whitespace() || c == '(' || c == ',')
        .next()
        .unwrap_or("")
        .to_owned()
}
