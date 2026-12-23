use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;
use crate::state::AppState;
use super::service::GortexService;
use super::types::{
    GortexInstallRequest, GortexPlatformActionRequest, GortexPromptDocsRequest,
    GortexPromptLanguageRequest, GortexTrackRequest,
};

#[derive(Debug, Deserialize)]
pub struct PageQuery {
    pub page: Option<usize>,
}

pub async fn get_status() -> impl IntoResponse {
    let status = tokio::task::spawn_blocking(GortexService::get_status_fresh)
        .await
        .unwrap_or_else(|_| GortexService::get_status_fresh());
    Json(status)
}

pub async fn get_releases(
    State(state): State<AppState>,
    Query(query): Query<PageQuery>,
) -> impl IntoResponse {
    let page = query.page.unwrap_or(1);
    let proxy = {
        let cfg = state.config.read().await;
        if cfg.outbound_proxy.is_empty() {
            None
        } else {
            Some(cfg.outbound_proxy.clone())
        }
    };

    match GortexService::fetch_releases(page, proxy.as_deref()).await {
        Ok(res) => (StatusCode::OK, Json(json!(res))),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": err, "releases": [], "page": page, "has_more": false })),
        ),
    }
}

pub async fn install(
    State(state): State<AppState>,
    Json(payload): Json<GortexInstallRequest>,
) -> impl IntoResponse {
    let proxy = {
        let cfg = state.config.read().await;
        if cfg.outbound_proxy.is_empty() {
            None
        } else {
            Some(cfg.outbound_proxy.clone())
        }
    };

    match GortexService::install(payload.tag_name, proxy.as_deref()).await {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "message": "Gortex 安装任务已完成", "success": true })),
        ),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": err, "success": false })),
        ),
    }
}

pub async fn start() -> impl IntoResponse {
    match tokio::task::spawn_blocking(GortexService::trigger_start_daemon).await {
        Ok(Ok(msg)) => (
            StatusCode::OK,
            Json(json!({ "message": msg, "success": true })),
        ),
        Ok(Err(err)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": err, "success": false })),
        ),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": format!("启动任务执行异常: {}", err), "success": false })),
        ),
    }
}

pub async fn stop() -> impl IntoResponse {
    match tokio::task::spawn_blocking(GortexService::stop_daemon).await {
        Ok(Ok(())) => (
            StatusCode::OK,
            Json(json!({ "message": "Gortex daemon 已停止", "success": true })),
        ),
        Ok(Err(err)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": err, "success": false })),
        ),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": format!("停止任务执行异常: {}", err), "success": false })),
        ),
    }
}

pub async fn recover() -> impl IntoResponse {
    match tokio::task::spawn_blocking(GortexService::trigger_recover_daemon).await {
        Ok(Ok(msg)) => (
            StatusCode::OK,
            Json(json!({ "message": msg, "success": true })),
        ),
        Ok(Err(err)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": err, "success": false })),
        ),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": format!("重置接管任务执行异常: {}", err), "success": false })),
        ),
    }
}

fn validate_optional_platform(raw: Option<String>) -> Result<Option<&'static str>, String> {
    match raw {
        None => Ok(None),
        Some(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            super::integrations::normalize_gortex_agent(trimmed)
                .map(Some)
                .ok_or_else(|| format!("不支持的平台名称: {}", trimmed))
        }
    }
}

pub async fn register(
    State(state): State<AppState>,
    payload: Option<Json<GortexPlatformActionRequest>>,
) -> impl IntoResponse {
    let platform = match validate_optional_platform(payload.and_then(|p| p.0.platform)) {
        Ok(p) => p,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "message": err, "success": false })),
            );
        }
    };
    match GortexService::register_mcp(platform).await {
        Ok(warnings) => {
            GortexService::sync_app_state_config(&state).await;
            let msg = match platform {
                Some(p) => format!("{} 平台 MCP 注册操作已完成并纳入巡检。", p),
                None => "Gortex 全平台 MCP、内置提示词及已 track 项目提示词已注册（总开关=1）".to_string(),
            };
            (
                StatusCode::OK,
                Json(json!({
                    "message": msg,
                    "warnings": warnings,
                    "success": true
                })),
            )
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": err, "success": false })),
        ),
    }
}

pub async fn remove(
    State(state): State<AppState>,
    payload: Option<Json<GortexPlatformActionRequest>>,
) -> impl IntoResponse {
    let platform = match validate_optional_platform(payload.and_then(|p| p.0.platform)) {
        Ok(p) => p,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "message": err, "success": false })),
            );
        }
    };
    match GortexService::remove_mcp(platform).await {
        Ok(warnings) => {
            GortexService::sync_app_state_config(&state).await;
            let msg = match platform {
                Some(p) => format!("{} 平台全局 MCP 与提示词已移除（巡检将跳过此平台）。", p),
                None => "Gortex 平台与项目级 MCP 及提示词已彻底移除（总开关=0）".to_string(),
            };
            (
                StatusCode::OK,
                Json(json!({
                    "message": msg,
                    "warnings": warnings,
                    "success": true
                })),
            )
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": err, "success": false })),
        ),
    }
}

pub async fn register_project(
    State(state): State<AppState>,
    Json(payload): Json<super::types::GortexOperationRequest>,
) -> impl IntoResponse {
    match GortexService::register_project_mcp(&payload.path).await {
        Ok(res) => {
            GortexService::sync_app_state_config(&state).await;
            (
                StatusCode::OK,
                Json(json!({
                    "message": res.message,
                    "warnings": res.warnings,
                    "success": true
                })),
            )
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "message": err, "success": false })),
        ),
    }
}

pub async fn remove_project(
    State(state): State<AppState>,
    Json(payload): Json<super::types::GortexOperationRequest>,
) -> impl IntoResponse {
    match GortexService::remove_project_mcp(&payload.path).await {
        Ok(res) => {
            GortexService::sync_app_state_config(&state).await;
            (
                StatusCode::OK,
                Json(json!({
                    "message": res.message,
                    "warnings": res.warnings,
                    "success": true
                })),
            )
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "message": err, "success": false })),
        ),
    }
}

pub async fn set_prompt_docs(
    State(state): State<AppState>,
    Json(payload): Json<GortexPromptDocsRequest>,
) -> impl IntoResponse {
    match GortexService::set_prompt_doc_switches(payload.switches).await {
        Ok(res) => {
            GortexService::sync_app_state_config(&state).await;
            (
                StatusCode::OK,
                Json(json!({
                    "message": res.message,
                    "warnings": res.warnings,
                    "success": true
                })),
            )
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "message": err, "success": false })),
        ),
    }
}

pub async fn set_prompt_language(
    State(state): State<AppState>,
    Json(payload): Json<GortexPromptLanguageRequest>,
) -> impl IntoResponse {
    let Some(language) = super::prompt_language::PromptLanguage::parse_strict(&payload.language)
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "message": format!("不支持的提示词语言: {}", payload.language.trim()),
                "success": false
            })),
        );
    };
    match GortexService::set_prompt_language(language.code().to_string()).await {
        Ok(res) => {
            GortexService::sync_app_state_config(&state).await;
            (
                StatusCode::OK,
                Json(json!({
                    "message": res.message,
                    "warnings": res.warnings,
                    "prompt_language": language.code(),
                    "success": true
                })),
            )
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "message": err, "success": false })),
        ),
    }
}

pub async fn trust() -> impl IntoResponse {
    match tokio::task::spawn_blocking(GortexService::trust_codex).await {
        Ok(Ok(res)) => (
            StatusCode::OK,
            Json(json!({
                "message": res.message,
                "warnings": res.warnings,
                "success": true
            })),
        ),
        Ok(Err(err)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": err, "success": false })),
        ),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": format!("执行 Codex 信任向导失败: {}", err), "success": false })),
        ),
    }
}

pub async fn diagnostics() -> impl IntoResponse {
    match tokio::task::spawn_blocking(GortexService::run_diagnostics).await {
        Ok(res) => (StatusCode::OK, Json(json!(res))),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": format!("执行诊断任务失败: {}", err), "success": false })),
        ),
    }
}

pub async fn track(
    State(state): State<AppState>,
    Json(payload): Json<GortexTrackRequest>,
) -> impl IntoResponse {
    match GortexService::track_project(&payload.path).await {
        Ok(res) => {
            GortexService::sync_app_state_config(&state).await;
            (
                StatusCode::OK,
                Json(json!({
                    "message": res.message,
                    "warnings": res.warnings,
                    "success": true
                })),
            )
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "message": err, "success": false })),
        ),
    }
}

pub async fn untrack(
    State(state): State<AppState>,
    Json(payload): Json<GortexTrackRequest>,
) -> impl IntoResponse {
    match GortexService::untrack_project(&payload.path).await {
        Ok(res) => {
            GortexService::sync_app_state_config(&state).await;
            (
                StatusCode::OK,
                Json(json!({
                    "message": res.message,
                    "warnings": res.warnings,
                    "success": true
                })),
            )
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "message": err, "success": false })),
        ),
    }
}

pub async fn register_user_path() -> impl IntoResponse {
    match GortexService::register_user_path().await {
        Ok(res) => (
            StatusCode::OK,
            Json(json!({
                "message": res.message,
                "warnings": res.warnings,
                "success": true
            })),
        ),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "message": err, "success": false })),
        ),
    }
}

pub async fn remove_user_path() -> impl IntoResponse {
    match GortexService::remove_user_path().await {
        Ok(res) => (
            StatusCode::OK,
            Json(json!({
                "message": res.message,
                "warnings": res.warnings,
                "success": true
            })),
        ),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "message": err, "success": false })),
        ),
    }
}

pub async fn uninstall(State(state): State<AppState>) -> impl IntoResponse {
    match GortexService::uninstall().await {
        Ok(res) => {
            GortexService::sync_app_state_config(&state).await;
            (
                StatusCode::OK,
                Json(json!({
                    "message": res.message,
                    "warnings": res.warnings,
                    "success": true
                })),
            )
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": err, "success": false })),
        ),
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/gortex", get(get_status))
        .route("/api/gortex/releases", get(get_releases))
        .route("/api/gortex/install", post(install))
        .route("/api/gortex/start", post(start))
        .route("/api/gortex/stop", post(stop))
        .route("/api/gortex/recover", post(recover))
        .route("/api/gortex/register", post(register))
        .route("/api/gortex/remove", post(remove))
        .route("/api/gortex/project/register", post(register_project))
        .route("/api/gortex/project/remove", post(remove_project))
        .route("/api/gortex/prompt-docs", post(set_prompt_docs))
        .route("/api/gortex/prompt-language", post(set_prompt_language))
        .route("/api/gortex/trust", post(trust))
        .route("/api/gortex/diagnostics", post(diagnostics))
        .route("/api/gortex/track", post(track))
        .route("/api/gortex/untrack", post(untrack))
        .route("/api/gortex/path/register", post(register_user_path))
        .route("/api/gortex/path/remove", post(remove_user_path))
        .route("/api/gortex/uninstall", post(uninstall))
}
