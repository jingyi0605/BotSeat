//! Materials Space (`library_entries` & `assets`) HTTP routes and Outcome output materialization (`FP-045`).

pub mod notes;
pub mod output_file;
pub mod routes;

use axum::Router;
use axum::routing::{delete, get, post};

use crate::state::AppState;

/// Mount all Spec 006 Materials Space & Outcome output file endpoints under `/api/*`.
pub fn mount_library_routes(router: Router<AppState>) -> Router<AppState> {
    router
        .route(
            "/api/library/entries",
            get(routes::list_library_entries_handler),
        )
        .route(
            "/api/library/entries/recent",
            get(routes::list_library_recent_handler),
        )
        .route(
            "/api/library/preferences",
            get(routes::get_library_preferences_handler)
                .put(routes::put_library_preferences_handler),
        )
        .route(
            "/api/library/files",
            post(routes::upload_library_files_handler),
        )
        .route(
            "/api/library/trash",
            delete(routes::empty_library_trash_handler),
        )
        .route(
            "/api/library/entries/{eid}",
            get(notes::get_library_entry_handler)
                .patch(routes::patch_library_entry_handler)
                .delete(routes::delete_library_entry_handler),
        )
        .route(
            "/api/library/entries/{eid}/mention-bot",
            post(notes::mention_bot_from_note_handler),
        )
        .route(
            "/api/library/entries/{eid}/todos",
            post(notes::generate_note_todos_handler),
        )
        .route(
            "/api/library/entries/{eid}/materialize",
            post(routes::materialize_library_entry_handler),
        )
        .route(
            "/api/library/entries/{eid}/pin",
            post(routes::pin_library_entry_handler),
        )
        .route(
            "/api/library/entries/{eid}/open",
            post(routes::open_library_entry_handler),
        )
        .route(
            "/api/library/entries/{eid}/trash",
            post(routes::trash_library_entry_handler),
        )
        .route(
            "/api/library/entries/{eid}/restore",
            post(routes::restore_library_entry_handler),
        )
        .route(
            "/api/library/entries/{eid}/forward",
            post(routes::forward_library_entry_handler),
        )
        .route(
            "/api/library/entries/{eid}/links",
            post(routes::add_library_entry_link_handler),
        )
        .route(
            "/api/library/entries/{eid}/links/{oid}",
            delete(routes::delete_library_entry_link_handler),
        )
        .route(
            "/api/outcomes/{id}/outputs/{oid}/file",
            get(output_file::get_output_file_handler).head(output_file::head_output_file_handler),
        )
        .route(
            "/api/outcomes/{id}/outputs/{oid}/materialize",
            post(output_file::materialize_output_handler),
        )
}
