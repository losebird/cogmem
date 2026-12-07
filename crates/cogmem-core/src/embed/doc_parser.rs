//! 纯 Rust 文档解析（SPEC §3.1.2）：
//! - `.md` → `pulldown-cmark`（标题树分节）
//! - `.xlsx/.xls/.ods` → `calamine`（逐 sheet 制表文本）
//! - `.docx` → `zip + quick-xml`（`word/document.xml` 段落文本）
//! - `.txt` → 原文分块
//! - `.pdf` → 拒绝（需 VLM API 或远端 Docling HTTP，Zero-LLM 底座不做）
//!
//! 输出统一为 `DocChunk { title, text }`，由 `doc_ingest` 落档为
//! `trust_tier='untrusted_corpus'` 的语义记忆（外部语料强制标不可信，防指令注入）。

use serde::Serialize;

use crate::error::{CogMemError, Result};

/// 单块字符上限（超出按行边界再切）。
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
            let text = markdown_to_text(&String::from_utf8_lossy(bytes));
            Ok(split_sections(&text, filename))
        }
        "txt" => Ok(split_sections(
            &String::from_utf8_lossy(bytes),
            filename,
        )),
        "docx" => Ok(split_sections(&parse_docx(bytes)?, filename)),
        "xlsx" | "xls" | "ods" => parse_spreadsheet(bytes, &ext),
        "pdf" => Err(CogMemError::Invalid(
            "PDF ingestion requires a VLM API or remote Docling service (not part of the Zero-LLM base); convert to md/docx/xlsx first"
                .into(),
        )),
        other => Err(CogMemError::Invalid(format!(
            "unsupported document type '.{other}' (md/txt/docx/xlsx/xls/ods)"
        ))),
    }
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

// ── DOCX：zip → word/document.xml → 段落文本 ───────────────────────────

fn parse_docx(bytes: &[u8]) -> Result<String> {
    use quick_xml::events::Event as XEvent;
    use std::io::Read;

    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| CogMemError::Invalid(format!("docx zip open failed: {e}")))?;
    let mut xml = String::new();
    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|e| CogMemError::Invalid(format!("docx zip entry failed: {e}")))?;
        if file.name() == "word/document.xml" {
            file.read_to_string(&mut xml)
                .map_err(|e| CogMemError::Invalid(format!("docx xml read failed: {e}")))?;
            break;
        }
    }
    if xml.is_empty() {
        return Err(CogMemError::Invalid(
            "docx: word/document.xml missing (not a valid Office Open XML document)".into(),
        ));
    }

    let mut reader = quick_xml::Reader::from_str(&xml);
    let mut out = String::new();
    let mut in_text = false;
    loop {
        match reader.read_event() {
            Ok(XEvent::Start(e)) if e.local_name().as_ref() == b"p" => out.push('\n'),
            Ok(XEvent::Start(e)) if e.local_name().as_ref() == b"t" => in_text = true,
            Ok(XEvent::End(e)) if e.local_name().as_ref() == b"t" => in_text = false,
            Ok(XEvent::Text(t)) if in_text => {
                out.push_str(&t.unescape().unwrap_or_default());
            }
            Ok(XEvent::Eof) => break,
            Ok(_) => {}
            Err(e) => return Err(CogMemError::Invalid(format!("docx xml parse failed: {e}"))),
        }
    }
    Ok(out)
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
        chunks.push(DocChunk { title: format!("sheet:{name}"), text });
    }
    Ok(chunks)
}

// ── 分块：按 "## 标题" 分节，超长再按行切 ─────────────────────────────

fn split_sections(text: &str, filename: &str) -> Vec<DocChunk> {
    let mut chunks: Vec<DocChunk> = Vec::new();
    let mut current_title = String::new();
    let mut current = String::new();

    for line in text.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            flush(&mut chunks, &current_title, &current, filename);
            current_title = heading.trim().to_string();
            current.clear();
            continue;
        }
        current.push_str(line);
        current.push('\n');
        if current.chars().count() >= MAX_CHUNK_CHARS {
            flush(&mut chunks, &current_title, &current, filename);
            current.clear();
        }
    }
    flush(&mut chunks, &current_title, &current, filename);
    chunks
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
        let mut buf = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            w.start_file("word/document.xml", opts).unwrap();
            w.write_all(
                r##"<?xml version="1.0"?><w:document><w:body><w:p><w:r><w:t>第一段文本</w:t></w:r></w:p><w:p><w:r><w:t>第二段&amp;文本</w:t></w:r></w:p></w:body></w:document>"##
                    .as_bytes(),
            )
            .unwrap();
            w.finish().unwrap();
        }
        let chunks = parse_document("doc.docx", &buf).unwrap();
        let joined = chunks.iter().map(|c| c.text.as_str()).collect::<Vec<_>>().join("\n");
        assert!(joined.contains("第一段文本"));
        assert!(joined.contains("第二段&文本"), "XML entity must be unescaped: {joined}");
    }

    #[test]
    fn unsupported_types_rejected() {
        assert!(parse_document("a.pdf", b"%PDF-1.4").is_err());
        assert!(parse_document("a.exe", b"MZ").is_err());
    }

    #[test]
    fn empty_document_yields_no_chunks() {
        let chunks = parse_document("empty.md", b"").unwrap();
        assert!(chunks.is_empty());
    }
}