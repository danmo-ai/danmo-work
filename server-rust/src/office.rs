use std::{path::Path, sync::Arc};

use agent_core::ToolContext;
use agent_runtime::{RunError, ToolHandler, ToolResult};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use danmo_agent::{AgentError, EmbeddedAgent};
use danmo_office::{
    export_pages, find_text, pdf_page_texts, pdf_search, read_csv, rows_to_workbook, sheet_data,
    sheet_range_to_csv, sheet_to_csv, slide_outline, slides_outline, tables_to_workbook, write_csv,
    CellValue, CsvTable, OfficeDocument, OfficeKind, Presentation, RenderOptions, SlideOutline,
    TextMatch,
};
use model_client::{ContentPart, ImageSource, Tool};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::project::ProjectManager;

pub const OFFICE_EXPERT_ID: &str = "office";

/// Valid `office_edit` operation names per document family. Shared by the tool
/// schema (enum + description) and the unsupported-operation errors so the
/// vocabulary the model sees always matches the dispatcher in `apply_edit`.
const WORD_EDIT_OPERATIONS: &[&str] = &[
    "set_paragraph_text",
    "insert_paragraph",
    "delete_paragraph",
    "set_paragraph_style",
    "format_paragraph",
];
const SHEET_EDIT_OPERATIONS: &[&str] = &[
    "edit_cells",
    "paste_tsv",
    "clear_cells",
    "merge_cells",
    "unmerge_cells",
    "freeze_panes",
    "unfreeze_panes",
    "insert_rows",
    "delete_rows",
    "insert_columns",
    "delete_columns",
    "patch_style",
    "set_number_format",
    "undo",
    "redo",
];
const SLIDES_EDIT_OPERATIONS: &[&str] = &[
    "set_story_lines",
    "format_story",
    "format_story_range",
    "align_story",
    "insert_slide",
    "duplicate_slide",
    "delete_slide",
    "move_slide",
    "add_text_box",
    "add_shape",
    "add_picture",
    "set_shape_fill",
    "set_shape_stroke",
    "arrange_shape",
    "move_shape",
    "resize_shape",
    "remove_shape",
    "undo",
    "redo",
];
const CSV_EDIT_OPERATIONS: &[&str] = &[
    "edit_cells",
    "paste_tsv",
    "clear_cells",
    "append_row",
    "insert_rows",
    "delete_rows",
];

/// Per-operation parameter shapes for `office_edit`, shown in the tool
/// description so the model does not have to discover them through errors.
/// Keep in sync with `apply_edit` / `apply_csv_edit`.
const EDIT_PARAMETER_GUIDE: &str = concat!(
    "Parameters (all indexes 0-based; sheet defaults to 0; range=[top,left,bottom,right] inclusive; rect=[x,y,width,height]): ",
    "docx index is the paragraph index from office_read paragraphs (table-cell paragraphs included): ",
    "set_paragraph_text{index,text} (plain single-run paragraphs only); ",
    "insert_paragraph{index,text,before?,style?} (inserts before/after the block containing index; index==paragraph count with before=false appends at the end); ",
    "delete_paragraph{index}; set_paragraph_style{index,style}; format_paragraph{index,bold?,italic?,alignment?}. ",
    "xlsx: edit_cells{cells:[{row,col,input}]} (input starting with '=' is a formula), e.g. {\"type\":\"edit_cells\",\"sheet\":0,\"cells\":[{\"row\":0,\"col\":0,\"input\":\"value\"}]}; ",
    "paste_tsv{top,left,text}; clear_cells{range}; merge_cells{range}; unmerge_cells{range}; freeze_panes{rows,cols}; unfreeze_panes{}; ",
    "insert_rows{at,count}; delete_rows{at,count}; insert_columns{at,count}; delete_columns{at,count}; ",
    "patch_style{range,style:{bold?,italic?,strikethrough?,fontFamily?,fontSize?,textColor?,fillColor?,border?,horizontalAlignment?,verticalAlignment?,textWrapping?,clear?}}; ",
    "set_number_format{range,format:{type}} where type is automatic|plainText|number|percent|scientific|currency|date|time|custom|increaseDecimal|decreaseDecimal and custom requires pattern, e.g. {\"type\":\"custom\",\"pattern\":\"0.00\"}; ",
    "undo{}; redo{}. ",
    "csv: edit_cells{cells:[{row,col,input}]}; paste_tsv{top,left,text}; clear_cells{range}; append_row{row:[values]}; insert_rows{at,count}; delete_rows{at,count}. ",
    "pptx: set_story_lines{storyId,lines:[strings]}; format_story{storyId,style}; format_story_range{storyId,start,end,style}; align_story{storyId,alignment}; ",
    "insert_slide{index}; duplicate_slide{index}; delete_slide{index}; move_slide{from,to}; ",
    "add_text_box{slide?,rect,text}; add_shape{slide?,geometry,rect,fill?}; add_picture{slide?,rect,data (base64),contentType}; ",
    "set_shape_fill{slide?,shapeId,fill}; set_shape_stroke{slide?,shapeId,color?,widthPt?}; arrange_shape{slide?,shapeId,front?}; ",
    "move_shape{slide?,shapeId,x,y}; resize_shape{slide?,shapeId,width,height}; remove_shape{slide?,shapeId}; undo{}; redo{}.",
);

#[derive(Clone, Copy)]
enum OfficeOperation {
    Read,
    Edit,
    Create,
    Render,
}
struct OfficeToolHandler {
    operation: OfficeOperation,
    projects: ProjectManager,
}
#[async_trait]
impl ToolHandler for OfficeToolHandler {
    fn name(&self) -> &str {
        match self.operation {
            OfficeOperation::Read => "office_read",
            OfficeOperation::Edit => "office_edit",
            OfficeOperation::Create => "office_create",
            OfficeOperation::Render => "office_render",
        }
    }
    fn describe(&self, arguments: &Value) -> String {
        let path = string_arg(arguments, "path");
        match self.operation {
            OfficeOperation::Read => format!("office_read {path}"),
            OfficeOperation::Edit => format!("office_edit {path}"),
            OfficeOperation::Create => format!("office_create {path}"),
            OfficeOperation::Render => format!("office_render {path}"),
        }
    }
    fn schema(&self) -> Tool {
        let (name, description, required, properties) = match self.operation {
            OfficeOperation::Read => (
                self.name(),
                "Read Office/CSV documents: info, plain text, structured paragraphs/slides/PDF pages, search hits, sheet cells/CSV/formatting, per-page PNG for docx/pptx/pdf, and full/range CSV for xlsx.".into(),
                vec!["path", "action"],
                json!({
                    "path": {"type": "string"},
                    "action": {"type": "string", "enum": ["info", "text", "search", "paragraphs", "outline", "cells", "csv", "formatting", "pages", "pdfSearch", "render"]},
                    "query": {"type": "string"},
                    "limit": {"type": "integer", "default": 50},
                    "sheet": {"type": "integer", "default": 0},
                    "range": {"type": "array", "items": {"type": "integer"}, "minItems": 4, "maxItems": 4},
                    "maxCells": {"type": "integer", "default": 1000},
                    "page": {"type": "integer", "default": 0},
                    "pages": {"type": "array", "items": {"type": "integer"}},
                    "scale": {"type": "number"},
                    "width": {"type": "number"}
                }),
            ),
            OfficeOperation::Edit => {
                let mut operation_names: Vec<&str> = Vec::new();
                for family in [
                    WORD_EDIT_OPERATIONS,
                    SHEET_EDIT_OPERATIONS,
                    SLIDES_EDIT_OPERATIONS,
                    CSV_EDIT_OPERATIONS,
                ] {
                    for operation in family {
                        if !operation_names.contains(operation) {
                            operation_names.push(operation);
                        }
                    }
                }
                (
                    self.name(),
                    format!(
                        "Batch-edit an existing docx/xlsx/pptx/csv with BetterOffice and atomically save to the original or saveAs path. Operation names are snake_case and family-specific: docx [{}]; xlsx [{}]; pptx [{}]; csv [{}]. Worksheets cannot be added or removed; create a new multi-sheet workbook with office_create instead. PDF and legacy formats are rejected. {}",
                        WORD_EDIT_OPERATIONS.join(", "),
                        SHEET_EDIT_OPERATIONS.join(", "),
                        SLIDES_EDIT_OPERATIONS.join(", "),
                        CSV_EDIT_OPERATIONS.join(", "),
                        EDIT_PARAMETER_GUIDE,
                    ),
                    vec!["path", "operations"],
                    json!({
                        "path": {"type": "string"},
                        "saveAs": {"type": "string"},
                        "operations": {
                            "type": "array",
                            "description": "Ordered operations applied atomically; the first invalid operation fails the whole batch. Each item needs type plus the parameters listed in the tool description",
                            "items": {"type": "object", "properties": {"type": {"type": "string", "enum": operation_names}}, "required": ["type"]}
                        }
                    }),
                )
            }
            OfficeOperation::Create => (
                self.name(),
                "Create a new XLSX workbook (single or multiple sheets) or CSV from rows/CSV and save it atomically. Word/Slides creation is not supported by BetterOffice 0.6.".into(),
                vec!["path"],
                json!({
                    "path": {"type": "string"},
                    "sheetName": {"type": "string", "default": "Sheet1"},
                    "rows": {"type": "array", "items": {"type": "array", "items": {"type": "string"}}},
                    "csv": {"type": "string"},
                    "sheets": {
                        "type": "array",
                        "description": "Multi-sheet XLSX: each item has name and rows or csv",
                        "items": {"type": "object", "properties": {
                            "name": {"type": "string"},
                            "rows": {"type": "array", "items": {"type": "array"}},
                            "csv": {"type": "string"},
                            "hasHeaders": {"type": "boolean", "default": true}
                        }}
                    },
                    "hasHeaders": {"type": "boolean", "default": true}
                }),
            ),
            OfficeOperation::Render => (
                self.name(),
                "Export every page of a docx/pptx/pdf to page-001.png ... page-N.png. Workbook rendering is rejected.".into(),
                vec!["path", "directory"],
                json!({
                    "path": {"type": "string"},
                    "directory": {"type": "string"},
                    "scale": {"type": "number"},
                    "width": {"type": "number"}
                }),
            ),
        };
        Tool {
            name: name.into(),
            description: Some(description),
            parameters: json!({"type": "object", "properties": properties, "required": required}),
        }
    }
    async fn execute(
        &self,
        arguments: Value,
        context: &ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        let path = string_arg(&arguments, "path");
        if path.is_empty() {
            return Err(RunError::Tool("path is required".into()));
        }
        let project_id = context.project_id.as_str();
        let source = self
            .projects
            .resolve_file_path(
                project_id,
                &path,
                !matches!(self.operation, OfficeOperation::Read),
            )
            .map_err(tool_error)?;
        match self.operation {
            OfficeOperation::Read => read_document(&source, &arguments),
            OfficeOperation::Edit => edit_document(&source, &self.projects, project_id, &arguments),
            OfficeOperation::Create => create_workbook(&self.projects, project_id, &arguments),
            OfficeOperation::Render => {
                render_document(&source, &self.projects, project_id, &arguments)
            }
        }
    }
}

fn read_document(path: &Path, arguments: &Value) -> Result<ToolResult, RunError> {
    if is_csv(path) {
        return read_csv_document(path, arguments);
    }
    let document = OfficeDocument::open(path).map_err(office_error)?;
    let action = string_arg(arguments, "action");
    match action.as_str() {
        "info" => {
            let info = document.info();
            Ok(result(
                json!({
                    "kind": info.kind.label(),
                    "title": info.title,
                    "pages": info.pages,
                    "paragraphs": info.paragraphs,
                    "tables": info.tables,
                    "sheets": info.sheets.iter().map(|sheet| json!({
                        "index": sheet.index, "name": sheet.name, "rows": sheet.rows,
                        "cols": sheet.cols, "usedCells": sheet.used_cells
                    })).collect::<Vec<_>>(),
                    "slides": info.slides.iter().map(|slide| json!({
                        "index": slide.index, "title": slide.title, "shapes": slide.shapes
                    })).collect::<Vec<_>>()
                })
                .to_string(),
                Value::Null,
            ))
        }
        "text" => Ok(result(document.plain_text(), Value::Null)),
        "search" => {
            let query = string_arg(arguments, "query");
            if query.is_empty() {
                return Err(RunError::Tool("query is required for search".into()));
            }
            Ok(result(
                text_matches_json(&find_text(&document, &query)).to_string(),
                Value::Null,
            ))
        }
        "paragraphs" => {
            let word = document
                .as_word()
                .ok_or_else(|| RunError::Tool("paragraphs is only available for Word".into()))?;
            let paragraphs: Vec<Value> = word
                .paragraph_entries()
                .into_iter()
                .map(|paragraph| {
                    json!({
                        "index": paragraph.index,
                        "text": paragraph.text,
                        "style": paragraph.style,
                        "level": paragraph.level
                    })
                })
                .collect();
            Ok(result(Value::Array(paragraphs).to_string(), Value::Null))
        }
        "outline" => match &document {
            OfficeDocument::Slides(presentation) => {
                let value = match arguments.get("slide") {
                    Some(slide) => {
                        let index = slide
                            .as_u64()
                            .ok_or_else(|| RunError::Tool("slide must be an integer".into()))?
                            as usize;
                        let outline = slide_outline(presentation, index)
                            .ok_or_else(|| RunError::Tool(format!("slide {index} not found")))?;
                        slide_outline_json(presentation, &outline)
                    }
                    None => Value::Array(
                        slides_outline(presentation)
                            .iter()
                            .map(|outline| slide_outline_json(presentation, outline))
                            .collect(),
                    ),
                };
                Ok(result(value.to_string(), Value::Null))
            }
            _ => Err(RunError::Tool(
                "outline is only available for slides".into(),
            )),
        },
        "cells" => {
            let workbook = document
                .as_sheet()
                .ok_or_else(|| RunError::Tool("cells is only available for workbooks".into()))?;
            let sheet = usize_arg(arguments, "sheet", 0);
            let range = optional_rect(arguments)?;
            let max = usize_arg(arguments, "maxCells", 1000);
            let data = sheet_data(workbook, sheet, range, max).map_err(office_error)?;
            Ok(result(sheet_data_json(&data).to_string(), Value::Null))
        }
        "csv" => {
            let workbook = document
                .as_sheet()
                .ok_or_else(|| RunError::Tool("csv is only available for workbooks".into()))?;
            let sheet = usize_arg(arguments, "sheet", 0);
            let csv = if let Some(rect) = optional_rect(arguments)? {
                sheet_range_to_csv(workbook, sheet, rect).map_err(office_error)?
            } else {
                sheet_to_csv(workbook, sheet).map_err(office_error)?
            };
            Ok(result(csv, Value::Null))
        }
        "formatting" => {
            let workbook = document
                .as_sheet()
                .ok_or_else(|| RunError::Tool("formatting is only available for workbooks".into()))?;
            let sheet = usize_arg(arguments, "sheet", 0);
            let (top, left, bottom, right) = optional_rect(arguments)?.unwrap_or((0, 0, 0, 0));
            let formatting = workbook
                .formatting(sheet, top, left, bottom, right)
                .map(|value| serde_json::to_value(&value))
                .transpose()
                .map_err(json_error)?
                .unwrap_or(Value::Null);
            Ok(result(
                json!({
                    "sheet": sheet,
                    "range": [top, left, bottom, right],
                    "formatting": formatting
                })
                .to_string(),
                Value::Null,
            ))
        }
        "pages" => {
            let pdf = document
                .as_pdf()
                .ok_or_else(|| RunError::Tool("pages is only available for PDF".into()))?;
            let pages: Vec<Value> = pdf_page_texts(pdf)
                .into_iter()
                .map(|page| {
                    json!({
                        "index": page.index,
                        "width": page.width,
                        "height": page.height,
                        "text": page.text
                    })
                })
                .collect();
            Ok(result(Value::Array(pages).to_string(), Value::Null))
        }
        "pdfSearch" => {
            let pdf = document
                .as_pdf()
                .ok_or_else(|| RunError::Tool("pdfSearch is only available for PDF".into()))?;
            let query = string_arg(arguments, "query");
            if query.is_empty() {
                return Err(RunError::Tool("query is required for pdfSearch".into()));
            }
            let limit = usize_arg(arguments, "limit", 50);
            let hits: Vec<Value> = pdf_search(pdf, &query, limit)
                .into_iter()
                .map(|hit| {
                    json!({
                        "page": hit.page,
                        "start": hit.start,
                        "end": hit.end,
                        "snippet": hit.snippet
                    })
                })
                .collect();
            Ok(result(Value::Array(hits).to_string(), Value::Null))
        }
        "render" => {
            let pages: Vec<usize> = arguments
                .get("pages")
                .and_then(Value::as_array)
                .map(|pages| {
                    pages
                        .iter()
                        .filter_map(Value::as_u64)
                        .map(|page| page as usize)
                        .collect()
                })
                .unwrap_or_else(|| vec![usize_arg(arguments, "page", 0)]);
            let options = render_options(arguments);
            let mut parts = vec![];
            for page in pages {
                let image = document.render_page(page, options).map_err(office_error)?;
                parts.push(ContentPart::Image {
                    image: ImageSource::Base64 {
                        media_type: "image/png".into(),
                        data: STANDARD.encode(image.png),
                    },
                });
            }
            Ok(ToolResult {
                content: format!("Rendered {} page(s)", parts.len()),
                parts,
                meta: Value::Null,
            })
        }
        _ => Err(RunError::Tool(
            "action must be info, text, search, paragraphs, outline, cells, csv, formatting, pages, pdfSearch, or render".into(),
        )),
    }
}

fn read_csv_document(path: &Path, arguments: &Value) -> Result<ToolResult, RunError> {
    let action = string_arg(arguments, "action");
    if action == "render" {
        return Err(RunError::Tool(
            "CSV has no render engine; use action text, csv, or cells".into(),
        ));
    }
    let bytes = std::fs::read(path).map_err(io_error)?;
    let rows = read_csv(&bytes, false).map_err(office_error)?.rows;
    let max_cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    match action.as_str() {
        "info" => Ok(result(
            json!({
                "kind": "CSV",
                "rows": rows.len(),
                "cols": max_cols,
                "firstRow": rows.first()
            })
            .to_string(),
            Value::Null,
        )),
        "text" | "csv" => Ok(result(
            String::from_utf8_lossy(&bytes).into_owned(),
            Value::Null,
        )),
        "cells" => {
            let range = optional_rect(arguments)?;
            let max = usize_arg(arguments, "maxCells", 1000);
            let mut cells = Vec::new();
            let mut truncated = false;
            'outer: for (row_index, record) in rows.iter().enumerate() {
                for (col_index, text) in record.iter().enumerate() {
                    let (row, col) = (row_index as u32, col_index as u32);
                    if let Some((top, left, bottom, right)) = range {
                        if row < top || row > bottom || col < left || col > right {
                            continue;
                        }
                    }
                    if cells.len() >= max {
                        truncated = true;
                        break 'outer;
                    }
                    cells.push(json!({
                        "row": row,
                        "col": col,
                        "input": text,
                        "display": text,
                        "value": {"type": "text", "value": text}
                    }));
                }
            }
            Ok(result(
                json!({
                    "index": 0,
                    "name": path.file_name().and_then(|value| value.to_str()).unwrap_or(""),
                    "rows": rows.len(),
                    "cols": max_cols,
                    "usedCells": rows.iter().map(|row| row.iter().filter(|cell| !cell.is_empty()).count()).sum::<usize>(),
                    "merges": [],
                    "cells": cells,
                    "truncated": truncated
                })
                .to_string(),
                Value::Null,
            ))
        }
        "search" => {
            let query = string_arg(arguments, "query");
            if query.is_empty() {
                return Err(RunError::Tool("query is required for search".into()));
            }
            let needle = query.to_lowercase();
            let mut matches = Vec::new();
            for (row, record) in rows.iter().enumerate() {
                for (col, text) in record.iter().enumerate() {
                    let count = text.to_lowercase().matches(&needle).count();
                    if count > 0 {
                        matches.push(json!({
                            "kind": "csvCell",
                            "row": row,
                            "col": col,
                            "count": count
                        }));
                    }
                }
            }
            Ok(result(Value::Array(matches).to_string(), Value::Null))
        }
        "outline" | "paragraphs" | "formatting" | "pages" | "pdfSearch" => Err(RunError::Tool(
            format!("{action} is not available for CSV files"),
        )),
        _ => Err(RunError::Tool(
            "action must be info, text, search, cells, or csv for CSV files".into(),
        )),
    }
}

fn edit_document(
    source: &Path,
    projects: &ProjectManager,
    project_id: &str,
    arguments: &Value,
) -> Result<ToolResult, RunError> {
    if is_csv(source) {
        return edit_csv_document(source, projects, project_id, arguments);
    }
    if OfficeKind::from_path(source) == Some(OfficeKind::Pdf) {
        return Err(RunError::Tool(
            "PDF is read-only and has no edit engine".into(),
        ));
    }
    let save_as = string_arg(arguments, "saveAs");
    let destination = if save_as.is_empty() {
        source.to_path_buf()
    } else {
        projects
            .resolve_file_path(project_id, &save_as, true)
            .map_err(tool_error)?
    };
    let readonly = std::fs::metadata(source)
        .map(|metadata| metadata.permissions().readonly())
        .unwrap_or(false);
    if readonly && destination == source {
        return Err(RunError::Tool("file is read-only; use saveAs".into()));
    }
    let operations = arguments
        .get("operations")
        .and_then(Value::as_array)
        .ok_or_else(|| RunError::Tool("operations is required".into()))?;
    if operations.is_empty() {
        return Err(RunError::Tool("operations must not be empty".into()));
    }
    let mut document = OfficeDocument::open(source).map_err(office_error)?;
    for operation in operations {
        let kind = string_arg(operation, "type");
        apply_edit(&mut document, operation).map_err(|error| match error {
            RunError::Tool(message) => RunError::Tool(format!("operation \"{kind}\": {message}")),
            other => other,
        })?;
    }
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(io_error)?;
    }
    document.save_to(&destination).map_err(office_error)?;
    let bytes = std::fs::metadata(&destination).map_err(io_error)?.len();
    let create = destination != source;
    Ok(ToolResult {
        content: format!(
            "Saved {} operation(s) to {}",
            operations.len(),
            destination.display()
        ),
        parts: vec![],
        meta: json!({
            "changed": true,
            "path": destination.to_string_lossy(),
            "op": if create { "create" } else { "update" },
            "bytes_written": bytes,
            "operations": operations.len()
        }),
    })
}

fn edit_csv_document(
    source: &Path,
    projects: &ProjectManager,
    project_id: &str,
    arguments: &Value,
) -> Result<ToolResult, RunError> {
    let save_as = string_arg(arguments, "saveAs");
    let destination = if save_as.is_empty() {
        source.to_path_buf()
    } else {
        projects
            .resolve_file_path(project_id, &save_as, true)
            .map_err(tool_error)?
    };
    if !is_csv(&destination) {
        return Err(RunError::Tool(
            "CSV edit destination must use the .csv extension".into(),
        ));
    }
    let readonly = std::fs::metadata(source)
        .map(|metadata| metadata.permissions().readonly())
        .unwrap_or(false);
    if readonly && destination == source {
        return Err(RunError::Tool("file is read-only; use saveAs".into()));
    }
    let operations = arguments
        .get("operations")
        .and_then(Value::as_array)
        .ok_or_else(|| RunError::Tool("operations is required".into()))?;
    if operations.is_empty() {
        return Err(RunError::Tool("operations must not be empty".into()));
    }
    let bytes = std::fs::read(source).map_err(io_error)?;
    let mut rows = read_csv(&bytes, false).map_err(office_error)?.rows;
    for operation in operations {
        let kind = string_arg(operation, "type");
        apply_csv_edit(&mut rows, operation).map_err(|error| match error {
            RunError::Tool(message) => RunError::Tool(format!("operation \"{kind}\": {message}")),
            other => other,
        })?;
    }
    let output = write_csv(&CsvTable {
        headers: None,
        rows,
    })
    .map_err(office_error)?;
    atomic_write_file(&destination, &output)?;
    let create = destination != source;
    Ok(ToolResult {
        content: format!(
            "Saved {} CSV operation(s) to {}",
            operations.len(),
            destination.display()
        ),
        parts: vec![],
        meta: json!({
            "changed": true,
            "path": destination.to_string_lossy(),
            "op": if create { "create" } else { "update" },
            "bytes_written": output.len(),
            "operations": operations.len()
        }),
    })
}

fn apply_csv_edit(rows: &mut Vec<Vec<String>>, operation: &Value) -> Result<(), RunError> {
    let kind = string_arg(operation, "type");
    match kind.as_str() {
        "edit_cells" => {
            let cells = operation
                .get("cells")
                .and_then(Value::as_array)
                .ok_or_else(|| RunError::Tool("cells is required".into()))?;
            for cell in cells {
                let row = u32_arg(cell, "row")? as usize;
                let col = u32_arg(cell, "col")? as usize;
                set_csv_cell(rows, row, col, string_arg(cell, "input"));
            }
            Ok(())
        }
        "paste_tsv" => {
            let top = u32_arg(operation, "top")? as usize;
            let left = u32_arg(operation, "left")? as usize;
            let text = string_arg(operation, "text");
            for (offset_row, line) in text.split('\n').enumerate() {
                let line = line.trim_end_matches('\r');
                if line.is_empty() && offset_row > 0 {
                    continue;
                }
                for (offset_col, value) in line.split('\t').enumerate() {
                    set_csv_cell(rows, top + offset_row, left + offset_col, value.to_owned());
                }
            }
            Ok(())
        }
        "clear_cells" => {
            let (top, left, bottom, right) = required_cell_rect(operation)?;
            for row in (top as usize)..=(bottom as usize) {
                let Some(record) = rows.get_mut(row) else {
                    continue;
                };
                for col in (left as usize)..=(right as usize) {
                    if let Some(cell) = record.get_mut(col) {
                        cell.clear();
                    }
                }
            }
            Ok(())
        }
        "append_row" => {
            let row = operation
                .get("row")
                .and_then(Value::as_array)
                .ok_or_else(|| RunError::Tool("row is required".into()))?;
            rows.push(row.iter().map(argument_cell_text).collect());
            Ok(())
        }
        "insert_rows" => {
            let at = u32_arg(operation, "at")? as usize;
            let count = u32_arg(operation, "count")? as usize;
            let index = at.min(rows.len());
            for _ in 0..count {
                rows.insert(index, Vec::new());
            }
            Ok(())
        }
        "delete_rows" => {
            let at = u32_arg(operation, "at")? as usize;
            let count = u32_arg(operation, "count")? as usize;
            if at < rows.len() {
                let end = (at + count).min(rows.len());
                rows.drain(at..end);
            }
            Ok(())
        }
        _ => Err(RunError::Tool(format!(
            "unsupported CSV operation {kind}; expected {}",
            CSV_EDIT_OPERATIONS.join(", ")
        ))),
    }
}

fn set_csv_cell(rows: &mut Vec<Vec<String>>, row: usize, col: usize, value: String) {
    if rows.len() <= row {
        rows.resize_with(row + 1, Vec::new);
    }
    let record = &mut rows[row];
    if record.len() <= col {
        record.resize(col + 1, String::new());
    }
    record[col] = value;
}

fn apply_edit(document: &mut OfficeDocument, operation: &Value) -> Result<(), RunError> {
    let kind = string_arg(operation, "type");
    match document {
        OfficeDocument::Word(word) => match kind.as_str() {
            "set_paragraph_text" => word
                .set_paragraph_text(
                    usize_arg(operation, "index", 0),
                    &string_arg(operation, "text"),
                )
                .map_err(office_error),
            "insert_paragraph" => {
                let style = string_arg(operation, "style");
                word.insert_paragraph_with_style(
                    usize_arg(operation, "index", 0),
                    operation
                        .get("before")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    &string_arg(operation, "text"),
                    (!style.is_empty()).then_some(style.as_str()),
                )
                .map(|_| ())
                .map_err(office_error)
            }
            "delete_paragraph" => word
                .delete_paragraph(usize_arg(operation, "index", 0))
                .map_err(office_error),
            "set_paragraph_style" => word
                .set_paragraph_style(
                    usize_arg(operation, "index", 0),
                    &string_arg(operation, "style"),
                )
                .map_err(office_error),
            "format_paragraph" => {
                let alignment = operation
                    .get("alignment")
                    .and_then(Value::as_str)
                    .map(static_alignment)
                    .transpose()?;
                word.format_paragraph(
                    usize_arg(operation, "index", 0),
                    operation.get("bold").and_then(Value::as_bool),
                    operation.get("italic").and_then(Value::as_bool),
                    alignment,
                )
                .map_err(office_error)
            }
            _ => Err(RunError::Tool(format!(
                "unsupported Word operation {kind}; expected {}",
                WORD_EDIT_OPERATIONS.join(", ")
            ))),
        },
        OfficeDocument::Sheet(workbook) => match kind.as_str() {
            "edit_cells" => {
                let cells = operation
                    .get("cells")
                    .and_then(Value::as_array)
                    .ok_or_else(|| RunError::Tool("cells is required".into()))?;
                let cells = cells
                    .iter()
                    .map(|cell| {
                        Ok((
                            u32_arg(cell, "row")?,
                            u32_arg(cell, "col")?,
                            string_arg(cell, "input"),
                        ))
                    })
                    .collect::<Result<Vec<_>, RunError>>()?;
                workbook
                    .edit_cells(usize_arg(operation, "sheet", 0), &cells)
                    .map_err(office_error)
            }
            "paste_tsv" => workbook
                .paste_tsv(
                    usize_arg(operation, "sheet", 0),
                    u32_arg(operation, "top")?,
                    u32_arg(operation, "left")?,
                    &string_arg(operation, "text"),
                )
                .map_err(office_error),
            "clear_cells" => {
                let (t, l, b, r) = required_cell_rect(operation)?;
                workbook
                    .clear_cells(usize_arg(operation, "sheet", 0), t, l, b, r)
                    .map_err(office_error)
            }
            "merge_cells" => {
                let (t, l, b, r) = required_cell_rect(operation)?;
                workbook
                    .merge_cells(usize_arg(operation, "sheet", 0), t, l, b, r)
                    .map_err(office_error)
            }
            "unmerge_cells" => {
                let (t, l, b, r) = required_cell_rect(operation)?;
                workbook
                    .unmerge_cells(usize_arg(operation, "sheet", 0), t, l, b, r)
                    .map_err(office_error)
            }
            "freeze_panes" => workbook
                .freeze_panes(
                    usize_arg(operation, "sheet", 0),
                    u32_arg(operation, "rows")?,
                    u32_arg(operation, "cols")?,
                )
                .map_err(office_error),
            "unfreeze_panes" => workbook
                .unfreeze_panes(usize_arg(operation, "sheet", 0))
                .map_err(office_error),
            "insert_rows" => workbook
                .insert_rows(
                    usize_arg(operation, "sheet", 0),
                    u32_arg(operation, "at")?,
                    u32_arg(operation, "count")?,
                )
                .map_err(office_error),
            "delete_rows" => workbook
                .delete_rows(
                    usize_arg(operation, "sheet", 0),
                    u32_arg(operation, "at")?,
                    u32_arg(operation, "count")?,
                )
                .map_err(office_error),
            "insert_columns" => workbook
                .insert_columns(
                    usize_arg(operation, "sheet", 0),
                    u32_arg(operation, "at")?,
                    u32_arg(operation, "count")?,
                )
                .map_err(office_error),
            "delete_columns" => workbook
                .delete_columns(
                    usize_arg(operation, "sheet", 0),
                    u32_arg(operation, "at")?,
                    u32_arg(operation, "count")?,
                )
                .map_err(office_error),
            "patch_style" => {
                let (t, l, b, r) = required_cell_rect(operation)?;
                workbook
                    .patch_style_range(
                        usize_arg(operation, "sheet", 0),
                        t,
                        l,
                        b,
                        r,
                        parse(operation, "style")?,
                    )
                    .map_err(office_error)
            }
            "set_number_format" => {
                let (t, l, b, r) = required_cell_rect(operation)?;
                workbook
                    .set_number_format_range(
                        usize_arg(operation, "sheet", 0),
                        t,
                        l,
                        b,
                        r,
                        parse(operation, "format")?,
                    )
                    .map_err(office_error)
            }
            "undo" => workbook.undo().map_err(office_error),
            "redo" => workbook.redo().map_err(office_error),
            _ => Err(RunError::Tool(format!(
                "unsupported Sheet operation {kind}; expected {}",
                SHEET_EDIT_OPERATIONS.join(", ")
            ))),
        },
        OfficeDocument::Slides(presentation) => match kind.as_str() {
            "set_story_lines" => {
                let lines: Vec<String> = operation
                    .get("lines")
                    .and_then(Value::as_array)
                    .ok_or_else(|| RunError::Tool("lines is required".into()))?
                    .iter()
                    .map(|line| line.as_str().unwrap_or_default().to_owned())
                    .collect();
                presentation
                    .set_story_lines(&string_arg(operation, "storyId"), &lines)
                    .map_err(office_error)
            }
            "format_story" => presentation
                .format_story(
                    &string_arg(operation, "storyId"),
                    &parse(operation, "style")?,
                )
                .map_err(office_error),
            "format_story_range" => presentation
                .format_story_range(
                    &string_arg(operation, "storyId"),
                    u32_arg(operation, "start")?,
                    u32_arg(operation, "end")?,
                    &parse(operation, "style")?,
                )
                .map_err(office_error),
            "align_story" => presentation
                .align_story(
                    &string_arg(operation, "storyId"),
                    &string_arg(operation, "alignment"),
                )
                .map_err(office_error),
            "insert_slide" => presentation
                .insert_slide(usize_arg(operation, "index", 0))
                .map_err(office_error),
            "duplicate_slide" => presentation
                .duplicate_slide(usize_arg(operation, "index", 0))
                .map_err(office_error),
            "delete_slide" => presentation
                .delete_slide(usize_arg(operation, "index", 0))
                .map_err(office_error),
            "move_slide" => presentation
                .move_slide(
                    u32_arg(operation, "from")? as usize,
                    u32_arg(operation, "to")? as usize,
                )
                .map_err(office_error),
            "add_text_box" => presentation
                .add_text_box(
                    usize_arg(operation, "slide", 0),
                    required_rect(operation)?,
                    &string_arg(operation, "text"),
                )
                .map(|_| ())
                .map_err(office_error),
            "add_shape" => presentation
                .add_shape(
                    usize_arg(operation, "slide", 0),
                    &string_arg(operation, "geometry"),
                    required_rect(operation)?,
                    operation.get("fill").and_then(Value::as_str),
                )
                .map(|_| ())
                .map_err(office_error),
            "add_picture" => {
                let bytes = STANDARD
                    .decode(string_arg(operation, "data"))
                    .map_err(|error| RunError::Tool(format!("invalid picture base64: {error}")))?;
                presentation
                    .add_picture(
                        usize_arg(operation, "slide", 0),
                        required_rect(operation)?,
                        bytes,
                        &string_arg(operation, "contentType"),
                    )
                    .map(|_| ())
                    .map_err(office_error)
            }
            "set_shape_fill" => presentation
                .set_shape_fill(
                    usize_arg(operation, "slide", 0),
                    &string_arg(operation, "shapeId"),
                    operation.get("fill").and_then(Value::as_str),
                )
                .map_err(office_error),
            "set_shape_stroke" => presentation
                .set_shape_stroke(
                    usize_arg(operation, "slide", 0),
                    &string_arg(operation, "shapeId"),
                    operation.get("color").and_then(Value::as_str),
                    operation.get("widthPt").and_then(Value::as_f64),
                )
                .map_err(office_error),
            "arrange_shape" => presentation
                .arrange_shape(
                    usize_arg(operation, "slide", 0),
                    &string_arg(operation, "shapeId"),
                    operation
                        .get("front")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                )
                .map_err(office_error),
            "move_shape" => presentation
                .move_shape(
                    usize_arg(operation, "slide", 0),
                    &string_arg(operation, "shapeId"),
                    f32_arg(operation, "x")?,
                    f32_arg(operation, "y")?,
                )
                .map_err(office_error),
            "resize_shape" => presentation
                .resize_shape(
                    usize_arg(operation, "slide", 0),
                    &string_arg(operation, "shapeId"),
                    f32_arg(operation, "width")?,
                    f32_arg(operation, "height")?,
                )
                .map_err(office_error),
            "remove_shape" => presentation
                .remove_shape(
                    usize_arg(operation, "slide", 0),
                    &string_arg(operation, "shapeId"),
                )
                .map_err(office_error),
            "undo" => presentation.undo().map_err(office_error).map(|_| ()),
            "redo" => presentation.redo().map_err(office_error).map(|_| ()),
            _ => Err(RunError::Tool(format!(
                "unsupported Slides operation {kind}; expected {}",
                SLIDES_EDIT_OPERATIONS.join(", ")
            ))),
        },
        OfficeDocument::Pdf(_) => Err(RunError::Tool("PDF is read-only".into())),
    }
}

fn create_workbook(
    projects: &ProjectManager,
    project_id: &str,
    arguments: &Value,
) -> Result<ToolResult, RunError> {
    let path = string_arg(arguments, "path");
    let destination = projects
        .resolve_file_path(project_id, &path, true)
        .map_err(tool_error)?;
    if destination.exists() {
        return Err(RunError::Tool(
            "create destination already exists; use office_edit".into(),
        ));
    }
    if is_csv(&destination) {
        return create_csv_file(&destination, arguments);
    }
    let sheet_name = {
        let name = string_arg(arguments, "sheetName");
        if name.is_empty() {
            "Sheet1".into()
        } else {
            name
        }
    };
    let workbook = if let Some(sheets) = arguments.get("sheets").and_then(Value::as_array) {
        if sheets.is_empty() {
            return Err(RunError::Tool("sheets must not be empty".into()));
        }
        let mut tables: Vec<(String, Vec<Vec<String>>)> = Vec::new();
        for (index, sheet) in sheets.iter().enumerate() {
            let name = {
                let name = string_arg(sheet, "name");
                if name.is_empty() {
                    format!("Sheet{}", index + 1)
                } else {
                    name
                }
            };
            let rows = if let Some(rows) = rows_from_csv_option(sheet)? {
                rows
            } else {
                rows_from_value(sheet.get("rows"))?
            };
            tables.push((name, rows));
        }
        let references: Vec<(&str, &[Vec<String>])> = tables
            .iter()
            .map(|(name, rows)| (name.as_str(), rows.as_slice()))
            .collect();
        tables_to_workbook(&references).map_err(office_error)?
    } else {
        let rows = if let Some(rows) = rows_from_csv_option(arguments)? {
            rows
        } else {
            rows_from_value(arguments.get("rows"))?
        };
        rows_to_workbook(&sheet_name, &rows).map_err(office_error)?
    };
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(io_error)?;
    }
    OfficeDocument::Sheet(Box::new(workbook))
        .save_to(&destination)
        .map_err(office_error)?;
    let bytes = std::fs::metadata(&destination).map_err(io_error)?.len();
    Ok(ToolResult {
        content: format!("Created workbook {}", destination.display()),
        parts: vec![],
        meta: json!({
            "changed": true,
            "path": destination.to_string_lossy(),
            "op": "create",
            "bytes_written": bytes
        }),
    })
}

fn create_csv_file(destination: &Path, arguments: &Value) -> Result<ToolResult, RunError> {
    if let Some(sheets) = arguments.get("sheets").and_then(Value::as_array) {
        if sheets.len() > 1 {
            return Err(RunError::Tool(
                "CSV holds one table; multiple sheets require an XLSX destination".into(),
            ));
        }
    }
    let bytes = if let Some(csv) = arguments.get("csv").and_then(Value::as_str) {
        let has_headers = arguments
            .get("hasHeaders")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let table = read_csv(csv.as_bytes(), has_headers).map_err(office_error)?;
        write_csv(&table).map_err(office_error)?
    } else {
        let rows = rows_from_value(arguments.get("rows"))?;
        write_csv(&CsvTable {
            headers: None,
            rows,
        })
        .map_err(office_error)?
    };
    atomic_write_file(destination, &bytes)?;
    Ok(ToolResult {
        content: format!("Created CSV {}", destination.display()),
        parts: vec![],
        meta: json!({
            "changed": true,
            "path": destination.to_string_lossy(),
            "op": "create",
            "bytes_written": bytes.len()
        }),
    })
}

fn rows_from_csv_option(object: &Value) -> Result<Option<Vec<Vec<String>>>, RunError> {
    let Some(csv) = object.get("csv").and_then(Value::as_str) else {
        return Ok(None);
    };
    let has_headers = object
        .get("hasHeaders")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let table = read_csv(csv.as_bytes(), has_headers).map_err(office_error)?;
    let mut rows = Vec::new();
    if let Some(headers) = table.headers {
        rows.push(headers);
    }
    rows.extend(table.rows);
    Ok(Some(rows))
}

fn rows_from_value(value: Option<&Value>) -> Result<Vec<Vec<String>>, RunError> {
    let rows = value
        .and_then(Value::as_array)
        .ok_or_else(|| RunError::Tool("rows or csv is required".into()))?;
    Ok(rows
        .iter()
        .map(|row| {
            row.as_array()
                .map(|cells| cells.iter().map(argument_cell_text).collect())
                .unwrap_or_default()
        })
        .collect())
}

fn render_document(
    source: &Path,
    projects: &ProjectManager,
    project_id: &str,
    arguments: &Value,
) -> Result<ToolResult, RunError> {
    if is_csv(source) {
        return Err(RunError::Tool("CSV has no pages to render".into()));
    }
    let document = OfficeDocument::open(source).map_err(office_error)?;
    let directory = string_arg(arguments, "directory");
    if directory.is_empty() {
        return Err(RunError::Tool("directory is required".into()));
    }
    let directory = projects
        .resolve_file_path(project_id, &directory, true)
        .map_err(tool_error)?;
    std::fs::create_dir_all(&directory).map_err(io_error)?;
    let paths =
        export_pages(&document, &directory, render_options(arguments)).map_err(office_error)?;
    let mut changes = vec![];
    for path in &paths {
        let bytes = std::fs::metadata(path).map_err(io_error)?.len();
        changes.push(json!({
            "path": path.to_string_lossy(),
            "op": "create",
            "bytes_written": bytes
        }));
    }
    Ok(ToolResult {
        content: serde_json::to_string(&paths).map_err(json_error)?,
        parts: vec![],
        meta: json!({"changed": true, "file_changes": changes}),
    })
}

pub fn office_tool_ids() -> Vec<String> {
    [
        "office_read",
        "office_edit",
        "office_create",
        "office_render",
    ]
    .map(String::from)
    .into()
}
pub fn register_office_tools(
    agent: &EmbeddedAgent,
    projects: ProjectManager,
) -> Result<(), AgentError> {
    for operation in [
        OfficeOperation::Read,
        OfficeOperation::Edit,
        OfficeOperation::Create,
        OfficeOperation::Render,
    ] {
        let handler = Arc::new(OfficeToolHandler {
            operation,
            projects: projects.clone(),
        });
        let name = handler.name().to_owned();
        crate::tool_schemas::register_tool(
            agent,
            agent_tool_registry::ToolDescriptor {
                id: name.clone(),
                name: name.clone(),
                description: name.clone(),
                parameters: handler.schema().parameters,
                risk_level: if matches!(operation, OfficeOperation::Read) {
                    "low"
                } else {
                    "medium"
                }
                .into(),
                kind: if matches!(operation, OfficeOperation::Read) {
                    agent_core::ToolKind::Read
                } else {
                    agent_core::ToolKind::Write
                },
                access: if matches!(operation, OfficeOperation::Read) {
                    vec![agent_core::ToolAccess::FilesystemRead]
                } else {
                    vec![
                        agent_core::ToolAccess::FilesystemRead,
                        agent_core::ToolAccess::FilesystemWrite,
                    ]
                },
                trust: agent_core::ToolTrust::TrustedLocal,
                executor_url: format!("local://{name}"),
                scope: String::new(),
                version: 1,
                enabled: true,
                source: "external".into(),
            },
            handler,
        )?;
    }
    Ok(())
}

fn sheet_data_json(data: &danmo_office::SheetData) -> Value {
    json!({
        "index": data.index,
        "name": data.name,
        "rows": data.rows,
        "cols": data.cols,
        "usedCells": data.used_cells,
        "merges": data.merges.iter().map(|(t, l, b, r)| json!([t, l, b, r])).collect::<Vec<_>>(),
        "cells": data.cells.iter().map(|cell| json!({
            "row": cell.row,
            "col": cell.col,
            "input": cell.input,
            "display": cell.display,
            "value": cell_value_json(&cell.value)
        })).collect::<Vec<_>>(),
        "truncated": data.truncated
    })
}
fn cell_value_json(value: &CellValue) -> Value {
    match value {
        CellValue::Empty => json!({"type": "empty"}),
        CellValue::Text(text) => json!({"type": "text", "value": text}),
        CellValue::Number(number) => json!({"type": "number", "value": number}),
        CellValue::Bool(flag) => json!({"type": "bool", "value": flag}),
        CellValue::Formula { formula, cached } => {
            json!({"type": "formula", "formula": formula, "cached": cached})
        }
    }
}
fn text_matches_json(matches: &[TextMatch]) -> Value {
    Value::Array(
        matches
            .iter()
            .map(|item| match item {
                TextMatch::WordParagraph { index, count } => {
                    json!({"kind": "wordParagraph", "index": index, "count": count})
                }
                TextMatch::SheetCell { sheet, row, col } => json!({
                    "kind": "sheetCell", "sheet": sheet, "row": row, "col": col
                }),
                TextMatch::SlidesStory {
                    slide,
                    story_id,
                    count,
                } => json!({
                    "kind": "slidesStory", "slide": slide, "storyId": story_id, "count": count
                }),
                TextMatch::PdfPage { page, count } => {
                    json!({"kind": "pdfPage", "page": page, "count": count})
                }
            })
            .collect(),
    )
}
fn slide_outline_json(presentation: &Presentation, outline: &SlideOutline) -> Value {
    let (width, height) = presentation.slide_size();
    json!({
        "index": outline.index,
        "title": outline.title,
        "body": outline.body,
        "size": [width, height],
        "shapes": outline.shapes.iter().map(|shape| {
            let story = shape.story.as_ref().map(|(id, text)| {
                let face = presentation.shape_story(outline.index, &shape.id);
                let style = face
                    .as_ref()
                    .map(|face| serde_json::to_value(&face.style).unwrap_or(Value::Null));
                json!({
                    "id": id,
                    "text": text,
                    "length": presentation.story_utf16_len(id),
                    "alignment": face.as_ref().and_then(|face| face.alignment.clone()),
                    "style": style
                })
            });
            json!({
                "id": shape.id,
                "geometry": shape.geometry,
                "rect": [shape.rect.0, shape.rect.1, shape.rect.2, shape.rect.3],
                "story": story
            })
        }).collect::<Vec<_>>()
    })
}

fn is_csv(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .map(|extension| extension.eq_ignore_ascii_case("csv"))
        .unwrap_or(false)
}

fn argument_cell_text(cell: &Value) -> String {
    match cell {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other if other.is_number() || other.is_boolean() => other.to_string(),
        _ => String::new(),
    }
}

fn atomic_write_file(path: &Path, bytes: &[u8]) -> Result<(), RunError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(io_error)?;
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("file");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temporary = parent.join(format!(".{name}.tmp-{}-{stamp}", std::process::id()));
    std::fs::write(&temporary, bytes).map_err(io_error)?;
    if let Err(error) = std::fs::rename(&temporary, path) {
        let _ = std::fs::remove_file(&temporary);
        return Err(io_error(error));
    }
    Ok(())
}

fn result(content: String, meta: Value) -> ToolResult {
    ToolResult {
        content,
        parts: vec![],
        meta,
    }
}
fn string_arg(arguments: &Value, key: &str) -> String {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .into()
}
fn usize_arg(arguments: &Value, key: &str, default: usize) -> usize {
    arguments
        .get(key)
        .and_then(Value::as_u64)
        .unwrap_or(default as u64) as usize
}
fn u32_arg(arguments: &Value, key: &str) -> Result<u32, RunError> {
    arguments
        .get(key)
        .and_then(Value::as_u64)
        .map(|value| value as u32)
        .ok_or_else(|| RunError::Tool(format!("{key} is required")))
}
fn f32_arg(arguments: &Value, key: &str) -> Result<f32, RunError> {
    arguments
        .get(key)
        .and_then(Value::as_f64)
        .map(|value| value as f32)
        .ok_or_else(|| RunError::Tool(format!("{key} is required")))
}
fn parse<T: serde::de::DeserializeOwned>(arguments: &Value, key: &str) -> Result<T, RunError> {
    let value = arguments
        .get(key)
        .cloned()
        .ok_or_else(|| RunError::Tool(format!("{key} is required")))?;
    serde_json::from_value(value).map_err(json_error)
}
fn static_alignment(value: &str) -> Result<&'static str, RunError> {
    match value {
        "left" => Ok("left"),
        "center" => Ok("center"),
        "right" => Ok("right"),
        "justify" => Ok("justify"),
        "both" => Ok("both"),
        "start" => Ok("start"),
        "end" => Ok("end"),
        _ => Err(RunError::Tool(format!(
            "unsupported paragraph alignment {value}"
        ))),
    }
}
fn required_cell_rect(arguments: &Value) -> Result<(u32, u32, u32, u32), RunError> {
    let values = arguments
        .get("range")
        .and_then(Value::as_array)
        .ok_or_else(|| RunError::Tool("range [top,left,bottom,right] is required".into()))?;
    if values.len() != 4 {
        return Err(RunError::Tool("range must contain four integers".into()));
    }
    Ok((
        u32_at(values, 0)?,
        u32_at(values, 1)?,
        u32_at(values, 2)?,
        u32_at(values, 3)?,
    ))
}
fn required_rect(arguments: &Value) -> Result<(f32, f32, f32, f32), RunError> {
    let values = arguments
        .get("rect")
        .and_then(Value::as_array)
        .ok_or_else(|| RunError::Tool("rect [x,y,width,height] is required".into()))?;
    if values.len() != 4 {
        return Err(RunError::Tool("rect must contain four numbers".into()));
    }
    Ok((
        f32_at(values, 0)?,
        f32_at(values, 1)?,
        f32_at(values, 2)?,
        f32_at(values, 3)?,
    ))
}
fn optional_rect(arguments: &Value) -> Result<Option<(u32, u32, u32, u32)>, RunError> {
    let Some(values) = arguments.get("range") else {
        return Ok(None);
    };
    let values = values
        .as_array()
        .ok_or_else(|| RunError::Tool("range must be an array".into()))?;
    if values.len() != 4 {
        return Err(RunError::Tool("range must contain four integers".into()));
    }
    Ok(Some((
        u32_at(values, 0)?,
        u32_at(values, 1)?,
        u32_at(values, 2)?,
        u32_at(values, 3)?,
    )))
}
fn f32_at(values: &[Value], index: usize) -> Result<f32, RunError> {
    values[index]
        .as_f64()
        .map(|value| value as f32)
        .ok_or_else(|| RunError::Tool("rect values must be numbers".into()))
}
fn u32_at(values: &[Value], index: usize) -> Result<u32, RunError> {
    values[index]
        .as_u64()
        .map(|value| value as u32)
        .ok_or_else(|| RunError::Tool("range values must be integers".into()))
}
fn render_options(arguments: &Value) -> RenderOptions {
    RenderOptions {
        scale: arguments
            .get("scale")
            .and_then(Value::as_f64)
            .map(|value| value as f32)
            .unwrap_or(1.0),
        width: arguments
            .get("width")
            .and_then(Value::as_f64)
            .map(|value| value as f32),
    }
}
fn office_error<E: std::fmt::Display>(error: E) -> RunError {
    RunError::Tool(error.to_string())
}
fn io_error(error: std::io::Error) -> RunError {
    RunError::Tool(error.to_string())
}
fn json_error(error: serde_json::Error) -> RunError {
    RunError::Tool(error.to_string())
}
fn tool_error(error: crate::product::ProductError) -> RunError {
    RunError::Tool(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{product::ProductStore, project::CreateProjectRequest};
    use std::path::PathBuf;

    fn setup() -> (tempfile::TempDir, ProjectManager, String, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let projects = ProjectManager::new(store, temp.path());
        let project = projects
            .create(CreateProjectRequest {
                name: "Office".into(),
                directory: "docs".into(),
                ..Default::default()
            })
            .unwrap();
        let root = PathBuf::from(projects.get(&project.id).unwrap().directory);
        std::fs::copy(
            danmo_office::sample_path("sample.docx"),
            root.join("sample.docx"),
        )
        .unwrap();
        std::fs::copy(
            danmo_office::sample_path("sample.xlsx"),
            root.join("sample.xlsx"),
        )
        .unwrap();
        std::fs::copy(
            danmo_office::sample_path("sample.pptx"),
            root.join("sample.pptx"),
        )
        .unwrap();
        std::fs::copy(
            danmo_office::sample_path("sample.pdf"),
            root.join("sample.pdf"),
        )
        .unwrap();
        (temp, projects, project.id, root)
    }

    #[tokio::test]
    async fn office_read_returns_page_images_csv_info_and_search() {
        let (_temp, projects, id, _root) = setup();
        let context = ToolContext {
            project_id: id.clone(),
            ..Default::default()
        };
        let handler = OfficeToolHandler {
            operation: OfficeOperation::Read,
            projects,
        };
        let info = handler
            .execute(
                json!({"path": "sample.docx", "action": "info"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(info.content.contains("pages"));
        let image = handler
            .execute(
                json!({"path": "sample.docx", "action": "render", "page": 0}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(image.parts.len(), 1);
        let csv = handler
            .execute(
                json!({"path": "sample.xlsx", "action": "csv", "sheet": 0}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!csv.content.is_empty());
        let cells = handler
            .execute(
                json!({"path": "sample.xlsx", "action": "cells", "sheet": 0}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(cells.content.contains("cells"));
        let search = handler
            .execute(
                json!({"path": "sample.pdf", "action": "search", "query": "Danmo"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(search.content.contains("pdfPage"));
        let outline = handler
            .execute(
                json!({"path": "sample.pptx", "action": "outline"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(outline.content.contains("shapes"));
        assert!(outline.content.contains("length"));
        assert!(outline.content.contains("style"));
        let paragraphs = handler
            .execute(
                json!({"path": "sample.docx", "action": "paragraphs"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(paragraphs.content.contains("\"index\""));
        let pages = handler
            .execute(
                json!({"path": "sample.pdf", "action": "pages"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(pages.content.contains("\"width\""));
        let pdf_search = handler
            .execute(
                json!({"path": "sample.pdf", "action": "pdfSearch", "query": "Danmo"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(pdf_search.content.contains("snippet"));
        let formatting = handler
            .execute(
                json!({"path": "sample.xlsx", "action": "formatting", "sheet": 0, "range": [0, 0, 0, 0]}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(formatting.content.contains("formatting"));
    }

    #[tokio::test]
    async fn word_sheet_slides_edit_create_and_render_round_trip() {
        let (_temp, projects, id, root) = setup();
        let context = ToolContext {
            project_id: id.clone(),
            ..Default::default()
        };
        let edit = OfficeToolHandler {
            operation: OfficeOperation::Edit,
            projects: projects.clone(),
        };
        let word = edit
            .execute(
                json!({
                    "path": "sample.docx",
                    "operations": [
                        {"type": "set_paragraph_style", "index": 1, "style": "Heading2"},
                        {"type": "insert_paragraph", "index": 0, "before": false, "text": "Office tool inserted"}
                    ]
                }),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(word.meta["changed"], true);
        let word = OfficeDocument::open(root.join("sample.docx")).unwrap();
        assert!(word.plain_text().contains("Office tool inserted"));
        let sheet = edit
            .execute(
                json!({
                    "path": "sample.xlsx",
                    "operations": [
                        {"type": "edit_cells", "sheet": 0, "cells": [
                            {"row": 0, "col": 0, "input": "42"},
                            {"row": 0, "col": 1, "input": "=A1*2"}
                        ]},
                        {"type": "merge_cells", "sheet": 0, "range": [0, 0, 0, 1]}
                    ]
                }),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(sheet.meta["op"], "update");
        let workbook = OfficeDocument::open(root.join("sample.xlsx")).unwrap();
        let target = workbook.as_sheet().unwrap().sheet(0).unwrap();
        assert_eq!(target.cell_text(0, 0), "42");
        assert_eq!(target.cell_text(0, 1), "84");
        assert!(target.merges.contains(&(0, 0, 0, 1)));
        let story_id = slide_outline(
            OfficeDocument::open(root.join("sample.pptx"))
                .unwrap()
                .as_slides()
                .unwrap(),
            0,
        )
        .unwrap()
        .shapes[0]
            .story
            .as_ref()
            .unwrap()
            .0
            .clone();
        edit.execute(
            json!({
                "path": "sample.pptx",
                "operations": [
                    {"type": "set_story_lines", "storyId": story_id, "lines": ["Edited by office tool"]},
                    {"type": "add_text_box", "slide": 0, "rect": [10, 10, 100, 40], "text": "Added text box"}
                ]
            }),
            &context,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        let presentation = OfficeDocument::open(root.join("sample.pptx")).unwrap();
        assert!(presentation.plain_text().contains("Edited by office tool"));
        assert!(presentation.plain_text().contains("Added text box"));
        let saved = edit
            .execute(
                json!({
                    "path": "sample.docx",
                    "saveAs": "copy.docx",
                    "operations": [{"type": "set_paragraph_text", "index": 0, "text": "Saved copy"}]
                }),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(saved.meta["op"], "create");
        assert!(root.join("copy.docx").exists());
        let create = OfficeToolHandler {
            operation: OfficeOperation::Create,
            projects: projects.clone(),
        };
        let created = create
            .execute(
                json!({
                    "path": "created.xlsx",
                    "rows": [["name", "double"], ["a", "=B2*2"], ["b", "4"]]
                }),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(created.meta["op"], "create");
        assert!(root.join("created.xlsx").exists());
        let csv_created = create
            .execute(
                json!({
                    "path": "from-csv.xlsx",
                    "sheetName": "Data",
                    "csv": "name,amount\nalice,3\nbob,4\n",
                    "hasHeaders": true
                }),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(csv_created.meta["op"], "create");
        let csv_workbook = OfficeDocument::open(root.join("from-csv.xlsx")).unwrap();
        let csv_sheet = csv_workbook.as_sheet().unwrap().sheet(0).unwrap();
        assert_eq!(csv_sheet.cell_text(0, 0), "name");
        assert_eq!(csv_sheet.cell_text(1, 1), "3");
        let multi = create
            .execute(
                json!({
                    "path": "multi.xlsx",
                    "sheets": [
                        {"name": "One", "rows": [["a", "1"]]},
                        {"name": "Two", "csv": "x,y\n1,2\n", "hasHeaders": true}
                    ]
                }),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(multi.meta["op"], "create");
        let multi_workbook = OfficeDocument::open(root.join("multi.xlsx")).unwrap();
        let multi_sheet = multi_workbook.as_sheet().unwrap();
        assert_eq!(multi_sheet.sheet_count(), 2);
        assert_eq!(multi_sheet.sheet(1).unwrap().name, "Two");
        assert_eq!(multi_sheet.sheet(1).unwrap().cell_text(1, 1), "2");
        let csv_created = create
            .execute(
                json!({
                    "path": "created.csv",
                    "rows": [["name", "amount"], ["alice", "3"]]
                }),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(csv_created.meta["op"], "create");
        let csv_edit = edit
            .execute(
                json!({
                    "path": "created.csv",
                    "operations": [
                        {"type": "edit_cells", "cells": [{"row": 1, "col": 1, "input": "7"}]},
                        {"type": "append_row", "row": ["bob", "4"]}
                    ]
                }),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(csv_edit.meta["bytes_written"].as_u64().unwrap() > 0);
        let csv_saved = edit
            .execute(
                json!({
                    "path": "created.csv",
                    "saveAs": "copy.csv",
                    "operations": [{"type": "delete_rows", "at": 2, "count": 1}]
                }),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(csv_saved.meta["op"], "create");
        let read = OfficeToolHandler {
            operation: OfficeOperation::Read,
            projects: projects.clone(),
        };
        let csv_text = read
            .execute(
                json!({"path": "created.csv", "action": "csv"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(csv_text.content.contains("bob,4"));
        let csv_cells = read
            .execute(
                json!({"path": "created.csv", "action": "cells"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(csv_cells.content.contains("\"row\":2"));
        let copy_text = read
            .execute(
                json!({"path": "copy.csv", "action": "text"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!copy_text.content.contains("bob"));
        let csv_search = read
            .execute(
                json!({"path": "created.csv", "action": "search", "query": "alice"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(csv_search.content.contains("csvCell"));
        let render = OfficeToolHandler {
            operation: OfficeOperation::Render,
            projects: projects.clone(),
        };
        let rendered = render
            .execute(
                json!({"path": "sample.docx", "directory": "rendered"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!rendered.meta["file_changes"].as_array().unwrap().is_empty());
        assert!(root.join("rendered/page-001.png").exists());
        let pdf_edit = OfficeToolHandler {
            operation: OfficeOperation::Edit,
            projects: projects.clone(),
        };
        assert!(pdf_edit
            .execute(
                json!({"path": "sample.pdf", "operations": [{"type": "set_paragraph_text", "index": 0, "text": "x"}]}),
                &context,
                CancellationToken::new(),
            )
            .await
            .is_err());
        let sheet_render = render
            .execute(
                json!({"path": "sample.xlsx", "directory": "rendered-sheet"}),
                &context,
                CancellationToken::new(),
            )
            .await;
        assert!(sheet_render.is_err());
        assert!(read
            .execute(
                json!({"path": "created.csv", "action": "render"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .is_err());
        assert!(render
            .execute(
                json!({"path": "created.csv", "directory": "rendered-csv"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .is_err());
    }

    #[test]
    fn edit_schema_enumerates_every_operation() {
        let (_temp, projects, _id, _root) = setup();
        let handler = OfficeToolHandler {
            operation: OfficeOperation::Edit,
            projects,
        };
        let schema = handler.schema();
        let description = schema.description.unwrap();
        let enum_values = schema.parameters["properties"]["operations"]["items"]["properties"]
            ["type"]["enum"]
            .as_array()
            .unwrap();
        let names: Vec<&str> = enum_values
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        for family in [
            WORD_EDIT_OPERATIONS,
            SHEET_EDIT_OPERATIONS,
            SLIDES_EDIT_OPERATIONS,
            CSV_EDIT_OPERATIONS,
        ] {
            for operation in family {
                assert!(names.contains(operation), "schema enum missing {operation}");
                assert!(
                    description.contains(operation),
                    "schema description missing {operation}"
                );
            }
        }
    }

    #[tokio::test]
    async fn edit_dispatcher_accepts_every_enumerated_operation() {
        let (_temp, projects, id, root) = setup();
        std::fs::write(root.join("ops.csv"), "a,b\n1,2\n").unwrap();
        let context = ToolContext {
            project_id: id.clone(),
            ..Default::default()
        };
        let edit = OfficeToolHandler {
            operation: OfficeOperation::Edit,
            projects,
        };
        for (path, family) in [
            ("sample.docx", WORD_EDIT_OPERATIONS),
            ("sample.xlsx", SHEET_EDIT_OPERATIONS),
            ("sample.pptx", SLIDES_EDIT_OPERATIONS),
            ("ops.csv", CSV_EDIT_OPERATIONS),
        ] {
            for operation in family {
                let result = edit
                    .execute(
                        json!({"path": path, "operations": [{"type": operation}]}),
                        &context,
                        CancellationToken::new(),
                    )
                    .await;
                if let Err(error) = result {
                    let message = error.to_string();
                    assert!(
                        !message.contains("unsupported"),
                        "{path} dispatcher rejects enumerated operation {operation}: {message}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn edit_errors_list_valid_operations() {
        let (_temp, projects, id, root) = setup();
        std::fs::write(root.join("ops.csv"), "a,b\n1,2\n").unwrap();
        let context = ToolContext {
            project_id: id.clone(),
            ..Default::default()
        };
        let edit = OfficeToolHandler {
            operation: OfficeOperation::Edit,
            projects,
        };
        for (path, family, label) in [
            ("sample.docx", WORD_EDIT_OPERATIONS, "Word"),
            ("sample.xlsx", SHEET_EDIT_OPERATIONS, "Sheet"),
            ("sample.pptx", SLIDES_EDIT_OPERATIONS, "Slides"),
            ("ops.csv", CSV_EDIT_OPERATIONS, "CSV"),
        ] {
            let error = edit
                .execute(
                    json!({"path": path, "operations": [{"type": "setCell"}]}),
                    &context,
                    CancellationToken::new(),
                )
                .await
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(&format!("unsupported {label} operation setCell")),
                "{error}"
            );
            for operation in family {
                assert!(
                    error.contains(operation),
                    "{label} error missing {operation}: {error}"
                );
            }
        }
    }

    #[tokio::test]
    async fn word_insert_paragraph_applies_style_and_appends_at_end() {
        let (_temp, projects, id, _root) = setup();
        let context = ToolContext {
            project_id: id.clone(),
            ..Default::default()
        };
        let edit = OfficeToolHandler {
            operation: OfficeOperation::Edit,
            projects: projects.clone(),
        };
        let read = OfficeToolHandler {
            operation: OfficeOperation::Read,
            projects,
        };
        let before = read
            .execute(
                json!({"path": "sample.docx", "action": "paragraphs"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let count = serde_json::from_str::<Vec<Value>>(&before.content)
            .unwrap()
            .len();
        edit.execute(
            json!({
                "path": "sample.docx",
                "operations": [
                    {"type": "insert_paragraph", "index": count, "text": "文末新增", "style": "Heading2"}
                ]
            }),
            &context,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        let after = read
            .execute(
                json!({"path": "sample.docx", "action": "paragraphs"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let paragraphs: Vec<Value> = serde_json::from_str(&after.content).unwrap();
        assert_eq!(paragraphs.len(), count + 1);
        assert_eq!(paragraphs[count]["text"], "文末新增");
        assert_eq!(paragraphs[count]["style"], "Heading2");
    }

    #[tokio::test]
    async fn edit_errors_name_the_failing_operation() {
        let (_temp, projects, id, _root) = setup();
        let context = ToolContext {
            project_id: id.clone(),
            ..Default::default()
        };
        let edit = OfficeToolHandler {
            operation: OfficeOperation::Edit,
            projects,
        };
        let error = edit
            .execute(
                json!({
                    "path": "sample.xlsx",
                    "operations": [{"type": "freeze_panes", "sheet": 0, "row": 1, "col": 0}]
                }),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("operation \"freeze_panes\""), "{error}");
        assert!(error.contains("rows is required"), "{error}");
    }
}
