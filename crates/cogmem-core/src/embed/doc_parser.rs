//! 纯 Rust 文档解析（SPEC §3.1.2）：
//! - `.md`/`.markdown` → `pulldown-cmark`（标题树分节）
//! - `.txt` → 原文分块
//! - `.csv` → RFC4180 引号解析 → 制表文本（手写最小实现，不新增依赖）
//! - `.docx` → `zip + quick-xml`（`word/document.xml` 段落 + 表格行列结构）
//! - `.pptx` → `zip + quick-xml`（`ppt/slides/slideN.xml` 逐页段落，与 docx 同一机器）
//! - `.xlsx/.xls/.ods` → `calamine`（逐 sheet 制表文本）
//! - `.pdf` → 拒绝（需解析服务 VLM API 或远端 Docling/MinerU，Zero-LLM 底座不做）
//!
//! 文本解码（[`decode_text`]）：BOM 优先 → UTF-8 严格检测 → GB18030 兜底。
//! 中文企业导出的 txt/csv 大量是 GBK/GB2312（GB18030 的真子集），
//! `from_utf8_lossy` 会产生乱码并污染 sha 去重与 BM25 索引。
//!
//! 输出统一为 `DocChunk { title, text }`，由 `doc_ingest` 落档为
//! `trust_tier='untrusted_corpus'` 的语义记忆（外部语料强制标不可信，防指令注入）。

use serde::Serialize;

use crate::error::{CogMemError, Result};

/// 单块字符上限（超出按行边界再切；表格续块重复表头行）。
pub const MAX_CHUNK_CHARS: usize = 2000;

#[derive(Debug, Clone, Serialize)]
pub struct DocChunk {
    pub title: String,
    pub text: String,
}

pub fn parse_document(filename: &str, bytes: &[u8]) -> Result<Vec<DocChunk>> {
    let ext = filename
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "md" | "markdown" => {
            let text = markdown_to_text(&decode_text(bytes));
            Ok(split_sections(&text, filename))
        }
        "txt" => Ok(split_sections(&decode_text(bytes), filename)),
        "csv" => Ok(split_sections(&parse_csv(bytes)?, filename)),
        "docx" => Ok(split_sections(&parse_docx(bytes)?, filename)),
        "pptx" => parse_pptx(bytes),
        "xlsx" | "xls" | "ods" => parse_spreadsheet(bytes, &ext),
        "pdf" => Err(CogMemError::Invalid(
            "PDF ingestion requires a configured parser service (Docling/MinerU) or VLM; convert to md/docx/xlsx first"
                .into(),
        )),
        other => Err(CogMemError::Invalid(format!(
            "unsupported document type '.{other}' (md/txt/csv/docx/pptx/xlsx/xls/ods)"
        ))),
    }
}

/// 字节流 → 文本：BOM 优先；无 BOM 时 UTF-8 严格检测；失败 → GB18030 兜底
/// （覆盖 GBK/GB2312；两者是 GB18030 子集，误判率对纯文本极低）。
fn decode_text(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE][..]) {
        let (s, _, _) = encoding_rs::UTF_16LE.decode(rest);
        return s.into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF][..]) {
        let (s, _, _) = encoding_rs::UTF_16BE.decode(rest);
        return s.into_owned();
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let (s, _, _) = encoding_rs::GB18030.decode(bytes);
    s.into_owned()
}

// ── Markdown：标题树 → 带 "## 标题" 行的纯文本 ─────────────────────────

fn markdown_to_text(src: &str) -> String {
    use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
    let mut out = String::new();
    let mut title = String::new();
    let mut in_heading = false;
    for ev in Parser::new_ext(src, Options::empty()) {
        match ev {
            Event::Start(Tag::Heading { .. }) => {
                in_heading = true;
                title.clear();
            }
            Event::End(TagEnd::Heading(_)) => {
                in_heading = false;
                let t = title.trim();
                if !t.is_empty() {
                    out.push_str("\n\n## ");
                    out.push_str(t);
                    out.push('\n');
                }
            }
            Event::Text(t) | Event::Code(t) | Event::InlineMath(t) | Event::DisplayMath(t) => {
                if in_heading {
                    title.push_str(&t);
                } else {
                    out.push_str(&t);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if !in_heading {
                    out.push('\n');
                }
            }
            _ => {}
        }
    }
    out
}

// ── CSV：最小 RFC4180 → 制表文本 ───────────────────────────────────────

/// 双引号转义（`""` → `"`）；字段可含逗号/换行；单元格内 \t 与换行折叠为
/// 空格保持一行一记录；CRLF 兼容；全空行跳过。
fn parse_csv(bytes: &[u8]) -> Result<String> {
    let text = decode_text(bytes);
    let mut out = String::new();
    let mut field = String::new();
    let mut row: Vec<String> = Vec::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            match c {
                '"' => {
                    if chars.peek() == Some(&'"') {
                        field.push('"');
                        chars.next();
                    } else {
                        in_quotes = false;
                    }
                }
                _ => field.push(c),
            }
        } else {
            match c {
                '"' if field.is_empty() => in_quotes = true,
                ',' => row.push(std::mem::take(&mut field)),
                '\r' => {}
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    flush_csv_row(&mut out, &mut row);
                }
                _ => field.push(c),
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        flush_csv_row(&mut out, &mut row);
    }
    Ok(out)
}

fn flush_csv_row(out: &mut String, row: &mut Vec<String>) {
    if row.iter().all(|c| c.trim().is_empty()) {
        row.clear();
        return;
    }
    let cells: Vec<String> = row
        .iter()
        .map(|c| {
            c.replace('\t', " ")
                .replace("\r\n", " ")
                .replace(['\n', '\r'], " ")
                .trim()
                .to_string()
        })
        .collect();
    out.push_str(&cells.join("\t"));
    out.push('\n');
    row.clear();
}

// ── DOCX：zip → word/document.xml → 段落 + 表格结构文本 ────────────────

fn parse_docx(bytes: &[u8]) -> Result<String> {
    let xml = read_zip_entry(bytes, "docx", |name| name == "word/document.xml")?
        .ok_or_else(|| {
            CogMemError::Invalid(
                "docx: word/document.xml missing (not a valid Office Open XML document)".into(),
            )
        })?;
    let styles = docx_heading_styles(bytes);
    Ok(extract_ooxml_text(&xml, b"p", b"t", HeadingMode::Docx(&styles)))
}

// ── PPTX：zip → ppt/slides/slideN.xml 按编号排序 → 逐页文本 ────────────

fn parse_pptx(bytes: &[u8]) -> Result<Vec<DocChunk>> {
    use std::io::Read;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| CogMemError::Invalid(format!("pptx zip open failed: {e}")))?;
    let mut slides: Vec<(u64, String)> = Vec::new();
    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|e| CogMemError::Invalid(format!("pptx zip entry failed: {e}")))?;
        let name = file.name().to_string();
        // 只取幻灯片本体；notesSlides/slideLayouts/slideMasters 排除
        if !name.starts_with("ppt/slides/slide") || !name.ends_with(".xml") {
            continue;
        }
        let num: u64 = name["ppt/slides/slide".len()..name.len() - 4]
            .parse()
            .unwrap_or(0);
        let mut xml = String::new();
        file.read_to_string(&mut xml)
            .map_err(|e| CogMemError::Invalid(format!("pptx xml read failed: {e}")))?;
        slides.push((num, xml));
    }
    if slides.is_empty() {
        return Err(CogMemError::Invalid(
            "pptx: no ppt/slides/slideN.xml (not a valid PowerPoint document)".into(),
        ));
    }
    slides.sort_by_key(|(n, _)| *n);
    Ok(slides
        .into_iter()
        .map(|(n, xml)| DocChunk {
            title: format!("slide:{n}"),
            text: extract_ooxml_text(&xml, b"p", b"t", HeadingMode::Pptx),
        })
        .collect())
}

/// 读 zip 中第一个满足谓词的条目内容。
fn read_zip_entry(
    bytes: &[u8],
    kind: &str,
    want: impl Fn(&str) -> bool,
) -> Result<Option<String>> {
    use std::io::Read;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| CogMemError::Invalid(format!("{kind} zip open failed: {e}")))?;
    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|e| CogMemError::Invalid(format!("{kind} zip entry failed: {e}")))?;
        if want(file.name()) {
            let mut s = String::new();
            file.read_to_string(&mut s)
                .map_err(|e| CogMemError::Invalid(format!("{kind} xml read failed: {e}")))?;
            return Ok(Some(s));
        }
    }
    Ok(None)
}

// ── 标题识别（PRD P0「保留完整章节树」）：docx 样式映射 / pptx 占位符 ────
//
// 中间格式的分节约定是 "## " 行（split_sections 认它，md 路径的
// markdown_to_text 已映射到此约定）。OOXML 的标题语义走另一套机制，
// 这里把它们接到同一约定上：docx 认段落样式（pStyle → styles.xml 的
// "heading N"），pptx 认 title/ctrTitle 占位符形状。

/// 段落级标题信号源。
#[derive(Clone, Copy)]
enum HeadingMode<'a> {
    /// 不做检测（兼容模式；表格结构测试直调用——lib 构建无生产构造点）。
    #[cfg_attr(not(test), allow(dead_code))]
    Off,
    /// docx：w:pStyle 值 → 级别（styles.xml 映射 + styleId 形态兜底）。
    Docx(&'a std::collections::HashMap<String, u8>),
    /// pptx：title/ctrTitle 占位符形状内的段落 → 级别 1。
    Pptx,
}

/// "heading 1".."heading 9" → 级别（大小写与空白不敏感，也吃 "Heading1"
/// 这种 styleId 形态）。内置样式名与 UI 语言无关（中文版 Word 文件内
/// 仍是 "heading N"），故不依赖本地化。
fn parse_heading_name(name: &str) -> Option<u8> {
    let rest = name
        .trim()
        .to_ascii_lowercase()
        .strip_prefix("heading")?
        .trim_start()
        .to_string();
    match rest.chars().next() {
        Some(c) if ('1'..='9').contains(&c) => Some(c as u8 - b'0'),
        _ => None,
    }
}

/// styles.xml → styleId → 标题级别。文件缺失/坏 XML = 空表（调用方有
/// styleId 形态兜底，标题识别不依赖该文件在位）。
fn docx_heading_styles(bytes: &[u8]) -> std::collections::HashMap<String, u8> {
    use quick_xml::events::Event as XEvent;
    let mut map = std::collections::HashMap::new();
    let Ok(Some(xml)) = read_zip_entry(bytes, "docx", |name| name == "word/styles.xml") else {
        return map;
    };
    let mut reader = quick_xml::Reader::from_str(&xml);
    let mut cur_style_id: Option<String> = None;
    loop {
        match reader.read_event() {
            Ok(XEvent::Start(e)) if e.local_name().as_ref() == b"style" => {
                cur_style_id = e
                    .attributes()
                    .flatten()
                    .find(|a| a.key.local_name().as_ref() == b"styleId")
                    .and_then(|a| a.unescape_value().ok())
                    .map(|v| v.into_owned());
            }
            Ok(XEvent::Start(e)) if e.local_name().as_ref() == b"name" => {
                let val = e
                    .attributes()
                    .flatten()
                    .find(|a| a.key.local_name().as_ref() == b"val")
                    .and_then(|a| a.unescape_value().ok());
                if let (Some(sid), Some(v)) = (cur_style_id.clone(), val) {
                    if let Some(level) = parse_heading_name(&v) {
                        map.insert(sid, level);
                    }
                }
            }
            Ok(XEvent::Eof) => break,
            Ok(_) => {}
            // 容错：坏 XML 保留已解析部分
            Err(_) => break,
        }
    }
    map
}

/// styleId → 级别：先查 styles.xml 映射，未命中再走 styleId 形态兜底。
fn resolve_docx_heading(style_id: &str, map: &std::collections::HashMap<String, u8>) -> Option<u8> {
    map.get(style_id).copied().or_else(|| parse_heading_name(style_id))
}

/// 读元素属性值（按局部名，如 `w:val` → "val"）。
fn attr_value(e: &quick_xml::events::BytesStart, key: &[u8]) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == key)
        .and_then(|a| a.unescape_value().ok())
        .map(|v| v.into_owned())
}

/// OOXML 文本抽取（docx/pptx 共用；w:p/a:p 与 w:t/a:t 局部名相同）：
/// - 段落（para）换行分隔；
/// - 表格保行列结构（PRD P0「保留表格行」）：`tr` 起新行、`tc` 以 \t 分隔
///   （空单元格也占位）、单元格内多段落以空格连接；
/// - 标题段落以 "## " 前缀接入分节约定（表格内不加——保护行结构）；
/// - 表格外的段落行为与历史一致。
fn extract_ooxml_text(xml: &str, para: &[u8], text: &[u8], headings: HeadingMode) -> String {
    use quick_xml::events::Event as XEvent;
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut out = String::new();
    let mut in_text = false;
    let mut tbl_depth = 0usize;
    let mut at_line_start = true;
    let mut cell_in_row = false;
    // 标题状态：当前形状的占位符类型（pptx）、当前段落的标题级别、
    // 段落是否已出文本（"## " 前缀只加一次）。
    let mut current_ph: Option<String> = None;
    let mut para_heading: Option<u8> = None;
    let mut para_has_text = false;
    loop {
        match reader.read_event() {
            Ok(XEvent::Start(e)) => {
                let n = e.local_name();
                if n.as_ref() == b"tbl" {
                    tbl_depth += 1;
                } else if n.as_ref() == b"sp" {
                    current_ph = None; // 新形状：占位符类型不跨形状
                } else if n.as_ref() == b"ph" {
                    current_ph = attr_value(&e, b"type");
                } else if n.as_ref() == text {
                    in_text = true;
                } else if n.as_ref() == para {
                    para_heading = None;
                    para_has_text = false;
                    if tbl_depth == 0 {
                        if !at_line_start {
                            out.push('\n');
                        }
                        at_line_start = true;
                    } else if !at_line_start && !out.ends_with('\t') && !out.ends_with('\n') {
                        out.push(' '); // 单元格内多段落：空格连接
                    }
                    if let HeadingMode::Pptx = headings {
                        if matches!(current_ph.as_deref(), Some("title") | Some("ctrTitle")) {
                            para_heading = Some(1);
                        }
                    }
                } else if n.as_ref() == b"pStyle" {
                    // pStyle 是 docx 专有局部名，pptx/Off 模式下不会出现
                    if let HeadingMode::Docx(map) = headings {
                        if let Some(v) = attr_value(&e, b"val") {
                            if let Some(level) = resolve_docx_heading(&v, map) {
                                para_heading = Some(level);
                            }
                        }
                    }
                } else if tbl_depth > 0 && n.as_ref() == b"tr" {
                    if !at_line_start {
                        out.push('\n');
                    }
                    at_line_start = true;
                    cell_in_row = false;
                } else if tbl_depth > 0 && n.as_ref() == b"tc" {
                    if cell_in_row {
                        out.push('\t');
                    }
                    cell_in_row = true;
                    at_line_start = false;
                }
            }
            // 自闭合元素（quick-xml 发 Empty 而非 Start/End）：两个标题信号
            // 惯例自闭合（<w:pStyle w:val="…"/>、<p:ph type="…"/>）。文本元素
            // 不参与——<w:t/> 无 End 事件，进 in_text 状态机会失衡。
            Ok(XEvent::Empty(e)) => {
                let n = e.local_name();
                if n.as_ref() == b"pStyle" {
                    if let HeadingMode::Docx(map) = headings {
                        if let Some(v) = attr_value(&e, b"val") {
                            if let Some(level) = resolve_docx_heading(&v, map) {
                                para_heading = Some(level);
                            }
                        }
                    }
                } else if n.as_ref() == b"ph" {
                    current_ph = attr_value(&e, b"type");
                }
            }
            Ok(XEvent::End(e)) => {
                let n = e.local_name();
                if n.as_ref() == b"tbl" {
                    tbl_depth = tbl_depth.saturating_sub(1);
                    if tbl_depth == 0 && !at_line_start {
                        out.push('\n');
                        at_line_start = true;
                    }
                } else if n.as_ref() == text {
                    in_text = false;
                }
            }
            Ok(XEvent::Text(t)) if in_text => {
                if !para_has_text {
                    para_has_text = true;
                    // 标题段落：首个文本字符前加 "## "（表格内不加）。
                    // 空标题段落无文本事件，自然不产生悬空 "## " 行。
                    if tbl_depth == 0 && para_heading.is_some() {
                        out.push_str("## ");
                    }
                }
                out.push_str(&t.unescape().unwrap_or_default());
                at_line_start = false;
            }
            Ok(XEvent::Eof) => break,
            Ok(_) => {}
            // 容错：坏 XML 保留已抽取部分（语料本就走 untrusted 通道，不整篇拒绝）
            Err(_) => return out,
        }
    }
    out
}

// ── 电子表格：逐 sheet 制表文本 ─────────────────────────────────────────

fn parse_spreadsheet(bytes: &[u8], ext: &str) -> Result<Vec<DocChunk>> {
    use calamine::Reader as _;
    let mut workbook: calamine::Xlsx<std::io::Cursor<&[u8]>> =
        calamine::open_workbook_from_rs(std::io::Cursor::new(bytes))
            .map_err(|e| CogMemError::Invalid(format!("{ext} open failed: {e}")))?;
    let names = workbook.sheet_names().to_vec();
    let mut chunks = Vec::new();
    for name in names {
        let range = workbook
            .worksheet_range(&name)
            .map_err(|e| CogMemError::Invalid(format!("sheet '{name}' read failed: {e}")))?;
        let mut text = String::new();
        for row in range.rows() {
            let cells: Vec<String> = row.iter().map(|c| format!("{c}")).collect();
            // 去尾部空单元格
            let mut trimmed = cells.as_slice();
            if let Some((last, rest)) = cells.split_last() {
                if last.trim().is_empty() {
                    trimmed = rest;
                }
            }
            text.push_str(&trimmed.join("\t"));
            text.push('\n');
        }
        // 大 sheet 分块（历史行为是整 sheet 一块）；表格续块由 split_sections
        // 的表头携带机制重复表头行，避免跨块丢列名。
        let mut sheet_chunks = split_sections(&text, &name);
        if sheet_chunks.is_empty() {
            continue;
        }
        for c in sheet_chunks.iter_mut() {
            c.title = format!("sheet:{name}");
        }
        chunks.append(&mut sheet_chunks);
    }
    Ok(chunks)
}

// ── 分块：按 "## 标题" 分节，超长再按行切；表格续块重复表头 ─────────────

fn split_sections(text: &str, filename: &str) -> Vec<DocChunk> {
    let mut chunks = Vec::new();
    let mut current_title = String::new();
    let mut current = String::new();
    // 表格头携带：制表文本被切断后，续块首行重复表头（防跨块丢列名）
    let mut carry: Option<String> = None;

    for line in text.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            flush(&mut chunks, &current_title, &current, filename);
            current_title = heading.trim().to_string();
            current.clear();
            carry = None; // 新节重新起表
            continue;
        }
        if current.is_empty() {
            if let Some(h) = &carry {
                if line.contains('\t') {
                    current.push_str(h);
                    current.push('\n');
                }
            }
        }
        current.push_str(line);
        current.push('\n');
        if current.chars().count() >= MAX_CHUNK_CHARS {
            carry = table_header_of(&current);
            flush(&mut chunks, &current_title, &current, filename);
            current.clear();
        }
    }
    flush(&mut chunks, &current_title, &current, filename);
    chunks
}

/// 表头判定（启发式）：≥2 行含 \t 且首条 \t 行在文本前部 → 该行作表头。
fn table_header_of(text: &str) -> Option<String> {
    let tab_lines: Vec<&str> = text.lines().filter(|l| l.contains('\t')).collect();
    if tab_lines.len() >= 2 && tab_lines[0].contains('\t') {
        Some(tab_lines[0].to_string())
    } else {
        None
    }
}

fn flush(chunks: &mut Vec<DocChunk>, title: &str, text: &str, filename: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let t = if title.is_empty() {
        filename.to_string()
    } else {
        title.to_string()
    };
    chunks.push(DocChunk { title: t, text: text.to_string() });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn markdown_heading_tree_splits_sections() {
        let md = "# 总标题\n\nintro 段\n\n## 第一章\n\n内容一\n\n## 第二章\n\n内容二\n";
        let chunks = parse_document("doc.md", md.as_bytes()).unwrap();
        assert!(chunks.iter().any(|c| c.title == "第一章" && c.text.contains("内容一")));
        assert!(chunks.iter().any(|c| c.title == "第二章" && c.text.contains("内容二")));
    }

    #[test]
    fn long_text_is_line_split() {
        let long = ("行内容超过上限需要被切分。\n").repeat(300); // > 2000 chars
        let chunks = parse_document("big.txt", long.as_bytes()).unwrap();
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|c| c.text.chars().count() <= MAX_CHUNK_CHARS + 1));
    }

    #[test]
    fn docx_paragraphs_extracted() {
        // 最小合法 docx：zip 内含 word/document.xml
        let buf = make_ooxml_zip(
            "word/document.xml",
            r##"<?xml version="1.0"?><w:document><w:body><w:p><w:r><w:t>第一段文本</w:t></w:r></w:p><w:p><w:r><w:t>第二段&amp;文本</w:t></w:r></w:p></w:body></w:document>"##,
        );
        let chunks = parse_document("doc.docx", &buf).unwrap();
        let joined = chunks.iter().map(|c| c.text.as_str()).collect::<Vec<_>>().join("\n");
        assert!(joined.contains("第一段文本"));
        assert!(joined.contains("第二段&文本"), "XML entity must be unescaped: {joined}");
    }

    /// PRD P0「保留表格行」：docx 表格 → 行以 \n 分隔、单元格以 \t 分隔，
    /// 空单元格占位。
    #[test]
    fn docx_table_rows_preserved() {
        let xml = r##"<w:document><w:body>
<w:tbl>
  <w:tr><w:tc><w:p><w:r><w:t>客户</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>税号</w:t></w:r></w:p></w:tc></w:tr>
  <w:tr><w:tc><w:p><w:r><w:t>鹅厂</w:t></w:r></w:p></w:tc><w:tc><w:p/></w:tc></w:tr>
</w:tbl>
<w:p><w:r><w:t>表后段落</w:t></w:r></w:p>
</w:body></w:document>"##;
        let text = extract_ooxml_text(xml, b"p", b"t", HeadingMode::Off);
        assert!(text.contains("客户\t税号"), "header row: {text:?}");
        assert!(text.contains("鹅厂\t"), "empty cell must keep tab placeholder: {text:?}");
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines.contains(&"表后段落"), "paragraph after table: {text:?}");
    }

    #[test]
    fn pptx_slides_extracted_in_order() {
        let mut buf = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            w.start_file("ppt/slides/slide2.xml", opts).unwrap();
            w.write_all(
                r#"<?xml version="1.0"?><p:sld><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>第二页内容</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
                    .as_bytes(),
            )
            .unwrap();
            w.start_file("ppt/slides/slide1.xml", opts).unwrap();
            w.write_all(
                r#"<?xml version="1.0"?><p:sld><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>第一页内容</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
                    .as_bytes(),
            )
            .unwrap();
            w.start_file("ppt/notesSlides/notesSlide1.xml", opts).unwrap();
            w.write_all("<notes>备注不算正文</notes>".as_bytes()).unwrap();
            w.finish().unwrap();
        }
        let chunks = parse_document("deck.pptx", &buf).unwrap();
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].title, "slide:1", "must sort by slide number");
        assert_eq!(chunks[1].title, "slide:2");
        assert!(chunks[0].text.contains("第一页内容"));
        assert!(!chunks.iter().any(|c| c.text.contains("备注")), "notesSlides excluded");
    }

    /// PRD P0「保留完整章节树」：docx 标题样式（styles.xml 映射）→ "## "
    /// 分节，章节标题成为 DocChunk 标题。
    #[test]
    fn docx_heading_styles_split_sections() {
        let doc = r##"<w:document><w:body>
<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>第一章</w:t></w:r></w:p>
<w:p><w:r><w:t>第一节正文内容。</w:t></w:r></w:p>
<w:p><w:pPr><w:pStyle w:val="Heading2"/></w:pPr><w:r><w:t>小节A</w:t></w:r></w:p>
<w:p><w:r><w:t>小节A正文。</w:t></w:r></w:p>
</w:body></w:document>"##;
        let styles = r##"<w:styles>
<w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/></w:style>
<w:style w:type="paragraph" w:styleId="Heading2"><w:name w:val="heading 2"/></w:style>
<w:style w:type="character" w:styleId="Strong"><w:name w:val="Strong Emphasis"/></w:style>
</w:styles>"##;
        let buf = make_multi_zip(&[("word/document.xml", doc), ("word/styles.xml", styles)]);
        let chunks = parse_document("doc.docx", &buf).unwrap();
        assert!(
            chunks
                .iter()
                .any(|c| c.title == "第一章" && c.text.contains("第一节正文内容。")),
            "chunks: {:?}",
            chunks.iter().map(|c| &c.title).collect::<Vec<_>>()
        );
        assert!(
            chunks
                .iter()
                .any(|c| c.title == "小节A" && c.text.contains("小节A正文。"))
        );
    }

    /// styles.xml 缺失时按 styleId 形态兜底（"heading3" 大小写不敏感）。
    #[test]
    fn docx_heading_fallback_without_styles_xml() {
        let doc = r##"<w:document><w:body>
<w:p><w:pPr><w:pStyle w:val="heading3"/></w:pPr><w:r><w:t>三级标题</w:t></w:r></w:p>
<w:p><w:r><w:t>正文内容。</w:t></w:r></w:p>
</w:body></w:document>"##;
        let buf = make_ooxml_zip("word/document.xml", doc); // 无 styles.xml
        let chunks = parse_document("doc.docx", &buf).unwrap();
        assert!(chunks.iter().any(|c| c.title == "三级标题"), "chunks: {chunks:?}");
    }

    /// 非标题样式（如正文样式）不得产生分节。
    #[test]
    fn docx_non_heading_style_stays_flat() {
        let doc = r##"<w:document><w:body>
<w:p><w:pPr><w:pStyle w:val="BodyText"/></w:pPr><w:r><w:t>普通段落</w:t></w:r></w:p>
</w:body></w:document>"##;
        let styles = r##"<w:styles>
<w:style w:type="paragraph" w:styleId="BodyText"><w:name w:val="Body Text"/></w:style>
</w:styles>"##;
        let buf = make_multi_zip(&[("word/document.xml", doc), ("word/styles.xml", styles)]);
        let text = parse_docx(&buf).unwrap();
        assert!(!text.contains("## "), "non-heading style must not split: {text:?}");
    }

    /// pptx：title/ctrTitle 占位符 → "## " 标题；body 占位符与普通形状不受影响。
    #[test]
    fn pptx_title_placeholder_becomes_heading() {
        let mut buf = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            w.start_file("ppt/slides/slide1.xml", opts).unwrap();
            w.write_all(
                r#"<?xml version="1.0"?><p:sld><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>幻灯片标题</a:t></a:r></a:p></p:txBody></p:sp><p:sp><p:nvSpPr><p:nvPr><p:ph type="body"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>正文要点</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
                    .as_bytes(),
            )
            .unwrap();
            w.finish().unwrap();
        }
        let chunks = parse_document("deck.pptx", &buf).unwrap();
        assert_eq!(chunks.len(), 1);
        assert!(
            chunks[0].text.contains("## 幻灯片标题"),
            "title placeholder must become heading: {}",
            chunks[0].text
        );
        assert!(chunks[0].text.contains("正文要点"));
        assert!(
            !chunks[0].text.contains("## 正文要点"),
            "body placeholder must not become heading: {}",
            chunks[0].text
        );
    }

    #[test]
    fn csv_quoted_fields_and_gbk_encoding() {
        // GBK 编码 + 引号字段（含逗号）+ 内嵌换行
        let gbk: Vec<u8> = gbk_encode("名称,备注\r\n\"鹅厂,分部\",\"含,逗号\r\n与换行\"\r\n普通行,x\r\n");
        let out = parse_csv(&gbk).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "名称\t备注");
        assert!(lines[1].starts_with("鹅厂,分部\t含,逗号 与换行"), "{}", lines[1]);
        assert_eq!(lines[2], "普通行\tx");
    }

    #[test]
    fn utf8_and_bom_text_not_mangled() {
        // UTF-8 严格通过 → 原样
        let s = decode_text("中文 UTF-8".as_bytes());
        assert_eq!(s, "中文 UTF-8");
        // BOM → 剥离
        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend_from_slice("带 BOM".as_bytes());
        assert_eq!(decode_text(&bom), "带 BOM");
        // GBK 字节 → GB18030 兜底
        let gbk = gbk_encode("报销制度");
        assert_eq!(decode_text(&gbk), "报销制度");
    }

    #[test]
    fn table_chunks_repeat_header() {
        // 大表格：续块必须重复表头行
        let mut text = String::from("列一\t列二\t列三\n");
        for i in 0..300 {
            text.push_str(&format!("第{i}行数据填充\t值{i}\t备注{i}\n"));
        }
        let chunks = split_sections(&text, "big.csv");
        assert!(chunks.len() > 1);
        assert!(chunks[1].text.starts_with("列一\t列二\t列三"), "续块首行应是表头: {:?}", &chunks[1].text[..40.min(chunks[1].text.len())]);
    }

    #[test]
    fn unsupported_types_rejected() {
        assert!(parse_document("a.pdf", b"%PDF-1.4").is_err());
        assert!(parse_document("a.exe", b"MZ").is_err());
        assert!(parse_document("a.doc", b"doc").is_err());
    }

    #[test]
    fn empty_document_yields_no_chunks() {
        let chunks = parse_document("empty.md", b"").unwrap();
        assert!(chunks.is_empty());
    }

    // ── 测试工具 ──────────────────────────────────────────────────────

    fn make_multi_zip(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for (name, xml) in entries {
                w.start_file(name, opts).unwrap();
                w.write_all(xml.as_bytes()).unwrap();
            }
            w.finish().unwrap();
        }
        buf
    }

    fn make_ooxml_zip(entry: &str, xml: &str) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            w.start_file(entry, opts).unwrap();
            w.write_all(xml.as_bytes()).unwrap();
            w.finish().unwrap();
        }
        buf
    }

    /// GBK 编码测试夹具（用 encoding_rs 反向编一份，避免测试里硬编码字节）。
    fn gbk_encode(s: &str) -> Vec<u8> {
        let (cow, _, _) = encoding_rs::GBK.encode(s);
        cow.into_owned() // encode 返回 Cow<[u8]>
    }
}