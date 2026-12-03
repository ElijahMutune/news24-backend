use axum::{
    extract::{DefaultBodyLimit, Multipart, Path, State},
    http::{HeaderMap, StatusCode},
    routing::post,
    Json, Router,
};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool};
use std::path::PathBuf;
use tokio::fs;
use uuid::Uuid;

use crate::auth::authenticate_user;

const MAX_PDF_BYTES: usize = 20 * 1024 * 1024;

#[derive(Clone)]
pub struct PdfState {
    pub pool: PgPool,
    pub jwt_secret: String,
    pub storage_dir: PathBuf,
}

pub fn router(state: PdfState) -> Router {
    Router::new()
        .route("/extract", post(extract_pdf))
        .route("/{media_asset_id}/draft", post(create_draft_from_pdf))
        .layer(DefaultBodyLimit::max(MAX_PDF_BYTES + 128 * 1024))
        .with_state(state)
}

#[derive(Serialize)]
struct PdfResponse {
    success: bool,
    media_asset_id: Uuid,
    filename: String,
    page_count: usize,
    extracted_characters: usize,
    extracted_text: String,
}

#[derive(Serialize)]
struct ApiError {
    error: &'static str,
}
#[derive(Deserialize)]
struct CreateDraftRequest {
    headline: String,
    category: String,
    summary: Option<String>,
    #[serde(default)]
    is_breaking: bool,
}

#[derive(FromRow)]
struct StoredPdf {
    uploaded_by: Uuid,
    storage_path: String,
    extracted_text: String,
    converted_article_id: Option<Uuid>,
}

#[derive(FromRow, Serialize)]
struct DraftArticle {
    id: Uuid,
    headline: String,
    slug: String,
    category: String,
    status: String,
    author_id: Uuid,
    source_pdf_path: String,
}

#[derive(Serialize)]
struct CreateDraftResponse {
    success: bool,
    media_asset_id: Uuid,
    article: DraftArticle,
}

async fn extract_pdf(
    State(state): State<PdfState>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<Json<PdfResponse>, (StatusCode, Json<ApiError>)> {
    let (user_id, role) = authenticate_user(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(auth_error)?;

    if role != "main_admin" && role != "editor" {
        return Err(error(StatusCode::FORBIDDEN, "admin_or_editor_required"));
    }

    let mut uploaded: Option<(String, Vec<u8>)> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| error(StatusCode::BAD_REQUEST, "invalid_multipart"))?
    {
        if field.name() == Some("file") {
            let filename = field.file_name().unwrap_or("uploaded.pdf").to_string();

            let bytes = field
                .bytes()
                .await
                .map_err(|_| error(StatusCode::BAD_REQUEST, "pdf_read_failed"))?
                .to_vec();

            uploaded = Some((filename, bytes));
            break;
        }
    }

    let (filename, bytes) =
        uploaded.ok_or_else(|| error(StatusCode::BAD_REQUEST, "file_field_required"))?;

    if bytes.is_empty() {
        return Err(error(StatusCode::BAD_REQUEST, "empty_file"));
    }

    if bytes.len() > MAX_PDF_BYTES {
        return Err(error(StatusCode::PAYLOAD_TOO_LARGE, "pdf_too_large"));
    }

    let header_length = bytes.len().min(1024);
    if !bytes[..header_length].windows(5).any(|w| w == b"%PDF-") {
        return Err(error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "invalid_pdf"));
    }

    let extraction_bytes = bytes.clone();

    let pages = tokio::task::spawn_blocking(move || {
        pdf_extract::extract_text_from_mem_by_pages(&extraction_bytes).map_err(|e| e.to_string())
    })
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "pdf_worker_failed"))?
    .map_err(|_| error(StatusCode::UNPROCESSABLE_ENTITY, "pdf_extraction_failed"))?;

    let page_count = pages.len();

    let extracted_characters = pages.iter().map(|page| page.chars().count()).sum::<usize>();

    if extracted_characters == 0 {
        return Err(error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "no_selectable_text_found_pdf_may_require_ocr",
        ));
    }

    if extracted_characters > 1_000_000 {
        return Err(error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "extracted_text_too_large",
        ));
    }

    let page_count_db = i32::try_from(page_count)
        .map_err(|_| error(StatusCode::PAYLOAD_TOO_LARGE, "too_many_pages"))?;

    let extracted_characters_db = i32::try_from(extracted_characters)
        .map_err(|_| error(StatusCode::PAYLOAD_TOO_LARGE, "extracted_text_too_large"))?;

    let extracted_text = pages
        .iter()
        .enumerate()
        .map(|(index, page)| format!("--- PAGE {} ---\n{}", index + 1, page.trim()))
        .collect::<Vec<_>>()
        .join("\n\n");

    let normalized = filename.replace('\\', "/");
    let basename = normalized.rsplit('/').next().unwrap_or("uploaded.pdf");

    let safe_filename: String = basename
        .chars()
        .filter(|c| !c.is_control())
        .take(255)
        .collect();

    let filename = if safe_filename.trim().is_empty() {
        "uploaded.pdf".to_string()
    } else {
        safe_filename
    };

    fs::create_dir_all(&state.storage_dir)
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "pdf_storage_unavailable"))?;

    let media_id = Uuid::new_v4();
    let stored_name = format!("{}.pdf", media_id);
    let disk_path = state.storage_dir.join(&stored_name);
    let storage_path = format!("storage/pdfs/{}", stored_name);

    fs::write(&disk_path, &bytes)
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "pdf_save_failed"))?;

    let mut tx = match state.pool.begin().await {
        Ok(tx) => tx,
        Err(_) => {
            let _ = fs::remove_file(&disk_path).await;
            return Err(error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"));
        }
    };

    let media_result = sqlx::query(
        r#"INSERT INTO media_assets
           (id, uploaded_by, original_filename, storage_path, mime_type, size_bytes)
           VALUES ($1, $2, $3, $4, 'application/pdf', $5)"#,
    )
    .bind(media_id)
    .bind(user_id)
    .bind(&filename)
    .bind(&storage_path)
    .bind(bytes.len() as i64)
    .execute(&mut *tx)
    .await;

    if media_result.is_err() {
        let _ = tx.rollback().await;
        let _ = fs::remove_file(&disk_path).await;
        return Err(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "metadata_save_failed",
        ));
    }

    let extraction_result = sqlx::query(
        r#"INSERT INTO pdf_extractions
           (media_asset_id, extracted_text, page_count, extracted_characters)
           VALUES ($1, $2, $3, $4)"#,
    )
    .bind(media_id)
    .bind(&extracted_text)
    .bind(page_count_db)
    .bind(extracted_characters_db)
    .execute(&mut *tx)
    .await;

    if extraction_result.is_err() {
        let _ = tx.rollback().await;
        let _ = fs::remove_file(&disk_path).await;

        return Err(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "pdf_extraction_save_failed",
        ));
    }
    let audit_result = sqlx::query(
        r#"INSERT INTO audit_logs
           (actor_id, action, entity_type, entity_id, details)
           VALUES ($1, 'pdf.text_extracted', 'media_asset', $2, $3)"#,
    )
    .bind(user_id)
    .bind(media_id)
    .bind(serde_json::json!({
        "filename": filename,
        "page_count": page_count,
        "extracted_characters": extracted_characters
    }))
    .execute(&mut *tx)
    .await;

    if audit_result.is_err() {
        let _ = tx.rollback().await;
        let _ = fs::remove_file(&disk_path).await;
        return Err(error(StatusCode::INTERNAL_SERVER_ERROR, "audit_log_failed"));
    }

    if tx.commit().await.is_err() {
        let _ = fs::remove_file(&disk_path).await;
        return Err(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "database_commit_failed",
        ));
    }

    Ok(Json(PdfResponse {
        success: true,
        media_asset_id: media_id,
        filename,
        page_count,
        extracted_characters,
        extracted_text,
    }))
}

async fn create_draft_from_pdf(
    State(state): State<PdfState>,
    headers: HeaderMap,
    Path(media_asset_id): Path<Uuid>,
    Json(input): Json<CreateDraftRequest>,
) -> Result<(StatusCode, Json<CreateDraftResponse>), (StatusCode, Json<ApiError>)> {
    let (user_id, role) = authenticate_user(&state.pool, &headers, &state.jwt_secret)
        .await
        .map_err(auth_error)?;

    if role != "main_admin" && role != "editor" {
        return Err(error(StatusCode::FORBIDDEN, "admin_or_editor_required"));
    }

    let headline = input.headline.trim();
    let category = input.category.trim();

    if headline.chars().count() < 5 || headline.chars().count() > 240 {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "headline_must_be_5_to_240_characters",
        ));
    }

    let category_is_active = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM categories WHERE name = $1 AND is_active = TRUE)",
    )
    .bind(category)
    .fetch_one(&state.pool)
    .await
    .map_err(|_| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "category_validation_failed",
        )
    })?;

    if !category_is_active {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "unsupported_or_inactive_category",
        ));
    }

    let summary = input
        .summary
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());

    if summary
        .as_ref()
        .is_some_and(|value| value.chars().count() > 500)
    {
        return Err(error(StatusCode::BAD_REQUEST, "summary_too_long"));
    }

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?;

    // Lock the extraction record to prevent duplicate draft conversion.
    let stored = sqlx::query_as::<_, StoredPdf>(
        r#"SELECT ma.uploaded_by, ma.storage_path,
                  pe.extracted_text, pe.converted_article_id
           FROM media_assets ma
           INNER JOIN pdf_extractions pe
               ON pe.media_asset_id = ma.id
           WHERE ma.id = $1
           FOR UPDATE OF pe"#,
    )
    .bind(media_asset_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_error"))?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "pdf_extraction_not_found"))?;

    // Editors may only convert PDFs they uploaded.
    // The Main Admin may convert PDFs uploaded by any account.
    if role == "editor" && stored.uploaded_by != user_id {
        return Err(error(
            StatusCode::FORBIDDEN,
            "cannot_convert_another_users_pdf",
        ));
    }

    if stored.converted_article_id.is_some() {
        return Err(error(StatusCode::CONFLICT, "pdf_already_converted"));
    }

    if stored.extracted_text.chars().count() > 500_000 {
        return Err(error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "article_content_exceeds_limit",
        ));
    }

    // Convert extracted text into editable Tiptap paragraph nodes.
    // Page labels are omitted from the article body.
    let paragraphs: Vec<serde_json::Value> = stored
        .extracted_text
        .lines()
        .filter_map(|line| {
            let text = line.trim();

            if text.is_empty() || (text.starts_with("--- PAGE ") && text.ends_with(" ---")) {
                return None;
            }

            Some(serde_json::json!({
                "type": "paragraph",
                "content": [{
                    "type": "text",
                    "text": text
                }]
            }))
        })
        .collect();

    if paragraphs.is_empty() {
        return Err(error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "no_article_text_available",
        ));
    }

    let body = serde_json::json!({
        "type": "doc",
        "content": paragraphs
    });

    let body_string = serde_json::to_string(&body).map_err(|_| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "article_body_encoding_failed",
        )
    })?;

    let article_id = Uuid::new_v4();

    let slug_base: String = headline
        .to_lowercase()
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect();

    let clean_slug = slug_base
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");

    let slug = format!("{}-{}", clean_slug, &article_id.simple().to_string()[..8]);

    // The uploader remains the article author.
    // The current account is recorded as the person who converted it.
    let article = sqlx::query_as::<_, DraftArticle>(
        r#"INSERT INTO articles
           (id, headline, slug, body, summary, category,
            source_pdf_path, status, is_breaking, author_id)
           VALUES ($1, $2, $3, $4, $5, $6, $7, 'draft', $8, $9)
           RETURNING id, headline, slug, category, status,
                     author_id, source_pdf_path"#,
    )
    .bind(article_id)
    .bind(headline)
    .bind(&slug)
    .bind(body_string)
    .bind(summary)
    .bind(category)
    .bind(&stored.storage_path)
    .bind(input.is_breaking)
    .bind(stored.uploaded_by)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "article_draft_creation_failed",
        )
    })?;

    // Link the PDF extraction to the newly created article.
    let linked = sqlx::query(
        r#"UPDATE pdf_extractions
           SET converted_article_id = $1
           WHERE media_asset_id = $2
             AND converted_article_id IS NULL"#,
    )
    .bind(article_id)
    .bind(media_asset_id)
    .execute(&mut *tx)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "pdf_article_link_failed"))?;

    if linked.rows_affected() != 1 {
        return Err(error(StatusCode::CONFLICT, "pdf_already_converted"));
    }

    // Record who performed the conversion.
    sqlx::query(
        r#"INSERT INTO audit_logs
           (actor_id, action, entity_type, entity_id, details)
           VALUES ($1, 'pdf.converted_to_draft', 'article', $2, $3)"#,
    )
    .bind(user_id)
    .bind(article_id)
    .bind(serde_json::json!({
        "media_asset_id": media_asset_id,
        "original_uploader": stored.uploaded_by,
        "converted_by_role": role
    }))
    .execute(&mut *tx)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "audit_log_failed"))?;

    tx.commit()
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database_commit_failed"))?;

    Ok((
        StatusCode::CREATED,
        Json(CreateDraftResponse {
            success: true,
            media_asset_id,
            article,
        }),
    ))
}
fn auth_error(status: StatusCode) -> (StatusCode, Json<ApiError>) {
    let message = match status {
        StatusCode::UNAUTHORIZED => "unauthorized_or_inactive_account",
        StatusCode::FORBIDDEN => "password_change_required_or_access_denied",
        _ => "authentication_failed",
    };
    error(status, message)
}

fn error(status: StatusCode, message: &'static str) -> (StatusCode, Json<ApiError>) {
    (status, Json(ApiError { error: message }))
}
