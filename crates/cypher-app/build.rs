//! 빌드 준비: 앱 명령을 권한 목록에 올리고, 창별 권한 파일을 만든다.
//!
//! 명령을 권한 목록에 올려 두면 권한을 받은 화면만 그 명령을 부를 수 있다.
//! 사이트 항목이 여는 웹 페이지에는 아무 권한도 주지 않으므로, 웹 페이지가
//! 터미널 입력 같은 앱 명령을 부를 수 없다.

use std::path::Path;

/// 본창(세션 화면)이 쓰는 명령.
const MAIN: &[&str] = &[
    "app_close", "app_config", "open_config", "open_claude_file", "home_dir", "root_folder", "autostart", "notify", "pick_folder",
    "session_create", "session_write", "session_resize", "session_pause", "session_ack", "session_close", "session_reset", "session_scope", "session_programs",
    "session_log_pick", "session_log_start", "session_log_stop",
    "hex_pick", "hex_save_pick", "hex_stat", "hex_read", "hex_analyze", "hex_find", "hex_save",
    "link_detect", "link_open",
    "git_changes", "git_diff", "git_hunks", "save_text", "git_revert", "git_commit",
    "reader_pick", "reader_read", "reader_stamp",
    "template_list", "template_save", "template_read", "template_remove", "template_folder", "dirs_exist",
    "memory_analyze", "memory_file", "memory_rule_applies", "memory_search", "memory_usage", "memory_report",
    "memory_export", "memory_import", "memory_open",
    "memo_read", "memo_write", "memo_remove", "text_open", "text_save",
    "site_open", "site_bounds", "site_navigate", "site_action", "site_close", "site_capture", "site_profile",
    "image_import", "image_pick", "image_paste", "image_store", "image_fetch", "image_read", "image_info",
    "image_remove", "image_export", "image_copy", "drop_classify",
    "clipboard_read", "paste_preview", "clipboard_write", "clipboard_write_secret",
    "browser_open", "browser_where", "browser_capture", "browser_engine_info", "browser_latest_version",
    "mcp_reply", "mindmap_read", "mindmap_write", "mindmap_remove", "mindmap_export", "mindmap_pdf",
    "erd_read", "erd_write", "erd_remove",
    "todo_read", "todo_write", "todo_remove", "run_start", "run_pick", "table_pick",
    "store_dirs", "ui_zoom", "closed_restore", "history_save", "history_list", "history_read", "history_remove",
    "update_current", "update_check", "update_install", "update_restart", "app_ready",
    "http_files", "http_read", "http_save", "http_run_at",
    "created_final", "created_gone", "ssh_hosts", "wake_after", "health_validate", "health_check",
    "ssh_saved", "ssh_saved_save", "ssh_saved_remove", "ssh_saved_migrate", "conns_export", "conns_import_pick", "conns_import_open", "conns_import_apply",
    "code_list", "code_files", "code_outline", "code_defs", "code_usages", "code_search", "code_symbols", "code_index", "code_index_rebuild", "code_subtypes",
    "code_index_touch", "code_index_state", "code_index_close",
    "rust_tools", "rust_tools_install", "rust_new_project", "rust_project_info",
    "rust_lsp_start", "rust_lsp_send", "rust_lsp_stop", "rust_lsp_reset",
    "rust_file_read", "rust_file_write", "rust_file_create", "rust_dir_create", "rust_rename", "rust_remove", "rust_stamps",
    "llm_state", "llm_folder", "llm_hub_refresh", "llm_hub_search", "llm_choose", "llm_fetch", "llm_fetch_stop", "llm_model_remove", "llm_unload", "llm_keep", "llm_memory",
    "llm_open", "llm_send", "llm_shell", "llm_stop", "llm_answer", "llm_set", "llm_compact", "llm_close", "llm_reset", "llm_chats", "llm_chat_remove",
    "rust_run_start", "rust_run_stop", "rust_run_reset",
    "java_tools", "java_install", "java_jdk_check", "java_jdk_cancel", "java_jdk_remove", "java_lombok_pick", "java_project_info", "java_lsp_start",
    "java_run_start", "java_direct_start", "java_tomcats", "java_tomcat_check", "java_tomcat_remove", "java_tomcat_port", "java_tomcat_start", "java_new_project", "java_new_plain", "java_initializr_meta", "java_initializr_create",
    "s3_conns", "s3_conn_save", "s3_conn_remove", "s3_connect", "s3_disconnect", "s3_buckets", "s3_list", "s3_head", "s3_exists",
    "s3_preview", "s3_put_text", "s3_mkdir", "s3_bucket_create", "s3_bucket_remove", "s3_upload", "s3_download", "s3_delete", "s3_copy",
    "s3_job_cancel", "s3_job_answer", "s3_pick_files", "s3_history", "s3_history_clear",
    "s3_conn_test", "s3_vault_text", "s3_vault_write", "s3_drag_out",
    "os_conns", "os_conn_save", "os_conn_remove", "os_conn_test", "os_connect", "os_disconnect", "os_request", "os_cancel", "os_url",
    "db_runtime", "db_runtime_install", "db_conns", "db_conn_save", "db_conn_remove", "db_file_pick", "db_conn_test", "db_connect", "db_disconnect",
    "db_cancel", "db_commit", "db_rollback", "db_schemas", "db_objects", "db_columns", "db_ddl", "db_run", "db_requery", "db_fetch",
    "db_cursor_close", "db_export", "db_format", "db_keywords", "db_quote", "db_idle", "db_joiner", "db_reset", "db_state", "app_close_cancel",
    "app_close_hold",
];

fn permissions(commands: &[&str]) -> String {
    commands.iter().map(|c| format!("\"allow-{}\"", c.replace('_', "-"))).collect::<Vec<_>>().join(", ")
}

/// 내용이 달라졌을 때만 쓴다(매번 쓰면 빌드가 계속 다시 돈다).
fn write_if_changed(path: &Path, content: &str) {
    if std::fs::read_to_string(path).ok().as_deref() != Some(content) {
        std::fs::write(path, content).expect("권한 파일을 쓰지 못했습니다");
    }
}

fn main() {
    let dir = Path::new("capabilities");
    std::fs::create_dir_all(dir).expect("capabilities 폴더를 만들지 못했습니다");
    write_if_changed(
        &dir.join("default.json"),
        &format!(
            "{{\n  \"identifier\": \"default\",\n  \"description\": \"본창 화면 권한 (build.rs가 만든 파일). 같은 창에 붙는 사이트 웹뷰에는 권한이 없다.\",\n  \"webviews\": [\"main\"],\n  \"permissions\": [\"core:default\", {}]\n}}\n",
            permissions(MAIN)
        ),
    );

    let all: &'static [&'static str] = MAIN;
    tauri_build::try_build(
        tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(all)),
    )
    .expect("Tauri 빌드 준비에 실패했습니다");
}
